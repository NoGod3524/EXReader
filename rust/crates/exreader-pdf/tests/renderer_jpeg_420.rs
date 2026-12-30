// SPDX-License-Identifier: MIT
//! Chroma sampling at interleaved JPEG block boundaries.
use exreader_core::bitmap::Bitmap;
use exreader_core::error::{Control, Result, Status};
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use lopdf::{Dictionary, Document, Object, Stream, dictionary};
use std::io::Write as _;

fn jpeg(side: u8) -> Vec<u8> {
    jpeg_scan(side, false)
}

fn adobe(mut data: Vec<u8>, transform: u8) -> Vec<u8> {
    let mut marker = *b"\xff\xee\x00\x0eAdobe\x00\x64\x00\x00\x00\x00\x00";
    marker[15] = transform;
    data.splice(2..2, marker);
    data
}

fn set_rgb_ids(data: &mut [u8]) {
    // Replace the component selectors in SOF and in every SOS, including
    // the single-component AC scans of a progressive JPEG.
    for pos in 0..data.len() - 1 {
        let (count, stride) = match data[pos..pos + 2] {
            [255, 0xc0 | 0xc2] => (pos + 9, 3),
            [255, 0xda] => (pos + 4, 2),
            _ => continue,
        };
        for i in 0..usize::from(data[count]) {
            let id = &mut data[count + 1 + i * stride];
            *id = b"RGB"[usize::from(*id - 1)];
        }
    }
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
    try_image(bytes, side, |_, image| {
        if raw {
            image.set("DecodeParms", dictionary! {"ColorTransform"=>0});
        }
    })
}

fn try_image(
    bytes: Vec<u8>,
    side: i64,
    configure: impl FnOnce(&mut Document, &mut Dictionary),
) -> Result<Bitmap> {
    render_controlled(bytes, side, configure, None)
}

fn render_controlled(
    bytes: Vec<u8>,
    side: i64,
    configure: impl FnOnce(&mut Document, &mut Dictionary),
    control: Option<&Control<'_>>,
) -> Result<Bitmap> {
    let mut pdf = Document::with_version("1.7");
    let mut image = dictionary! {
        "Type"=>"XObject", "Subtype"=>"Image", "ColorSpace"=>"DeviceRGB",
        "Filter"=>"DCTDecode", "Width"=>side, "Height"=>side, "BitsPerComponent"=>8,
    };
    configure(&mut pdf, &mut image);
    let image = pdf.add_object(Stream::new(image, bytes));
    let ops = format!("q {side} 0 0 {side} 0 0 cm /I Do Q");
    let resources = dictionary! {"XObject"=>dictionary!{"I"=>image}};
    render_page(pdf, side, resources, ops.into_bytes(), control)
}

