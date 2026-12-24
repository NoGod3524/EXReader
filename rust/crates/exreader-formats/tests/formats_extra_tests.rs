// SPDX-License-Identifier: MIT

//! Integration tests covering remaining `include/exr/formats.h` APIs:
//! `epub_metadata_write`, `read_xmp`, `scan_txt_source`,
//! `txt_anchor_create_source` / `txt_anchor_resolve_source`,
//! `SevenZArchive::open_source`, `test_export_xml.c`, `test_export_epub.c`,
//! `test_export_html.c`, and `test_docx.c`.

use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use exreader_core::document::{
    Attribute, ChapterInput, Document, DocumentInput, NodeInput, NodeKind, ResourceInput,
};
use exreader_core::error::{Control, Format, Status};
use exreader_core::fixed::AnchorState;
use exreader_core::source::MemorySource;
use exreader_formats::{
    EpubCover, SevenZArchive, epub_metadata_write, export_document, export_epub,
    export_html_bundle, open_memory, parse_docx, parse_epub, read_xmp, scan_txt_source,
    txt_anchor_create_source, txt_anchor_resolve_source,
};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const DCT: &str = "http://purl.org/dc/terms/";
const OPF: &str = "http://www.idpf.org/2007/opf";
const DC: &str = "http://purl.org/dc/elements/1.1/";
const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
}

fn tiny_png() -> Vec<u8> {
    fn chunk(kind: [u8; 4], payload: &[u8], out: &mut Vec<u8>) {
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&kind);
        out.extend_from_slice(payload);
        let mut buf = Vec::with_capacity(4 + payload.len());
        buf.extend_from_slice(&kind);
        buf.extend_from_slice(payload);
        out.extend_from_slice(&crc32fast::hash(&buf).to_be_bytes());
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(&[0, 255, 0, 0]).unwrap();
    let idat = enc.finish().unwrap();
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(*b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0], &mut out);
    chunk(*b"IDAT", &idat, &mut out);
    chunk(*b"IEND", &[], &mut out);
    out
}

fn make_epub_book(pkg: &[u8], extra: Option<(&str, &[u8])>, duplicate: bool) -> Vec<u8> {
    let cover = tiny_png();
    let container = b"<container xmlns='urn:oasis:names:tc:opendocument:xmlns:container'><rootfiles><rootfile full-path='OPS/book.opf' media-type='application/oebps-package+xml'/></rootfiles></container>";
    let chapter = b"<html xmlns='http://www.w3.org/1999/xhtml'><head><title>Chapter</title></head><body><p>Body &amp; preserved text.</p></body></html>";
    let mut cur = Cursor::new(Vec::new());
    {
        let mut z = ZipWriter::new(&mut cur);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let defl = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        z.start_file("mimetype", stored).unwrap();
        z.write_all(b"application/epub+zip").unwrap();
        z.start_file("OPS/", stored).unwrap();
        z.start_file("META-INF/container.xml", defl).unwrap();
        z.write_all(container).unwrap();
        z.start_file("OPS/book.opf", defl).unwrap();
        z.write_all(pkg).unwrap();
        z.start_file("OPS/chapter.xhtml", defl).unwrap();
        z.write_all(chapter).unwrap();
        z.start_file("OPS/style.css", defl).unwrap();
        z.write_all(b"p{color:red}").unwrap();
        z.start_file("OPS/images/cover.png", defl).unwrap();
        z.write_all(&cover).unwrap();
        z.start_file("vendor.bin", defl).unwrap();
        z.write_all(b"\0\xff\x01original").unwrap();
        if let Some((name, data)) = extra {
            z.start_file(name, defl).unwrap();
            z.write_all(data).unwrap();
        }
        if duplicate {
            z.start_file("OPS/chapter.xhtm2", stored).unwrap();
            z.write_all(b"conflict").unwrap();
        }
        z.finish().unwrap();
    }
    let mut bytes = cur.into_inner();
    if duplicate {
        let needle = b"OPS/chapter.xhtm2";
        let repl = b"OPS/chapter.xhtml";
        for i in 0..=bytes.len().saturating_sub(needle.len()) {
            if &bytes[i..i + needle.len()] == needle {
                bytes[i..i + repl.len()].copy_from_slice(repl);
            }
        }
    }
    bytes
}

