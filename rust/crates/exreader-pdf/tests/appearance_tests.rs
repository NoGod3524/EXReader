// SPDX-License-Identifier: MIT

//! Integration tests for PDF annotation appearances, synthesis, optional
//! content visibility expressions, rotated/unzoomed transforms, tile
//! equivalence, and stale cache invalidation.

use std::cell::Cell;
use std::io::Write as _;
use std::path::Path;

use exreader_core::bitmap::Bitmap;
use exreader_core::error::{Control, Stage, Status};
use exreader_core::fixed::{FixedDocument, PageAnnotation, RenderOptions, TileRect};
use exreader_core::source::MemorySource;
use exreader_pdf::{
    PdfAnnotationWriteOptions, PdfDocument, PdfFallbackFont, PdfOpenOptions, PdfSourceDocument,
    PdfSourceOptions, annotation_remove, annotation_write,
};

struct Builder {
    buf: Vec<u8>,
    offsets: Vec<usize>,
}

impl Builder {
    fn new() -> Self {
        Self {
            buf: b"%PDF-1.7\n".to_vec(),
            offsets: vec![0],
        }
    }

    fn obj(&mut self, body: &str) -> u32 {
        let id = self.offsets.len() as u32;
        self.offsets.push(self.buf.len());
        let _ = write!(self.buf, "{id} 0 obj\n{body}\nendobj\n");
        id
    }

    fn stream(&mut self, dict: &str, content: &str) -> u32 {
        let id = self.offsets.len() as u32;
        self.offsets.push(self.buf.len());
        let _ = write!(
            self.buf,
            "{id} 0 obj\n<< {dict} /Length {} >>\nstream\n{content}\nendstream\nendobj\n",
            content.len()
        );
        id
    }

    fn finish(mut self, root: u32) -> Vec<u8> {
        let xref = self.buf.len();
        let n = self.offsets.len();
        let _ = writeln!(self.buf, "xref\n0 {n}\n0000000000 65535 f ");
        for &off in &self.offsets[1..] {
            let _ = writeln!(self.buf, "{off:010} 00000 n ");
        }
        let _ = writeln!(
            self.buf,
            "trailer\n<< /Size {n} /Root {root} 0 R >>\nstartxref\n{xref}\n%%EOF"
        );
        self.buf
    }
}

fn page_pdf(
    annots: &str,
    content: &str,
    resources: &str,
    extra: &str,
    catalog: &str,
    extra_objs: &[(&str, Option<&str>)],
) -> Vec<u8> {
    let mut b = Builder::new();
    let root = b.obj(&format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>"));
    b.obj("<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
    b.obj(&format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Annots [{annots}] \
         /Contents 4 0 R /Resources << {resources} >> {extra} >>"
    ));
    b.stream("", content);
    for &(dict, stream) in extra_objs {
        if let Some(body) = stream {
            b.stream(dict, body);
        } else {
            b.obj(dict);
        }
    }
    b.finish(root)
}

fn rgb_ll(bmp: &Bitmap, x: u32, y: u32) -> u32 {
    let px = bmp
        .pixel_rgba(x, bmp.height - 1 - y)
        .expect("pixel in range");
    (u32::from(px[0]) << 16) | (u32::from(px[1]) << 8) | u32::from(px[2])
}

fn assert_near(bmp: &Bitmap, x: u32, y: u32, expected: u32, tol: u32) {
    let got = rgb_ll(bmp, x, y);
    for shift in [0, 8, 16] {
        let a = (got >> shift) & 0xff;
        let b = (expected >> shift) & 0xff;
        assert!(
            a.abs_diff(b) <= tol,
            "pixel ({x},{y}) = #{got:06x}, expected #{expected:06x} +/- {tol}"
        );
    }
}

fn ink_count(bmp: &Bitmap, x0: u32, y0: u32, x1: u32, y1: u32) -> u32 {
    let mut n = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            if rgb_ll(bmp, x, y) != 0x00ff_ffff {
                n += 1;
            }
        }
    }
    n
}

fn render_checked(bytes: &[u8], scale: f64, compare_tile: bool) -> Bitmap {
    let doc = PdfDocument::open_memory(bytes, &PdfOpenOptions::default(), None).unwrap();
    let opts = RenderOptions::default();
    let bmp = doc.render(0, scale, &opts, None).unwrap();
    if compare_tile {
        let (x, y) = (13, 11);
        let (w, h) = (bmp.width - 2 * x, bmp.height - 2 * y);
        let tile = doc
            .render_tile(
                0,
                scale,
                TileRect {
                    x,
                    y,
                    width: w,
                    height: h,
                },
                &opts,
                None,
            )
            .unwrap();
        for row in 0..h {
            let src_start = ((row + y) * bmp.stride + x * 4) as usize;
            let dst_start = (row * tile.stride) as usize;
            let len = (w * 4) as usize;
            assert_eq!(
                &tile.pixels[dst_start..dst_start + len],
                &bmp.pixels[src_start..src_start + len],
                "tile disagrees with full page at row {row}"
            );
        }
    }
    bmp
}

fn assert_reject(bytes: &[u8], want: Status) {
    let doc = PdfDocument::open_memory(bytes, &PdfOpenOptions::default(), None).unwrap();
    let err = doc
        .render(0, 1.0, &RenderOptions::default(), None)
        .unwrap_err();
    assert_eq!(err.status, want, "unexpected status: {err:?}");
}

