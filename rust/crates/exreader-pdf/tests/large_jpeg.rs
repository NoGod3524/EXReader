// SPDX-License-Identifier: MIT
//! An oversized DCT image may be reduced without allocating a full canvas.
use exreader_core::error::Status;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use std::io::Write as _;

fn zero_bits(bytes: &mut Vec<u8>, bits: usize) {
    bytes.resize(bytes.len() + bits / 8, 0);
    if !bits.is_multiple_of(8) {
        bytes.push(255 >> (bits % 8));
    }
}

// One DC category and an AC end-of-block code, both one zero bit.
// All-zero 8x8 coefficients reconstruct the neutral sample 128.
fn neutral(width: u16, height: u16, frame: u8) -> Vec<u8> {
    let mut bytes = vec![255, 216, 255, 219, 0, 67, 0];
    bytes.extend([1; 64]);
    bytes.extend([255, frame, 0, 17, 8]);
    bytes.extend(height.to_be_bytes());
    bytes.extend(width.to_be_bytes());
    bytes.extend([3, 1, 17, 0, 2, 17, 0, 3, 17, 0]);
    for index in [0, 16] {
        bytes.extend([255, 196, 0, 20, index, 1]);
        bytes.extend([0; 16]);
    }
    bytes.extend([255, 218, 0, 12, 3, 1, 0, 2, 0, 3, 0, 0, 63, 0]);
    let bits = usize::from(width).div_ceil(8) * usize::from(height).div_ceil(8) * 6;
    zero_bits(&mut bytes, bits);
    bytes.extend([255, 217]);
    bytes
}

// One interleaved DC scan and optionally one AC scan per component.
fn progressive(width: u16, height: u16, with_ac: bool) -> Vec<u8> {
    let mut data = neutral(width, height, 0xc2);
    let sos = data.windows(2).position(|w| w == [255, 218]).unwrap();
    data[sos + 12] = 0;
    data.truncate(sos + 14);
    let blocks = usize::from(width).div_ceil(8) * usize::from(height).div_ceil(8);
    zero_bits(&mut data, 3 * blocks);
    if with_ac {
        for id in 1..=3 {
            data.extend([255, 218, 0, 8, 1, id, 0, 1, 63, 0]);
            zero_bits(&mut data, blocks);
        }
    }
    data.extend([255, 217]);
    data
}

