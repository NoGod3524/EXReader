// SPDX-License-Identifier: MIT
//! Explicit replacement characters and NULs resolved by embedded evidence.
use exreader_core::fixed::{FixedDocument, FixedText};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use std::fmt::Write as _;

const UNKNOWN: &str = "\u{fffd}";
const REPLACED: &str = "1 beginbfrange <4F> <4F> <FFFD> endbfrange";

/// Objects 1 to 4 are the page and its content. `extra` starts at 5.
fn extract(fonts: &str, operators: &str, extra: &[String]) -> FixedText {
    let mut pdf = String::from("%PDF-1.7\n");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << {fonts} >> >> /Contents 4 0 R >>"
        ),
        stream("", operators),
    ];
    objects.extend_from_slice(extra);
    let size = objects.len() + 1;
    let mut xref = format!("xref\n0 {size}\n0000000000 65535 f \n");
    for (index, object) in objects.iter().enumerate() {
        writeln!(xref, "{:010} 00000 n ", pdf.len()).unwrap();
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", index + 1).unwrap();
    }
    let start = pdf.len();
    writeln!(
        pdf,
        "{xref}trailer << /Root 1 0 R /Size {size} >>\nstartxref\n{start}\n%%EOF"
    )
    .unwrap();
    PdfDocument::open_memory(pdf.as_bytes(), &PdfOpenOptions::default(), None)
        .unwrap()
        .load_text(0, None)
        .unwrap()
}

fn stream(entries: &str, data: &str) -> String {
    format!(
        "<< {entries} /Length {} >>\nstream\n{data}\nendstream",
        data.len()
    )
}

