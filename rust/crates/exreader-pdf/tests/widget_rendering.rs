// SPDX-License-Identifier: MIT

//! Regression tests for synthesized PDF widget and annotation appearances:
//! alignment, insets, font sizing, OpenType shaping (kerning, ligatures,
//! combining marks), multiline wrapping/mid-word breaking, comb flag
//! precedence, `/AcroForm /DR` fallback, FreeText/Stamp defaults, host font
//! fallback, and `/DA` validation limits.

use std::fmt::Write as _;
use std::path::Path;

use exreader_core::bitmap::Bitmap;
use exreader_core::error::Status;
use exreader_core::fixed::{FixedDocument, RenderOptions, TileRect};
use exreader_pdf::{PdfDocument, PdfFallbackFont, PdfOpenOptions};

fn build_pdf(annots: &str, catalog_extra: &str, extra_objs: &[&str]) -> Vec<u8> {
    let mut objs = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog_extra} >>"),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Annots [{annots}] \
             /Resources << >> >>"
        ),
    ];
    for &extra in extra_objs {
        objs.push(extra.to_owned());
    }
    let mut out = String::from("%PDF-1.7\n");
    let mut offsets = Vec::with_capacity(objs.len());
    for (i, body) in objs.iter().enumerate() {
        offsets.push(out.len());
        let _ = write!(out, "{} 0 obj\n{body}\nendobj\n", i + 1);
    }
    let xref = out.len();
    let _ = writeln!(out, "xref\n0 {}\n0000000000 65535 f ", objs.len() + 1);
    for off in offsets {
        let _ = writeln!(out, "{off:010} 00000 n ");
    }
    let _ = write!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF",
        objs.len() + 1
    );
    out.into_bytes()
}

fn tx_widget(rect: &str, extra: &str) -> String {
    format!("<< /Subtype /Widget /FT /Tx /Rect [{rect}] {extra} >>")
}

fn render_host_only(bytes: &[u8]) -> Bitmap {
    let opts = PdfOpenOptions::default().host_fonts_only();
    let doc = PdfDocument::open_memory(bytes, &opts, None).unwrap();
    doc.render(0, 1.0, &RenderOptions::default(), None).unwrap()
}

/// Ink bounding box `(min_x, min_y, max_x, max_y, count)` in top-down bitmap
/// coordinates within `[x0..x1, y0..y1]` where any RGB channel is `< 200`.
fn ink_box(bmp: &Bitmap, x0: u32, y0: u32, x1: u32, y1: u32) -> Option<(u32, u32, u32, u32, u32)> {
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut count = 0u32;
    for y in y0..y1 {
        for x in x0..x1 {
            let px = bmp.pixel_rgba(x, y).expect("pixel in bounds");
            if px[0].min(px[1]).min(px[2]) < 200 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
                count += 1;
            }
        }
    }
    (count > 0).then_some((min_x, min_y, max_x, max_y, count))
}