#[test]
fn existing_ap_geometry_states_failures_and_cancellation() {
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 10 10]";
    let red = "1 0 0 rg -20 -20 50 50 re f";
    let first = "<< /Subtype /Square /Rect [10 10 20 20] /AP << /N 7 0 R >> >>";
    let second = "<< /Subtype /Square /Rect [25 25 35 35] /AP << /N 9 0 R >> >>";
    let build = |annots: &str, f: &str, s: &str, page_ops: &str, fdict: &str, ap: &str| {
        let mut b = Builder::new();
        let root = b.obj("<< /Type /Catalog /Pages 2 0 R >>");
        b.obj("<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>");
        b.obj(&format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 40] /Contents 5 0 R \
             /Annots {annots} /Resources << /XObject << /Nested 11 0 R >> >> >>"
        ));
        b.obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 40] /Contents 10 0 R >>");
        b.stream("", page_ops);
        b.obj(f);
        b.stream(fdict, ap);
        b.obj(s);
        b.stream(form, "0 1 0 rg 0 0 10 10 re f");
        b.stream("", "0 0 1 rg 0 0 40 40 re f");
        b.stream(form, "0 0 1 rg 0 0 10 10 re f");
        b.finish(root)
    };

    // Zero BBox skipped cleanly.
    let bmp = render_checked(
        &build("[6 0 R]", first, "null", "", "/BBox [0 0 0 0]", "q Q"),
        1.0,
        false,
    );
    assert_near(&bmp, 15, 15, 0x00ff_ffff, 0);

    // Page clip isolation and BBox clipping.
    let bmp = render_checked(
        &build(
            "[6 0 R 8 0 R null 99 0 R]",
            first,
            second,
            "0 0 2 2 re W n",
            form,
            red,
        ),
        1.0,
        false,
    );
    assert_near(&bmp, 15, 15, 0x00ff_0000, 0);
    assert_near(&bmp, 30, 30, 0x0000_ff00, 0);
    assert_near(&bmp, 5, 5, 0x00ff_ffff, 0);
    assert_near(&bmp, 21, 15, 0x00ff_ffff, 0);

    // Inverted Rect + rotated Form Matrix + BBox.
    let bmp = render_checked(
        &build(
            "[6 0 R]",
            "<< /Rect [30 28 10 8] /AP << /N 7 0 R >> >>",
            "null",
            "",
            "/Subtype /Form /BBox [2 3 12 13] /Matrix [0 2 -1 0 30 -10]",
            "1 0 0 rg 2 3 5 10 re f",
        ),
        1.0,
        false,
    );
    assert_near(&bmp, 20, 13, 0x00ff_0000, 0);
    assert_near(&bmp, 20, 23, 0x00ff_ffff, 0);
    assert_near(&bmp, 31, 13, 0x00ff_ffff, 0);

    // Shear matrix clipping.
    let bmp = render_checked(
        &build(
            "[6 0 R]",
            "<< /Rect [10 10 30 30] /AP << /N 7 0 R >> >>",
            "null",
            "",
            "/BBox [0 0 10 10] /Matrix [1 0 1 1 0 0]",
            red,
        ),
        1.0,
        false,
    );
    assert_near(&bmp, 20, 20, 0x00ff_0000, 0);
    assert_near(&bmp, 12, 28, 0x00ff_ffff, 0);
    assert_near(&bmp, 28, 12, 0x00ff_ffff, 0);

    // Inherited page resources vs own resources.
    let bytes = build("[6 0 R]", first, "null", "", form, "/Nested Do");
    assert_near(&render_checked(&bytes, 1.0, false), 15, 15, 0x0000_00ff, 0);
    let own = build(
        "[6 0 R]",
        first,
        "null",
        "",
        "/BBox [0 0 10 10] /Resources << /XObject << /Own 11 0 R >> >>",
        "/Own Do",
    );
    assert_near(&render_checked(&own, 1.0, false), 15, 15, 0x0000_00ff, 0);

    // States and flags including NUL-escaped name.
    let notes = [
        (
            "<< /Rect [10 10 20 20] /AP << /N << /Off 9 0 R /On 7 0 R >> >> /AS /On >>",
            0x00ff_0000,
        ),
        (
            "<< /Rect [10 10 20 20] /AP << /N << /Off 9 0 R /On 7 0 R >> >> /AS /Off >>",
            0x0000_ff00,
        ),
        (
            "<< /Rect [10 10 20 20] /AP << /N << /Off 9 0 R /On 7 0 R >> >> >>",
            0x00ff_ffff,
        ),
        (
            "<< /Rect [10 10 20 20] /AP << /N << /Off 9 0 R >> >> /AS /Missing >>",
            0x00ff_ffff,
        ),
        ("<< /F 1 /Rect /invalid /AP /invalid >>", 0x00ff_ffff),
        ("<< /F 2 /Rect /invalid /AP /invalid >>", 0x00ff_ffff),
        ("<< /F 32 /Rect /invalid /AP /invalid >>", 0x00ff_ffff),
        ("<< /Rect /invalid /Contents 42 >>", 0x00ff_ffff),
        ("<< /Rect [10 10 20 20] /AP << /N null >> >>", 0x00ff_ffff),
        (
            "<< /Rect [10 10 20 20] /AP << /N << /A#00B 7 0 R >> >> /AS /A#00B >>",
            0x00ff_0000,
        ),
    ];
    for (note, expected) in notes {
        let bmp = render_checked(&build("[6 0 R]", note, "null", "", form, red), 1.0, false);
        assert_near(&bmp, 15, 15, expected, 0);
    }

    // Strict Form validation failures remain page-local.
    for bad_form in [
        "/BBox [0 0 0 10]",
        "/BBox [0 0 10]",
        "/BBox [0 0 10 10] /Matrix [1 0 0 1 0]",
        "/BBox [0 0 10 10] /Resources 42",
        "/BBox [0 0 10 10] /Group << /S /Transparency /I 1 >>",
        "/Subtype /Image /BBox [0 0 10 10]",
        "/BBox [0 0 10 10] /FormType 2",
    ] {
        let data = build("[6 0 R]", first, "null", "", bad_form, red);
        let doc = PdfDocument::open_memory(&data, &PdfOpenOptions::default(), None).unwrap();
        assert_eq!(
            doc.render(0, 1.0, &RenderOptions::default(), None)
                .unwrap_err()
                .status,
            Status::Format
        );
        let p1 = doc.render(1, 1.0, &RenderOptions::default(), None).unwrap();
        assert_near(&p1, 15, 15, 0x0000_00ff, 0);
    }
    assert_reject(
        &build("[6 0 R]", first, "null", "", form, "q BT"),
        Status::Format,
    );

    // Cancel during annotation scan and verify subsequent render recovers cleanly.
    let doc = PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap();
    let stopped = Cell::new(false);
    let cancel = || stopped.get();
    let progress = |stage: Stage, done: u64, total: u64| {
        if stage == Stage::Render && done > 0 && total == 0 {
            stopped.set(true);
        }
    };
    let ctrl = Control {
        cancelled: Some(&cancel),
        progress: Some(&progress),
    };
    assert_eq!(
        doc.render(0, 1.0, &RenderOptions::default(), Some(&ctrl))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    let recovered = doc.render(0, 1.0, &RenderOptions::default(), None).unwrap();
    assert_near(&recovered, 15, 15, 0x0000_00ff, 0);
}

