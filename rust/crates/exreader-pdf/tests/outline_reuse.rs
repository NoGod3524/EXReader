// SPDX-License-Identifier: MIT
//! Compare a cacheable indirect font with an uncached inline dictionary.
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use lopdf::{Document, Stream, dictionary};

fn draw(indirect: bool, face: &str) -> Vec<u8> {
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    let desc = dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>face,"Encoding"=>"WinAnsiEncoding"};
    let font = if indirect {
        lopdf::Object::Reference(pdf.add_object(desc))
    } else {
        desc.into()
    };
    let contents = pdf.add_object(Stream::new(
        dictionary! {},
        br"BT /F 18 Tf 4 10 Td (AV) Tj (AV) Tj /F 12 Tf <004156> Tj 0 1 -1 0 90 8 Tm (AV) Tj ET"
            .to_vec(),
    ));
    let page = pdf.add_object(dictionary! {"Type"=>"Page","Parent"=>tree,
    "MediaBox"=>vec![0.into(),0.into(),100.into(),44.into()],
    "Resources"=>dictionary!{"Font"=>dictionary!{"F"=>font}},"Contents"=>contents});
    pdf.objects.insert(
        tree,
        dictionary! {"Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1}.into(),
    );
    let root = pdf.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
    pdf.trailer.set("Root", root);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    let doc = PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap();
    doc.render(0, 1., &RenderOptions::default(), None)
        .unwrap()
        .pixels
}

#[test]
fn standard_faces_preserve_distinct_ink_under_scale_and_rotation() {
    let sans = draw(true, "Helvetica");
    let serif = draw(true, "Times-Roman");
    assert_eq!(sans, draw(false, "Helvetica"));
    assert_eq!(serif, draw(false, "Times-Roman"));
    assert_ne!(sans, serif);
    assert!(sans.contains(&0));
}