fn program(data: &[u8]) -> String {
    let mut hex = String::new();
    for byte in data {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex.push('>');
    stream("/Filter /ASCIIHexDecode", &hex)
}

fn cmap(space: &str, mappings: &str) -> String {
    stream(
        "",
        &format!(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n1 begincodespacerange {space} endcodespacerange\n{mappings}\nendcmap end end"
        ),
    )
}

/// The Type 1 cipher, with four leading bytes of padding.
fn encrypt(data: &[u8], mut key: u16) -> Vec<u8> {
    [&[0; 4], data]
        .concat()
        .into_iter()
        .map(|plain| {
            let byte = plain ^ (key >> 8) as u8;
            key = u16::from(byte)
                .wrapping_add(key)
                .wrapping_mul(52845)
                .wrapping_add(22719);
            byte
        })
        .collect()
}

/// A Type 1 program with one closed stroke that points toward `degrees`.
fn stroke(degrees: f64, length: f64, advance: i32) -> Vec<u8> {
    fn command(values: &[i32], operator: u8) -> Vec<u8> {
        let mut data = Vec::new();
        for value in values {
            data.push(255);
            data.extend(value.to_be_bytes());
        }
        data.push(operator);
        data
    }
    let (sin, cos) = degrees.to_radians().sin_cos();
    let along = |step: i32, shift: i32| {
        let distance = -length * f64::from(step) / 6.;
        [
            (distance * cos).round() as i32 + shift,
            (distance * sin).round() as i32,
        ]
    };
    let mut points: Vec<_> = (0..=6).map(|i| along(i, 0)).collect();
    points.extend((1..6).rev().map(|i| along(i, 2)));
    let mut glyph = command(&[0, advance], 13); // hsbw
    glyph.extend(command(&points[0], 21)); // rmoveto
    for pair in points.windows(2) {
        let delta = [pair[1][0] - pair[0][0], pair[1][1] - pair[0][1]];
        glyph.extend(command(&delta, 5)); // rlineto
    }
    glyph.extend([9, 14]); // closepath endchar
    let mut private =
        b"dup /Private 8 dict dup begin /RD {string currentfile exch readstring pop} executeonly def /ND {def} executeonly def /BlueValues [] def /password 5839 def\n2 index /CharStrings 2 dict dup begin\n"
            .to_vec();
    for (name, code) in [(".notdef", command(&[0, 0], 13)), ("d79", glyph)] {
        let code = encrypt(&code, 4330);
        private.extend(format!("/{name} {} RD ", code.len()).bytes());
        private.extend(code);
        private.extend(b" ND\n");
    }
    private.extend(
        b"end end readonly put dup /FontName get exch definefont pop mark currentfile closefile\n",
    );
    let mut font = b"%!PS-AdobeFont-1.0: Tip\n11 dict begin /FontName /Tip def /PaintType 0 def /FontType 1 def /FontMatrix [0.001 0 0 0.001 0 0] readonly def /FontBBox {-600 -600 600 600} readonly def /Encoding 256 array 0 1 255 {1 index exch /.notdef put} for\ndup 79 /d79 put\nreadonly def currentdict end\ncurrentfile eexec\n".to_vec();
    font.extend(encrypt(&private, 55665));
    font
}

fn tips(families: [&str; 2], strokes: [Vec<u8>; 2], mapping: &str, operators: &str) -> FixedText {
    let mut fonts = String::new();
    for (i, family) in families.iter().enumerate() {
        let name = ["F", "G"][i];
        write!(
            fonts,
            "/{name} << /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+{family} /FirstChar 79 /LastChar 79 /Widths [0] /FontDescriptor << /Type /FontDescriptor /FontName /ABCDEF+{family} /Flags 4 /FontBBox [-600 -600 600 600] /Ascent 600 /Descent -600 /FontFile {} 0 R >> /ToUnicode 7 0 R >> ",
            i + 5
        )
        .unwrap();
    }
    let [first, second] = strokes.map(|data| program(&data));
    extract(
        &fonts,
        operators,
        &[first, second, cmap("<00> <FF>", mapping)],
    )
}

#[test]
fn a_verified_pair_of_half_strokes_becomes_one_arrow() {
    let families = ["XYATIP-Medium", "XYBTIP-Medium"];
    let pair = || [stroke(-27., 540., 0), stroke(27., 540., 0)];
    let show = "BT /F 10 Tf 20 40 Td <4F> Tj /G 10 Tf <4F> Tj ET";
    let text = tips(families, pair(), REPLACED, show);
    assert_eq!(text.as_str(), "→");
    let [region] = text.regions() else {
        panic!("one region expected")
    };
    assert_eq!((region.start, region.end, region.flags), (0, 3, 0));
    let expected = [20., 34., 20., 34., 20., 46., 20., 46.];
    for (value, target) in region.quad.iter().zip(expected) {
        assert!((value - target).abs() < 1e-4, "{:?}", region.quad);
    }

    // The arrow follows the text matrix, not only the slot of its glyph.
    let turned = show.replace("20 40 Td", "0 1 -1 0 20 40 Tm");
    assert_eq!(tips(families, pair(), REPLACED, &turned).as_str(), "↑");
    // An absent mapping is equivalent to an explicit replacement.
    let other = "1 beginbfchar <41> <0041> endbfchar";
    assert_eq!(tips(families, pair(), other, show).as_str(), "→");
    // Marked content without an identifier has no range to preserve.
    let plain = show.replace("/G 10", "/Span BMC /G 10") + " EMC";
    assert_eq!(tips(families, pair(), REPLACED, &plain).as_str(), "→");
}

#[test]
fn half_strokes_without_complete_evidence_stay_unresolved() {
    let families = ["XYATIP-Medium", "XYBTIP-Medium"];
    let pair = || [stroke(-27., 540., 0), stroke(27., 540., 0)];
    let show = "BT /F 10 Tf 20 40 Td <4F> Tj /G 10 Tf <4F> Tj ET";
    let both = UNKNOWN.repeat(2);
    for (names, strokes) in [
        (["Bars", "Bars"], pair()),
        (["XYBTIP-Medium", "XYATIP-Medium"], pair()),
        (families, [stroke(-27., 500., 0), stroke(27., 540., 0)]),
        (families, [stroke(-27., 540., 0), stroke(27., 540., 9)]),
        (families, [stroke(0., 540., 0), stroke(10., 540., 0)]),
    ] {
        assert_eq!(tips(names, strokes, REPLACED, show).as_str(), both);
    }
    let marked = show.replace("/G 10", "/Span << /MCID 0 >> BDC /G 10") + " EMC";
    let text = tips(families, pair(), REPLACED, &marked);
    assert_eq!(text.as_str(), both);
    assert_eq!(text.regions().len(), 2);
    let moved = show.replace("/G 10 Tf", "/G 10 Tf 1 0 Td");
    assert_eq!(
        tips(families, pair(), REPLACED, &moved).regions().len(),
        2,
        "separate origins"
    );
    let mapped = "1 beginbfchar <4F> <0078> endbfchar";
    assert_eq!(tips(families, pair(), mapped, show).as_str(), "xx");
}

/// A TrueType program whose glyph 1 is one horizontal bar.
fn bar(advance: i16, height: i16) -> Vec<u8> {
    let words =
        |values: &[i16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_be_bytes()).collect() };
    let mut head = vec![0; 54];
    head[..4].copy_from_slice(&[0, 1, 0, 0]);
    head[12..16].copy_from_slice(&0x5f0f_3cf5_u32.to_be_bytes());
    head[18..20].copy_from_slice(&1000_u16.to_be_bytes());
    let mut hhea = vec![0; 36];
    hhea[..4].copy_from_slice(&[0, 1, 0, 0]);
    hhea[34..].copy_from_slice(&2_u16.to_be_bytes());
    let mut maxp = vec![0; 32];
    maxp[..6].copy_from_slice(&[0, 1, 0, 0, 0, 2]);
    // One contour, four on-curve points and signed two-byte deltas.
    let mut glyf = words(&[1, 30, 230, 543, 230 + height, 3, 0]);
    glyf.extend([1; 4]);
    glyf.extend(words(&[30, 513, 0, -513, 230, 0, height, 0]));
    let length = i16::try_from(glyf.len()).unwrap();
    assert_eq!(length % 2, 0);
    let tables: [(&[u8; 4], Vec<u8>); 6] = [
        (b"glyf", glyf),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", words(&[500, 0, advance, 30])),
        (b"loca", words(&[0, 0, length / 2])),
        (b"maxp", maxp),
    ];
    let mut font = vec![0, 1, 0, 0, 0, 6, 0, 64, 0, 2, 0, 32];
    let mut body = Vec::new();
    for (tag, data) in &tables {
        font.extend(*tag);
        font.extend([0; 4]);
        font.extend((12 + 16 * 6 + body.len() as u32).to_be_bytes());
        font.extend((data.len() as u32).to_be_bytes());
        body.extend(data);
        body.resize(body.len().next_multiple_of(4), 0);
    }
    font.extend(body);
    font
}

