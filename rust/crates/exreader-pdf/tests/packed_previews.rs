// SPDX-License-Identifier: MIT
//! Bilevel preview placement and handling above the full-sample limits.
use exreader_core::error::Status;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use flate2::{Compression, write::ZlibEncoder};
use lopdf::{Document, Stream, dictionary};
use std::io::Write as _;

fn draw(image: Stream, mask: bool) -> Result<[u8; 4], Status> {
    draw_placements(image, mask.then_some("SMask"), "4 0 0 4 0 0", None)
}

fn draw_placements(
    mut image: Stream,
    mask: Option<&str>,
    matrix: &str,
    first: Option<&str>,
) -> Result<[u8; 4], Status> {
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    if let Some(key) = mask {
        let mask = pdf.add_object(image);
        image = Stream::new(
            dictionary! {"Type"=>"XObject","Subtype"=>"Image","Width"=>1,"Height"=>1,"ColorSpace"=>"DeviceRGB","BitsPerComponent"=>8},
            vec![0; 3],
        );
        image.dict.set(key, mask);
    }
    let obj = pdf.add_object(image);
    let paint = |ctm: &str| format!("q {ctm} cm /I Do Q\n");
    let mut commands = first.map(paint).unwrap_or_default();
    commands.push_str(&paint(matrix));
    let contents = pdf.add_object(Stream::new(dictionary! {}, commands.into_bytes()));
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
fn a_repeated_bilevel_scan_uses_the_grid_of_each_placement() {
    // The first placement touches the page at its right edge. Both
    // axes have length five, but only the second placement is aligned.
    let rotated = "3 4 -4 3 7 0";
    let aligned = "5 0 0 5 0 0";
    let mut image = Stream::new(
        dictionary! {"Type"=>"XObject","Subtype"=>"Image","Width"=>15,"Height"=>15,"BitsPerComponent"=>1,"ColorSpace"=>"DeviceGray"},
        [0x49, 0x24].repeat(15),
    );
    // Every third column is white. Four point samples miss them all.
    for first in [None, Some(rotated)] {
        assert_eq!(
            draw_placements(image.clone(), None, aligned, first),
            Ok([85, 85, 85, 255])
        );
    }
    image.dict.set("Interpolate", true);
    for first in [None, Some(rotated)] {
        assert_eq!(
            draw_placements(image.clone(), None, aligned, first),
            Ok([64, 64, 64, 255])
        );
    }
}

#[test]
fn equal_axis_lengths_can_cross_the_scan_reduction_threshold() {
    let image = Stream::new(
        dictionary! {"Type"=>"XObject","Subtype"=>"Image","Width"=>7,"Height"=>6,"BitsPerComponent"=>1,"ColorSpace"=>"DeviceGray"},
        vec![0x30; 6],
    );
    // Rounded widths five and four lie on opposite sides of 7 / 1.5.
    let aligned = "4.25 0 0 4 0 0";
    for first in [None, Some("4.25 0 0 4 3.375 0")] {
        assert_eq!(
            draw_placements(image.clone(), None, aligned, first),
            Ok([219, 219, 219, 255])
        );
    }
}

#[test]
fn a_repeated_rgb_image_tracks_its_packed_mask_grid() {
    // Only the first fifth of this mask has set bits. The aligned second
    // draw snaps x=0.49 to zero, so column one sees only zero bits.
    let mut row = [0; 1025];
    row[..204].fill(255);
    row[204] = 0xfe;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(&row.repeat(15)).unwrap();
    let mask = Stream::new(
        dictionary! {"Type"=>"XObject","Subtype"=>"Image","Width"=>8195,"Height"=>15,"BitsPerComponent"=>1,"ColorSpace"=>"DeviceGray","Filter"=>"FlateDecode"},
        encoder.finish().unwrap(),
    );
    let mut stencil = mask.clone();
    stencil.dict.remove(b"ColorSpace");
    stencil.dict.set("ImageMask", true);
    let aligned = "5 0 0 5 0.49 0";
    for first in [None, Some("3 4 -4 3 7 0")] {
        assert_eq!(
            draw_placements(mask.clone(), Some("SMask"), aligned, first),
            Ok([255; 4])
        );
        assert_eq!(
            draw_placements(stencil.clone(), Some("Mask"), aligned, first),
            Ok([0, 0, 0, 255])
        );
    }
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
