// SPDX-License-Identifier: MIT
//! Tests for document-local font resolution, rendering budgets and layers.
use exreader_core::error::Status;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfFallbackFont, PdfOpenOptions};
use lopdf::{Document, Stream, dictionary};
use std::path::Path;

fn sample(ops: &[u8]) -> Vec<u8> {
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    let font=pdf.add_object(dictionary!{"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica","Encoding"=>"WinAnsiEncoding"});
    let contents = pdf.add_object(Stream::new(dictionary! {}, ops.to_vec()));
    let page=pdf.add_object(dictionary!{"Type"=>"Page","Parent"=>tree,"MediaBox"=>vec![0.into(),0.into(),200.into(),80.into()],"Contents"=>contents,"Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>font}}});
    pdf.objects.insert(
        tree,
        dictionary! {"Type"=>"Pages","Count"=>1i64,"Kids"=>vec![page.into()]}.into(),
    );
    let root = pdf.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
    pdf.trailer.set("Root", root);
    let mut data = Vec::new();
    pdf.save_to(&mut data).unwrap();
    data
}
const TEXT: &[u8] = b"BT /F1 30 Tf 12 25 Td (EXReader) Tj ET";
#[test]
fn host_fonts_change_raster_and_keep_semantic_text() {
    let bytes = sample(TEXT);
    let base = PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap();
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../bindings/assets/NotoSans-Regular.ttf");
    let host = PdfFallbackFont::open(path).unwrap();
    let options = PdfOpenOptions::default()
        .with_fallback_fonts(&[host])
        .unwrap();
    let custom = PdfDocument::open_memory(&bytes, &options, None).unwrap();
    drop(options);
    let render = |doc: &PdfDocument| doc.render(0, 1., &RenderOptions::default(), None).unwrap();
    let baseline = render(&base);
    let alternate = render(&custom);
    let changes = baseline
        .pixels
        .iter()
        .zip(&alternate.pixels)
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        changes > 100,
        "expected distinct font outlines, got {changes} different bytes"
    );
    assert!(
        alternate
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] == 0)
            .count()
            > 33
    );
    let text = custom.load_text(0, None).unwrap();
    assert_eq!(text.as_bytes(), b"EXReader");
    assert_eq!(text.regions().len(), 8);
    assert!(text.regions()[7].quad[0] > text.regions()[0].quad[0]);
    assert_eq!(render(&base), baseline);
    let bad = PdfFallbackFont::from_bytes(vec![0; 14], 0);
    assert_eq!(
        PdfOpenOptions::default()
            .with_fallback_fonts(&[bad])
            .err()
            .unwrap()
            .status,
        Status::Font
    );
}

#[test]
fn cmyk_soft_mask_fits_the_native_tile_budgets() {
    use exreader_core::fixed::TileRect;
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/pdf-color/native-image-mask.pdf");
    let data = std::fs::read(file).unwrap();
    let doc = PdfDocument::open_memory(&data, &PdfOpenOptions::default(), None).unwrap();
    let render = |edge, budget| {
        let options = RenderOptions {
            layer_budget: budget,
            background: 0xffff_ffff,
            channels: 4,
            ..Default::default()
        };
        let tile = TileRect {
            x: 0,
            y: 0,
            width: edge,
            height: edge,
        };
        doc.render_tile(0, 1201. / 16., tile, &options, None)
    };
    let page = render(1201, 0).unwrap();
    // An explicit work limit remains independent of the layer memory cap.
    let limited = RenderOptions {
        work_budget: 1 << 20,
        ..Default::default()
    };
    assert_eq!(
        doc.render(0, 1201. / 16., &limited, None)
            .unwrap_err()
            .status,
        Status::Limit
    );
    for (oversize, edge, budget) in [(1201, 512, 10 << 20), (512, 256, 3 << 20)] {
        assert_eq!(render(oversize, budget).unwrap_err().status, Status::Limit);
        let tile = render(edge, budget).unwrap();
        for y in 0..edge as usize {
            let from = y * page.stride as usize;
            let offset = y * tile.stride as usize;
            let len = edge as usize * 4;
            assert_eq!(
                page.pixels[from..from + len],
                tile.pixels[offset..offset + len]
            );
        }
    }
    assert_eq!(render(256, 64).unwrap_err().status, Status::Limit);
}

#[test]
fn work_budget_and_cancelled_page_recovery() {
    use exreader_core::error::Control;
    use std::cell::Cell;
    let bytes = sample(&b"0 0 50 50 re f\n".repeat(600));
    let doc = PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap();
    let calls = Cell::new(0);
    let cancel = || {
        calls.set(calls.get() + 1);
        calls.get() > 3
    };
    assert_eq!(
        doc.render(
            0,
            1.,
            &RenderOptions::default(),
            Some(&Control::with_cancel(&cancel))
        )
        .unwrap_err()
        .status,
        Status::Cancelled
    );
    let limited = RenderOptions {
        work_budget: 16001,
        ..Default::default()
    };
    assert_eq!(
        doc.render(0, 1., &limited, None).unwrap_err().status,
        Status::Limit
    );
    assert_eq!(
        doc.render(0, 1., &RenderOptions::default(), None)
            .unwrap()
            .pixel_rgba(10, 50),
        Some([0, 0, 0, 255])
    );
}

#[test]
fn hidden_text_survives_view_changes() {
    let mut doc = Document::load_mem(&sample(
        b"/OC /Layer BDC BT /F1 30 Tf 12 25 Td (Hidden) Tj ET EMC",
    ))
    .unwrap();
    let layer =
        doc.add_object(dictionary! {"Type"=>"OCG","Name"=>lopdf::Object::string_literal("Notes")});
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    doc.get_dictionary_mut(root).unwrap().set(
        "OCProperties",
        dictionary! {"OCGs"=>vec![layer.into()],"D"=>dictionary!{"BaseState"=>"OFF"}},
    );
    let page = doc.get_pages()[&1];
    let res = doc
        .get_dictionary_mut(page)
        .unwrap()
        .get_mut(b"Resources")
        .unwrap()
        .as_dict_mut()
        .unwrap();
    res.set("Properties", dictionary! {"Layer"=>layer});
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    let pdf = PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap();
    let render = || pdf.render(0, 1., &RenderOptions::default(), None).unwrap();
    let hidden = render();
    assert!(hidden.pixels.iter().all(|&b| b == 255));
    assert_eq!(pdf.load_text(0, None).unwrap().as_bytes(), b"Hidden");
    pdf.set_layer_visibility(layer.0, 1, None).unwrap();
    let shown = render();
    assert!(
        shown
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] == 0)
            .count()
            > 33
    );
    assert_eq!(shown, render());
    assert_eq!(pdf.load_text(0, None).unwrap().as_bytes(), b"Hidden");
    pdf.set_layer_visibility(layer.0, -1, None).unwrap();
    assert_eq!(hidden, render());
    let source = exreader_core::source::MemorySource::from_vec(bytes);
    let doc = PdfDocument::open_source(&source, "", &PdfOpenOptions::default(), None).unwrap();
    assert_eq!(
        doc.render(0, 1., &RenderOptions::default(), None).unwrap(),
        hidden
    );
    doc.set_layer_visibility(layer.0, 1, None).unwrap();
    assert_eq!(
        doc.render(0, 1., &RenderOptions::default(), None).unwrap(),
        shown
    );
    assert!(!doc.is_materialized());
    assert!(
        doc.materialize(None)
            .unwrap()
            .layer_visibility(layer.0)
            .unwrap()
    );
}