#[test]
fn synthesis_markup_geometry_labels_forms_colors_and_malformed() {
    // 1. Markup with Type3 glyph under Multiply highlight + tilted underline + squiggly.
    let bytes = page_pdf(
        "<< /Subtype /Highlight /Rect [6 70 95 111] /C [1 1 0] /CA .5 /QuadPoints 5 0 R >>\
         << /Subtype /Underline /Rect [8 40 95 62] /C [1 0 0] /QuadPoints [10 60 90 60 90 40 10 40] >>\
         << /Subtype /StrikeOut /Rect [100 40 185 60] /C [0 0 1] /QuadPoints [102 60 182 60 102 40 182 40] >>\
         << /Subtype /Squiggly /Rect [10 10 90 30] /C [1 0 0] /QuadPoints [10 30 90 30 10 10 90 10] >>\
         << /Subtype /Underline /Rect [100 10 185 39] /QuadPoints [102 25 182 37 102 10 182 22] >>",
        "0 g 40 70 10 40 re f BT /F 14 Tf 18 95 Td (H) Tj ET 0 0 1 1 re W n",
        "/Font << /F 6 0 R >>",
        "",
        "",
        &[
            ("[10 110 90 110 10 94 90 94 10 88 90 88 90 72 10 72]", None),
            (
                "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 800 900] /FontMatrix [.001 0 0 .001 0 0] \
                 /FirstChar 72 /LastChar 72 /Widths [800] /Encoding << /Differences [72 /H] >> /CharProcs << /H 7 0 R >> >>",
                None,
            ),
            (
                "",
                Some("800 0 d0 0 0 180 900 re 620 0 180 900 re 0 350 800 180 re f"),
            ),
        ],
    );
    let bmp = render_checked(&bytes, 2.0, true);
    assert_near(&bmp, 37, 200, 0, 0);
    assert_near(&bmp, 47, 203, 0, 0);
    assert_near(&bmp, 47, 210, 0x00ff_ff80, 1);
    assert_near(&bmp, 66, 200, 0x00ff_ff80, 1);
    assert_near(&bmp, 40, 160, 0x00ff_ff80, 1);
    assert_near(&bmp, 40, 182, 0x00ff_ffff, 0);
    assert_near(&bmp, 90, 200, 0, 0);
    assert!(ink_count(&bmp, 20, 80, 180, 88) > 140 && ink_count(&bmp, 20, 90, 180, 118) == 0);
    assert!(ink_count(&bmp, 205, 97, 360, 104) > 140 && ink_count(&bmp, 205, 80, 360, 94) == 0);
    assert!(
        ink_count(&bmp, 210, 20, 220, 30) > 0
            && ink_count(&bmp, 345, 40, 358, 51) > 0
            && ink_count(&bmp, 345, 20, 358, 30) == 0
    );
    let (mut changes, mut min_y, mut max_y, mut prev) = (0u32, 100u32, 0u32, 0u32);
    for x in 24..176 {
        let mut y = 20;
        while y < 34 && rgb_ll(&bmp, x, y) == 0x00ff_ffff {
            y += 1;
        }
        assert!(y < 34);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
        if prev != 0 && prev != y {
            changes += 1;
        }
        prev = y;
    }
    assert!(max_y - min_y >= 2 && changes > 24);

    // 2. Geometry: Square, Circle, Polygon, PolyLine, Ink, Line with arrows.
    let geom = render_checked(
        &page_pdf(
            "<< /Subtype /Square /Rect [50 110 10 70] /BS << /W 4 >> /C [1 0 0] /IC [0 1 0] /AP << >> >>\
             << /Subtype /Circle /Rect [60 70 130 110] /C [0 0 1] /IC [.5] /BS << /W 4 >> >>\
             << /Subtype /Polygon /Vertices [140 72 190 72 165 108] /Rect [135 70 195 110] /IC [1 0 1] /C [0] >>\
             << /Subtype /PolyLine /Rect [10 5 55 55] /Vertices [12 8 30 50 50 8] /C [1 0 0] /BS << /W 4 >> >>\
             << /Subtype /Ink /Rect [60 5 120 55] /InkList [[65 10 80 45 110 45] 5 0 R] /C [0 0 1] /BS << /W 6 >> >>\
             << /Subtype /Line /Rect [125 5 199 55] /L [132 30 192 30] /LE [/OpenArrow /ClosedArrow] /C [1 0 0] /IC [0 1 0] /BS << /W 2 >> >>",
            "",
            "",
            "",
            "",
            &[("[90 10 110 10]", None)],
        ),
        1.0,
        false,
    );
    assert_near(&geom, 11, 90, 0x00ff_0000, 0);
    assert_near(&geom, 30, 90, 0x0000_ff00, 0);
    assert_near(&geom, 95, 108, 0x0000_00ff, 2);
    assert_near(&geom, 95, 90, 0x0080_8080, 1);
    assert_near(&geom, 63, 74, 0x00ff_ffff, 0);
    assert_near(&geom, 165, 85, 0x00ff_00ff, 0);
    assert_near(&geom, 145, 100, 0x00ff_ffff, 0);
    assert_near(&geom, 30, 9, 0x00ff_ffff, 0);
    assert_near(&geom, 21, 30, 0x00ff_0000, 2);
    assert_near(&geom, 95, 45, 0x0000_00ff, 0);
    assert_near(&geom, 88, 10, 0x0000_00ff, 0);
    assert_near(&geom, 103, 25, 0x00ff_ffff, 0);
    assert_near(&geom, 160, 30, 0x00ff_0000, 0);
    assert!(ink_count(&geom, 132, 32, 145, 42) > 3 && ink_count(&geom, 132, 18, 145, 28) > 3);
    assert!(ink_count(&geom, 178, 32, 192, 42) > 3 && ink_count(&geom, 178, 18, 192, 28) > 3);

    // 3. Labels, FreeText, Stamp, Widgets, borderless rule.
    let forms = render_checked(
        &page_pdf(
            "5 0 R 6 0 R 8 0 R 9 0 R 10 0 R 11 0 R 12 0 R 13 0 R 14 0 R",
            "",
            "",
            "",
            "/AcroForm << /NeedAppearances true /DA (/Helv 14 Tf 0 0 1 rg) /Fields [7 0 R 9 0 R 10 0 R 11 0 R 12 0 R 13 0 R 14 0 R] >>",
            &[
                (
                    "<< /Subtype /FreeText /Rect [5 65 97 115] /Contents (Free text\\n2nd line) /DA (/Helvetica 14 Tf 1 0 0 rg) /C [0] /IC [1 1 0] /BS << /W 2 >> >>",
                    None,
                ),
                (
                    "<< /Subtype /Stamp /Rect [105 65 195 115] /Name /Approved /C [0 .5 0] >>",
                    None,
                ),
                (
                    "<< /FT /Tx /V <FEFF00480065006C006C006F> /Kids [8 0 R] /Q 1 >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /Rect [5 35 97 60] /Parent 7 0 R /MK << /BC [1 0 0] /BG [1 1 1] >> >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /Rect [105 35 195 60] /FT /Ch /Opt [[(a) (Selected)]] /V (a) /AP << /N null >> >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /Rect [5 5 25 25] /FT /Btn /V /Yes >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /Rect [35 5 55 25] /FT /Btn /V /Off >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /Rect [65 5 85 25] /FT /Btn /Ff 32768 /AS /On >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /Rect [95 5 115 25] /FT /Btn /Ff 32768 /AS /Off /V /Other >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /Rect [125 5 195 25] /FT /Tx /V () >>",
                    None,
                ),
            ],
        ),
        1.0,
        false,
    );
    assert_near(&forms, 5, 90, 0, 0);
    assert_near(&forms, 90, 86, 0x00ff_ff00, 0);
    let (mut red_top, mut red_bot, mut blue) = (0u32, 0u32, 0u32);
    for y in 68..112 {
        for x in 8..94 {
            if (rgb_ll(&forms, x, y) & 0x00ff_ff00) == 0x00ff_0000 {
                if y > 94 {
                    red_top += 1;
                } else {
                    red_bot += 1;
                }
            }
        }
    }
    assert!(red_top > 8 && red_bot > 8);
    assert!(ink_count(&forms, 115, 74, 185, 106) > 55 && ink_count(&forms, 105, 75, 110, 105) > 5);
    assert!(ink_count(&forms, 109, 74, 112, 106) == 0 && ink_count(&forms, 188, 74, 191, 106) == 0);
    assert_near(&forms, 5, 48, 0x00ff_0000, 0);
    for y in 38..57 {
        for x in 30..72 {
            let rgb = rgb_ll(&forms, x, y);
            if (rgb & 0xff) > 200 && (rgb >> 16) < 150 {
                blue += 1;
            }
        }
    }
    assert!(blue > 18 && ink_count(&forms, 10, 39, 25, 56) == 0);
    assert!(ink_count(&forms, 130, 38, 175, 57) > 32);
    assert!(ink_count(&forms, 9, 9, 21, 21) > 10 && ink_count(&forms, 39, 9, 51, 21) == 0);
    assert!(ink_count(&forms, 35, 5, 55, 25) > 30 && ink_count(&forms, 125, 5, 195, 25) > 60);
    assert_near(&forms, 75, 15, 0, 0);
    assert_near(&forms, 105, 15, 0x00ff_ffff, 0);
    assert_near(&forms, 65, 5, 0x00ff_ffff, 0);
    assert!(ink_count(&forms, 95, 5, 115, 25) > 25);

    // Borderless widget over preprinted rule.
    let borderless = render_checked(
        &page_pdf(
            "<< /Subtype /Widget /FT /Tx /F 4 /MK << >> /Rect [5 5 95 25] >>\
             << /Subtype /Widget /FT /Tx /F 4 /MK << >> /Rect [105 5 195 25] /V (entry) >>",
            "0 g 5 5 190 1 re f",
            "",
            "",
            "",
            &[],
        ),
        1.0,
        false,
    );
    assert_eq!(ink_count(&borderless, 5, 5, 95, 25), 90);
    assert_eq!(ink_count(&borderless, 105, 24, 195, 25), 0);
    assert!(ink_count(&borderless, 106, 7, 193, 23) > 40);

    // 4. Styles, flags, rotation, NoRotate, NoZoom.
    let flags = render_checked(
        &page_pdf(
            "<< /Subtype /Square /Rect [5 5 95 35] /BS << /W 2 /S /D /D [6 4] >> /C [0 0 1] >>\
             << /Subtype /Square /Rect [105 5 195 35] /BS << /W 0 >> /C [1 0 0] /IC [0] /CA .25 >>\
             << /Subtype /Ink /F 2 /Rect /bad /InkList /bad >>\
             << /Subtype /Highlight /F 32 /Rect [5 45 95 100] /C [1 0 0] >>\
             << /Subtype /PrivateNote /F 1 /Rect [5 45 95 100] /AP << /N 5 0 R >> >>\
             << /Subtype /Square /F 1 /Rect [100 45 195 100] /IC [0] >>\
             << /Subtype /Link /F 1 /Rect [120 105 130 115] /AP << /N 5 0 R >> >>\
             << /Subtype /Square /F 4 /Rect [100 105 110 115] /IC [1 1 0] /AP << /N 5 0 R >> >>",
            "",
            "",
            "",
            "",
            &[("/BBox [0 0 10 10]", Some("0 1 0 rg 0 0 10 10 re f"))],
        ),
        1.0,
        false,
    );
    let dash_ink = ink_count(&flags, 10, 5, 90, 7);
    assert!(dash_ink > 55 && dash_ink < 130);
    assert_near(&flags, 105, 20, 0x00bf_bfbf, 1);
    assert_eq!(ink_count(&flags, 0, 40, 100, 102), 0);
    assert_near(&flags, 135, 65, 0, 0);
    assert_near(&flags, 125, 110, 0x0000_ff00, 0);
    assert_near(&flags, 105, 110, 0x0000_ff00, 0);

    let rot = render_checked(
        &page_pdf(
            "<< /Subtype /Square /Rect [10 20 50 40] /IC [1 0 0] /F 16 >>\
             << /Subtype /Square /Rect [60 20 100 40] /IC [0 1 0] /F 8 >>\
             << /Subtype /Square /Rect [110 20 150 40] /IC [0 0 1] /F 24 >>",
            "",
            "",
            "/Rotate 90",
            "",
            &[],
        ),
        2.0,
        true,
    );
    assert_near(&rot, 151, 355, 0x00ff_0000, 0);
    assert_near(&rot, 58, 354, 0x00ff_ffff, 0);
    assert_near(&rot, 65, 256, 0x0000_ff00, 0);
    assert_near(&rot, 65, 225, 0x00ff_ffff, 0);
    assert_near(&rot, 115, 165, 0x0000_00ff, 0);
    assert_near(&rot, 135, 165, 0x00ff_ffff, 0);

    // 5. Field groups: Radio /Opt, /Kids index, Choice /I, Bevel/Inset, stale /AS, comb + Unicode.
    let fg = render_checked(
        &page_pdf(
            "6 0 R 7 0 R 9 0 R 10 0 R 11 0 R 12 0 R 13 0 R",
            "",
            "",
            "",
            "/AcroForm << /NeedAppearances true /Fields [5 0 R 8 0 R 11 0 R 12 0 R 13 0 R] >>",
            &[
                (
                    "<< /FT /Btn /Ff 32768 /Kids [6 0 R 7 0 R] /Opt [(Left) (Right)] /V /Right >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /Parent 5 0 R /Rect [10 80 30 100] >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /Parent 5 0 R /Rect [40 80 60 100] /C [0 0 1] >>",
                    None,
                ),
                ("<< /FT /Btn /Ff 32768 /Kids [9 0 R 10 0 R] /V /0 >>", None),
                (
                    "<< /Subtype /Widget /Parent 8 0 R /Rect [70 80 90 100] /AP << /N << >> >> >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /Parent 8 0 R /Rect [100 80 120 100] >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /FT /Ch /Rect [125 80 195 100] /Opt [(A) (Longer)] /I [1] >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /FT /Tx /Rect [10 10 70 55] /BS << /S /B /W 3 >> /IC [.75] >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /FT /Tx /Rect [90 10 150 55] /BS << /S /I /W 3 >> /IC [.75] >>",
                    None,
                ),
            ],
        ),
        1.0,
        false,
    );
    assert_near(&fg, 20, 90, 0x00ff_ffff, 0);
    assert_near(&fg, 50, 90, 0x0000_00ff, 0);
    assert_near(&fg, 80, 90, 0, 0);
    assert_near(&fg, 110, 90, 0x00ff_ffff, 0);
    assert!(ink_count(&fg, 145, 83, 181, 97) > 20);
    assert_near(&fg, 14, 30, 0x00ff_ffff, 0);
    assert_near(&fg, 65, 30, 0x0080_8080, 0);
    assert_near(&fg, 94, 30, 0x0080_8080, 0);
    assert_near(&fg, 145, 30, 0x00ff_ffff, 0);
    assert_near(&fg, 117, 30, 0x00bf_bfbf, 1);

    let stale = render_checked(
        &page_pdf(
            "5 0 R 6 0 R 8 0 R << /Subtype /Square /Rect [120 10 160 50] /C [] /IC [0 1 0] >>",
            "",
            "",
            "",
            "/AcroForm << /NeedAppearances true /Fields [5 0 R 6 0 R 7 0 R] >>",
            &[
                (
                    "<< /Subtype /Widget /Rect [10 10 30 30] /FT /Btn /AS /Off /V /Yes >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /Rect [40 10 60 30] /FT /Btn /AS /Yes /V /Off >>",
                    None,
                ),
                ("<< /FT /Btn /V /Active /Kids [8 0 R] >>", None),
                (
                    "<< /Subtype /Widget /Rect [70 10 90 30] /Parent 7 0 R /AP << /N << /Active 9 0 R >> >> >>",
                    None,
                ),
                ("/BBox [0 0 1 1]", Some("1 0 1 rg 0 0 1 1 re f")),
            ],
        ),
        1.0,
        false,
    );
    assert!(ink_count(&stale, 14, 14, 26, 26) > 10 && ink_count(&stale, 44, 14, 56, 26) == 0);
    assert_near(&stale, 80, 20, 0x00ff_00ff, 0);
    assert_near(&stale, 120, 25, 0x0000_ff00, 0);

    let comb = render_checked(
        &page_pdf(
            "6 0 R 7 0 R",
            "",
            "",
            "",
            "/AcroForm << /NeedAppearances true /DA (/F 12 Tf 0 g) /Fields [5 0 R 7 0 R] >>",
            &[
                (
                    "<< /FT /Tx /Ff 25165824 /MaxLen 4 /V (fifi) /Kids [6 0 R] >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /Parent 5 0 R /Rect [10 65 130 85] /MK << >> >>",
                    None,
                ),
                (
                    "<< /Subtype /Widget /FT /Tx /Ff 16777216 /MaxLen 4 /Q 2 /V <FEFF03A90041> /Rect [10 25 130 45] /MK << >> >>",
                    None,
                ),
            ],
        ),
        1.0,
        false,
    );
    for i in 0..4u32 {
        let x = 10 + i * 30;
        assert!(ink_count(&comb, x + 9, 65, x + 21, 85) > 8);
        assert_eq!(ink_count(&comb, x, 65, x + 8, 85), 0);
        assert_eq!(ink_count(&comb, x + 22, 65, x + 30, 85), 0);
        assert_eq!(ink_count(&comb, x + 8, 25, x + 22, 45) > 8, i >= 2);
    }

    // 6. Colors, Ink taps, overlapping highlights, password masking.
    let cols = render_checked(
        &page_pdf(
            "<< /Subtype /Square /Rect [25 80 45 100] /C [] /IC [0 .6 .8 .1] >>\
             << /Subtype /Circle /Rect [75 80 95 100] /C [] /IC [.3] >>\
             << /Subtype /Square /Rect [75 105 95 115] /C [] /IC [.3 .7 .5] >>\
             << /Subtype /Ink /Rect [0 40 80 70] /InkList [[15 55] [35 55 35 55] [55 55 75 55]] /BS << /W 6 >> /C [1 0 0] >>\
             << /Subtype /Highlight /Rect [0 10 190 35] /C [0 1 1] /CA .5 /QuadPoints [5 35 100 35 5 10 100 10 80 35 180 35 80 10 180 10] >>\
             << /Subtype /Widget /FT /Tx /Ff 8192 /V (ABCD) /Rect [110 80 195 100] /DA (/Helv 12 Tf 0 g) >>\
             << /Subtype /Widget /FT /Tx /V (****) /Rect [110 50 195 70] /DA (/Helv 12 Tf 0 g) >>",
            "0 .6 .8 .1 k 0 80 20 20 re f .3 g 50 80 20 20 re f .3 .7 .5 rg 50 105 20 10 re f",
            "",
            "",
            "",
            &[],
        ),
        1.0,
        false,
    );
    assert_near(&cols, 35, 90, rgb_ll(&cols, 10, 90), 0);
    assert_near(&cols, 85, 90, rgb_ll(&cols, 60, 90), 0);
    assert_near(&cols, 85, 110, rgb_ll(&cols, 60, 110), 0);
    assert_near(&cols, 15, 55, 0x00ff_0000, 0);
    assert_near(&cols, 35, 55, 0x00ff_0000, 0);
    assert_near(&cols, 65, 55, 0x00ff_0000, 0);
    assert_near(&cols, 90, 25, rgb_ll(&cols, 20, 25), 0);
    assert_near(&cols, 90, 25, 0x0080_ffff, 1);
    assert!(ink_count(&cols, 113, 83, 165, 97) > 10);
    for row in 0..20usize {
        let a = (20 + row) * cols.stride as usize + 4 * 110;
        let b = (50 + row) * cols.stride as usize + 4 * 110;
        assert_eq!(&cols.pixels[a..a + 4 * 85], &cols.pixels[b..b + 4 * 85]);
    }

    // 7. Malformed & limits.
    for bad in [
        "/Subtype /Ink /InkList [[1 2 3]]",
        "/Subtype /Line /L [1 2 3]",
        "/Subtype /Square /C [1 0]",
        "/Subtype /Circle /BS << /S /D /D [0 0] >>",
        "/Subtype /Highlight /QuadPoints [1 2 3]",
        "/Subtype /Polygon /Vertices [10 10 30 30]",
        "/Subtype /PolyLine /Vertices [10 10 (x) 30]",
    ] {
        assert_reject(
            &page_pdf(
                "5 0 R",
                "",
                "",
                "",
                "",
                &[(&format!("<< /Rect [1 2 100 110] {bad} >>"), None)],
            ),
            Status::Format,
        );
    }
    assert_reject(
        &page_pdf(
            "5 0 R",
            "",
            "",
            "",
            "",
            &[(
                "<< /Subtype /Widget /Rect [0 0 10 10] /Parent 5 0 R >>",
                None,
            )],
        ),
        Status::Format,
    );
    assert_reject(
        &page_pdf(
            "<< /Subtype /Line /Rect [0 0 100 100] /L [0 0 10000001 2] >>",
            "",
            "",
            "",
            "",
            &[],
        ),
        Status::Limit,
    );
    assert_reject(
        &page_pdf(
            "<< /Subtype /Squiggly /Rect [0 0 100 100] /QuadPoints [0 2 90000 2 0 1 90000 1] >>",
            "",
            "",
            "",
            "",
            &[],
        ),
        Status::Limit,
    );
    let long_val = format!(
        "<< /Subtype /Widget /FT /Tx /Ff 16777216 /Rect [0 0 100 20] /MaxLen 20000 /V ({}) >>",
        "X".repeat(16_385)
    );
    assert_reject(
        &page_pdf("5 0 R", "", "", "", "", &[(&long_val, None)]),
        Status::Limit,
    );
    let many_ink = format!("[{}]", "1 1 ".repeat(70_000));
    assert_reject(
        &page_pdf(
            "<< /Subtype /Ink /Rect [0 0 100 100] /InkList [5 0 R] >>",
            "",
            "",
            "",
            "",
            &[(&many_ink, None)],
        ),
        Status::Limit,
    );

    // 8. Inherited /AcroForm /DR /Font Type3 custom glyph used by FreeText /DA, plus host fallback font.
    let dr_bytes = page_pdf(
        "<< /Subtype /FreeText /Rect [10 10 90 60] /Contents (A) /DA (/Custom 20 Tf 0 0 1 rg) >>",
        "",
        "",
        "",
        "/AcroForm << /DR << /Font << /Custom 5 0 R >> >> >>",
        &[
            (
                "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [.001 0 0 .001 0 0] \
                 /FirstChar 65 /LastChar 65 /Widths [1000] /Encoding << /Differences [65 /A] >> \
                 /CharProcs << /A 6 0 R >> >>",
                None,
            ),
            ("", Some("1000 0 d0 0 0 900 900 re f")),
        ],
    );
    let dr_bmp = render_checked(&dr_bytes, 1.0, false);
    assert!(ink_count(&dr_bmp, 10, 10, 90, 60) > 100);

    // Host fallback font path (mirrors WASM checkFallback with fallback.ttf).
    let ft_bytes = page_pdf(
        "<< /Type /Annot /Subtype /FreeText /Rect [8 8 152 72] /Border [0 0 2] /C [1 0 0] /DA (/Helv 18 Tf 0 g) /Contents (AVA) >>",
        "",
        "",
        "",
        "",
        &[],
    );
    let font_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/fonts/fallback.ttf");
    let host_font = PdfFallbackFont::open(font_path).unwrap();
    let opts = PdfOpenOptions::default()
        .with_fallback_fonts(&[host_font])
        .unwrap();
    let doc = PdfDocument::open_memory(&ft_bytes, &opts, None).unwrap();
    let bmp = doc.render(0, 1.0, &RenderOptions::default(), None).unwrap();
    let mut border_px = 0u32;
    let mut black_px = 0u32;
    for px in bmp.pixels.as_chunks::<4>().0 {
        if px[0] > 200 && px[1] < 50 && px[2] < 50 {
            border_px += 1;
        }
        if px[0] < 50 && px[1] < 50 && px[2] < 50 {
            black_px += 1;
        }
    }
    assert!(border_px > 100 && black_px > 20);
}