fn read_member(zip_bytes: &[u8], name: &str) -> Vec<u8> {
    let mut z = ZipArchive::new(Cursor::new(zip_bytes)).unwrap();
    let mut e = z.by_name(name).unwrap();
    let mut buf = Vec::new();
    e.read_to_end(&mut buf).unwrap();
    buf
}

fn make_doc(title: &str, text: &str) -> Document {
    Document::create(&DocumentInput {
        title: title.to_owned(),
        nodes: vec![
            NodeInput {
                kind: NodeKind::Document,
                parent: None,
                name: None,
                text: None,
                attributes: Vec::new(),
            },
            NodeInput {
                kind: NodeKind::Chapter,
                parent: Some(0),
                name: None,
                text: None,
                attributes: Vec::new(),
            },
            NodeInput {
                kind: NodeKind::Paragraph,
                parent: Some(1),
                name: None,
                text: None,
                attributes: Vec::new(),
            },
            NodeInput {
                kind: NodeKind::Text,
                parent: Some(2),
                name: None,
                text: Some(text.to_owned()),
                attributes: Vec::new(),
            },
        ],
        chapters: vec![ChapterInput {
            id: "main".to_owned(),
            path: "main.unit".to_owned(),
            root: 1,
            in_reading_order: true,
        }],
        resources: Vec::new(),
    })
    .unwrap()
}