#[test]
fn an_explicit_replacement_of_a_cid_yields_only_to_a_reviewed_outline() {
    let show = |advance: i16, height: i16, value: &str| {
        let font = format!(
            "/F << /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Bars /Encoding /Identity-H /ToUnicode 6 0 R /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Bars /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW {advance} /FontDescriptor << /Type /FontDescriptor /FontName /ABCDEF+Bars /Flags 4 /FontBBox [0 0 600 300] /Ascent 800 /Descent -200 /FontFile2 5 0 R >> >>] >>"
        );
        let mapping = format!("1 beginbfchar <0001> <{value}> endbfchar");
        extract(
            &font,
            "BT /F 10 Tf 20 40 Td <0001> Tj ET",
            &[
                program(&bar(advance, height)),
                cmap("<0000> <FFFF>", &mapping),
            ],
        )
        .as_str()
        .to_owned()
    };
    assert_eq!(show(549, 47, "FFFD"), "\u{2212}");
    assert_eq!(show(548, 47, "FFFD"), UNKNOWN);
    assert_eq!(show(549, 48, "FFFD"), UNKNOWN);
    assert_eq!(show(549, 47, "0078"), "x");
}

#[test]
fn a_nul_yields_to_an_adobe_name_but_not_to_a_tex_size() {
    for (family, name, value, expected) in [
        ("CMEX10", "parenleftbig", "0000", "\0"),
        ("CMEX10", "parenrightBigg", "0000", "\0"),
        ("CMSY10", "minus", "0000", "−"),
        ("CMEX10", "summation", "0000", "∑"),
        ("CMEX10", "parenleftbig", "0078", "x"),
    ] {
        for mapping in [
            format!("1 beginbfrange <21> <21> <{value}> endbfrange"),
            format!("1 beginbfchar <21> <{value}> endbfchar"),
        ] {
            let text = extract(
                &format!(
                    "/F << /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+{family} /FirstChar 33 /LastChar 33 /Widths [458] /Encoding << /Differences [33 /{name}] >> /ToUnicode 5 0 R >>"
                ),
                "BT /F 10 Tf 20 40 Td <21> Tj ET",
                &[cmap("<00> <FF>", &mapping)],
            );
            assert_eq!(text.as_str(), expected, "{family} {name} {mapping}");
        }
    }
}