#[test]
fn ocg_visibility_expressions_validation_and_cache_invalidation() {
    let make_ve = |expr: &str, indirect: bool| -> Vec<u8> {
        let mut b = Builder::new();
        let on = "5 0 R";
        let off = "6 0 R";
        let root = b.obj(&format!(
            "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [{on} {off}] /D << /OFF [{off}] >> >> >>"
        ));
        b.obj("<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
        b.obj(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 8 8] /Contents 4 0 R \
             /Resources << /Properties << /Test 7 0 R >> >> >>",
        );
        b.stream(
            "",
            "1 0 0 rg 0 0 8 8 re f /OC /Test BDC 0 1 0 rg 0 0 8 8 re f EMC",
        );
        b.obj("<< /Type /OCG /Name (Enabled) >>");
        b.obj("<< /Type /OCG /Name (Disabled) >>");
        let expanded = expr.replace("$on", on).replace("$off", off);
        if indirect {
            b.obj("<< /Type /OCMD /P /AllOff /OCGs [5 0 R] /VE 8 0 R >>");
            b.obj(&expanded);
        } else {
            b.obj(&format!(
                "<< /Type /OCMD /P /AllOff /OCGs [5 0 R] /VE {expanded} >>"
            ));
        }
        b.finish(root)
    };

    for (expr, active) in [
        ("[/Or $on]", true),
        ("[/And $off]", false),
        ("[/Not $off]", true),
        ("[/And $on [/Not $off] [/Or $on $off]]", true),
        ("[/Or $off [/And $on [/Not $on]]]", false),
        ("null", false),
    ] {
        for indirect in [false, true] {
            let bytes = make_ve(expr, indirect);
            let bmp = render_checked(&bytes, 1.0, false);
            assert_near(
                &bmp,
                4,
                4,
                if active { 0x0000_ff00 } else { 0x00ff_0000 },
                0,
            );
        }
    }

    for bad in [
        "[]",
        "[/Or]",
        "[/Not $on $off]",
        "[/And $off 1]",
        "[/Xor $on $off]",
        "[/Or $on << >>]",
        "[/And [/Not null]]",
        "/Not",
    ] {
        assert_reject(&make_ve(bad, false), Status::Format);
    }

    // Cyclic VE -> Format.
    let mut cyc = Builder::new();
    let root = cyc.obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] >> >>");
    cyc.obj("<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
    cyc.obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 8 8] /Contents 4 0 R /Resources << /Properties << /Test 6 0 R >> >> >>");
    cyc.stream("", "/OC /Test BDC 0 0 8 8 re f EMC");
    cyc.obj("<< /Type /OCG /Name (On) >>");
    cyc.obj("<< /Type /OCMD /VE 7 0 R >>");
    cyc.obj("[/Not 7 0 R]");
    assert_reject(&cyc.finish(root), Status::Format);

    // Deep VE (66 levels) and oversized VE (4097 operands) -> Limit.
    let mut deep = Builder::new();
    let root = deep.obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] >> >>");
    deep.obj("<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
    deep.obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 8 8] /Contents 4 0 R /Resources << /Properties << /Test 6 0 R >> >> >>");
    deep.stream("", "/OC /Test BDC 0 0 8 8 re f EMC");
    deep.obj("<< /Type /OCG /Name (On) >>");
    deep.obj("<< /Type /OCMD /VE 72 0 R >>");
    let mut prev = 5u32;
    for _ in 0..66 {
        prev = deep.obj(&format!("[/Not {prev} 0 R]"));
    }
    assert_eq!(prev, 72);
    assert_reject(&deep.finish(root), Status::Limit);

    let wide = format!("[/Or {}]", "$on ".repeat(4097));
    assert_reject(&make_ve(&wide, false), Status::Limit);

    // Radio group + VE + sparse source + stale cache invalidation.
    let mut rb = Builder::new();
    let root = rb.obj(
        "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R 7 0 R 8 0 R] \
         /D << /BaseState /OFF /ON [5 0 R 8 0 R] /Locked [8 0 R] \
         /RBGroups [[5 0 R 6 0 R 7 0 R] [7 0 R 8 0 R]] >> >> >>",
    );
    rb.obj("<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
    rb.obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 32 16] /Annots [9 0 R] >>");
    rb.obj("<< /Type /OCMD /VE [/And [/Not 5 0 R] 6 0 R] /P /AllOn /OCGs 5 0 R >>");
    for name in ["First", "Second", "Blocked", "Locked"] {
        rb.obj(&format!("<< /Type /OCG /Name ({name}) >>"));
    }
    rb.obj("<< /Subtype /Square /Rect [0 0 32 16] /OC 4 0 R /AP << /N 10 0 R >> >>");
    rb.stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 32 16] /Resources << >>",
        "0 1 0 rg 0 0 32 16 re f",
    );
    let rb_bytes = rb.finish(root);

    let source = MemorySource::copy_from_slice(&rb_bytes);
    let sparse = PdfSourceDocument::borrowed(
        &source,
        "",
        &PdfOpenOptions::default(),
        PdfSourceOptions {
            chunk_size: 137,
            cache_budget: 1024,
        },
        None,
    )
    .unwrap();
    let opts = RenderOptions::default();
    assert_near(
        &sparse.render(0, 1.0, &opts, None).unwrap(),
        4,
        4,
        0x00ff_ffff,
        0,
    );
    sparse.set_layer_visibility(6, 1, None).unwrap();
    assert_eq!(
        sparse.set_layer_visibility(7, 1, None).unwrap_err().status,
        Status::Argument
    );
    assert_near(
        &sparse.render(0, 1.0, &opts, None).unwrap(),
        4,
        4,
        0x0000_ff00,
        0,
    );
    sparse.set_layer_visibility(5, -1, None).unwrap();
    assert_near(
        &sparse.render(0, 1.0, &opts, None).unwrap(),
        4,
        4,
        0x00ff_ffff,
        0,
    );
}