#[test]
fn epub_metadata_write_changes_covers_and_boundaries() {
    let opf = format!(
        "<?xml version='1.0' encoding='UTF-8'?><p:package xmlns:p='{OPF}' xmlns:d='{DC}' xmlns:q='urn:vendor:' version='3.0' unique-identifier='uid'><p:metadata><!--keep--><?vendor preserved?><d:identifier id='uid'>urn:original:book</d:identifier><d:title id='t1' xml:lang='en'>Old title</d:title><d:title id='t2'>Other title</d:title><d:language>en</d:language><p:meta id='ref2' refines='#ref%31' property='q:extra'>old deep refinement</p:meta><p:meta id='ref1' refines='book.opf#t%31' property='title-type'>main</p:meta><d:creator id='a1'>Original author</d:creator><p:meta refines='#a1' property='role' scheme='marc:relators'>aut</p:meta><d:subject>old subject</d:subject><q:complex q:type='q:Class' xml:space='preserve'><q:child><![CDATA[A<B&C]]></q:child></q:complex><p:meta name='cover' content='cover'/></p:metadata><p:manifest><p:item id='c1' href='chapter.xhtml' media-type='application/xhtml+xml'/><p:item id='cover' href='images/cover.png' media-type='image/png' properties='remote-resources cover-image svg'/><p:item id='css' href='style.css' media-type='text/css'/></p:manifest><p:spine><p:itemref idref='c1'/></p:spine></p:package>"
    );
    let plain = format!(
        "<package xmlns='{OPF}' xmlns:d='{DC}' version='2.0' unique-identifier='uid'><metadata><d:identifier id='uid'>urn:original:book</d:identifier><d:title>Old title</d:title><d:language>en</d:language></metadata><manifest><item id='c1' href='chapter.xhtml' media-type='application/xhtml+xml'/></manifest><spine><itemref idref='c1'/></spine></package>"
    );
    let input = make_epub_book(opf.as_bytes(), None, false);
    let new_title = format!("{DCT}title");
    let new_creator = format!("{DCT}creator");
    let new_subject = format!("{DCT}subject");
    let new_desc = format!("{DCT}description");
    let changes = [
        (new_title.as_str(), Some("新书名\u{1f600}<&\r\n")),
        (new_creator.as_str(), Some("New author")),
        (new_subject.as_str(), None),
        (new_desc.as_str(), Some("")),
    ];
    let output = epub_metadata_write(&input, &changes, None, None).expect("write metadata");
    let xml = String::from_utf8(read_member(&output, "OPS/book.opf")).unwrap();
    assert!(xml.contains("新书名\u{1f600}&lt;&amp;&#13;&#10;"));
    assert!(xml.contains("New author"));
    assert!(!xml.contains("Old title") && !xml.contains("Other title"));
    assert!(!xml.contains("old subject") && !xml.contains("old deep refinement"));
    assert!(!xml.contains("title-type") && !xml.contains("marc:relators"));
    assert!(xml.contains("id=\"t1\"") && xml.contains("urn:original:book"));
    assert!(xml.contains("xmlns:q=\"urn:vendor:\"") && xml.contains("q:type=\"q:Class\""));
    assert!(
        xml.contains("A&lt;B&amp;C")
            && xml.contains("<!--keep-->")
            && xml.contains("<?vendor preserved?>")
    );
    assert!(xml.contains("<dc:description") && xml.contains("</dc:description>"));
    assert_eq!(
        read_member(&input, "OPS/chapter.xhtml"),
        read_member(&output, "OPS/chapter.xhtml")
    );
    assert_eq!(
        read_member(&input, "vendor.bin"),
        read_member(&output, "vendor.bin")
    );
    assert_eq!(parse_epub(&output).unwrap().title, "新书名\u{1f600}<&\r\n");

    // No-op returns identical copy
    assert_eq!(epub_metadata_write(&input, &[], None, None).unwrap(), input);

    // Cancellation
    let stop = || true;
    let ctrl = Control::with_cancel(&stop);
    assert_eq!(
        epub_metadata_write(&input, &changes, None, Some(&ctrl))
            .unwrap_err()
            .status,
        Status::Cancelled
    );

    // Cover replace, clear, and add on EPUB 2
    let png = tiny_png();
    let cov = EpubCover {
        data: Some(&png),
        media_type: Some("image/png"),
    };
    let replaced = epub_metadata_write(&input, &[], Some(&cov), None).unwrap();
    let rxml = String::from_utf8(read_member(&replaced, "OPS/book.opf")).unwrap();
    assert!(rxml.contains("properties=\"remote-resources svg cover-image\""));
    let clear = EpubCover {
        data: None,
        media_type: None,
    };
    let cleared = epub_metadata_write(&replaced, &[], Some(&clear), None).unwrap();
    let cxml = String::from_utf8(read_member(&cleared, "OPS/book.opf")).unwrap();
    assert!(!cxml.contains("cover-image") && !cxml.contains("name=\"cover\""));
    assert!(cxml.contains("properties=\"remote-resources svg\""));
    assert_eq!(read_member(&cleared, "OPS/images/cover.png"), png);

    let plain_epub = make_epub_book(plain.as_bytes(), None, false);
    let added = epub_metadata_write(&plain_epub, &[], Some(&cov), None).unwrap();
    let axml = String::from_utf8(read_member(&added, "OPS/book.opf")).unwrap();
    assert!(
        axml.contains("exreader-cover-0.png")
            && axml.contains("name=\"cover\" content=\"exreader-cover-0\"")
    );
    assert_eq!(read_member(&added, "OPS/exreader-cover-0.png"), png);

    // Blocked packages & encrypted cover percent-decoding check
    for blocked in [
        "META-INF/signatures.xml",
        "META-INF/rights.xml",
        "../outside",
        "OPS/../outside",
    ] {
        let bad = make_epub_book(opf.as_bytes(), Some((blocked, b"x")), false);
        assert_eq!(
            epub_metadata_write(&bad, &[(new_title.as_str(), Some("Name"))], None, None)
                .unwrap_err()
                .status,
            Status::Format
        );
    }
    let dup = make_epub_book(opf.as_bytes(), None, true);
    assert_eq!(
        epub_metadata_write(&dup, &[(new_title.as_str(), Some("Name"))], None, None)
            .unwrap_err()
            .status,
        Status::Format
    );
    let enc_cover = b"<encryption xmlns='urn:oasis:names:tc:opendocument:xmlns:container' xmlns:e='http://www.w3.org/2001/04/xmlenc#'><e:EncryptedData><e:CipherData><e:CipherReference URI='OPS/images/co%76er.png'/></e:CipherData></e:EncryptedData></encryption>";
    let enc_book = make_epub_book(
        opf.as_bytes(),
        Some(("META-INF/encryption.xml", enc_cover)),
        false,
    );
    assert_eq!(
        epub_metadata_write(&enc_book, &[], Some(&cov), None)
            .unwrap_err()
            .status,
        Status::Format
    );
    // Validation errors: identifier forbidden, empty title/lang, invalid XML scalar
    let ident_key = format!("{DCT}identifier");
    let lang_key = format!("{DCT}language");
    assert_eq!(
        epub_metadata_write(&input, &[(ident_key.as_str(), Some("x"))], None, None)
            .unwrap_err()
            .status,
        Status::Argument
    );
    assert_eq!(
        epub_metadata_write(&input, &[(new_title.as_str(), Some(" \t\r\n"))], None, None)
            .unwrap_err()
            .status,
        Status::Argument
    );
    assert_eq!(
        epub_metadata_write(&input, &[(lang_key.as_str(), Some(""))], None, None)
            .unwrap_err()
            .status,
        Status::Argument
    );
    assert_eq!(
        epub_metadata_write(&input, &[(new_title.as_str(), Some("\x01"))], None, None)
            .unwrap_err()
            .status,
        Status::Encoding
    );
    // UTF-16 OPF input rewritten as UTF-8
    let mut u16_opf = vec![0xff, 0xfe];
    for unit in plain.encode_utf16() {
        u16_opf.extend_from_slice(&unit.to_le_bytes());
    }
    let u16_book = make_epub_book(&u16_opf, None, false);
    let u16_out = epub_metadata_write(
        &u16_book,
        &[(new_title.as_str(), Some("UTF16输入"))],
        None,
        None,
    )
    .unwrap();
    let u16_xml = String::from_utf8(read_member(&u16_out, "OPS/book.opf")).unwrap();
    assert!(u16_xml.contains("encoding=\"UTF-8\"") && u16_xml.contains("UTF16输入"));
}

