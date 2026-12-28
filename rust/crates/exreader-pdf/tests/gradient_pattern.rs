// SPDX-License-Identifier: MIT

//! A large gradient pattern is painted from the sampled colors of the native
//! reader, so that its color functions do not run for every pixel.

use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use lopdf::{Document, Stream, dictionary};

#[test]
fn a_skewed_pattern_over_a_large_page_stays_within_the_color_budget() {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let pattern_id = doc.add_object(dictionary! {
        "PatternType" => 2i64,
        "Shading" => dictionary! {
            "ShadingType" => 2i64,
            "ColorSpace" => "DeviceGray",
            "Coords" => vec![0.into(), 0.into(), 600.into(), 599.into()],
            "Function" => dictionary! {
                "FunctionType" => 2i64,
                "Domain" => vec![0.into(), 1.into()],
                "C0" => vec![0.into()],
                "C1" => vec![1.into()],
                "N" => 1i64,
            },
        },
    });
    let content = b"/Pattern cs /P scn 0 0 600 600 re f".to_vec();
    let content_id = doc.add_object(Stream::new(dictionary! {}, content));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 600.into(), 600.into()],
        "Resources" => dictionary! { "Pattern" => dictionary! { "P" => pattern_id } },
        "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1i64 }.into(),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();

    let reader = PdfDocument::open_reader_memory(&bytes, &PdfOpenOptions::default(), None).unwrap();
    let bitmap = reader
        .render(0, 1., &RenderOptions::default(), None)
        .unwrap();
    // Black at the lower left, white at the upper right.
    let stride = bitmap.stride as usize;
    let gray = |x: usize, y: usize| bitmap.pixels[y * stride + x * 4];
    assert!(gray(0, 599) < 3 && gray(599, 0) > 252);
    assert!(gray(300, 300).abs_diff(128) < 3);
}