#[test]
fn markup_edit_duplicate_winding_equivalence_and_removal() {
    let base = page_pdf("", "", "", "", "", &[]);
    let z = [8.0, 32.0, 56.0, 32.0, 8.0, 8.0, 56.0, 8.0];
    let rev = [56.0, 32.0, 8.0, 32.0, 56.0, 8.0, 8.0, 8.0];
    let opts = PdfAnnotationWriteOptions {
        color: 0x00ff_0000,
        opacity: 0.5,
    };
    for kind in ["Underline", "StrikeOut", "Squiggly"] {
        let single = PageAnnotation {
            id: "m1".to_owned(),
            kind: kind.to_owned(),
            bounds: [8.0, 8.0, 56.0, 32.0],
            quads: vec![z],
            properties: Vec::new(),
        };
        let dup = PageAnnotation {
            quads: vec![z, rev],
            ..single.clone()
        };
        let b1 = annotation_write(&base, 0, &single, Some(&opts), None).unwrap();
        let b2 = annotation_write(&base, 0, &dup, Some(&opts), None).unwrap();
        let img1 = render_checked(&b1, 2.0, false);
        let img2 = render_checked(&b2, 2.0, false);
        assert_eq!(
            img1.pixels, img2.pixels,
            "duplicate winding mismatch for {kind}"
        );
        let removed = annotation_remove(&b1, 0, "m1", None).unwrap();
        let img3 = render_checked(&removed, 2.0, false);
        assert_eq!(ink_count(&img3, 0, 0, img3.width, img3.height), 0);
    }
}