#[test]
fn export_xml_scalars_structured_epub_and_html_bundle() {
    let xml_formats = [Format::Html, Format::Fb2, Format::Epub, Format::Docx];
    // Forbidden XML 1.0 C0 controls & U+FFFE/U+FFFF return Status::Encoding
    for cp in [1u32, 8, 11, 12, 0x1f, 0xfffe, 0xffff] {
        let ch = char::from_u32(cp).unwrap();
        let text = format!("A{ch}B");
        let body_doc = make_doc("Valid title", &text);
        let title_doc = make_doc(&text, "Valid body");
        for fmt in xml_formats {
            assert_eq!(
                export_document(&body_doc, fmt, None).unwrap_err().status,
                Status::Encoding
            );
            if fmt != Format::Docx {
                assert_eq!(
                    export_document(&title_doc, fmt, None).unwrap_err().status,
                    Status::Encoding
                );
            }
        }
        // TXT and RTF still roundtrip
        for fmt in [Format::Txt, Format::Rtf] {
            let b = export_document(&body_doc, fmt, None).unwrap();
            let reopened = open_memory(fmt, &b).unwrap();
            assert_eq!(reopened.text(), body_doc.text());
        }
    }
    // Allowed XML scalars roundtrip cleanly
    let doc = make_doc("<&\"' title", "A &#1; &#xFFFF; <>&\"' \u{10ffff} B");
    for fmt in xml_formats {
        let bytes = export_document(&doc, fmt, None).unwrap();
        let reopened = open_memory(fmt, &bytes).unwrap();
        assert_eq!(reopened.text(), doc.text());
    }
    // Structured EPUB & HTML bundle roundtrip + missing resource refusal + cancellation
    for name in [
        "layout.epub",
        "font-book.epub",
        "navigation-epub2.epub",
        "navigation-epub3.epub",
    ] {
        let src = parse_epub(&std::fs::read(fixtures_dir().join(name)).unwrap()).unwrap();
        let epub = export_epub(&src, None).unwrap();
        let copy = parse_epub(&epub).unwrap();
        assert_eq!(src.text(), copy.text());
        let (bundle, entry) = export_html_bundle(&src, None).unwrap();
        assert_ne!(read_member(&bundle, &entry).len(), 0);
        let z = ZipArchive::new(Cursor::new(&bundle)).unwrap();
        assert!(z.index_for_name("mimetype").is_none());
    }
    let bad = Document::create(&DocumentInput {
        title: "T".to_owned(),
        nodes: vec![
            NodeInput {
                kind: NodeKind::Document,
                parent: None,
                name: None,
                text: None,
                attributes: Vec::new(),
            },
            NodeInput {
                kind: NodeKind::Chapter,
                parent: Some(0),
                name: None,
                text: None,
                attributes: Vec::new(),
            },
            NodeInput {
                kind: NodeKind::Paragraph,
                parent: Some(1),
                name: None,
                text: None,
                attributes: vec![Attribute::new("id", "p1")],
            },
            NodeInput {
                kind: NodeKind::Text,
                parent: Some(2),
                name: None,
                text: Some("hi".to_owned()),
                attributes: Vec::new(),
            },
        ],
        chapters: vec![ChapterInput {
            id: "c".to_owned(),
            path: "c.xhtml".to_owned(),
            root: 1,
            in_reading_order: true,
        }],
        resources: vec![ResourceInput {
            id: "missing".to_owned(),
            path: "missing.png".to_owned(),
            media_type: "image/png".to_owned(),
            properties: String::new(),
            data: None,
        }],
    })
    .unwrap();
    assert!(export_epub(&bad, None).is_err());
    assert!(export_html_bundle(&bad, None).is_err());
    let stop = || true;
    let ctrl = Control::with_cancel(&stop);
    assert_eq!(
        export_epub(&doc, Some(&ctrl)).unwrap_err().status,
        Status::Cancelled
    );
}

