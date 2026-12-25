// SPDX-License-Identifier: MIT
//! Vertical Type 0 ink selection, independent of the text extraction layer.
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use lopdf::{Document, Object, Stream, dictionary};

fn painted_pixels(gid: u16, width: Option<i64>) -> usize {
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    let ttf = include_bytes!("../../../../tests/fixtures/fonts/primary.ttf");
    let program = pdf.add_object(Stream::new(dictionary! {}, ttf.to_vec()));
    let descriptor = pdf.add_object(dictionary! {
        "Type" => "FontDescriptor", "FontName" => "Primary", "FontFile2" => program,
        "FontBBox" => vec![0.into(),(-200).into(),1000.into(),1000.into()],
        "Ascent" => 800, "Descent" => -200, "Flags" => 4,
    });
    let mut map = vec![0; 10];
    map.extend_from_slice(&gid.to_be_bytes());
    let mapping = pdf.add_object(Stream::new(dictionary! {}, map));
    let mut cid = dictionary! {
        "Type"=>"Font", "Subtype"=>"CIDFontType2", "BaseFont"=>"Primary",
        "FontDescriptor"=>descriptor, "CIDToGIDMap"=>mapping,
        "CIDSystemInfo"=>dictionary!{"Registry"=>Object::string_literal("Adobe"),"Ordering"=>Object::string_literal("Identity"),"Supplement"=>0},
        "W2"=>vec![5.into(),5.into(),(-1000).into(),250.into(),800.into()],
    };
    if let Some(w) = width {
        cid.set("W", vec![Object::from(5), 5.into(), w.into()]);
    }
    let descendant = pdf.add_object(cid);
    let font = pdf.add_object(dictionary! {
        "Type"=>"Font","Subtype"=>"Type0","Encoding"=>"Identity-V","BaseFont"=>"Primary",
        "DescendantFonts"=>vec![descendant.into()],
    });
    let contents = pdf.add_object(Stream::new(
        dictionary! {},
        b"BT /F 20 Tf 20 30 Td <0005> Tj ET".to_vec(),
    ));
    let page = pdf.add_object(dictionary! {
        "Type"=>"Page", "Parent"=>tree, "MediaBox"=>vec![0.into(),0.into(),64.into(),64.into()],
        "Resources"=>dictionary!{"Font"=>dictionary!{"F"=>font}}, "Contents"=>contents,
    });
    pdf.objects.insert(
        tree,
        dictionary! {"Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1}.into(),
    );
    let root = pdf.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
    pdf.trailer.set("Root", root);
    let mut bytes = vec![];
    pdf.save_to(&mut bytes).unwrap();
    let doc = PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap();
    let image = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
    image
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] < 128)
        .count()
}

#[test]
fn missing_glyph_uses_notdef_but_valid_blank_stays_blank() {
    // This face has a rectangular .notdef and an empty space.
    let notdef = painted_pixels(0, None);
    assert!(notdef > 0);
    assert_eq!(painted_pixels(u16::MAX, Some(750)), notdef);
    assert_eq!(painted_pixels(1, Some(750)), 0);
}

#[test]
fn declared_horizontal_width_fits_vertical_ink() {
    // The rectangular glyph has a 500-unit advance. An implicit DW
    // does not stretch it, even when the writing direction is vertical.
    let natural = painted_pixels(2, None);
    assert!(natural > 0);
    assert_eq!(painted_pixels(2, Some(500)), natural);
    assert_eq!(painted_pixels(2, Some(750)), natural * 3 / 2);
}