#[test]
fn alignment_insets_bevel_and_overflow() {
    let da = "/DA (/Helv 12 Tf 0 g)";
    let left = render_host_only(&build_pdf(
        &tx_widget("10 40 190 80", &format!("/V (Sample label) {da}")),
        "",
        &[],
    ));
    let centre = render_host_only(&build_pdf(
        &tx_widget("10 40 190 80", &format!("/V (Sample label) /Q 1 {da}")),
        "",
        &[],
    ));
    let right = render_host_only(&build_pdf(
        &tx_widget("10 40 190 80", &format!("/V (Sample label) /Q 2 {da}")),
        "",
        &[],
    ));

    // Interior of Rect [10 40 190 80] in top-down coords is x in 12..188, y in 42..78.
    let (lx0, ly0, lx1, ly1, lcount) = ink_box(&left, 12, 42, 188, 78).expect("left ink");
    let (cx0, cy0, cx1, cy1, _) = ink_box(&centre, 12, 42, 188, 78).expect("centre ink");
    let (rx0, ry0, rx1, ry1, _) = ink_box(&right, 12, 42, 188, 78).expect("right ink");

    // Left text begins at x0 + max(2, 1+1) = 12 (first ink at x=12..13).
    assert!((12..=13).contains(&lx0), "unexpected left x0={lx0}");
    assert!(cx0 > lx0 + 40 && rx0 > cx0 + 40);
    // Right text ends near x1 - 2 = 188.
    assert!((185..=188).contains(&rx1), "unexpected right x1={rx1}");
    assert!((lx1 - lx0).abs_diff(cx1 - cx0) <= 1);
    assert!((lx1 - lx0).abs_diff(rx1 - rx0) <= 1);
    // All three share the exact same vertical baseline (mid_y = 60, baseline ~64).
    assert_eq!((ly0, ly1), (cy0, cy1));
    assert_eq!((ly0, ly1), (ry0, ry1));
    assert!(lcount > 100);

    // Wide border (/W 4 -> inset = 5) and bevel (/W 3 /S /B -> inset = 7) push text right.
    let wide = render_host_only(&build_pdf(
        &tx_widget("10 40 190 80", &format!("/V (Border) /BS << /W 4 >> {da}")),
        "",
        &[],
    ));
    let bevel = render_host_only(&build_pdf(
        &tx_widget(
            "10 40 190 80",
            &format!("/V (Border) /BS << /W 3 /S /B >> {da}"),
        ),
        "",
        &[],
    ));
    let (wx0, _, _, _, _) = ink_box(&wide, 14, 46, 185, 74).expect("wide border ink");
    let (bx0, _, _, _, _) = ink_box(&bevel, 16, 48, 183, 72).expect("bevel ink");
    assert!(
        (15..=17).contains(&wx0),
        "wide border text should start at inset 5, got x0={wx0}"
    );
    assert!(
        (17..=19).contains(&bx0),
        "bevel text should start at inset 7, got x0={bx0}"
    );
    assert!(bx0 > wx0);

    // Overflow with /Q 2 clamps to the left inset rather than shifting off the left edge.
    let overflow_r = render_host_only(&build_pdf(
        &tx_widget("10 40 60 60", &format!("/V (Wider than its box) /Q 2 {da}")),
        "",
        &[],
    ));
    let overflow_l = render_host_only(&build_pdf(
        &tx_widget("10 40 60 60", &format!("/V (Wider than its box) /Q 0 {da}")),
        "",
        &[],
    ));
    assert_eq!(overflow_r.pixels, overflow_l.pixels);

    // /MK << >> with /BS << /W 2 >> retains black border per ISO 32000 default.
    let mk_bs = render_host_only(&build_pdf(
        &tx_widget(
            "10 40 190 80",
            &format!("/V (Edge) /MK << >> /BS << /W 2 >> {da}"),
        ),
        "",
        &[],
    ));
    assert!(
        ink_box(&mk_bs, 10, 40, 12, 80).is_some(),
        "explicit /BS with empty /MK must draw border"
    );
}

#[test]
fn font_sizing_auto_tall_and_thin() {
    let auto_da = "/DA (/Helv 0 Tf 0 g)";
    let auto = render_host_only(&build_pdf(
        &tx_widget("10 40 190 80", &format!("/V (Automatic) {auto_da}")),
        "",
        &[],
    ));
    let explicit_14 = render_host_only(&build_pdf(
        &tx_widget("10 40 190 80", "/V (Automatic) /DA (/Helv 14 Tf 0 g)"),
        "",
        &[],
    ));
    // Box height 40, inset 2 -> h=36, min(14, 36*0.8) = 14pt exact match.
    assert_eq!(auto.pixels, explicit_14.pixels);

    // Omitted /DA uses auto sizing too.
    let no_da = render_host_only(&build_pdf(
        &tx_widget("10 40 190 80", "/V (Automatic)"),
        "",
        &[],
    ));
    assert_eq!(no_da.pixels, explicit_14.pixels);

    // Auto-narrow shrinks to fit width.
    let narrow = render_host_only(&build_pdf(
        &tx_widget(
            "10 40 60 80",
            &format!("/V (Automatic size to fit) {auto_da}"),
        ),
        "",
        &[],
    ));
    let (_, ny0, nx1, ny1, _) = ink_box(&narrow, 12, 42, 58, 78).expect("narrow ink");
    assert!(ny1 - ny0 < 8, "auto-narrow text should shrink vertically");
    assert!(nx1 <= 58, "auto-narrow text must stay within box width");

    // Explicit tall font (30pt in 20pt box) is NOT clamped to box height.
    let tall = render_host_only(&build_pdf(
        &tx_widget("10 40 190 60", "/V (Tall) /DA (/Helv 30 Tf 0 g)"),
        "",
        &[],
    ));
    let (_, ty0, _, ty1, tcount) = ink_box(&tall, 12, 61, 188, 79).expect("tall ink");
    assert!(
        ty1 - ty0 >= 16 && tcount > 200,
        "30pt text in 20pt box should fill the clipped height, got span={} count={tcount}",
        ty1 - ty0
    );

    // Thin box (height 4, border 1 -> inset 2 -> h = 0) draws border only, no text.
    let thin_text = render_host_only(&build_pdf(
        &tx_widget("10 40 190 44", "/V (Thin) /DA (/Helv 12 Tf 0 g)"),
        "",
        &[],
    ));
    let thin_empty = render_host_only(&build_pdf(
        &tx_widget("10 40 190 44", "/V () /DA (/Helv 12 Tf 0 g)"),
        "",
        &[],
    ));
    assert_eq!(thin_text.pixels, thin_empty.pixels);
}