fn render_page(
    mut pdf: Document,
    side: i64,
    resources: Dictionary,
    ops: Vec<u8>,
    control: Option<&Control<'_>>,
) -> Result<Bitmap> {
    let tree = pdf.new_object_id();
    let contents = pdf.add_object(Stream::new(dictionary! {}, ops));
    let page = pdf.add_object(dictionary! {
        "Type"=>"Page", "Parent"=>tree, "MediaBox"=>vec![0.into(),0.into(),side.into(),side.into()],
        "Resources"=>resources, "Contents"=>contents,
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
    doc.render(0, 1., &RenderOptions::default(), control)
}

#[test]
fn large_restart_scan_matches_controlled_serial_rgb_and_rgba() {
    // The odd final MCU is only one pixel wide and high. Alternate a
    // luma coefficient with a Cb coefficient at every MCU row so each
    // possible band boundary has to read a different neighbour.
    let side = 1025u16;
    let mut data = jpeg_scan(17, true);
    let sof = data.windows(2).position(|w| w == [255, 0xc0]).unwrap();
    data[sof + 5..sof + 7].copy_from_slice(&side.to_be_bytes());
    data[sof + 7..sof + 9].copy_from_slice(&side.to_be_bytes());
    let scan = data.windows(2).position(|w| w == [255, 0xda]).unwrap();
    data.truncate(scan + 14);
    let units = side.div_ceil(16);
    for unit in 0..units * units {
        if unit > 0 {
            data.extend([255, 0xd0 + ((unit - 1) % 8) as u8]);
        }
        if (unit / units).is_multiple_of(2) {
            data.extend([0x3f, 0, 0, 0x7f]);
        } else {
            // Four initial zero luma blocks use 12 bits before Cb.
            data.extend([0, 3, 0xf0, 0x7f]);
        }
    }
    data.extend([255, 0xd9]);
    let side = i64::from(side);
    let serial = render_controlled(
        data.clone(),
        side,
        |_, _| {},
        Some(&Control::with_cancel(&|| false)),
    )
    .unwrap();
    assert_ne!(serial.pixel_rgba(0, 0), serial.pixel_rgba(0, 16));
    let packed = render(data.clone(), side, false);
    let rgb = try_image(data, side, |_, image| {
        let decode = [0, 1, 0, 1, 0, 1].map(Object::Integer);
        image.set("Decode", decode.to_vec());
    })
    .unwrap();
    for (path, other) in [("packed", packed), ("RGB", rgb)] {
        assert_eq!(other.pixels.len(), serial.pixels.len());
        let mismatch = other
            .pixels
            .iter()
            .zip(&serial.pixels)
            .position(|(a, b)| a != b);
        assert_eq!(mismatch, None, "{path} first differing byte");
    }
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
fn complete_entropy_units_preserve_idct_with_marker_variations() {
    let jpeg = jpeg_scan(17, true);
    let expected = render(jpeg.clone(), 17, false);
    let mut renumbered = jpeg.clone();
    let restart = jpeg.windows(2).position(|w| w == [255, 0xd0]).unwrap();
    renumbered[restart + 1] = 0xd7;
    assert_eq!(render(renumbered, 17, false).pixels, expected.pixels);
    let scan = &jpeg[..jpeg.len() - 2];
    for ending in [
        &[][..],
        &[255],
        &[255, 0xd0],
        &[0, 255, 0xd9],
        &[255, 0xd9, 0],
    ] {
        let data = [scan, ending].concat();
        assert_eq!(render(data, 17, false).pixels, expected.pixels);
    }
}

#[test]
fn eoi_inside_the_final_prefetch_preserves_available_coefficients() {
    for side in [17, 35] {
        let jpeg = jpeg_scan(side, true);
        let expected = render(jpeg.clone(), i64::from(side), false);
        for lost in 1..=4 {
            let mut shorter = jpeg.clone();
            shorter.drain(jpeg.len() - 2 - lost..jpeg.len() - 2);
            let actual = render(shorter, i64::from(side), false);
            let mut reference = expected.clone();
            if lost == 4 {
                // All bits of the last MCU are missing. A zero difference
                // and EOB after a restart produce a neutral block.
                let start = u32::from((side - 1) / 16) * 16;
                for y in start..u32::from(side) {
                    for x in start..u32::from(side) {
                        let at = (y * reference.stride + x * 4) as usize;
                        reference.pixels[at..at + 4].copy_from_slice(&[128, 128, 128, 255]);
                    }
                }
            }
            assert_eq!(actual.pixels, reference.pixels);
        }
    }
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
fn rgb_ids_and_jfif_control_color_conversion_after_transform_validation() {
    assert_eq!(
        try_render(jpeg(17), 17, true).unwrap_err().status,
        Status::Format
    );
    assert_eq!(
        try_render(adobe(jpeg(17), 1), 17, true).unwrap_err().status,
        Status::Format
    );
    let expected = render(jpeg(17), 17, false);
    for raw in [false, true] {
        let jfif = render(adobe(jpeg(17), 0), 17, raw);
        assert_eq!(jfif.pixels, expected.pixels);
    }

    // Turn the JFIF APP0 into an unrelated APP1. With Adobe transform 0
    // the planes now represent R, G and B directly.
    let mut data = jpeg(17);
    data[3] = 0xe1;
    let raw = render(adobe(data, 0), 17, true);
    assert_eq!(raw.pixel_rgba(16, 0), Some([128, 130, 128, 255]));

    // Explicit R,G,B component IDs take precedence even with JFIF.
    let mut rgb = jpeg(17);
    set_rgb_ids(&mut rgb);
    assert_eq!(render(rgb, 17, false).pixels, raw.pixels);
}

#[test]
fn unsubsampled_progressive_images_keep_their_decoder() {
    let baseline = include_bytes!("../../../../tests/fixtures/pdf-images/baseline.jpg");
    let progressive = include_bytes!("../../../../tests/fixtures/pdf-images/progressive.jpg");
    let a = render(baseline.to_vec(), 16, false);
    let b = render(progressive.to_vec(), 16, false);
    assert_eq!(a.pixel_rgba(0, 0), Some([254, 0, 0, 255]));
    assert_eq!(a.pixels, b.pixels);
    for source in [baseline.as_slice(), progressive.as_slice()] {
        let jfif = render(adobe(source.to_vec(), 0), 16, true);
        assert_eq!(jfif.pixels, a.pixels);
        let mut rgb = source.to_vec();
        set_rgb_ids(&mut rgb);
        let direct = render(rgb, 16, false);
        assert_eq!(direct.pixel_rgba(0, 0), Some([76, 85, 255, 255]));
    }
}

#[test]
fn jpeg_decode_parameters_resolve_indirect_entries_and_preserve_nulls() {
    let expected = render(jpeg(17), 17, false);
    let image = try_image(adobe(jpeg(17), 1), 17, |pdf, image| {
        let transform = pdf.add_object(Object::Integer(1));
        let params = pdf.add_object(dictionary! {"ColorTransform"=>transform});
        let array = pdf.add_object(Object::Array(vec![params.into()]));
        image.set("DecodeParms", array);
    })
    .unwrap();
    assert_eq!(image.pixels, expected.pixels);
    for params in [
        Object::Null,
        Object::Array(vec![Object::Null]),
        Object::Dictionary(dictionary! {"ColorTransform"=>Object::Null}),
    ] {
        let bitmap = try_image(jpeg(17), 17, |_, image| image.set("DecodeParms", params)).unwrap();
        assert_eq!(bitmap.pixels, expected.pixels);
    }
    for transform in [
        Object::Integer(-1),
        Object::Integer(2),
        Object::Real(0.5),
        Object::Boolean(true),
    ] {
        let err = try_image(adobe(jpeg(17), 0), 17, |_, image| {
            image.set("DecodeParms", dictionary! {"ColorTransform"=>transform});
        })
        .unwrap_err();
        assert_eq!(err.status, Status::Format);
    }
    for bits in [1, 2, 4, 12, 16] {
        let err =
            try_image(jpeg(17), 17, |_, image| image.set("BitsPerComponent", bits)).unwrap_err();
        assert_eq!(err.status, Status::Format);
    }
}

#[test]
fn cmyk_and_ycck_require_the_corresponding_adobe_marker() {
    let cmyk = include_bytes!("../../../../tests/fixtures/pdf-images/cmyk.jpg");
    let ycck = include_bytes!("../../../../tests/fixtures/pdf-images/ycck.jpg");
    for (data, valid) in [(cmyk.as_slice(), 0), (ycck.as_slice(), 1)] {
        let marker = data.windows(6).position(|w| w == b"Adobe\0").unwrap() + 11;
        for invalid in [1, 3] {
            let mut bytes = data.to_vec();
            bytes[marker] = invalid;
            let err = try_image(bytes, 17, |_, image| {
                image.set("Height", 9);
                image.set("ColorSpace", "DeviceCMYK");
            })
            .unwrap_err();
            assert_eq!(err.status, Status::Format);
        }
        for transform in [0, 1, 2] {
            let result = try_image(data.to_vec(), 17, |_, image| {
                image.set("Height", 9);
                image.set("ColorSpace", "DeviceCMYK");
                image.set("DecodeParms", dictionary! {"ColorTransform"=>transform});
            });
            if transform == valid {
                result.unwrap();
            } else {
                assert_eq!(result.unwrap_err().status, Status::Format);
            }
        }
    }
}

#[test]
fn explicit_ycck_uses_the_native_display_preview_after_pdf_decode() {
    let cmyk = include_bytes!("../../../../tests/fixtures/pdf-images/cmyk.jpg");
    let ycck = include_bytes!("../../../../tests/fixtures/pdf-images/ycck.jpg");
    for (source, normal, reversed) in [
        (cmyk.as_slice(), [57, 52, 63, 255], [56, 70, 47, 255]),
        (ycck.as_slice(), [8, 15, 19, 255], [199, 160, 127, 255]),
    ] {
        let mut data = source.to_vec();
        let marker = data.windows(6).position(|w| w == b"Adobe\0").unwrap() + 11;
        data[marker] = 2;
        for (reverse, expected) in [(false, normal), (true, reversed)] {
            let bitmap = try_image(data.clone(), 17, |_, image| {
                image.set("Height", 9);
                image.set("ColorSpace", "DeviceCMYK");
                image.set("DecodeParms", dictionary! {"ColorTransform"=>1});
                if reverse {
                    let values = [1, 0, 1, 0, 1, 0, 1, 0].map(Object::Integer);
                    image.set("Decode", values.to_vec());
                }
            })
            .unwrap();
            assert_eq!(bitmap.pixel_rgba(0, 0), Some(expected));
        }
    }
    let mut ops = b"q 17 0 0 17 0 0 cm BI /W 17 /H 9 /BPC 8 /CS /CMYK /F /DCT /DP << /ColorTransform 1 >> ID ".to_vec();
    ops.extend_from_slice(ycck);
    ops.extend_from_slice(b" EI Q");
    let inline = render_page(Document::with_version("1.7"), 17, dictionary! {}, ops, None).unwrap();
    assert_eq!(inline.pixel_rgba(0, 0), Some([8, 15, 19, 255]));
}

#[test]
fn inline_dct_abbreviations_and_wrappers_keep_only_final_transform() {
    let inline = |bytes: &[u8], params: &str| {
        let mut ops =
            format!("q 17 0 0 17 0 0 cm BI /W 17 /H 17 /BPC 8 /CS /RGB {params} ID ").into_bytes();
        ops.extend(bytes);
        ops.extend(b" EI Q");
        render_page(Document::with_version("1.7"), 17, dictionary! {}, ops, None)
    };
    let data = adobe(jpeg(17), 0);
    let expected = render(jpeg(17), 17, false);
    for params in [
        "/F /DCT /DP << /ColorTransform 0 >>",
        "/Filter [/DCTDecode] /DecodeParms [<< /ColorTransform 0 >>]",
        "/F /DCT /DP [null]",
        "/F /DCT /DP << /ColorTransform null >>",
    ] {
        assert_eq!(inline(&data, params).unwrap().pixels, expected.pixels);
    }
    for params in [
        "/F /DCT /DP << /ColorTransform 1 >>",
        "/F /DCT /DP << /ColorTransform 0.0 >>",
        "/F /DCT /DP << /ColorTransform 2 0 R >>",
        "/F /DCT /DP [null null]",
        "/F /DCT /DP []",
    ] {
        assert_eq!(inline(&data, params).unwrap_err().status, Status::Format);
    }
    let mut hex = Vec::new();
    for byte in &data {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex.push(b'>');
    let wrapped = "/F [/AHx /DCT] /DP [null << /ColorTransform 0 >>]";
    assert_eq!(inline(&hex, wrapped).unwrap().pixels, expected.pixels);
    let mismatch = "/F [/AHx /DCT] /DP [null << /ColorTransform 1 >>]";
    assert_eq!(inline(&hex, mismatch).unwrap_err().status, Status::Format);
}
