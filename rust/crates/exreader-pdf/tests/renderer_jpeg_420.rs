// SPDX-License-Identifier: MIT
//! Chroma sampling at interleaved JPEG block boundaries.
use exreader_core::bitmap::Bitmap;
use exreader_core::error::{Result, Status};
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use lopdf::{Document, Stream, dictionary};

fn jpeg(side: u8) -> Vec<u8> {
    jpeg_scan(side, false)
}

fn jpeg_scan(side: u8, ac: bool) -> Vec<u8> {
    let mut jpeg = vec![0xff, 0xd8];
    let mut marker = |id: u8, data: &[u8]| {
        jpeg.extend([0xff, id]);
        jpeg.extend(u16::try_from(data.len() + 2).unwrap().to_be_bytes());
        jpeg.extend(data);
    };
    marker(0xe0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
    let mut quant = [8; 65];
    quant[0] = 0;
    if ac {
        quant[2] = 4;
    }
    marker(0xdb, &quant);
    marker(
        0xc0,
        &[8, 0, side, 0, side, 3, 1, 0x22, 0, 2, 0x11, 0, 3, 0x11, 0],
    );
    if ac {
        // DC zero is 0. AC EOB is 00 and (zero run, category 5) is 01.
        let mut tables = vec![0; 18];
        tables[1] = 1;
        tables.extend([0x10, 0, 2]);
        tables.extend([0; 14]);
        tables.extend([0, 5]);
        marker(0xc4, &tables);
        marker(0xdd, &[0, 1]);
        marker(0xda, &[3, 1, 0, 2, 0, 3, 0, 0, 63, 0]);
        // One horizontal luma coefficient +31 per MCU, then five flat
        // blocks. Restart after each unit, including the partial right edge.
        let units = side.div_ceil(16).pow(2);
        for unit in 0..units {
            if unit > 0 {
                jpeg.extend([0xff, 0xd0 + (unit - 1) % 8]);
            }
            jpeg.extend([0x3f, 0, 0, 0x7f]);
        }
        jpeg.extend([0xff, 0xd9]);
        return jpeg;
    }
    // DC differences of category 0..3 have three-bit codes. The only
    // AC symbol is a one-bit EOB. All four MCUs have flat luma and Cr.
    let mut tables = vec![0; 17];
    tables[3] = 4;
    tables.extend([0, 1, 2, 3, 0x10, 1]);
    tables.extend([0; 16]);
    marker(0xc4, &tables);
    marker(0xda, &[3, 1, 0, 2, 0, 3, 0, 0, 63, 0]);
    if side == 1 {
        jpeg.extend([0; 3]);
    } else {
        // Cb DC differences 0, +2, +4, -2 give the four quadrants
        // values of 128, 130, 134, 132 in reading order.
        jpeg.extend([0, 0, 0, 0, 0, 0x50, 0, 0, 0x1c, 0, 0, 2, 0x41]);
    }
    jpeg.extend([0xff, 0xd9]);
    jpeg
}

fn render(bytes: Vec<u8>, side: i64, raw: bool) -> Bitmap {
    try_render(bytes, side, raw).unwrap()
}

fn try_render(bytes: Vec<u8>, side: i64, raw: bool) -> Result<Bitmap> {
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    let mut image = dictionary! {
        "Type"=>"XObject", "Subtype"=>"Image", "ColorSpace"=>"DeviceRGB",
        "Filter"=>"DCTDecode", "Width"=>side, "Height"=>side, "BitsPerComponent"=>8,
    };
    if raw {
        image.set("DecodeParms", dictionary! {"ColorTransform"=>0});
    }
    let image = pdf.add_object(Stream::new(image, bytes));
    let ops = format!("q {side} 0 0 {side} 0 0 cm /I Do Q");
    let contents = pdf.add_object(Stream::new(dictionary! {}, ops.into_bytes()));
    let page = pdf.add_object(dictionary! {
        "Type"=>"Page", "Parent"=>tree, "MediaBox"=>vec![0.into(),0.into(),side.into(),side.into()],
        "Resources"=>dictionary!{"XObject"=>dictionary!{"I"=>image}}, "Contents"=>contents,
    });
    pdf.objects.insert(
        tree,
        dictionary! {
            "Type"=>"Pages", "Kids"=>vec![page.into()], "Count"=>1,
        }
        .into(),
    );
    let root = pdf.add_object(dictionary! {"Type"=>"Catalog", "Pages"=>tree});
    pdf.trailer.set("Root", root);
    let mut data = Vec::new();
    pdf.save_to(&mut data).unwrap();
    let doc = PdfDocument::open_reader_memory(&data, &PdfOpenOptions::default(), None)?;
    doc.render(0, 1., &RenderOptions::default(), None)
}

#[test]
fn baseline_idct_preserves_half_level_ties_and_restart_boundaries() {
    let bytes = jpeg_scan(17, true);
    let image = render(bytes.clone(), 17, false);
    // A coefficient of 31 * 4 crosses the half-level threshold in the
    // native 12-bit transform at the two ends of the first luma block.
    for (x, v) in [150, 146, 140, 132, 124, 116, 110, 106]
        .into_iter()
        .enumerate()
    {
        for y in [0, 7, 16] {
            assert_eq!(image.pixel_rgba(x as u32, y), Some([v, v, v, 255]));
        }
    }
    assert_eq!(image.pixel_rgba(8, 0), Some([128, 128, 128, 255]));
    assert_eq!(image.pixel_rgba(16, 16), Some([150, 150, 150, 255]));
    assert_eq!(
        try_render(bytes, 16, false).unwrap_err().status,
        Status::Format
    );
}

#[test]
fn chroma_ties_round_up_in_odd_and_even_columns() {
    for side in [17, 18, 19] {
        let bitmap = render(jpeg(side), i64::from(side), false);
        // 3/4 * 128 + 1/4 * 130 = 128.5, hence Cb = 129.
        assert_eq!(bitmap.pixel_rgba(15, 0), Some([128, 128, 130, 255]));
        assert_eq!(bitmap.pixel_rgba(16, 0), Some([128, 127, 132, 255]));
        for x in [12, 13, 14] {
            assert_eq!(bitmap.pixel_rgba(x, 15), Some([128, 127, 132, 255]));
            assert_eq!(bitmap.pixel_rgba(x, 16), Some([128, 126, 137, 255]));
        }
        let end = u32::from(side - 1);
        assert_eq!(bitmap.pixel_rgba(end, end), Some([128, 127, 135, 255]));
    }
    let single = render(jpeg(1), 1, false);
    assert_eq!(single.pixel_rgba(0, 0), Some([128, 128, 128, 255]));
}

#[test]
fn raw_components_and_unsubsampled_progressive_images_keep_their_decoder() {
    let raw = render(jpeg(17), 17, true);
    assert_eq!(raw.pixel_rgba(16, 0), Some([128, 130, 128, 255]));
    let baseline = include_bytes!("../../../../tests/fixtures/pdf-images/baseline.jpg");
    let progressive = include_bytes!("../../../../tests/fixtures/pdf-images/progressive.jpg");
    let a = render(baseline.to_vec(), 16, false);
    let b = render(progressive.to_vec(), 16, false);
    assert_eq!(a.pixel_rgba(0, 0), Some([254, 0, 0, 255]));
    assert_eq!(a.pixels, b.pixels);
}
