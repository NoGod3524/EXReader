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
