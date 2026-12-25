// SPDX-License-Identifier: MIT
//! PDF 32000 text rendering modes on the direct and vector paths.
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::renderer::{PdfCanvas, PdfCanvasConfig, PdfDevice};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use lopdf::{Document, Stream, dictionary};

fn page(mode: u8, after: &str) -> PdfDocument {
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    let font =
        pdf.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
    let ops = format!("1 0 0 rg 0 1 0 RG 2 w BT /F 48 Tf {mode} Tr 8 12 Td (H) Tj ET {after}");
    let contents = pdf.add_object(Stream::new(dictionary! {}, ops.into_bytes()));
    let page = pdf.add_object(dictionary! {"Type"=>"Page","Parent"=>tree,
    "MediaBox"=>vec![0.into(),0.into(),64.into(),64.into()],
    "Resources"=>dictionary!{"Font"=>dictionary!{"F"=>font}},"Contents"=>contents});
    pdf.objects.insert(
        tree,
        dictionary! {"Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1}.into(),
    );
    let root = pdf.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
    pdf.trailer.set("Root", root);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap()
}

fn draw(mode: u8, after: &str, vector: bool) -> Vec<u8> {
    let doc = page(mode, after);
    if !vector {
        return doc
            .render(0, 1., &RenderOptions::default(), None)
            .unwrap()
            .pixels;
    }
    let mut canvas = PdfCanvas::create(
        &PdfCanvasConfig {
            width: 64,
            height: 64,
            channels: 4,
            background: u32::MAX,
            mask_budget: 0,
            layer_budget: 0,
            work_budget: 0,
        },
        None,
    )
    .unwrap();
    assert!(!canvas.raster_text());
    doc.draw(0, [1., 0., 0., -1., 0., 64.], &mut canvas, None)
        .unwrap();
    canvas.take().unwrap().pixels
}

#[test]
fn clipping_modes_paint_the_same_ink_as_their_nonclipping_counterparts() {
    for vector in [false, true] {
        for mode in 0..4 {
            let ink = draw(mode, "", vector);
            assert_eq!(ink, draw(mode + 4, "", vector));
            let pixels = ink.as_chunks::<4>().0;
            assert_eq!(pixels.contains(&[255, 0, 0, 255]), matches!(mode, 0 | 2));
            assert_eq!(pixels.contains(&[0, 255, 0, 255]), matches!(mode, 1 | 2));
            if mode == 3 {
                assert!(ink.iter().all(|&b| b == 255));
            }
        }
    }
}

#[test]
fn clip_only_mode_masks_following_paint_without_adding_stroke() {
    for vector in [false, true] {
        let ink = draw(7, "0 0 1 rg 0 0 64 64 re f", vector);
        let pixels = ink.as_chunks::<4>().0;
        assert!(pixels.contains(&[0, 0, 255, 255]));
        assert_eq!(pixels[0], [255; 4]);
        assert!(pixels.iter().all(|px| px[2] == 255));
    }
}