#[test]
fn txt_scan_anchor_xmp_and_sevenz_open_source() {
    let text = b"  First paragraph  \r\n\r\nSecond \xe4\xb8\xad\xe6\x96\x87 paragraph\nThird";
    let src = MemorySource::copy_from_slice(text);
    let mut paras = Vec::new();
    let extent = scan_txt_source(
        &src,
        |off, p| {
            paras.push((off, p.to_owned()));
            Ok(())
        },
        None,
    )
    .unwrap();
    assert_eq!(paras.len(), 3);
    assert_eq!(paras[0].1, "First paragraph");
    assert_eq!(extent, paras[2].0 + paras[2].1.len() as u64);

    let start = paras[1].0 as usize;
    let end = start + paras[1].1.len();
    let anchor = txt_anchor_create_source(&src, start, end, None).unwrap();
    assert_eq!(anchor.exact.as_deref(), Some("Second 中文 paragraph"));
    let resolved = txt_anchor_resolve_source(&src, &anchor, None).unwrap();
    assert_eq!(resolved.state, AnchorState::Found);
    assert_eq!(resolved.range, Some((start, end)));

    // XMP packet parsing
    let xmp = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title><rdf:Alt><rdf:li xml:lang="fr">Titre</rdf:li><rdf:li xml:lang="x-default">Default Title</rdf:li></rdf:Alt></dc:title><dc:creator><rdf:Seq><rdf:li>Alice</rdf:li><rdf:li>Bob</rdf:li></rdf:Seq></dc:creator></rdf:Description></rdf:RDF></x:xmpmeta>"#;
    let entries = read_xmp(xmp, None).unwrap();
    assert!(
        entries
            .iter()
            .any(|e| e.key == format!("{DCT}title") && e.value == "Default Title")
    );
    assert!(
        entries
            .iter()
            .any(|e| e.key == format!("{DCT}creator") && e.value == "Alice")
    );
    assert!(
        entries
            .iter()
            .any(|e| e.key == format!("{DCT}creator") && e.value == "Bob")
    );
    let mixed = br#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:dc="http://purl.org/dc/elements/1.1/"><rdf:Description><dc:title>oops<rdf:Alt><rdf:li>x</rdf:li></rdf:Alt></dc:title></rdf:Description></rdf:RDF>"#;
    assert_eq!(read_xmp(mixed, None).unwrap_err().status, Status::Format);

    // SevenZArchive::open_source
    let sz_bytes = std::fs::read(fixtures_dir().join("sevenz/properties.7z")).unwrap();
    let sz_src = MemorySource::from_vec(sz_bytes);
    let archive = SevenZArchive::open_source(&sz_src, None).unwrap();
    assert!(!archive.is_empty());

    // DOCX rich validation checks from test_docx.c
    let make_docx = |body: &str, rels: Option<&str>, numbering: Option<&str>| -> Vec<u8> {
        let mut cur = Cursor::new(Vec::new());
        {
            let mut z = ZipWriter::new(&mut cur);
            let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            z.start_file("word/document.xml", stored).unwrap();
            z.write_all(
                format!(
                    "<w:document xmlns:w='{W}' xmlns:r='{R}'><w:body>{body}</w:body></w:document>"
                )
                .as_bytes(),
            )
            .unwrap();
            if let Some(rs) = rels {
                z.start_file("word/_rels/document.xml.rels", stored)
                    .unwrap();
                z.write_all(rs.as_bytes()).unwrap();
            }
            if let Some(ns) = numbering {
                z.start_file("word/numbering.xml", stored).unwrap();
                z.write_all(ns.as_bytes()).unwrap();
            }
            z.finish().unwrap();
        }
        cur.into_inner()
    };
    let counter_rels = format!(
        "<Relationships xmlns='{REL}'><Relationship Id='n' Type='{R}/numbering' Target='numbering.xml'/></Relationships>"
    );
    for (fmt, start, pattern, expect) in [
        ("decimal", 0, Some("%1."), "0. X"),
        ("decimalZero", 3, Some("%1."), "03. X"),
        ("upperLetter", 27, Some("%1."), "AA. X"),
        ("lowerLetter", 28, Some("%1."), "ab. X"),
        ("lowerRoman", 49, Some("%1."), "xlix. X"),
        ("upperRoman", 4000, Some("%1."), "4000. X"),
        ("bullet", 1, None, "• X"),
        ("chineseCounting", 1, Some("%1、"), "一、 X"),
        ("chineseLegalSimplified", 2, Some("（%1）"), "（贰） X"),
        ("decimalEnclosedCircle", 3, Some("%1"), "③ X"),
        ("ideographTraditional", 1, Some("%1、"), "甲、 X"),
    ] {
        let pat_xml = pattern
            .map(|p| format!("<w:lvlText w:val='{p}'/>"))
            .unwrap_or_default();
        let num_xml = format!(
            "<w:numbering xmlns:w='{W}'><w:abstractNum w:abstractNumId='0'><w:lvl w:ilvl='0'><w:start w:val='{start}'/><w:numFmt w:val='{fmt}'/>{pat_xml}</w:lvl></w:abstractNum><w:num w:numId='1'><w:abstractNumId w:val='0'/></w:num></w:numbering>"
        );
        let bytes = make_docx(
            "<w:p><w:pPr><w:numPr><w:numId w:val='1'/></w:numPr></w:pPr><w:r><w:t>X</w:t></w:r></w:p>",
            Some(&counter_rels),
            Some(&num_xml),
        );
        let parsed = parse_docx(&bytes).unwrap_or_else(|e| panic!("counter {fmt}: {e}"));
        assert!(
            parsed.text().contains(expect),
            "{fmt}: got {}",
            parsed.text()
        );
    }
}
