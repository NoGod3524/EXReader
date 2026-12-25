// SPDX-License-Identifier: MIT
//! A Times substitute may change ink, never PDF advances or character identity.
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfFallbackFont, PdfOpenOptions};
use std::fmt::Write as _;

fn host(class: u8, fixed: bool) -> PdfFallbackFont {
    // primary.ttf has identical rectangular outlines for a and A, from
    // -100 to 700 in a 1000-unit em. Supply measured proportions in memory.
    let mut data = include_bytes!("../../../../tests/fixtures/fonts/primary.ttf").to_vec();
    let offset = |tag: &[u8]| {
        let entry = data[12..]
            .as_chunks::<16>()
            .0
            .iter()
            .find(|r| &r[..4] == tag)
            .unwrap();
        usize::try_from(u32::from_be_bytes(entry[8..12].try_into().unwrap())).unwrap()
    };
    let os = offset(b"OS/2");
    let post = offset(b"post");
    data[os + 30] = class;
    data[os + 86..os + 88].copy_from_slice(&700u16.to_be_bytes());
    data[os + 88..os + 90].copy_from_slice(&800u16.to_be_bytes());
    data[post + 12..post + 16].copy_from_slice(&u32::from(fixed).to_be_bytes());
    PdfFallbackFont::from_bytes(data, 0)
}

fn document(name: &str, ch: char, host: PdfFallbackFont, cm: &str) -> PdfDocument {
    let code = u32::from(ch);
    let op = format!("{cm}BT /F 100 Tf 10.1 20.25 Td ({ch}) Tj ET");
    let mut pdf = String::from("%PDF-1.7\n");
    let mut xref = String::from("xref\n0 5\n0000000000 65535 f \n");
    for (i,obj) in [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 120] /Resources << /Font << /F << /Type /Font /Subtype /TrueType /BaseFont /{name} /Encoding /WinAnsiEncoding /FirstChar {code} /LastChar {code} /Widths [625] >> >> >> /Contents 4 0 R >>"),
        format!("<< /Length {} >>\nstream\n{op}\nendstream",op.len()),
    ].iter().enumerate(){
        writeln!(xref,"{:010} 00000 n ",pdf.len()).unwrap();
        writeln!(pdf,"{} 0 obj\n{obj}\nendobj", i+1).unwrap();
    }
    let start = pdf.len();
    writeln!(
        pdf,
        "{xref}trailer << /Root 1 0 R /Size 5 >>\nstartxref\n{start}\n%%EOF"
    )
    .unwrap();
    let options = PdfOpenOptions::default()
        .host_fonts_only()
        .with_fallback_fonts(&[host])
        .unwrap();
    PdfDocument::open_reader_memory(pdf.as_bytes(), &options, None).unwrap()
}

#[test]
fn times_sans_substitute_matches_body_and_preserves_pen() {
    for name in [
        "TimesNewRomanPSMT",
        "ABCDEF+TimesNewRomanPSMT",
        "Times#20New#20Roman",
    ] {
        let doc = document(name, 'a', host(8, false), "");
        let text = doc.load_text(0, None).unwrap();
        assert_eq!(text.as_str(), "a");
        let quad = text.regions()[0].quad;
        assert!((quad[2] - quad[0] - 62.5).abs() < 1e-5);
        let im = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
        // Body height 45 pixels at a baseline of 99.75. The descender
        // remains 10 pixels deep, and the 500-unit cell expands to 625.
        assert_eq!(im.pixel_rgba(33, 53).unwrap()[0], 255);
        assert!((1..255).contains(&im.pixel_rgba(33, 54).unwrap()[0]));
        assert_eq!(im.pixel_rgba(33, 55).unwrap()[0], 0);
        assert!(im.pixel_rgba(57, 109).unwrap()[0] < 128);
        assert_eq!(im.pixel_rgba(62, 60).unwrap()[0], 255);
    }
}

#[test]
fn capitals_fixed_pitch_and_unrelated_families_keep_their_height() {
    for (name, ch, class, fixed) in [
        ("TimesNewRomanPSMT", 'A', 8, false),
        ("TimesNewRomanPSMT", 'a', 8, true),
        ("TimesNewRomanPSMT", 'a', 1, false),
        ("ArialMT", 'a', 8, false),
    ] {
        let doc = document(name, ch, host(class, fixed), "");
        let im = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
        assert_eq!(im.pixel_rgba(33, 31).unwrap()[0], 0);
        assert_eq!(im.pixel_rgba(33, 28).unwrap()[0], 255);
    }
}

