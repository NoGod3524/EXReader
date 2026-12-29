// SPDX-License-Identifier: MIT
//! TrueType masks, design-unit outlines and path coverage.
use exreader_core::bitmap::Bitmap;
use exreader_core::fixed::{FixedDocument, RenderOptions, TileRect};
use exreader_pdf::renderer::{
    DRAW_FILL, DRAW_STROKE, GROUP_ISOLATED, PdfBlendMode, PdfCanvas, PdfCanvasConfig, PdfDevice,
    PdfLineJoin, PdfPathStroke, PdfPathStyle,
};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use hayro_interpret::kurbo::{BezPath, Rect, Shape};
use lopdf::{Document, Object, Stream, dictionary};

fn quadratic_font(overlap: bool) -> Vec<u8> {
    let mut data = include_bytes!("../../../../tests/fixtures/fonts/primary.ttf").to_vec();
    let table = |tag: &[u8]| {
        let record = data[12..]
            .as_chunks::<16>()
            .0
            .iter()
            .find(|r| &r[..4] == tag)
            .unwrap();
        u32::from_be_bytes(record[8..12].try_into().unwrap()) as usize
    };
    // Turn the two right corners of glyph 2 (A) into adjacent quadratic
    // controls. Their y coordinates of -100 and 701 imply y=300.5.
    let loca = table(b"loca") + 4;
    let start = table(b"glyf") + 2 * usize::from(u16::from_be_bytes([data[loca], data[loca + 1]]));
    let glyph = &mut data[start..start + 26];
    assert_eq!(&glyph[14..18], &[0x17, 0x21, 0x11, 0x21]);
    glyph[15] &= !1;
    glyph[16] &= !1;
    if overlap {
        glyph[14] |= 0x40;
    }
    glyph[8..10].copy_from_slice(&701i16.to_be_bytes());
    glyph[24..26].copy_from_slice(&801i16.to_be_bytes());
    data
}

fn document(size: u32, width: Option<i64>, cid: bool) -> PdfDocument {
    font_document(size, width, cid, false)
}

fn font_document(size: u32, width: Option<i64>, cid: bool, overlap: bool) -> PdfDocument {
    let code = if cid { "<0002>" } else { "(A)" };
    font_run(&size.to_string(), width, cid, overlap, code)
}

fn font_run(size: &str, width: Option<i64>, cid: bool, overlap: bool, code: &str) -> PdfDocument {
    let content = format!("BT /F {size} Tf 1 0 0 1 3.25 6.25 Tm {code} Tj ET");
    with_content(width, cid, overlap, content)
}

fn with_content(width: Option<i64>, cid: bool, overlap: bool, content: String) -> PdfDocument {
    open(&file(width, cid, overlap, content))
}

fn open(bytes: &[u8]) -> PdfDocument {
    PdfDocument::open_reader_memory(bytes, &PdfOpenOptions::default(), None).unwrap()
}

fn file(width: Option<i64>, cid: bool, overlap: bool, content: String) -> Vec<u8> {
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    let program = pdf.add_object(Stream::new(dictionary! {}, quadratic_font(overlap)));
    let descriptor = pdf.add_object(dictionary! {
        "Type"=>"FontDescriptor", "FontName"=>"Primary", "FontFile2"=>program,
        "FontBBox"=>vec![0.into(),(-100).into(),450.into(),900.into()],
        "Ascent"=>800, "Descent"=>-200, "Flags"=>32,
        "CapHeight"=>700, "StemV"=>80, "ItalicAngle"=>0,
    });
    let font = if cid {
        let mut descendant = dictionary! {
            "Type"=>"Font", "Subtype"=>"CIDFontType2", "BaseFont"=>"Primary",
            "FontDescriptor"=>descriptor, "CIDToGIDMap"=>"Identity",
            "CIDSystemInfo"=>dictionary!{"Registry"=>Object::string_literal("Adobe"),
                "Ordering"=>Object::string_literal("Identity"), "Supplement"=>0},
        };
        if let Some(width) = width {
            descendant.set("W", vec![Object::from(2), 2.into(), width.into()]);
        }
        let id = pdf.add_object(descendant);
        dictionary! {
            "Type"=>"Font", "Subtype"=>"Type0", "BaseFont"=>"Primary",
            "Encoding"=>"Identity-H", "DescendantFonts"=>vec![id.into()],
        }
    } else {
        dictionary! {
            "Type"=>"Font", "Subtype"=>"TrueType", "BaseFont"=>"Primary",
            "Encoding"=>"WinAnsiEncoding", "FontDescriptor"=>descriptor,
            "FirstChar"=>65, "LastChar"=>65, "Widths"=>vec![width.unwrap().into()],
        }
    };
    let font = pdf.add_object(font);
    let stream = pdf.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let page = pdf.add_object(dictionary! {
        "Type"=>"Page", "Parent"=>tree, "MediaBox"=>vec![0.into(),0.into(),48.into(),32.into()],
        "Resources"=>dictionary!{"Font"=>dictionary!{"F"=>font}}, "Contents"=>stream,
    });
    pdf.objects.insert(
        tree,
        dictionary! {
            "Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1,
        }
        .into(),
    );
    let root = pdf.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
    pdf.trailer.set("Root", root);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    bytes
}

