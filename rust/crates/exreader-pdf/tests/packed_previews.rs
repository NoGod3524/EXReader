// SPDX-License-Identifier: MIT
//! Bilevel previews above the RGBA or full-sample limits.
use exreader_core::error::Status;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use flate2::{Compression, write::ZlibEncoder};
use lopdf::{Document, Stream, dictionary};
use std::io::Write as _;

fn draw(mut image: Stream, mask: bool) -> Result<[u8; 4], Status> {
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    if mask {
        let soft = pdf.add_object(image);
        image = Stream::new(
            dictionary! {"Type"=>"XObject","Subtype"=>"Image","Width"=>1,"Height"=>1,"ColorSpace"=>"DeviceRGB","BitsPerComponent"=>8,"SMask"=>soft},
            vec![0; 3],
        );
    }
    let obj = pdf.add_object(image);
    let contents = pdf.add_object(Stream::new(
        dictionary! {},
        b"q 4 0 0 4 0 0 cm /I Do Q".to_vec(),
    ));
    let page=pdf.add_object(dictionary!{"Type"=>"Page","Parent"=>tree,"MediaBox"=>vec![0.into(),0.into(),4.into(),4.into()],"Resources"=>dictionary!{"XObject"=>dictionary!{"I"=>obj}},"Contents"=>contents});
    pdf.objects.insert(
        tree,
        dictionary! {"Type"=>"Pages","Count"=>1,"Kids"=>vec![page.into()]}.into(),
    );
    let root = pdf.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
    pdf.trailer.set("Root", root);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    let doc = PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap();
    let bmp = doc
        .render(0, 1., &RenderOptions::default(), None)
        .map_err(|e| e.status)?;
    Ok(bmp.pixel_rgba(1, 1).unwrap())
}

#[test]
fn only_packed_gray_fax_can_cross_the_full_sample_limit() {
    // 8192 vertical-zero rows followed by the Group 4 end-of-block marker.
    let mut bits = vec![255; 1024];
    bits.extend([0, 16, 1]);
    let mut image = Stream::new(
        dictionary! {"Type"=>"XObject","Subtype"=>"Image","Width"=>8193,"Height"=>8192,"BitsPerComponent"=>1,"ColorSpace"=>"DeviceGray","Filter"=>"CCITTFaxDecode","DecodeParms"=>dictionary!{"K"=>-1,"Columns"=>8193,"Rows"=>8192},"Decode"=>vec![1.into(),0.into()]},
        bits,
    );
    assert_eq!(draw(image.clone(), false), Ok([0, 0, 0, 255]));
    image.dict.set("Interpolate", true);
    assert_eq!(draw(image.clone(), false), Err(Status::Limit));
    image.dict.set("Interpolate", false);
    image.dict.set("ColorSpace", "DeviceRGB");
    assert_eq!(draw(image, false), Err(Status::Limit));
}

#[test]
fn bit_mask_is_averaged_without_expanding_to_source_rgba() {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    for _ in 0..2049 {
        encoder.write_all(&[0xaa; 1024]).unwrap();
    }
    let mut mask = Stream::new(
        dictionary! {"Type"=>"XObject","Subtype"=>"Image","Width"=>8192,"Height"=>2049,"BitsPerComponent"=>1,"ColorSpace"=>"DeviceGray","Filter"=>"FlateDecode"},
        encoder.finish().unwrap(),
    );
    assert_eq!(draw(mask.clone(), true), Ok([127, 127, 127, 255]));
    mask.dict.set("Interpolate", true);
    assert_eq!(draw(mask.clone(), true), Err(Status::Limit));
    mask.dict.set("Interpolate", false);
    mask.content.pop();
    mask.dict
        .set("Length", i64::try_from(mask.content.len()).unwrap());
    assert_eq!(draw(mask, true), Err(Status::Format));
}
