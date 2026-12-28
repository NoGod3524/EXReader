// SPDX-License-Identifier: MIT

//! Text of fonts which the file does not embed is read through their
//! predefined CMap, also for characters outside of the Adobe collection.

use exreader_core::fixed::FixedDocument;
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use lopdf::{Document, Object, Stream, dictionary};

fn page(encoding: &str, ordering: &str, text: &str) -> PdfDocument {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let child = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "CIDFontType0",
        "BaseFont" => "STSong-Light",
        "CIDSystemInfo" => dictionary! {
            "Registry" => Object::string_literal("Adobe"),
            "Ordering" => Object::string_literal(ordering),
            "Supplement" => 0,
        },
        "DW" => 1000,
    });
    let font = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type0",
        "BaseFont" => "STSong-Light",
        "Encoding" => encoding,
        "DescendantFonts" => vec![child.into()],
    });
    let codes: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
    let mut content = b"BT /F 10 Tf 20 50 Td <".to_vec();
    content.extend(
        codes
            .iter()
            .flat_map(|byte| format!("{byte:02x}").into_bytes()),
    );
    content.extend(b"> Tj ET");
    let content_id = doc.add_object(Stream::new(dictionary! {}, content));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 100.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F" => font } },
        "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 }.into(),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap()
}

#[test]
fn every_two_byte_code_is_one_character_and_one_advance() {
    // Latin-1 characters are missing from most of the collections.
    let text = "a\u{a9}\u{b7}\u{d7}\u{ab}b\u{4e2d}";
    for (encoding, ordering) in [
        ("UniGB-UCS2-H", "GB1"),
        ("UniCNS-UCS2-H", "CNS1"),
        ("UniJIS-UCS2-H", "Japan1"),
        ("UniKS-UCS2-H", "Korea1"),
    ] {
        let layer = page(encoding, ordering, text).load_text(0, None).unwrap();
        assert_eq!(layer.as_str(), text, "{encoding}");
        let left: Vec<f64> = layer.regions().iter().map(|r| r.quad[0].round()).collect();
        assert_eq!(left, [20., 30., 40., 50., 60., 70., 80.], "{encoding}");
    }
}