fn image_pdf(data: &[u8], width: u32, height: u32, space: &str, extra: &str) -> Vec<u8> {
    let content = b"q 4 0 0 4 0 0 cm /I Do Q";
    let mut image=format!("<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /BitsPerComponent 8 /ColorSpace /{space} /Filter /DCTDecode {extra} /Length {} >>\nstream\n",data.len()).into_bytes();
    image.extend_from_slice(data);
    image.extend_from_slice(b"\nendstream");
    let objects = [
        b"<</Type/Catalog/Pages 2 0 R>>".to_vec(),
        b"<</Type/Pages/Count 1/Kids [3 0 R]>>".to_vec(),
        b"<</Type/Page/Parent 2 0 R/MediaBox [0 0 4 4]/Resources <</XObject <</I 5 0 R>>>> /Contents 4 0 R>>".to_vec(),
        [format!("<</Length {}>>\nstream\n",content.len()).as_bytes(),content.as_slice(),b"\nendstream"].concat(),
        image,
    ];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut xref = b"xref\n0 6\n0000000000 65535 f \n".to_vec();
    for (index, object) in objects.iter().enumerate() {
        writeln!(xref, "{:010} 00000 n ", bytes.len()).unwrap();
        writeln!(bytes, "{} 0 obj", index + 1).unwrap();
        bytes.extend_from_slice(object);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let pos = bytes.len();
    bytes.extend_from_slice(&xref);
    writeln!(
        bytes,
        "trailer\n<</Root 1 0 R/Size 6>>\nstartxref\n{pos}\n%%EOF"
    )
    .unwrap();
    bytes
}

fn document(data: &[u8], width: u32, height: u32, space: &str, extra: &str) -> PdfDocument {
    let bytes = image_pdf(data, width, height, space, extra);
    PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap()
}

fn reader(data: &[u8], width: u32, height: u32) -> PdfDocument {
    let bytes = image_pdf(data, width, height, "DeviceRGB", "");
    PdfDocument::open_reader_memory(&bytes, &PdfOpenOptions::default(), None).unwrap()
}

#[test]
fn non_multiple_rgb_scanlines_include_the_last_row_and_column() {
    let data = neutral(8193, 9, 192);
    let doc = document(&data, 8193, 9, "DeviceRGB", "");
    let im = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
    for y in 0..4 {
        for x in 0..4 {
            assert_eq!(im.pixel_rgba(x, y), Some([128, 128, 128, 255]));
        }
    }
}

#[test]
fn oversized_streams_reject_buffered_or_inconsistent_layouts() {
    let data = neutral(8193, 9, 192);
    let progressive = neutral(8193, 9, 194);
    let reject = |doc: PdfDocument, status| {
        let err = doc
            .render(0, 1., &RenderOptions::default(), None)
            .unwrap_err();
        assert_eq!(err.status, status);
    };
    reject(
        document(&progressive, 8193, 9, "DeviceRGB", ""),
        Status::Limit,
    );
    reject(document(&data, 8193, 9, "DeviceGray", ""), Status::Limit);
    reject(document(&data, 8193, 10, "DeviceRGB", ""), Status::Format);
    reject(document(&data, 16385, 9, "DeviceRGB", ""), Status::Limit);
    reject(
        document(&data, 10000, 10000, "DeviceRGB", ""),
        Status::Limit,
    );
    reject(
        document(&data[..data.len() - 2], 8193, 9, "DeviceRGB", ""),
        Status::Format,
    );
    reject(
        document(
            &data,
            8193,
            9,
            "DeviceRGB",
            "/DecodeParms << /ColorTransform 1 >>",
        ),
        Status::Format,
    );
}

#[test]
fn reader_checks_dimensions_and_progressive_scan_before_preview_limits() {
    let reject = |doc: PdfDocument| {
        doc.render(0, 1., &RenderOptions::default(), None)
            .unwrap_err()
            .status
    };
    let baseline = neutral(8193, 9, 0xc0);
    assert_eq!(reject(reader(&baseline, 10_000, 10_000)), Status::Format);

    // A sequential scan under SOF2 illegally mixes DC and AC.
    let mixed = neutral(8193, 9, 0xc2);
    assert_eq!(reject(reader(&mixed, 8193, 9)), Status::Format);

    let wide = progressive(8193, 9, true);
    assert_eq!(
        reject(document(&wide, 8193, 9, "DeviceRGB", "")),
        Status::Limit
    );
    let large = progressive(8193, 1024, true);
    assert_eq!(reject(reader(&large, 8193, 1024)), Status::Limit);
}

#[test]
fn reader_reduces_progressive_scans_with_one_long_edge_within_budget() {
    for (width, height) in [(8193, 9), (9, 8193)] {
        let render = |data: &[u8]| {
            reader(data, u32::from(width), u32::from(height))
                .render(0, 1., &RenderOptions::default(), None)
                .unwrap()
        };
        let expected = render(&neutral(width, height, 0xc0));
        for with_ac in [false, true] {
            let actual = render(&progressive(width, height, with_ac));
            assert_eq!(actual.pixels, expected.pixels);
        }
    }
}

#[test]
fn only_reader_recovers_a_short_baseline_scan_or_missing_eoi() {
    for (width, height) in [(8193, 9), (9, 8193)] {
        let data = neutral(width, height, 0xc0);
        let (w, h) = (u32::from(width), u32::from(height));
        let render = |bytes: &[u8]| {
            reader(bytes, w, h)
                .render(0, 1., &RenderOptions::default(), None)
                .unwrap()
        };
        let expected = render(&data);
        let sos = data.windows(2).position(|w| w == [255, 218]).unwrap();
        let len = data.len();
        for (end, eoi) in [
            (len - 1, false),
            (len - 2, false),
            (len - 3, false),
            (len - 5, true),
            (sos + 14, false),
            (sos + 14, true),
        ] {
            let mut short = data[..end].to_vec();
            if eoi {
                short.extend([255, 217]);
            }
            assert_eq!(render(&short).pixels, expected.pixels);
            let strict = document(&short, w, h, "DeviceRGB", "");
            let err = strict
                .render(0, 1., &RenderOptions::default(), None)
                .unwrap_err();
            assert_eq!(err.status, Status::Format);
        }
    }
}

#[test]
fn reader_keeps_dc_predictors_and_completes_a_split_amplitude() {
    let mut data = neutral(8193, 9, 0xc0);
    let dc = data.windows(2).position(|w| w == [255, 196]).unwrap();
    // DC code 0 means no change, 10 carries an eight-bit difference.
    data[dc + 3] = 21;
    data[dc + 6] = 1;
    data.insert(dc + 22, 8);
    let sos = data.windows(2).position(|w| w == [255, 218]).unwrap();
    data.truncate(sos + 14);
    let render = |bytes: &[u8]| {
        reader(bytes, 8193, 9)
            .render(0, 1., &RenderOptions::default(), None)
            .unwrap()
    };
    assert_eq!(render(&data).pixel_rgba(0, 0), Some([128, 128, 128, 255]));

    // Only six bits of +240 are available. The low two are zero.
    data.push(0xbc);
    assert_eq!(render(&data).pixel_rgba(3, 3), Some([158, 158, 158, 255]));
    // Complete the first MCU with +240 for Cb and a zero Cr difference.
    data.extend([0x17, 0x80]);
    let short = render(&data);
    let [r, _, b, _] = short.pixel_rgba(3, 3).unwrap();
    assert_ne!(r, b);
    let units = 8193usize.div_ceil(8) * 9usize.div_ceil(8);
    zero_bits(&mut data, (units - 1) * 6);
    data.extend([255, 217]);
    assert_eq!(short.pixels, render(&data).pixels);
}

#[test]
fn reader_counts_subsampled_blocks_and_variable_length_zero_codes() {
    for sampling in [0x22, 0x21, 0x12] {
        let mut data = neutral(8197, 17, 0xc0);
        let frame = data.windows(2).position(|w| w == [255, 192]).unwrap();
        data[frame + 11] = sampling;
        // Two-bit DC zero and three-bit EOB.
        let dc = data.windows(2).position(|w| w == [255, 196]).unwrap();
        let ac = dc + 22;
        data.swap(dc + 5, dc + 6);
        data.swap(ac + 5, ac + 7);
        let sos = data.windows(2).position(|w| w == [255, 218]).unwrap();
        data.truncate(sos + 14);
        let (h, v) = (usize::from(sampling >> 4), usize::from(sampling & 15));
        let units = 8197usize.div_ceil(8 * h) * 17usize.div_ceil(8 * v);
        zero_bits(&mut data, units * (h * v + 2) * 5);
        data.extend([255, 217]);
        let render = |bytes: &[u8]| {
            reader(bytes, 8197, 17)
                .render(0, 1., &RenderOptions::default(), None)
                .unwrap()
        };
        let expected = render(&data);
        // One byte covers a block and splits the next AC code.
        assert_eq!(render(&data[..sos + 15]).pixels, expected.pixels);
    }
}

#[test]
fn reader_rejects_nonzero_fill_codes_restarts_and_other_scan_damage() {
    let mut data = neutral(8193, 9, 0xc0);
    let sos = data.windows(2).position(|w| w == [255, 218]).unwrap();
    data.truncate(sos + 14);
    let reject = |bytes: &[u8]| {
        let err = reader(bytes, 8193, 9)
            .render(0, 1., &RenderOptions::default(), None)
            .unwrap_err();
        assert_eq!(err.status, Status::Format);
    };
    for tail in [&[128][..], &[255, 208], &[255, 196], &[255, 218]] {
        reject(&[data.as_slice(), tail, &[255, 217]].concat());
    }
    for (at, _) in data
        .windows(2)
        .enumerate()
        .filter(|(_, w)| *w == [255, 196])
    {
        let mut changed = data.clone();
        changed[at + 21] = 1;
        reject(&changed);
    }
    data.splice(sos..sos, [255, 221, 0, 4, 0, 1]);
    reject(&data);
}

#[test]
fn compressed_dc_preview_checks_restart_and_final_entropy() {
    // A 4:2:0 MCU contains six 8x8 blocks. 8208 square exceeds 64 Mi
    // pixels, so even the scanline pixel decoder must not be used.
    let mut data = neutral(16, 16, 192);
    let frame = data.windows(2).position(|w| w == [255, 192]).unwrap();
    data[frame + 5..frame + 7].copy_from_slice(&8208u16.to_be_bytes());
    data[frame + 7..frame + 9].copy_from_slice(&8208u16.to_be_bytes());
    data[frame + 11] = 0x22;
    let sos = data.windows(2).position(|w| w == [255, 218]).unwrap();
    data.truncate(sos + 14);
    data.splice(sos..sos, [255, 221, 0, 4, 2, 1]);
    let mut restart = 0;
    for row in 0..513 {
        // 513 MCUs per restart interval. Fill 4 padding bits with ones.
        data.extend([0; 769]);
        data.push(15);
        if row != 512 {
            data.extend([255, 208 + (row % 8) as u8]);
            if restart == 0 {
                restart = data.len() - 1;
            }
        }
    }
    data.extend([255, 217]);
    let render = |data: &[u8]| {
        document(data, 8208, 8208, "DeviceRGB", "").render(0, 1., &RenderOptions::default(), None)
    };
    let im = render(&data).unwrap();
    for y in 0..4 {
        for x in 0..4 {
            assert_eq!(im.pixel_rgba(x, y), Some([128, 128, 128, 255]));
        }
    }
    data[restart] = 209;
    assert_eq!(render(&data).unwrap_err().status, Status::Format);
    data[restart] = 208;
    data.pop();
    assert_eq!(render(&data).unwrap_err().status, Status::Format);
}