#[test]
fn opentype_kerning_ligatures_combining_and_unicode() {
    let da = "/DA (/Helv 12 Tf 0 g)";
    // Kerning: "AVATAR" must be visibly tighter than spaced or unkerned sum of individual letters.
    let kerned = render_host_only(&build_pdf(
        &tx_widget("10 40 190 80", &format!("/V (AVATAR) {da}")),
        "",
        &[],
    ));
    let unkerned_ref = render_host_only(&build_pdf(
        &tx_widget(
            "10 40 190 80",
            &format!("/V (A\u{200C}V\u{200C}A\u{200C}T\u{200C}A\u{200C}R) {da}"),
        ),
        "",
        &[],
    ));
    let (kx0, _, kx1, _, _) = ink_box(&kerned, 12, 42, 188, 78).expect("kerned ink");
    assert!(kx1 > kx0 + 25);
    assert_ne!(kerned.pixels, unkerned_ref.pixels);

    // Ligatures: "office fifi flow" renders cleanly with GSUB ligatures.
    let lig = render_host_only(&build_pdf(
        &tx_widget("10 40 190 80", &format!("/V (office fifi flow) {da}")),
        "",
        &[],
    ));
    let (_, _, _, _, lig_count) = ink_box(&lig, 12, 42, 188, 78).expect("ligature ink");
    assert!(lig_count > 150);

    // Combining acute accent attaches cleanly above 'e' (higher than plain 'e', same width).
    let plain_e = render_host_only(&build_pdf(
        &tx_widget("10 40 190 80", &format!("/V <FEFF0065> {da}")),
        "",
        &[],
    ));
    let accented_e = render_host_only(&build_pdf(
        &tx_widget("10 40 190 80", &format!("/V <FEFF00650301> {da}")),
        "",
        &[],
    ));
    let (_, py0, px1, _, _) = ink_box(&plain_e, 12, 42, 188, 78).expect("plain e");
    let (_, ay0, ax1, _, _) = ink_box(&accented_e, 12, 42, 188, 78).expect("accented e");
    assert!(ay0 < py0, "combining mark must extend above base 'e'");
    assert!(
        ax1 <= px1 + 1,
        "combining mark must not advance horizontally"
    );

    // Multi-script Unicode (Greek + Cyrillic + Latin).
    let uni = render_host_only(&build_pdf(
        &tx_widget("10 40 190 80", &format!("/V <FEFF03A903B10416005A> {da}")),
        "",
        &[],
    ));
    let (ux0, _, ux1, _, ucount) = ink_box(&uni, 12, 42, 188, 78).expect("unicode ink");
    assert!(ux1 - ux0 >= 28 && ucount > 90);
}

#[test]
fn multiline_wrapping_mid_word_break_and_blank_lines() {
    let long = "Several words which need more than one line, with aLongWordWithoutAnySpaceInsideItThatMustBreak at the end";
    let ml = render_host_only(&build_pdf(
        &tx_widget(
            "10 10 120 110",
            &format!("/Ff 4096 /V ({long}) /DA (/Helv 12 Tf 0 g)"),
        ),
        "",
        &[],
    ));
    // Mid-word breaking produces ink in both the upper and lower halves of the 100pt box.
    let upper = ink_box(&ml, 12, 12, 118, 60).expect("upper multiline ink");
    let lower = ink_box(&ml, 12, 60, 118, 108).expect("lower multiline ink");
    assert!(upper.4 > 300 && lower.4 > 300);

    // Blank line (\n\n) leaves an empty band between line 1 ("one") and line 3 ("three").
    let ml_centre = render_host_only(&build_pdf(
        &tx_widget(
            "10 10 90 110",
            "/Ff 4096 /Q 1 /V (one\\n\\nthree\\rfour words go here) /DA (/Helv 12 Tf 0 g)",
        ),
        "",
        &[],
    ));
    assert!(
        ink_box(&ml_centre, 12, 12, 88, 28).is_some(),
        "line 1 missing"
    );
    assert!(
        ink_box(&ml_centre, 12, 28, 88, 40).is_none(),
        "blank line 2 should be empty"
    );
    assert!(
        ink_box(&ml_centre, 12, 40, 88, 56).is_some(),
        "line 3 missing"
    );
    assert!(
        ink_box(&ml_centre, 12, 56, 88, 108).is_some(),
        "wrapped lines missing"
    );
}