#[test]
fn small_text_keeps_fractional_ink_in_vector_and_tiled_outputs() {
    use exreader_core::fixed::TileRect;
    use exreader_pdf::renderer::{PdfCanvas, PdfCanvasConfig, PdfDevice};

    let doc = document("TimesNewRomanPSMT", 'a', host(8, false), "");
    let config = PdfCanvasConfig {
        width: 50,
        height: 60,
        channels: 4,
        background: 0xffff_ffff,
        mask_budget: 0,
        layer_budget: 0,
        work_budget: 0,
    };
    let mut canvas = PdfCanvas::create(&config, None).unwrap();
    assert!(!canvas.raster_text());
    doc.draw(0, [0.5, 0., 0., -0.5, 0., 60.], &mut canvas, None)
        .unwrap();
    let vector = canvas.take().unwrap();
    // A 50px em gives ink from (5.05, 27.375) to (30.05, 54.875).
    // An ordinary draw must preserve this geometry without stem fitting.
    assert!((239..=245).contains(&vector.pixel_rgba(30, 38).unwrap()[0]));
    assert!((94..=98).contains(&vector.pixel_rgba(18, 27).unwrap()[0]));

    let options = RenderOptions::default();
    let full = doc.render(0, 0.5, &options, None).unwrap();
    assert!(full.pixel_rgba(30, 38).unwrap()[0] < vector.pixel_rgba(30, 38).unwrap()[0]);
    let rect = TileRect {
        x: 4,
        y: 25,
        width: 30,
        height: 32,
    };
    let tile = doc.render_tile(0, 0.5, rect, &options, None).unwrap();
    for y in 0..rect.height {
        for x in 0..rect.width {
            assert_eq!(
                tile.pixel_rgba(x, y),
                full.pixel_rgba(x + rect.x, y + rect.y)
            );
        }
    }

    let turned = document(
        "TimesNewRomanPSMT",
        'a',
        host(8, false),
        "0 1 -1 0 90 0 cm ",
    );
    let rotated = turned.render(0, 0.5, &options, None).unwrap();
    assert_eq!(rotated.pixel_rgba(11, 40).unwrap()[0], 255);
    assert_eq!(rotated.pixel_rgba(13, 40).unwrap()[0], 0);
    assert_eq!(rotated.pixel_rgba(38, 40).unwrap()[0], 0);
    assert_eq!(rotated.pixel_rgba(40, 40).unwrap()[0], 255);
}

#[test]
fn upright_sans_masks_use_quarter_size_and_snap_the_pen_before_shear() {
    // 23.4px rounds to a 23.5px vertical size. The C reference places
    // the top edge in row 98 with red=174, or row 97 with red=180 for bold.
    let options = RenderOptions::default();
    for (name, top, edge) in [
        ("ArialMT", 98, 174u8),
        ("Helvetica", 98, 174),
        ("Arial-ItalicMT", 98, 174),
        ("Arial-BoldMT", 97, 180),
    ] {
        let doc = document(name, 'a', host(8, false), "0.234 0 0 0.234 0 0 cm ");
        let image = doc.render(0, 1., &options, None).unwrap();
        let red = |y| image.pixel_rgba(7, y).unwrap()[0];
        assert_eq!(red(top - 1), 255, "{name}");
        assert!(red(top).abs_diff(edge) <= 2, "{name}: {}", red(top));
        assert_eq!(red(top + 1), 0, "{name}");
        let text = doc.load_text(0, None).unwrap();
        let quad = text.regions()[0].quad;
        assert!((quad[2] - quad[0] - 14.625).abs() < 1e-5);
    }
}

#[test]
fn cmyk_sans_follows_the_pdf_outline_and_declared_width() {
    use exreader_core::fixed::TileRect;
    let doc = document(
        "Helvetica",
        'a',
        host(8, false),
        "0.234 0 0 0.234 0 0 cm 0 0 0 1 k ",
    );
    let options = RenderOptions::default();
    let full = doc.render(0, 1., &options, None).unwrap();
    // The raw unhinted outline spans x=2.36..14.06 and y=98.88..117.6.
    // The mask would keep its natural width and end near column 11.
    assert_eq!(full.pixel_rgba(7, 98).unwrap()[0], 255);
    assert!(full.pixel_rgba(13, 100).unwrap()[0] < 32);
    assert_eq!(full.pixel_rgba(15, 100).unwrap()[0], 255);
    let rect = TileRect {
        x: 4,
        y: 94,
        width: 13,
        height: 25,
    };
    let tile = doc.render_tile(0, 1., rect, &options, None).unwrap();
    for y in 0..rect.height {
        for x in 0..rect.width {
            assert_eq!(
                tile.pixel_rgba(x, y),
                full.pixel_rgba(x + rect.x, y + rect.y)
            );
        }
    }
}

#[test]
fn cmyk_sans_bold_full_em_expands_both_axes_before_fitting() {
    let doc = document(
        "Helvetica-Bold",
        'a',
        host(8, false),
        "0.234 0 0 0.234 0 0 cm 0 0 0 1 k ",
    );
    let image = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
    // The 1000-unit face adds 40 units upward and to the right. With
    // a 625/500 width fit, the right edge reaches x=15.2334.
    assert!(image.pixel_rgba(7, 98).unwrap()[0] < 32);
    assert_eq!(image.pixel_rgba(7, 97).unwrap()[0], 255);
    let interior = image.pixel_rgba(7, 100).unwrap()[0];
    let edge = image.pixel_rgba(15, 100).unwrap()[0];
    let expected = 255. - f64::from(255 - interior) * 0.2334;
    assert!((f64::from(edge) - expected).abs() <= 1.);
    assert_eq!(image.pixel_rgba(16, 100).unwrap()[0], 255);
}