fn render(doc: &PdfDocument) -> Bitmap {
    doc.render(0, 1., &RenderOptions::default(), None).unwrap()
}

#[test]
fn colored_glyph_on_an_opaque_backdrop_preserves_display_rounding() {
    let text = "BT /F 11 Tf 1 0 0 1 3.25 6.25 Tm (A) Tj ET";
    let background = "0.2 0.4 0.6 rg 0 0 48 32 re f";
    let colored = render(&with_content(
        Some(500),
        false,
        false,
        format!("{background} 0.486 0.439 0.369 rg {text}"),
    ));
    assert_eq!(colored.pixel_rgba(3, 18), Some([102, 109, 111, 255]));
    assert_eq!(colored.pixel_rgba(6, 18), Some([55, 102, 149, 255]));
    assert_eq!(colored.pixel_rgba(7, 24), Some([72, 105, 134, 255]));
    let equal = render(&with_content(
        Some(500),
        false,
        false,
        format!("{background} {text}"),
    ));
    assert!(
        equal
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [51, 102, 153, 255])
    );
}

#[test]
fn quadratic_flatness_discards_fractional_grid_units() {
    // The 10.03 pt curve has a second difference of 1028 in 24.8 units.
    // Two integer shifts reach 64, so four chords are sufficient. At
    // 10.12 pt the upper half of the curve crosses into eight chords.
    for (size, gray) in [("10.03", 212), ("10.12", 195)] {
        let bitmap = render(&font_run(size, Some(500), false, false, "(A)"));
        assert_eq!(bitmap.pixel_rgba(3, 18), Some([gray, gray, gray, 255]));
    }
}

#[test]
fn fractional_size_controls_mask_selection_and_repeated_advances() {
    // Rounding to f32 would select a 16-pixel mask and place the second
    // glyph of the smaller run on the opposite quarter-pixel phase.
    let large = render(&font_run("16.0000001", Some(500), false, false, "(A)"));
    let small = render(&font_run("11.2499999", Some(500), false, false, "(AA)"));
    assert_eq!(large.pixel_rgba(3, 14), Some([159, 159, 159, 255]));
    assert_eq!(small.pixel_rgba(8, 17), Some([247, 247, 247, 255]));
}

#[test]
fn a_width_just_below_the_advance_moves_a_point_off_a_grid_tie() {
    // The right edge at 400 units lies on 395.5 / 64 pixels. The second width
    // is 500 in single precision, but fits the edge below the tie.
    let content = "BT /F 15.44921875 Tf 1 0 0 1 3.25 6.25 Tm (A) Tj ET";
    for cid in [false, true] {
        let content = if cid {
            content.replace("(A)", "<0002>")
        } else {
            content.to_owned()
        };
        for (width, gray) in [(b"500.00000", 151), (b"499.99999", 155)] {
            let mut bytes = file(Some(987_654_321), cid, false, content.clone());
            let at = bytes.windows(9).position(|w| w == b"987654321").unwrap();
            bytes[at..at + 9].copy_from_slice(width);
            let pixel = render(&open(&bytes)).pixel_rgba(9, 21);
            assert_eq!(pixel, Some([gray, gray, gray, 255]));
        }
    }
}

fn canvas(width: u32, height: u32, background: u32) -> PdfCanvas<'static> {
    let config = PdfCanvasConfig {
        width,
        height,
        channels: 4,
        background,
        mask_budget: 0,
        layer_budget: 0,
        work_budget: 0,
    };
    PdfCanvas::create(&config, None).unwrap()
}