#[test]
fn comb_flag_precedence_and_auto_size() {
    let da = "/DA (/Helv 12 Tf 0 g)";
    // Comb + Password (Ff = (1<<24) | 8192 = 16785408) must ignore Comb per ISO 32000-1 Table 228.
    let comb_pw = render_host_only(&build_pdf(
        &tx_widget(
            "10 40 190 80",
            &format!("/Ff 16785408 /MaxLen 8 /V (AB12) {da}"),
        ),
        "",
        &[],
    ));
    let plain_pw = render_host_only(&build_pdf(
        &tx_widget(
            "10 40 190 80",
            &format!("/Ff 8192 /MaxLen 8 /V (AB12) {da}"),
        ),
        "",
        &[],
    ));
    assert_eq!(comb_pw.pixels, plain_pw.pixels);

    // Comb + FileSelect (Ff = (1<<24) | (1<<20) = 17825792) also ignores Comb.
    let comb_fs = render_host_only(&build_pdf(
        &tx_widget(
            "10 40 190 80",
            &format!("/Ff 17825792 /MaxLen 8 /V (AB12) {da}"),
        ),
        "",
        &[],
    ));
    let plain_tx = render_host_only(&build_pdf(
        &tx_widget("10 40 190 80", &format!("/MaxLen 8 /V (AB12) {da}")),
        "",
        &[],
    ));
    assert_eq!(comb_fs.pixels, plain_tx.pixels);

    // Comb with /Q 2 and 0 Tf right-aligns 4 chars into the last 4 of 16 cells.
    let comb_auto = render_host_only(&build_pdf(
        &tx_widget(
            "10 40 190 80",
            "/Ff 16777216 /MaxLen 16 /Q 2 /V (AB12) /DA (/Helv 0 Tf 0 g)",
        ),
        "",
        &[],
    ));
    assert!(
        ink_box(&comb_auto, 12, 42, 140, 78).is_none(),
        "first 12 cells of right-aligned 16-cell comb must be empty"
    );
    let (_, _, _, _, count) = ink_box(&comb_auto, 145, 42, 189, 78).expect("last 4 cells ink");
    assert!(count > 40);
}

#[test]
fn unembedded_dr_standard_font_and_host_fallback() {
    // Unembedded Type1 /Helvetica in /AcroForm /DR must NOT fail with Status::Font under host_fonts_only().
    let dr_std = build_pdf(
        &tx_widget("10 40 190 80", "/V (Resource font) /DA (/Helv 12 Tf 0 g)"),
        "/AcroForm << /DR << /Font << /Helv 4 0 R >> >> >>",
        &["<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"],
    );
    let bmp = render_host_only(&dr_std);
    let (_, _, _, _, count) = ink_box(&bmp, 12, 42, 188, 78).expect("dr-standard ink");
    assert!(count > 120);

    // Host font covers ASCII, but falls back cleanly to embedded font for runs containing missing Unicode glyphs.
    let font_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/fonts/fallback.ttf");
    let host_font = PdfFallbackFont::open(font_path).unwrap();
    let opts = PdfOpenOptions::default()
        .host_fonts_only()
        .with_fallback_fonts(&[host_font])
        .unwrap();
    let uni_pdf = build_pdf(
        &tx_widget(
            "10 40 190 80",
            "/V <FEFF03A903B10416005A> /DA (/Helv 12 Tf 0 g)",
        ),
        "",
        &[],
    );
    let doc = PdfDocument::open_memory(&uni_pdf, &opts, None).unwrap();
    let uni_bmp = doc.render(0, 1.0, &RenderOptions::default(), None).unwrap();
    let (_, _, _, _, ucount) = ink_box(&uni_bmp, 12, 42, 188, 78).expect("host fallback unicode");
    assert!(ucount > 90);
}

