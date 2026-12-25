// SPDX-License-Identifier: MIT
//! Standard simple-font cells are fitted after hinting, not on vector paths.
use exreader_core::bitmap::Bitmap;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::renderer::{PdfCanvas, PdfCanvasConfig, PdfDevice};
use exreader_pdf::{PdfDocument, PdfFallbackFont, PdfOpenOptions};
use lopdf::{Document, Stream, dictionary};

fn host() -> PdfFallbackFont {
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
    let horizontal = offset(b"hmtx");
    data[os + 30] = 8;
    data[os + 86..os + 88].copy_from_slice(&700u16.to_be_bytes());
    data[os + 88..os + 90].copy_from_slice(&800u16.to_be_bytes());
    // Lowercase a is glyph 4. Its requested Helvetica cell is 556 units.
    data[horizontal + 16..horizontal + 18].copy_from_slice(&570u16.to_be_bytes());
    PdfFallbackFont::from_bytes(data, 0)
}

fn page(width: Option<i64>, matrix: &str, rotation: bool) -> PdfDocument {
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    let mut desc = dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica","Encoding"=>"WinAnsiEncoding"};
    if let Some(w) = width {
        desc.set("FirstChar", 97);
        desc.set("LastChar", 97);
        desc.set("Widths", vec![w.into()]);
    }
    let font = pdf.add_object(desc);
    let ops = format!("BT /F 5.5 Tf {matrix} Tm (a) Tj ET");
    let contents = pdf.add_object(Stream::new(dictionary! {}, ops.into_bytes()));
    let (w, h, angle) = if rotation { (24, 64, 90) } else { (64, 24, 0) };
    let page = pdf.add_object(dictionary! {"Type"=>"Page","Parent"=>tree,
    "MediaBox"=>vec![0.into(),0.into(),w.into(),h.into()],"Rotate"=>angle,
    "Resources"=>dictionary!{"Font"=>dictionary!{"F"=>font}},"Contents"=>contents});
    pdf.objects.insert(
        tree,
        dictionary! {"Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1}.into(),
    );
    let root = pdf.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
    pdf.trailer.set("Root", root);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    let options = PdfOpenOptions::default()
        .host_fonts_only()
        .with_fallback_fonts(&[host()])
        .unwrap();
    PdfDocument::open_reader_memory(&bytes, &options, None).unwrap()
}

fn render(pdf: &PdfDocument) -> Bitmap {
    pdf.render(0, 1., &RenderOptions::default(), None).unwrap()
}

#[test]
fn automatic_cell_fits_a_narrow_standard_width_only() {
    let normal = "1 0 0 1 4 10";
    let upright = render(&page(None, normal, false));
    // C canvas: third column solid for standard metrics and red=221
    // with explicit /Widths, even when the requested advance is identical.
    assert_eq!(upright.pixel_rgba(6, 12), Some([0, 0, 0, 255]));
    assert_eq!(upright.pixel_rgba(7, 12), Some([255; 4]));
    let explicit = render(&page(Some(556), normal, false));
    assert!(explicit.pixel_rgba(6, 12).unwrap()[0].abs_diff(221) <= 1);
    let rotated = render(&page(None, "0 1 -1 0 14 4", true));
    assert_eq!(upright.pixels, rotated.pixels);
}

#[test]
fn oblique_and_vector_paths_keep_design_ink() {
    let shear = "1 0.25 0 1 4 14";
    let oblique = render(&page(None, shear, false));
    assert_eq!(
        oblique.pixels,
        render(&page(Some(570), shear, false)).pixels
    );
    assert!(oblique.pixels.contains(&0));
    let vector = |width| {
        let pdf = page(width, "1 0 0 1 4 10", false);
        let mut target = PdfCanvas::create(
            &PdfCanvasConfig {
                width: 64,
                height: 24,
                channels: 4,
                background: u32::MAX,
                mask_budget: 0,
                layer_budget: 0,
                work_budget: 0,
            },
            None,
        )
        .unwrap();
        assert!(!target.raster_text());
        pdf.draw(0, [1., 0., 0., -1., 0., 24.], &mut target, None)
            .unwrap();
        target.take().unwrap()
    };
    let outline = vector(None);
    assert_eq!(outline.pixels, vector(Some(570)).pixels);
    assert!(outline.pixel_rgba(6, 12).unwrap()[0] > 0);
}