#[test]
fn packed_fill_and_stroke_truncate_alpha_after_coverage() {
    let mut line = BezPath::new();
    line.move_to((0., 1.375));
    line.line_to((4., 1.375));
    let area = Rect::new(0., 0.875, 4., 1.875).to_path(0.1);
    for isolated in [false, true] {
        for (flags, path) in [(DRAW_FILL, &area), (DRAW_STROKE, &line)] {
            let mut canvas = canvas(4, 3, 0xffff_ffff);
            if isolated {
                canvas
                    .begin_group(1., PdfBlendMode::Normal, GROUP_ISOLATED)
                    .unwrap();
            }
            let style = PdfPathStyle {
                fill: 0x0000_0033,
                stroke: 0x0000_0033,
                flags,
                ..PdfPathStyle::default()
            };
            canvas
                .path(path, [1., 0., 0., 1., 0., 0.], &style, None)
                .unwrap();
            if isolated {
                canvas.end_layer(true).unwrap();
            }
            let bitmap = canvas.take().unwrap();
            // 32 and 223 coverage levels at opacity 51 give alpha 6 and 44.
            assert_eq!(bitmap.pixel_rgba(1, 0), Some([249, 249, 249, 255]));
            assert_eq!(bitmap.pixel_rgba(1, 1), Some([211, 211, 211, 255]));
        }
    }
}

#[test]
fn repeated_translated_strokes_keep_their_cached_phase() {
    let mut canvas = canvas(600, 5, 0x0000_00ff);
    let style = PdfPathStyle {
        stroke: 0xffff_ffff,
        flags: DRAW_STROKE,
        ..PdfPathStyle::default()
    };
    // Binary64 rounds 43.2 and 547.2 up and 211.2 down. Only the
    // second appearance populates the reusable coverage mask.
    for x in [43.2, 211.2, 547.2, 570.25] {
        let mut path = BezPath::new();
        path.move_to((x, 1.));
        path.line_to((x, 4.));
        canvas
            .path(&path, [1., 0., 0., 1., 0., 0.], &style, None)
            .unwrap();
    }
    let bitmap = canvas.take().unwrap();
    for (x, a, b) in [
        (43, 76, 179),
        (211, 77, 178),
        (547, 77, 178),
        (570, 64, 191),
    ] {
        assert_eq!(bitmap.pixel_rgba(x - 1, 2), Some([a, a, a, 255]));
        assert_eq!(bitmap.pixel_rgba(x, 2), Some([b, b, b, 255]));
    }
}

#[test]
fn quarter_pixel_text_position_uses_the_original_decimal() {
    // Adding the digits of 3.375 in order leaves the pen just below the
    // midpoint between the 3.25 and 3.50 display phases.
    for (x, gray) in [("3.375", 75), ("3.3751", 134)] {
        for ops in [
            format!("BT /F 11 Tf 1 0 0 1 {x} 6.25 Tm (A) Tj ET"),
            format!("BT /F 11 Tf {x} 6.25 Td (A) Tj ET"),
            format!("BT /F 11 Tf {x} 6.25 TD (A) Tj ET"),
            format!("1 0 0 1 {x} 6.25 cm BT /F 11 Tf (A) Tj ET"),
        ] {
            let bitmap = render(&with_content(Some(500), false, false, ops));
            assert_eq!(bitmap.pixel_rgba(3, 18), Some([gray, gray, gray, 255]));
        }
    }
}

#[test]
fn fractional_coordinates_keep_the_correct_side_of_a_half_pixel() {
    // The native decimal accumulation puts 35.625 a fraction above 9.5
    // device pixels. A fill and a clip must both cover 127/255 of column 9.
    for ops in [
        "35.625 0 7.25 32 re f*",
        "35.625 0 m 42.875 0 l 42.875 32 l 35.625 32 l h f",
        "35.625 0 7.25 32 re W n 0 0 48 32 re f",
    ] {
        let doc = with_content(Some(500), false, false, ops.to_owned());
        let bitmap = doc
            .render(0, 4. / 15., &RenderOptions::default(), None)
            .unwrap();
        for y in 0..8 {
            assert_eq!(bitmap.pixel_rgba(9, y), Some([128, 128, 128, 255]));
        }
    }
    // A repaired mantissa must not pick up the previous rectangle's x.
    let repaired = "35.625 0 7.25 32 re n 0.000000-00123456 0 48 32 re f";
    let doc = with_content(Some(500), false, false, repaired.into());
    assert_eq!(render(&doc).pixel_rgba(0, 0), Some([0, 0, 0, 255]));
}

#[test]
fn decimal_matrix_preserves_half_byte_image_samples() {
    // Adjacent constant strips at gray levels 64 and 65. The two samples
    // on each side of the boundary are exactly one level apart. Which way
    // their mean rounds depends on evaluating the original matrix literals.
    let rows = "@@@@@@@@AAAAAAAA".repeat(16);
    for (width, height, y, gray) in [("1.14", "1.68", 31, 65), ("1.18", "1.64", 30, 159)] {
        let content = format!(
            "q {width} 0 0 % y scale follows\n{height} 0 0 cm \
             BI /W 16 /H 16 /BPC 8 /CS /G /I true ID {rows} EI Q"
        );
        let bitmap = render(&with_content(Some(500), false, false, content));
        assert_eq!(bitmap.pixel_rgba(0, y), Some([gray, gray, gray, 255]));
    }
}