#[test]
fn freetext_stamp_defaults_and_da_validation() {
    // FreeText without /DA defaults to 12pt; explicit 12pt matches identically.
    let ft_default = render_host_only(&build_pdf(
        "<< /Subtype /FreeText /Rect [10 10 120 110] /BS << /W 1 >> /C [0] /IC [1] /Contents (Default style) >>",
        "",
        &[],
    ));
    let ft_12 = render_host_only(&build_pdf(
        "<< /Subtype /FreeText /Rect [10 10 120 110] /BS << /W 1 >> /C [0] /IC [1] /DA (/Helv 12 Tf 0 g) /Contents (Default style) >>",
        "",
        &[],
    ));
    assert_eq!(ft_default.pixels, ft_12.pixels);

    // Stamp auto-sizes above 14pt inside a 50pt tall box.
    let stamp = render_host_only(&build_pdf(
        "<< /Subtype /Stamp /Rect [10 40 190 90] /C [0 .5 0] /Name /DRAFT >>",
        "",
        &[],
    ));
    let (_, sy0, _, sy1, scount) = ink_box(&stamp, 20, 35, 180, 75).expect("stamp text ink");
    assert!(
        sy1 - sy0 >= 18 && scount > 400,
        "stamp label should scale to box height, got span={} count={scount}",
        sy1 - sy0
    );

    // Malformed non-string /DA -> Format; oversized /DA -> Limit; huge Tf operand -> Limit.
    let bad_da = build_pdf(&tx_widget("10 40 190 80", "/V (x) /DA 42"), "", &[]);
    let doc = PdfDocument::open_memory(&bad_da, &PdfOpenOptions::default(), None).unwrap();
    assert_eq!(
        doc.render(0, 1.0, &RenderOptions::default(), None)
            .unwrap_err()
            .status,
        Status::Format
    );

    let huge_da = build_pdf(
        &tx_widget(
            "10 40 190 80",
            &format!("/V (x) /DA ({})", " ".repeat(65_537)),
        ),
        "",
        &[],
    );
    let doc = PdfDocument::open_memory(&huge_da, &PdfOpenOptions::default(), None).unwrap();
    assert_eq!(
        doc.render(0, 1.0, &RenderOptions::default(), None)
            .unwrap_err()
            .status,
        Status::Limit
    );

    let huge_tf = build_pdf(
        &tx_widget("10 40 190 80", "/V (x) /DA (/Helv 10000001 Tf 0 g)"),
        "",
        &[],
    );
    let doc = PdfDocument::open_memory(&huge_tf, &PdfOpenOptions::default(), None).unwrap();
    assert_eq!(
        doc.render(0, 1.0, &RenderOptions::default(), None)
            .unwrap_err()
            .status,
        Status::Limit
    );
}

#[test]
fn pdf_reader_form_fixture_alignment_and_tile_equivalence() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/pdf-reader-form.pdf");
    let bytes = std::fs::read(&fixture).expect("read pdf-reader-form.pdf");
    let opts = PdfOpenOptions::default().host_fonts_only();
    let doc = PdfDocument::open_memory(&bytes, &opts, None).unwrap();
    let ropts = RenderOptions::default();
    let bmp = doc.render(0, 1.0, &ropts, None).unwrap();
    assert_eq!((bmp.width, bmp.height), (160, 100));

    // Widget Rect [10 10 140 48] -> top-down y in 52..90, text interior x in 12..138, y in 54..88.
    let (tx0, ty0, tx1, ty1, tcount) = ink_box(&bmp, 12, 54, 138, 88).expect("fixture text ink");
    assert!((12..=13).contains(&tx0), "expected x0=12..13, got {tx0}");
    assert!((66..=67).contains(&ty0), "expected y0=66..67, got {ty0}");
    assert!((74..=75).contains(&ty1), "expected y1=74..75, got {ty1}");
    assert!(tx1 > 35 && tcount > 80);

    // Tile render must match full page identically.
    let tile = doc
        .render_tile(
            0,
            1.0,
            TileRect {
                x: 10,
                y: 52,
                width: 64,
                height: 38,
            },
            &ropts,
            None,
        )
        .unwrap();
    for row in 0..tile.height {
        let dst = (row * tile.stride) as usize;
        let src = ((row + 52) * bmp.stride + 10 * 4) as usize;
        let len = (tile.width * 4) as usize;
        assert_eq!(
            &tile.pixels[dst..dst + len],
            &bmp.pixels[src..src + len],
            "tile mismatch at row {row}"
        );
    }
}
