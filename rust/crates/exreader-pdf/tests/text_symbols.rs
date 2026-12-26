// SPDX-License-Identifier: MIT
//! Symbols recovered from declared mappings, hidden byte runs and outlines.
use exreader_core::fixed::{FixedDocument, FixedText};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use std::fmt::Write as _;

const REPLACEMENT: &str = "\u{fffd}";

/// Objects 1 to 4 are the page and its content. `extra` starts at 5.
fn extract(font: &str, operators: &str, extra: &[String]) -> FixedText {
    let mut pdf = String::from("%PDF-1.7\n");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F {font} >> >> /Contents 4 0 R >>"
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

fn cmap(mappings: &str) -> String {
    stream(
        "",
        &format!(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n1 begincodespacerange <00> <FF> endcodespacerange\n{mappings}\nendcmap end end"
        ),
    )
}

fn hidden(operators: &str) -> FixedText {
    extract(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>",
        &format!("BT /F 10 Tf 20 40 Td {operators} ET"),
        &[],
    )
}

#[test]
fn a_hidden_degree_suffix_needs_a_digit_and_its_complete_encoding() {
    let text = hidden("3 Tr (25\\356\\200\\200, 7) Tj");
    assert_eq!(text.as_str(), "25\u{b0}, 7");
    assert_eq!(text.regions().len(), 6);
    let [digit, degree, comma] = [1, 2, 3].map(|i| text.regions()[i]);
    assert_eq!((degree.start, degree.end), (2, 4));
    assert_eq!((comma.start, comma.end), (4, 5));
    // The three codes have no name in the standard encoding, hence no width.
    assert!((degree.quad[0] - digit.quad[2]).abs() < 1e-5);
    assert!((degree.quad[2] - degree.quad[0]).abs() < 1e-5);

    let bad = |n| REPLACEMENT.repeat(n);
    for (operators, expected) in [
        ("3 Tr (a\\356\\200\\200) Tj", format!("a{}", bad(3))),
        ("3 Tr (\\356\\200\\200) Tj", bad(3)),
        ("3 Tr (5 \\356\\200\\200) Tj", format!("5 {}", bad(3))),
        ("3 Tr (5\\356\\200) Tj", format!("5{}", bad(2))),
        ("3 Tr (5\\356\\200\\201) Tj", format!("5{}", bad(3))),
        ("0 Tr (5\\356\\200\\200) Tj", format!("5{}", bad(3))),
    ] {
        assert_eq!(hidden(operators).as_str(), expected, "{operators}");
    }
}

#[test]
fn hidden_byte_order_mark_covers_the_advances_of_its_named_bytes() {
    let text = hidden("3 Tr (\\357\\273\\277A) Tj");
    assert_eq!(text.as_str(), "\u{feff}A");
    let [mark, letter] = [0, 1].map(|i| text.regions()[i]);
    assert!(mark.quad[2] > mark.quad[0]);
    assert!((mark.quad[2] - letter.quad[0]).abs() < 1e-5);
    assert_eq!(mark.quad[2].to_bits(), mark.quad[4].to_bits());
}

#[test]
fn a_declared_nul_is_not_an_invalid_or_missing_destination() {
    // A full block is longer than the operand stack of a page operator.
    let block = |value: &str| {
        let mut rows = String::from("100 beginbfchar\n");
        writeln!(rows, "<00> <FFFD>\n<01> <{value}>").unwrap();
        for code in 2..100 {
            writeln!(rows, "<{code:02X}> <0000>").unwrap();
        }
        rows + "endbfchar"
    };
    let [nul, empty, invalid] = ["0000", "", "FFFD"].map(block);
    for (mapping, expected) in [
        (nul.as_str(), "\0"),
        (empty.as_str(), ""),
        (invalid.as_str(), REPLACEMENT),
        ("1 beginbfchar <01> <0000> endbfchar", "\0"),
        ("1 beginbfrange <01> <01> <0000> endbfrange", "\0"),
        ("1 beginbfchar <01> <FFFD> endbfchar", REPLACEMENT),
        ("1 beginbfchar <01> <D800> endbfchar", REPLACEMENT),
        ("1 beginbfchar <02> <0000> endbfchar", REPLACEMENT),
        ("1 beginbfchar <01> <0041> endbfchar", "A"),
    ] {
        let text = extract(
            "<< /Type /Font /Subtype /Type3 /FontMatrix [1 0 0 -1 0 0] /FontBBox [0 -1 1 0] /FirstChar 1 /LastChar 1 /Widths [0.5] /Encoding << /Type /Encoding /Differences [1 /A1] >> /CharProcs << /A1 6 0 R >> /ToUnicode 5 0 R >>",
            "BT /F 10 Tf 20 40 Td <01> Tj ET",
            &[
                cmap(mapping),
                stream("", "0.5 0 0 -0.5 0.5 0 d1 0 0 0.5 -0.5 re f"),
            ],
        );
        assert_eq!(text.as_str(), expected, "{mapping}");
        assert_eq!(text.regions().len(), usize::from(!expected.is_empty()));
    }
}

fn index(items: &[Vec<u8>]) -> Vec<u8> {
    let mut data = (items.len() as u16).to_be_bytes().to_vec();
    if items.is_empty() {
        return data;
    }
    data.push(2);
    let mut offset = 1_u16;
    data.extend(offset.to_be_bytes());
    for item in items {
        offset += item.len() as u16;
        data.extend(offset.to_be_bytes());
    }
    data.extend(items.concat());
    data
}

fn number(value: i16) -> Vec<u8> {
    let [high, low] = value.to_be_bytes();
    vec![28, high, low]
}

/// A name-keyed CFF subset whose glyphs are `height`-unit horizontal bars.
fn bars(family: &str, glyphs: &[(&str, i16, i16)]) -> Vec<u8> {
    let mut names: Vec<&str> = glyphs.iter().map(|g| g.0).collect();
    names.dedup();
    let mut charset = vec![0];
    let mut programs = vec![[number(500), vec![14]].concat()];
    for (name, advance, height) in glyphs {
        let sid = 391 + names.iter().position(|n| n == name).unwrap() as u16;
        charset.extend(sid.to_be_bytes());
        let mut program = [number(*advance), number(30), number(230)].concat();
        program.push(21); // rmoveto
        program.extend([number(513), number(*height), number(-513)].concat());
        program.extend([6, 14]); // hlineto endchar
        programs.push(program);
    }
    let private = [number(0), vec![21]].concat();
    let strings: Vec<_> = names.iter().map(|n| n.as_bytes().to_vec()).collect();
    let head = [vec![1, 0, 4, 2], index(&[family.as_bytes().to_vec()])].concat();
    let tail = [index(&strings), index(&[])].concat();
    let programs = index(&programs);
    // Three-byte offsets keep the Top DICT length independent of their values.
    let top = |base: usize| {
        let at = |offset: usize| number(i16::try_from(offset).unwrap());
        let outlines = base + charset.len();
        let end = outlines + programs.len();
        [
            [at(base), vec![15]].concat(),
            [at(outlines), vec![17]].concat(),
            [at(private.len()), at(end), vec![18]].concat(),
        ]
        .concat()
    };
    let base = head.len() + index(&[top(0)]).len() + tail.len();
    [
        head,
        index(&[top(base)]),
        tail,
        charset.clone(),
        programs.clone(),
        private.clone(),
    ]
    .concat()
}

fn named(glyphs: &[(&str, i16, i16)], mapping: Option<&str>) -> String {
    subset("Bars", ("g54", 549), glyphs, mapping)
}

/// Show code 2 of a subset. `slot` is its Differences name and PDF width.
fn subset(
    family: &str,
    (name, width): (&str, u16),
    glyphs: &[(&str, i16, i16)],
    mapping: Option<&str>,
) -> String {
    let mut hex = String::new();
    for byte in bars(family, glyphs) {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex.push('>');
    let unicode = if mapping.is_some() {
        "/ToUnicode 6 0 R"
    } else {
        ""
    };
    extract(
        &format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+{family} /FirstChar 2 /LastChar 2 /Widths [{width}] /Encoding << /Type /Encoding /Differences [2 /{name}] >> /FontDescriptor << /Type /FontDescriptor /FontName /ABCDEF+{family} /Flags 4 /FontBBox [0 0 600 300] /Ascent 800 /Descent -200 /FontFile3 5 0 R >> {unicode} >>"
        ),
        "BT /F 10 Tf 20 40 Td <02> Tj ET",
        &[
            stream("/Subtype /Type1C /Filter /ASCIIHexDecode", &hex),
            cmap(mapping.unwrap_or_default()),
        ],
    )
    .as_str()
    .to_owned()
}

#[test]
fn index_named_cff_glyphs_require_one_reviewed_outline_and_advance() {
    let minus = ("g54", 549, 47);
    assert_eq!(named(&[minus], None), "\u{2212}");
    assert_eq!(named(&[("g53", 549, 47), minus], None), "\u{2212}");
    for glyphs in [
        vec![("g54", 548, 47)],
        vec![("g54", 549, 48)],
        vec![("g55", 549, 47)],
        vec![minus, minus],
    ] {
        assert_eq!(named(&glyphs, None), REPLACEMENT, "{glyphs:?}");
    }
}

#[test]
fn reviewed_cff_outlines_never_replace_a_declared_mapping() {
    for (mapping, expected) in [
        ("1 beginbfchar <02> <0078> endbfchar", "x"),
        ("1 beginbfchar <02> <FFFD> endbfchar", "\u{2212}"),
        ("1 beginbfchar <03> <0078> endbfchar", "\u{2212}"),
    ] {
        assert_eq!(
            named(&[("g54", 549, 47)], Some(mapping)),
            expected,
            "{mapping}"
        );
    }
}

#[test]
fn a_complete_byte_table_reads_like_its_split_blocks() {
    let table = |size: usize, value: &str| {
        let mut rows: Vec<String> = (0..256).map(|c| format!("<{c:02X}> <0041>\n")).collect();
        rows[2] = format!("<02> <{value}>\n");
        let blocks: Vec<String> = rows
            .chunks(size)
            .map(|part| format!("{} beginbfchar\n{}endbfchar\n", part.len(), part.concat()))
            .collect();
        blocks.concat()
    };
    for (value, expected) in [("0078", "x"), ("FFFD", "\u{2212}")] {
        for size in [100, 256] {
            let text = named(&[("g54", 549, 47)], Some(&table(size, value)));
            assert_eq!(text, expected, "{size} {value}");
        }
    }
}

#[test]
fn a_source_glyph_index_requires_its_program_and_advances() {
    // Glyph 1831 is an italic capital with 1279/2048 em of advance.
    let glyph = [("g1831", 625, 40)];
    let show = |family, slot, glyphs: &[_], mapping| subset(family, slot, glyphs, mapping);
    assert_eq!(show("Cambria", ("g1831", 625), &glyph, None), "\u{1d438}");
    for (family, slot, glyphs) in [
        ("Bars", ("g1831", 625), glyph),
        ("Cambria", ("g1831", 627), glyph),
        ("Cambria", ("g1831", 625), [("g1831", 627, 40)]),
        ("Cambria", ("g65000", 625), [("g65000", 625, 40)]),
    ] {
        assert_eq!(
            show(family, slot, &glyphs, None),
            REPLACEMENT,
            "{family} {slot:?}"
        );
    }
    for (mapping, expected) in [
        ("1 beginbfchar <02> <0078> endbfchar", "x"),
        ("1 beginbfchar <02> <FFFD> endbfchar", REPLACEMENT),
    ] {
        let text = show("Cambria", ("g1831", 625), &glyph, Some(mapping));
        assert_eq!(text, expected, "{mapping}");
    }
}