#[test]
fn thin_polygon_joins_round_the_same_over_paper_and_colored_paths() {
    let doc = open(include_bytes!(
        "../../../../tests/fixtures/pdf-large/vector-heavy-100.pdf"
    ));
    // The 0.8 pt star outlines on page 82 become one-pixel hairlines.
    // Sample the same half-covered join over three different backdrops.
    let opts = RenderOptions::default();
    let page = doc.render(81, 1., &opts, None).unwrap();
    for (x, y, rgba) in [
        (58, 442, [150, 150, 149, 255]),
        (193, 157, [138, 128, 122, 255]),
        (598, 252, [120, 107, 101, 255]),
    ] {
        assert_eq!(page.pixel_rgba(x, y), Some(rgba));
    }
    let tile = TileRect {
        x: 48,
        y: 432,
        width: 32,
        height: 32,
    };
    let small = doc.render_tile(81, 1., tile, &opts, None).unwrap();
    assert_eq!(small.pixel_rgba(10, 10), page.pixel_rgba(58, 442));
}

#[test]
fn partial_hairline_endpoints_extend_beyond_the_outline_bounds() {
    let page = with_content(
        Some(500),
        false,
        false,
        "0 G 0 w 0.8 29.4 m 7.4 22.8 l S".into(),
    );
    // The first major-axis pixel is only 13/64 wide. Its centre sample
    // contributes to row 1 even though the geometric outline starts in row 2.
    let expected = Some([245, 245, 245, 255]);
    assert_eq!(render(&page).pixel_rgba(0, 1), expected);
    let tile = page
        .render_tile(
            0,
            1.,
            TileRect {
                x: 0,
                y: 1,
                width: 1,
                height: 1,
            },
            &RenderOptions::default(),
            None,
        )
        .unwrap();
    assert_eq!(tile.pixel_rgba(0, 0), expected);
}

#[test]
fn hairlines_blend_each_open_segment_against_the_previous_pixel() {
    let page = |suffix: &str| {
        let ops = format!(
            "0.2 0.4 0.6 rg 0 0 48 32 re f 0.486 0.439 0.369 RG 0.5 w \
             1 5.36 m 17 5.36 l {suffix} S"
        );
        with_content(Some(500), false, false, ops)
    };
    // The display mask separately truncates the two color contributions.
    let line = render(&page(""));
    assert_eq!(line.pixel_rgba(2, 26), Some([114, 111, 101, 255]));
    assert_eq!(line.pixel_rgba(2, 27), Some([59, 103, 145, 255]));
    let reverse = render(&page("1 5.36 l"));
    assert_eq!(reverse.pixel_rgba(2, 26), Some([122, 112, 95, 255]));
    assert_eq!(reverse.pixel_rgba(2, 27), Some([66, 104, 138, 255]));

    let open = page("19 7.36 l");
    let poly = render(&open);
    assert_eq!(poly.pixel_rgba(17, 26), Some([96, 108, 116, 255]));
    assert_eq!(poly.pixel_rgba(18, 24), Some([78, 106, 131, 255]));
    let tile = open
        .render_tile(
            0,
            1.,
            TileRect {
                x: 17,
                y: 24,
                width: 2,
                height: 3,
            },
            &RenderOptions::default(),
            None,
        )
        .unwrap();
    assert_eq!(tile.pixel_rgba(0, 2), poly.pixel_rgba(17, 26));
    assert_eq!(tile.pixel_rgba(1, 0), poly.pixel_rgba(18, 24));

    // Detect the closing verb before drawing any of the preceding segments.
    let closed = render(&page("19 7.36 l h"));
    assert_eq!(closed.pixel_rgba(17, 26), Some([109, 110, 106, 255]));
    assert_eq!(closed.pixel_rgba(19, 24), Some([107, 110, 108, 255]));
}

#[test]
fn shallow_round_join_keeps_the_outer_arc_midpoint() {
    let mut path = BezPath::new();
    path.move_to((1., 5.36));
    path.line_to((9., 5.36));
    path.line_to((17., 7.46));
    for (join, gray) in [(PdfLineJoin::Round, 247), (PdfLineJoin::Bevel, 248)] {
        let mut canvas = canvas(48, 32, 0xffff_ffff);
        let style = PdfPathStyle {
            flags: DRAW_STROKE,
            line: PdfPathStroke {
                join,
                ..Default::default()
            },
            ..Default::default()
        };
        canvas
            .path(&path, [1., 0., 0., -1., 0., 32.], &style, None)
            .unwrap();
        let bitmap = canvas.take().unwrap();
        assert_eq!(bitmap.pixel_rgba(9, 27), Some([gray, gray, gray, 255]));
    }
}

#[test]
fn glyph_edges_enter_the_blend_function_with_byte_alpha() {
    let doc = PdfDocument::open_reader_memory(
        include_bytes!("../../../../tests/fixtures/pdf-blend/primitives.pdf"),
        &PdfOpenOptions::default(),
        None,
    )
    .unwrap();
    let bmp = render(&doc);
    // The right edge of the same letter under Multiply, Screen and Overlay.
    for (x, color) in [
        (29, [99, 126, 155, 255]),
        (45, [118, 138, 171, 255]),
        (61, [103, 129, 161, 255]),
    ] {
        assert_eq!(bmp.pixel_rgba(x, 36), Some(color));
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn generated_widget_preserves_quadratic_flatness_at_each_zoom() {
    // The temporary appearance stream must round-trip both the TrueType
    // midpoint and the distance of its control point from the chord.
    let mut bytes = include_bytes!("../../../../tests/fixtures/pdf-reader-form.pdf").to_vec();
    let value = bytes.windows(4).position(|p| p == b"/V (").unwrap() + 4;
    bytes[value..value + 5].copy_from_slice(b"Shade");
    let opts = PdfOpenOptions::default().host_fonts_only();
    let doc = PdfDocument::open_reader_memory(&bytes, &opts, None).unwrap();
    for (zoom, samples) in [
        (1., [(14, 66, 213), (28, 69, 94), (41, 68, 197)]),
        (2., [(30, 149, 85), (31, 133, 149), (68, 139, 255)]),
    ] {
        let bmp = doc
            .render(0, zoom, &RenderOptions::default(), None)
            .unwrap();
        for (x, y, gray) in samples {
            assert_eq!(bmp.pixel_rgba(x, y), Some([gray, gray, gray, 255]));
        }
    }
}

#[test]
fn adjacent_controls_are_scaled_before_the_mask_midpoint() {
    // The native SDK returns these edge samples on a white page. The
    // 500-unit width matches hmtx, isolating coverage from advance fitting.
    let doc = document(11, Some(500), false);
    let bitmap = render(&doc);
    for (x, y, gray) in [
        (3, 18, 75),
        (6, 18, 241),
        (7, 19, 250),
        (7, 24, 178),
        (4, 26, 71),
    ] {
        assert_eq!(bitmap.pixel_rgba(x, y), Some([gray, gray, gray, 255]));
    }
    let rect = TileRect {
        x: 5,
        y: 19,
        width: 3,
        height: 7,
    };
    let tile = doc
        .render_tile(0, 1., rect, &RenderOptions::default(), None)
        .unwrap();
    for y in 0..rect.height {
        for x in 0..rect.width {
            assert_eq!(
                tile.pixel_rgba(x, y),
                bitmap.pixel_rgba(x + rect.x, y + rect.y)
            );
        }
    }
}

#[test]
fn overlap_flag_requests_local_coverage_before_reduction() {
    // Identical control points, with only OVERLAP_SIMPLE set. A vertical
    // edge now receives 12 full sixteenths rather than 191/255 coverage.
    let bitmap = render(&font_document(11, Some(500), false, true));
    for (x, y, gray) in [
        (3, 18, 72),
        (3, 19, 63),
        (6, 19, 47),
        (7, 24, 173),
        (4, 26, 67),
    ] {
        assert_eq!(bitmap.pixel_rgba(x, y), Some([gray, gray, gray, 255]));
    }
}

#[test]
fn explicit_simple_and_cid_widths_fit_ink_on_both_sides_of_the_mask_limit() {
    for (size, x, y, gray) in [(11, 6, 22, 119), (24, 10, 18, 143)] {
        let simple = render(&document(size, Some(375), false));
        assert_eq!(simple.pixel_rgba(x, y), Some([gray, gray, gray, 255]));
        assert_eq!(
            simple.pixels,
            render(&document(size, Some(375), true)).pixels
        );
        let natural = render(&document(size, Some(500), false));
        assert_eq!(natural.pixels, render(&document(size, None, true)).pixels);
        assert_ne!(simple.pixels, natural.pixels);
    }
}
