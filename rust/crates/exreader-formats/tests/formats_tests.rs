// SPDX-License-Identifier: MIT

//! Comprehensive fixture, codec, model, anchor, CFI, media, validation,
//! and export integration tests for `exreader-formats` and `exreader-core`.

use std::fs;
use std::io::{Cursor, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use exreader_core::anchor::{Anchor, TextAnnotation};
use exreader_core::cfi::{Cfi, CfiErrorCode};
use exreader_core::document::{
    Attribute, ChapterInput, Document, DocumentInput, MEDIA_BACKGROUND, MEDIA_CONTROLS,
    MEDIA_DURATION_ESTIMATED, MEDIA_HIDDEN, MediaKind, MediaState, NodeInput, NodeKind,
    ResourceInput, TocSource,
};
use exreader_core::error::{Control, Format, Status};
use exreader_core::fixed::AnchorState;
use exreader_core::text::{Direction, SearchOptions};
use exreader_formats::export::{export_document, export_epub, export_html_bundle};
use exreader_formats::media_overlay::parse_media_overlays;
use exreader_formats::txt::{TxtCursor, find_txt_source};
use exreader_formats::{
    open, open_memory, parse_docx, parse_epub, parse_fb2, parse_html, parse_mobi, parse_rtf,
    parse_txt, validate_epub_memory,
};
use flate2::Compression;
use flate2::write::GzEncoder;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .canonicalize()
        .expect("repo root")
}

fn fixtures_dir() -> PathBuf {
    repo_root().join("tests").join("fixtures")
}

fn fixture_bytes(rel: &str) -> Vec<u8> {
    fs::read(fixtures_dir().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

fn build_zip(members: &[(&str, &[u8], CompressionMethod)]) -> Vec<u8> {
    let mut cur = Cursor::new(Vec::new());
    {
        let mut z = ZipWriter::new(&mut cur);
        for &(name, data, method) in members {
            let opts = SimpleFileOptions::default().compression_method(method);
            z.start_file(name, opts).expect("start zip file");
            z.write_all(data).expect("write zip data");
        }
        z.finish().expect("finish zip");
    }
    cur.into_inner()
}

fn make_docx(
    body: &str,
    rels: Option<&str>,
    styles: Option<&str>,
    notes: Option<&str>,
    numbering: Option<&str>,
) -> Vec<u8> {
    const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let xml =
        format!("<w:document xmlns:w='{W}' xmlns:r='{R}'><w:body>{body}</w:body></w:document>");
    let mut members: Vec<(&str, &[u8], CompressionMethod)> = vec![(
        "word/document.xml",
        xml.as_bytes(),
        CompressionMethod::Stored,
    )];
    if let Some(s) = rels {
        members.push((
            "word/_rels/document.xml.rels",
            s.as_bytes(),
            CompressionMethod::Stored,
        ));
    }
    if let Some(s) = styles {
        members.push(("word/styles.xml", s.as_bytes(), CompressionMethod::Stored));
    }
    if let Some(s) = notes {
        members.push((
            "word/footnotes.xml",
            s.as_bytes(),
            CompressionMethod::Stored,
        ));
    }
    if let Some(s) = numbering {
        members.push((
            "word/numbering.xml",
            s.as_bytes(),
            CompressionMethod::Stored,
        ));
    }
    build_zip(&members)
}

fn make_wav_1s() -> Vec<u8> {
    let mut wav = vec![0u8; 44 + 8000];
    wav[0..4].copy_from_slice(b"RIFF");
    let wav_len = wav.len() as u32 - 8;
    wav[4..8].copy_from_slice(&wav_len.to_le_bytes());
    wav[8..16].copy_from_slice(b"WAVEfmt ");
    wav[16..20].copy_from_slice(&16u32.to_le_bytes());
    wav[20..22].copy_from_slice(&1u16.to_le_bytes());
    wav[22..24].copy_from_slice(&1u16.to_le_bytes());
    wav[24..28].copy_from_slice(&8000u32.to_le_bytes());
    wav[28..32].copy_from_slice(&8000u32.to_le_bytes());
    wav[32..34].copy_from_slice(&1u16.to_le_bytes());
    wav[34..36].copy_from_slice(&8u16.to_le_bytes());
    wav[36..40].copy_from_slice(b"data");
    wav[40..44].copy_from_slice(&8000u32.to_le_bytes());
    wav[44..].fill(128);
    wav
}

fn make_mp4_12500ms() -> Vec<u8> {
    let mut mp4 = vec![0u8; 20 + 8 + 8 + 100];
    mp4[0..4].copy_from_slice(&20u32.to_be_bytes());
    mp4[4..12].copy_from_slice(b"ftypisom");
    mp4[20..24].copy_from_slice(&(8u32 + 8 + 100).to_be_bytes());
    mp4[24..28].copy_from_slice(b"moov");
    mp4[28..32].copy_from_slice(&(8u32 + 100).to_be_bytes());
    mp4[32..36].copy_from_slice(b"mvhd");
    mp4[36 + 12..36 + 16].copy_from_slice(&1000u32.to_be_bytes());
    mp4[36 + 16..36 + 20].copy_from_slice(&12500u32.to_be_bytes());
    mp4
}

fn make_mp3_100frames() -> Vec<u8> {
    let mut mp3 = vec![0u8; 417 * 100];
    for chunk in mp3.as_chunks_mut::<417>().0 {
        chunk[0..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
    }
    mp3
}

fn make_epub(members: &[(&str, &[u8])]) -> Vec<u8> {
    const CONTAINER: &[u8] = br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OPS/book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;
    let mut all = Vec::with_capacity(members.len() + 2);
    all.push((
        "mimetype",
        b"application/epub+zip".as_slice(),
        CompressionMethod::Stored,
    ));
    all.push((
        "META-INF/container.xml",
        CONTAINER,
        CompressionMethod::Deflated,
    ));
    for &(name, data) in members {
        all.push((name, data, CompressionMethod::Deflated));
    }
    build_zip(&all)
}

#[test]
fn txt_and_utf16_and_cursor() {
    let sample = open(fixtures_dir().join("sample.txt")).expect("open sample.txt");
    assert_eq!(sample.format(), Format::Txt);
    assert_ne!(sample.text(), "");

    let utf16 = open(fixtures_dir().join("utf16.txt")).expect("open utf16.txt");
    assert!(utf16.text().contains("Second paragraph"));
    assert!(
        utf16
            .text()
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    );

    let raw = fixture_bytes("utf16.txt");
    let src = exreader_core::source::MemorySource::from_vec(raw);
    let mut cursor = TxtCursor::new(&src).expect("cursor");
    let mut paras = Vec::new();
    while let Some((off, text)) = cursor.next_paragraph(None).expect("next") {
        paras.push((off, text.clone()));
    }
    assert!(paras.iter().any(|(_, t)| t.contains("Second paragraph")));

    let found = find_txt_source(&src, "Second paragraph", 0, None)
        .expect("find")
        .expect("match");
    assert!(found.1 > found.0);

    // Invalid inputs
    assert_eq!(parse_txt(b"").unwrap_err().status, Status::Argument);
    assert_eq!(parse_txt(b"ab\0cd").unwrap_err().status, Status::Encoding);
    assert_eq!(
        parse_txt(&[0xff, 0xfe, 0x00]).unwrap_err().status,
        Status::Encoding
    );
    assert_eq!(parse_txt(b"   \n\t  ").unwrap_err().status, Status::Format);
}

#[test]
fn html_sample_complex_and_raw_cases() {
    let sample = open(fixtures_dir().join("sample.html")).expect("open sample.html");
    assert_eq!(sample.format(), Format::Html);
    assert_ne!(sample.text(), "");

    let complex = open(fixtures_dir().join("complex-text.html")).expect("open complex-text.html");
    assert_ne!(complex.text(), "");

    let cases = [
        ("<script>if(a<b) foo();</script><p>hi</p>", "hi"),
        ("<script>const x=\"<a\";</script><p>hi</p>", "hi"),
        (
            "<p>before</p><script>if(a<b) foo();</script><p>after</p>",
            "before\nafter",
        ),
        (
            "<style>p::before { content: \"<a\"; }</style><p>hi</p>",
            "hi",
        ),
        ("<script><!-- raw <not-a-tag \" '</script><p>hi</p>", "hi"),
        ("<style><!-- raw <not-a-tag \" '</style><p>hi</p>", "hi"),
        ("<ScRiPt>if(a<b) foo();</sCrIpT><p>hi</p>", "hi"),
        ("<StYlE>x { content: '<b'; }</sTyLe><p>hi</p>", "hi"),
        (
            "<script>SECRET </scriptx><p>SECRET</p></script><p>hi</p>",
            "hi",
        ),
        (
            "<script>SECRET </script-x><p>SECRET</p></script><p>hi</p>",
            "hi",
        ),
        (
            "<script>SECRET </script:other><p>SECRET</p></script><p>hi</p>",
            "hi",
        ),
        (
            "<script>SECRET </script_other><p>SECRET</p></script><p>hi</p>",
            "hi",
        ),
        (
            "<style>SECRET </stylex><p>SECRET</p></style><p>hi</p>",
            "hi",
        ),
        ("<script>SECRET </script ><p>hi</p>", "hi"),
        ("<script>SECRET </script\t\r\n><p>hi</p>", "hi"),
        ("<style>SECRET </style\x0c><p>hi</p>", "hi"),
        ("<script>SECRET </script/><p>hi</p>", "hi"),
        (
            "<script>\"&lt;/script&gt;\"; &amp;SECRET;</script><p>A &amp; B</p>",
            "A & B",
        ),
        (
            "<script>SECRET <style>SECRET</style></script><p>hi</p>",
            "hi",
        ),
        (
            "<style>SECRET <script>SECRET</script></style><p>hi</p>",
            "hi",
        ),
        (
            "<head><script>if(a<b) foo();</script></head><body><p>hi</p></body>",
            "hi",
        ),
        (
            "<head><style>x { content: '<a'; }</style></head><body><p>hi</p></body>",
            "hi",
        ),
        (
            "<head><script>const x='</head><p>SECRET';</script>SECRET</head><p>hi</p>",
            "hi",
        ),
        (
            "<head><style>x { content: '</head><p>SECRET'; }</style>SECRET</head><p>hi</p>",
            "hi",
        ),
        (
            "<object><script>if(a<b) foo();</script>SECRET</object><p>hi</p>",
            "hi",
        ),
        (
            "<p>A<script>if(a<b) foo();</script>B<style>x{content:'<b';}</style>C</p>",
            "ABC",
        ),
        (
            "<script>SECRET</script><style>SECRET</style><h1>Heading</h1><p>Body</p>",
            "Heading\nBody",
        ),
        ("<!-- normal comment --><p>hi</p>", "hi"),
        ("<p>hi</p><script>unterminated raw <b \" <!--", "hi"),
        ("<p>hi</p><style>unterminated raw <b \" <!--", "hi"),
    ];
    for (input, expected) in cases {
        let doc = parse_html(input.as_bytes()).unwrap_or_else(|e| panic!("{input}: {e}"));
        assert_eq!(doc.text(), expected, "raw html case failed: {input}");
    }
}

#[test]
fn fb2_rich_fbz_base64_cp1251_and_invalid() {
    let sample = open(fixtures_dir().join("sample.fb2")).expect("open sample.fb2");
    assert_ne!(sample.text(), "");

    let doc = open(fixtures_dir().join("rich.fb2")).expect("open rich.fb2");
    assert_eq!(doc.title(), "Book & 图");
    let text = doc.text();
    assert!(text.contains("Normal bold and italic, note."));
    assert!(text.contains("Footnote text."));
    assert!(!text.contains("Metadata only"));
    assert!(!text.contains("image/png"));
    assert!(!text.contains("color:"));
    assert_eq!(doc.resources().len(), 1);
    assert_eq!(doc.resources()[0].properties, "cover-image");
    assert_eq!(doc.resources()[0].media_type, "image/png");
    let img = doc.resource_bytes(0).expect("cover bytes");
    assert!(img.len() > 60 && img.starts_with(b"\x89PNG"));

    let mut images = 0usize;
    let mut tables = 0usize;
    let mut notes = 0usize;
    let mut heads = 0usize;
    for n in doc.nodes() {
        match n.kind {
            NodeKind::Image => {
                images += 1;
                let (res, _) = doc
                    .resolve(0, n.attribute("src").expect("src"))
                    .expect("resolve img");
                assert_eq!(res, Some(0));
            }
            NodeKind::Table => tables += 1,
            NodeKind::Note => notes += 1,
            NodeKind::Heading => heads += 1,
            NodeKind::Link => {
                assert_eq!(n.attribute("role"), Some("doc-noteref"));
                let (_, target) = doc
                    .resolve(0, n.attribute("href").expect("href"))
                    .expect("resolve note link");
                assert_eq!(doc.nodes()[target.expect("target")].kind, NodeKind::Note);
            }
            _ => {}
        }
    }
    assert_eq!((images, tables, notes, heads), (1, 1, 1, 1));

    // ZIP-wrapped FBZ and gzip-wrapped FBZ round-trip
    let rich_bytes = fixture_bytes("rich.fb2");
    let zip_fbz = build_zip(&[("book.fb2", &rich_bytes, CompressionMethod::Deflated)]);
    let doc_zip = parse_fb2(&zip_fbz).expect("zip fbz");
    assert_eq!(doc_zip.text(), doc.text());

    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&rich_bytes).expect("gz write");
    let gz_fbz = gz.finish().expect("gz finish");
    let doc_gz = parse_fb2(&gz_fbz).expect("gz fbz");
    assert_eq!(doc_gz.text(), doc.text());

    // Strict base64 cases from tests/test_fb2.c
    let prefix = "<FictionBook xmlns='http://www.gribuser.ru/xml/fictionbook/2.0' xmlns:l='http://www.w3.org/1999/xlink'><body><section><p>Body</p></section></body>";
    for (enc, expected) in [
        ("", b"".as_slice()),
        ("TQ==", b"M"),
        ("TWE=", b"Ma"),
        ("TWFu", b"Man"),
        (" T W\nF\tu\r ", b"Man"),
    ] {
        let xml = format!(
            "{prefix}<binary id='x' content-type='application/octet-stream'>{enc}</binary></FictionBook>"
        );
        let d = parse_fb2(xml.as_bytes()).unwrap_or_else(|e| panic!("b64 {enc}: {e}"));
        assert_eq!(d.resource_bytes(0).expect("res"), expected);
    }
    for bad in [
        "A", "AA", "AAA", "A===", "=AAA", "AA=A", "AAAA=", "AA==A", "AB==", "AAB=", "!!!!", "AAA-",
        "TQ==TQ==",
    ] {
        let xml = format!(
            "{prefix}<binary id='x' content-type='application/octet-stream'>{bad}</binary></FictionBook>"
        );
        assert_eq!(
            parse_fb2(xml.as_bytes()).unwrap_err().status,
            Status::Format,
            "should reject {bad}"
        );
    }

    // Strict windows-1251 encoding: valid Cyrillic and undefined byte 0x98 rejected
    let cp1251_ok = b"<?xml version=\"1.0\" encoding=\"windows-1251\"?><FictionBook xmlns='http://www.gribuser.ru/xml/fictionbook/2.0'><body><p>\xcf\xf0\xe8\xe2\xe5\xf2</p></body></FictionBook>";
    let d1251 = parse_fb2(cp1251_ok).expect("cp1251 ok");
    assert_eq!(d1251.text(), "Привет");
    let cp1251_bad = b"<?xml version=\"1.0\" encoding=\"windows-1251\"?><FictionBook xmlns='http://www.gribuser.ru/xml/fictionbook/2.0'><body><p>\x98</p></body></FictionBook>";
    assert_eq!(parse_fb2(cp1251_bad).unwrap_err().status, Status::Encoding);

    // Invalid FB2 XML fixtures
    assert!(open(fixtures_dir().join("entity.fb2")).is_err());
    assert!(open(fixtures_dir().join("deep.fb2")).is_err());
    for bad_xml in [
        "<FictionBook xmlns='urn:wrong'><body><p>Bad namespace</p></body></FictionBook>",
        "<html><body>Wrong root</body></html>",
        "<FictionBook><description/></FictionBook>",
        "<!DOCTYPE FictionBook [<!ENTITY x 'blocked'>]><FictionBook><body><p>&x;</p></body></FictionBook>",
        "<FictionBook><body><image href='#missing'/></body></FictionBook>",
        "<FictionBook><body><p>Text</p></body><binary id='x'>TQ==</binary><binary id='x'>TQ==</binary></FictionBook>",
    ] {
        assert_eq!(
            parse_fb2(bad_xml.as_bytes()).unwrap_err().status,
            Status::Format,
            "{bad_xml}"
        );
    }
}

#[test]
fn epub_fixtures_navigation_rtl_security_and_validation() {
    let sample = open(fixtures_dir().join("sample.epub")).expect("open sample.epub");
    assert_eq!(sample.format(), Format::Epub);
    assert_ne!(sample.text(), "");

    let exported = export_epub(&sample, None).expect("export epub");
    validate_epub_memory(&exported).expect("exported epub passes strict OCF validation");
    let reopened = parse_epub(&exported).expect("reopen exported epub");
    assert_eq!(reopened.text(), sample.text());

    // Tampered mimetype must fail strict validation.
    let bad_mime = build_zip(&[
        ("mimetype", b"text/plain", CompressionMethod::Stored),
        (
            "META-INF/container.xml",
            b"<container/>",
            CompressionMethod::Deflated,
        ),
    ]);
    assert_eq!(
        validate_epub_memory(&bad_mime).unwrap_err().status,
        Status::Format
    );
    let compressed_mime = build_zip(&[
        (
            "mimetype",
            b"application/epub+zip",
            CompressionMethod::Deflated,
        ),
        (
            "META-INF/container.xml",
            b"<container/>",
            CompressionMethod::Deflated,
        ),
    ]);
    assert_eq!(
        validate_epub_memory(&compressed_mime).unwrap_err().status,
        Status::Format
    );

    let complex = open(fixtures_dir().join("complex-text.epub")).expect("complex-text.epub");
    assert_ne!(complex.text(), "");

    let repeated = open(fixtures_dir().join("repeated-spine.epub")).expect("repeated-spine.epub");
    assert_eq!(
        repeated.text(),
        "Before TARGET after.\nBefore TARGET after.\nUnique chapter text."
    );
    assert_eq!(repeated.chapters().len(), 3);
    assert_eq!(repeated.chapters()[0].path, repeated.chapters()[1].path);

    assert_eq!(
        open(fixtures_dir().join("structure-nodes.epub"))
            .unwrap_err()
            .status,
        Status::Limit,
        "structure-nodes.epub must fail with EXR_LIMIT"
    );

    // Navigation & TOC fixtures
    for name in [
        "navigation-epub2.epub",
        "navigation-epub3.epub",
        "toc-nav.epub",
        "toc-ncx.epub",
        "toc-license-nav.epub",
        "toc-recovery.epub",
        "toc-no-navigation.epub",
        "toc-unicodecase.epub",
    ] {
        let p = fixtures_dir().join(name);
        if p.exists() {
            let d = open(&p).unwrap_or_else(|e| panic!("open {name}: {e}"));
            let toc = d.toc();
            if name == "toc-nav.epub" {
                assert!(toc.iter().any(|t| t.source == TocSource::Nav));
            } else if name == "toc-ncx.epub" || name == "toc-license-nav.epub" {
                assert!(toc.iter().any(|t| t.source == TocSource::Ncx));
            }
        }
    }

    // Cover import fixtures
    for name in ["cover-import.epub", "cover-import-epub2.epub"] {
        let p = fixtures_dir().join(name);
        if p.exists() {
            let d = open(&p).unwrap_or_else(|e| panic!("open {name}: {e}"));
            assert!(
                d.resources()
                    .iter()
                    .any(|r| r.properties.contains("cover-image")),
                "expected cover-image in {name}"
            );
        }
    }

    // RTL fixture
    let rtl_path = fixtures_dir().join("rtl").join("arabic-journey.epub");
    if rtl_path.exists() {
        let d = open(&rtl_path).expect("arabic-journey.epub");
        assert_eq!(d.page_progression(), Direction::Rtl);
    }

    // Security / invalid fixtures
    assert!(open(fixtures_dir().join("bomb.epub")).is_err());
    assert!(open(fixtures_dir().join("unsafe.epub")).is_err());
    assert!(open(fixtures_dir().join("structure-entity.epub")).is_err());

    let lcp = fixtures_dir().join("lcp").join("normal.epub");
    if lcp.exists() {
        let err = open(&lcp).unwrap_err();
        assert_eq!(
            err.status,
            Status::DrmPassphraseRequired,
            "unexpected LCP error: {err}"
        );
    }
}

#[test]
fn xml_metadata_text_counts_each_text_node_once_and_keeps_creator_entries() {
    let sample = open(fixtures_dir().join("sample.epub")).expect("open sample.epub");
    assert_eq!(sample.title(), "Native EPUB");
    let sample_titles: Vec<&str> = sample
        .metadata()
        .iter()
        .filter(|entry| entry.key == "http://purl.org/dc/terms/title")
        .map(|entry| entry.value.as_str())
        .collect();
    assert_eq!(sample_titles, ["Native EPUB"]);

    // EPUB 3 nav mixed inline markup must remain a single label.
    let nav = open(fixtures_dir().join("navigation-epub3.epub")).expect("open navigation fixture");
    assert_eq!(nav.title(), "Navigation fixture");
    let toc = nav.toc();
    assert_eq!(toc[0].title, "First & chapter");
    assert!(toc.iter().any(|entry| entry.title == "Group"));
    assert!(
        nav.metadata()
            .iter()
            .all(|entry| entry.value != "Navigation fixtureNavigation fixture")
    );

    // Mixed inline markup, comments, and intentional word repetition in OPF metadata.
    let opf = br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Native <em>EPUB</em> EPUB<!--not text--></dc:title><dc:creator>Alice <span>Writer</span></dc:creator><dc:creator>Bob</dc:creator><dc:language>en</dc:language></metadata><manifest><item id="c" href="c.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#;
    let chapter = br#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><body><p>Body</p></body></html>"#;
    let epub = make_epub(&[("OPS/book.opf", opf), ("OPS/c.xhtml", chapter)]);
    let doc = parse_epub(&epub).expect("parse mixed metadata epub");
    assert_eq!(doc.title(), "Native EPUB EPUB");
    let titles: Vec<&str> = doc
        .metadata()
        .iter()
        .filter(|entry| entry.key == "http://purl.org/dc/terms/title")
        .map(|entry| entry.value.as_str())
        .collect();
    assert_eq!(titles, ["Native EPUB EPUB"]);
    let creators: Vec<&str> = doc
        .metadata()
        .iter()
        .filter(|entry| entry.key == "http://purl.org/dc/terms/creator")
        .map(|entry| entry.value.as_str())
        .collect();
    assert_eq!(creators, ["Alice Writer", "Bob"]);
    assert_eq!(doc.language(), Some("en"));

    // FB2 book-title uses the DOM raw-text walk; repeated words stay intact once.
    let fb2 = br#"<?xml version="1.0" encoding="UTF-8"?><FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description><title-info><book-title>Native <emphasis>FB2</emphasis> FB2</book-title><lang>en</lang></title-info></description><body><section><p>Body text.</p></section></body></FictionBook>"#;
    let fb = parse_fb2(fb2).expect("parse mixed metadata fb2");
    assert_eq!(fb.title(), "Native FB2 FB2");
    let fb_titles: Vec<&str> = fb
        .metadata()
        .iter()
        .filter(|entry| entry.key == "http://purl.org/dc/terms/title")
        .map(|entry| entry.value.as_str())
        .collect();
    assert_eq!(fb_titles, ["Native FB2 FB2"]);
    assert_eq!(fb.language(), Some("en"));

    // DOCX core.xml title/creator extraction uses the same DOM text walk once per entry.
    let document_xml = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Body</w:t></w:r></w:p></w:body></w:document>"#;
    let core_xml = br#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Native <span>DOCX</span> DOCX</dc:title><dc:creator>Alice</dc:creator><dc:creator>Bob</dc:creator><dc:language>en</dc:language></cp:coreProperties>"#;
    let docx = build_zip(&[
        ("word/document.xml", document_xml, CompressionMethod::Stored),
        ("docProps/core.xml", core_xml, CompressionMethod::Stored),
    ]);
    let docx_doc = parse_docx(&docx).expect("parse mixed metadata docx");
    assert_eq!(docx_doc.title(), "Native DOCX DOCX");
    let docx_titles: Vec<&str> = docx_doc
        .metadata()
        .iter()
        .filter(|entry| entry.key == "http://purl.org/dc/terms/title")
        .map(|entry| entry.value.as_str())
        .collect();
    assert_eq!(docx_titles, ["Native DOCX DOCX"]);
    let docx_creators: Vec<&str> = docx_doc
        .metadata()
        .iter()
        .filter(|entry| entry.key == "http://purl.org/dc/terms/creator")
        .map(|entry| entry.value.as_str())
        .collect();
    assert_eq!(docx_creators, ["Alice", "Bob"]);
}

#[test]
fn epub_media_elements_duration_probes_and_smil_overlays() {
    let wav = make_wav_1s();
    let mp4 = make_mp4_12500ms();
    let mp3 = make_mp3_100frames();
    let opf = br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/><item id="a" href="audio/a.wav" media-type="audio/wav"/><item id="v" href="video/v.mp4" media-type="video/mp4"/><item id="w" href="video/v.webm" media-type="video/webm"/><item id="bg" href="audio/bg.mp3" media-type="audio/mpeg"/><item id="p" href="img/p.png" media-type="image/png"/></manifest><spine><itemref idref="c1"/></spine></package>"#;
    let c1 = br#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>t</title></head><body><p>Intro</p><audio src="audio/a.wav" controls="controls">no audio</audio><video controls="controls" poster="img/p.png"><source src="video/v.mp4" type="video/mp4"/><source src="video/v.webm" type="video/webm"/></video><audio src="audio/bg.mp3" autoplay="autoplay" loop="loop"/><audio src="audio/a.wav" hidden="hidden"/><p>Outro</p></body></html>"#;
    let epub = make_epub(&[
        ("OPS/book.opf", opf),
        ("OPS/c1.xhtml", c1),
        ("OPS/audio/a.wav", &wav),
        ("OPS/video/v.mp4", &mp4),
        ("OPS/video/v.webm", b"x"),
        ("OPS/audio/bg.mp3", &mp3),
        ("OPS/img/p.png", b"x"),
    ]);
    let doc = parse_epub(&epub).expect("media epub");
    let media = doc.media();
    assert_eq!(media.len(), 4);
    assert_eq!(media[0].kind, MediaKind::Audio);
    assert_eq!(media[0].state, MediaState::Available);
    assert_eq!(media[0].duration_ms, 1000);
    assert_ne!(media[0].flags & MEDIA_CONTROLS, 0);
    assert_eq!(media[1].kind, MediaKind::Video);
    assert_eq!(media[1].duration_ms, 12_500);
    assert_eq!(media[1].source_count, 2);
    assert_eq!(media[1].poster.as_deref(), Some("OPS/img/p.png"));
    assert_ne!(media[2].flags & MEDIA_BACKGROUND, 0);
    assert_ne!(media[2].flags & MEDIA_DURATION_ESTIMATED, 0);
    assert!(media[2].duration_ms > 2500 && media[2].duration_ms < 2700);
    assert_ne!(media[3].flags & MEDIA_HIDDEN, 0);
    assert!(media[3].placeholder.is_none());

    let t = doc.text();
    assert!(t.contains("[Audio: a.wav, 0:01]"));
    assert!(t.contains("[Video: v.mp4, 0:13]"));
    assert!(t.contains("[Audio: bg.mp3, about 0:03]"));
    assert!(!t.contains("no audio"));

    // Exported EPUB drops synthesized placeholders and preserves fallback text.
    let exp = export_epub(&doc, None).expect("export media epub");
    let mut z = zip::ZipArchive::new(Cursor::new(exp)).expect("zip");
    let mut c1_xml = String::new();
    std::io::Read::read_to_string(&mut z.by_name("OPS/c1.xhtml").expect("c1"), &mut c1_xml)
        .expect("read c1");
    assert!(c1_xml.contains("no audio"));
    assert!(!c1_xml.contains("[Audio:"));
    assert!(!c1_xml.contains("[Video:"));

    // SMIL Media Overlays
    let ov_opf = br##"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><meta property="media:duration" refines="#ov1">0:00:09.5</meta><meta property="media:active-class">-epub-media-overlay-active</meta></metadata><manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml" media-overlay="ov1"/><item id="ov1" href="c1.smil" media-type="application/smil+xml"/><item id="a" href="audio/a.wav" media-type="audio/wav"/></manifest><spine><itemref idref="c1"/></spine></package>"##;
    let smil = br#"<smil xmlns="http://www.w3.org/ns/SMIL" version="3.0"><body><seq><par id="p1"><text src="c1.xhtml#s1"/><audio src="audio/a.wav" clipBegin="0:00:00.000" clipEnd="0:00:01.500"/></par><par id="p2"><text src="c1.xhtml#s2"/><audio src="audio/a.wav" clipBegin="1.5s" clipEnd="3000ms"/></par><par id="p3"><text src="c1.xhtml#s3"/><audio src="audio/gone.wav" clipBegin="0:01" clipEnd="0:02"/></par><par id="p4"><text src="c1.xhtml#nope"/><audio src="audio/a.wav" clipBegin="0:03"/></par></seq></body></smil>"#;
    let ov_c1 = br#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>t</title></head><body><p id="s1">One.</p><p id="s2">Two.</p><p id="s3">Three.</p></body></html>"#;
    let ov_epub = make_epub(&[
        ("OPS/book.opf", ov_opf),
        ("OPS/c1.xhtml", ov_c1),
        ("OPS/c1.smil", smil),
        ("OPS/audio/a.wav", &wav),
    ]);
    let ov_doc = parse_epub(&ov_epub).expect("overlay epub");
    let overlays = parse_media_overlays(&ov_doc, ov_doc.package_doc.as_deref().expect("pkg"))
        .expect("parse overlays");
    assert_eq!(overlays.len(), 1);
    let o = &overlays[0];
    assert_eq!(o.duration_ms, 9500);
    assert_eq!(o.active_class, "-epub-media-overlay-active");
    assert_eq!(o.clips.len(), 4);
    assert_eq!(o.missing_audio, 1);
    assert_eq!(o.unresolved_text, 1);
    assert_eq!(
        &ov_doc.text()[o.clips[0].text_start.unwrap()..o.clips[0].text_end.unwrap()],
        "One."
    );
    assert_eq!(o.clips[0].clip_begin_ms, 0);
    assert_eq!(o.clips[0].clip_end_ms, 1500);
    assert!(o.clips[0].audio_present);
    assert!(!o.clips[2].audio_present);
    assert!(o.clips[3].text_start.is_none());
    assert_eq!(o.clips[3].clip_end_ms, -1);
}

#[test]
fn docx_rich_numbering_validation_and_fixture_scan() {
    const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    let sample = open(fixtures_dir().join("sample.docx")).expect("sample.docx");
    assert_ne!(sample.text(), "");

    let doc = open(fixtures_dir().join("rich.docx")).expect("rich.docx");
    let text = doc.text();
    for expected in [
        "Normal Bold Styled",
        "Inserted Result",
        "Fallback",
        "3. List first",
        "3.a) Nested",
        "4. List second",
        "5. List resumed",
        "10. Restart",
        "IV) Roman",
        "• Bullet",
        "6. Styled list",
        "e) Never first",
        "f) Never second",
        "Note text.",
        "Endnote text.",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }
    for forbidden in [
        "Separator ignored",
        "Orphan ignored",
        "Deleted",
        "Instruction",
        "Should not appear",
    ] {
        assert!(!text.contains(forbidden), "unexpected {forbidden:?}");
    }
    assert_eq!(doc.resources().len(), 2);
    assert_ne!(doc.resources()[0].id, doc.resources()[1].id);
    assert_eq!(doc.resources()[0].media_type, "image/png");
    assert_eq!(doc.resources()[0].path, "Content/images/图#%?.png");
    assert!(doc.resource_bytes(0).expect("img").starts_with(b"\x89PNG"));

    let (
        mut images,
        mut tables,
        mut rowspan,
        mut colspan,
        mut heads,
        mut notes,
        mut refs,
        mut backlinks,
    ) = (
        0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize,
    );
    for n in doc.nodes() {
        match n.kind {
            NodeKind::Image => {
                images += 1;
                assert_eq!(n.attribute("width"), Some("24.0000"));
                assert_eq!(n.attribute("height"), Some("12.0000"));
            }
            NodeKind::Table => tables += 1,
            NodeKind::Cell => {
                if let Some(rs) = n.attribute("rowspan") {
                    assert_eq!(rs, "2");
                    rowspan += 1;
                }
                if let Some(cs) = n.attribute("colspan") {
                    assert_eq!(cs, "2");
                    colspan += 1;
                }
            }
            NodeKind::Heading => heads += 1,
            NodeKind::Note => notes += 1,
            NodeKind::Link => {
                let role = n.attribute("role");
                if role == Some("doc-noteref") {
                    refs += 1;
                }
                if role == Some("doc-backlink") {
                    backlinks += 1;
                }
            }
            _ => {}
        }
    }
    assert_eq!(
        (
            images, tables, rowspan, colspan, heads, notes, refs, backlinks
        ),
        (2, 1, 1, 1, 1, 2, 3, 2)
    );

    // Synthetic numbering & validation cases from tests/test_docx.c
    let num_rels = format!(
        "<Relationships xmlns='{REL}'><Relationship Id='n' Type='{R}/numbering' Target='numbering.xml'/></Relationships>"
    );
    let num_body =
        "<w:p><w:pPr><w:numPr><w:numId w:val='1'/></w:numPr></w:pPr><w:r><w:t>X</w:t></w:r></w:p>";
    for (fmt, start, pat, exp) in [
        ("decimal", 0, Some("%1."), Some("0. X")),
        ("decimalZero", 3, Some("%1."), Some("03. X")),
        ("upperLetter", 27, Some("%1."), Some("AA. X")),
        ("lowerLetter", 28, Some("%1."), Some("ab. X")),
        ("lowerRoman", 49, Some("%1."), Some("xlix. X")),
        ("upperRoman", 4000, Some("%1."), Some("4000. X")),
        ("bullet", 1, None, Some("• X")),
        ("none", 1, None, Some("X")),
        ("chineseCounting", 1, Some("%1、"), Some("一、 X")),
        (
            "chineseLegalSimplified",
            2,
            Some("（%1）"),
            Some("（贰） X"),
        ),
        ("decimalEnclosedCircle", 3, Some("%1"), Some("③ X")),
        ("ideographTraditional", 1, Some("%1、"), Some("甲、 X")),
        ("unknownFormat", 1, Some("%1."), None),
    ] {
        let lt = pat.map_or(String::new(), |p| format!("<w:lvlText w:val='{p}'/>"));
        let num = format!(
            "<w:numbering xmlns:w='{W}'><w:abstractNum w:abstractNumId='0'><w:lvl w:ilvl='0'><w:start w:val='{start}'/><w:numFmt w:val='{fmt}'/>{lt}</w:lvl></w:abstractNum><w:num w:numId='1'><w:abstractNumId w:val='0'/></w:num></w:numbering>"
        );
        let bytes = make_docx(num_body, Some(&num_rels), None, None, Some(&num));
        let res = parse_docx(&bytes);
        if let Some(expected) = exp {
            let d = res.unwrap_or_else(|e| panic!("counter {fmt}: {e}"));
            assert!(d.text().contains(expected), "{fmt}: got {:?}", d.text());
        } else {
            assert_eq!(res.unwrap_err().status, Status::Format);
        }
    }

    // Style cycle rejected
    let cycle_rels = format!(
        "<Relationships xmlns='{REL}'><Relationship Id='s' Type='{R}/styles' Target='styles.xml'/></Relationships>"
    );
    let cycle_styles = format!(
        "<w:styles xmlns:w='{W}'><w:style w:styleId='Cycle'><w:basedOn w:val='Cycle'/></w:style></w:styles>"
    );
    let cycle = make_docx(
        "<w:p><w:pPr><w:pStyle w:val='Cycle'/></w:pPr><w:r><w:t>Cycle</w:t></w:r></w:p>",
        Some(&cycle_rels),
        Some(&cycle_styles),
        None,
        None,
    );
    assert_eq!(parse_docx(&cycle).unwrap_err().status, Status::Format);

    // Panic-free scan across docx-edit and docx-real fixtures
    let mut files = Vec::new();
    for sub in ["docx-edit", "docx-real"] {
        collect_ext(&fixtures_dir().join(sub), "docx", &mut files);
    }
    files.sort();
    let mut opened = 0usize;
    let mut panics = Vec::new();
    for path in &files {
        let Ok(bytes) = fs::read(path) else {
            continue;
        };
        let outcome = catch_unwind(AssertUnwindSafe(|| parse_docx(&bytes).is_ok()));
        match outcome {
            Ok(true) => opened += 1,
            Ok(false) => {}
            Err(_) => panics.push(path.display().to_string()),
        }
    }
    println!(
        "DOCX extra scan: total={}, opened={}, panics={}",
        files.len(),
        opened,
        panics.len()
    );
    assert!(panics.is_empty(), "DOCX panics: {panics:?}");
}

#[test]
fn rtf_sample_rich_links_pictures_and_invalid() {
    let sample = open(fixtures_dir().join("sample.rtf")).expect("sample.rtf");
    assert_ne!(sample.text(), "");

    let rich = br"{\rtf1\ansi\ansicpg1252\uc1{\colortbl;\red18\green52\blue86;}{\info ignored metadata}\pard\qc\sb60 Normal {\b bold} {\i italic} {\fs36\cf1 color} normal {\ul under}{\strike strike}\par\pard\li120\fi60 Second\line third}";
    let doc = parse_rtf(rich).expect("rich rtf");
    assert_eq!(
        doc.text(),
        "Normal bold italic color normal understrike\nSecond\nthird"
    );
    let paragraphs = doc
        .nodes()
        .iter()
        .filter(|n| n.kind == NodeKind::Paragraph)
        .count();
    let breaks = doc
        .nodes()
        .iter()
        .filter(|n| n.kind == NodeKind::Break)
        .count();
    assert_eq!((paragraphs, breaks), (2, 1));

    // Links, bookmarks, fonts, title
    let lf = br#"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\fnil SourceSerif;}{\f1\fswiss Alt\u20013?;}}{\info{\title Test \u20013? title}{\author Hidden author}}A{\*\bkmkstart target}{\*\bkmkend target}{\field{\*\fldinst HYPERLINK "https://example.test/?a=1&b=2"}{\fldrslt \f1 Web {\b bold}}} {\field{\*\fldinst HYPERLINK \\l "target"}{\fldrslt Back}} {\field{\*\fldinst DATE}{\fldrslt Date result}}}"#;
    let lf_doc = parse_rtf(lf).expect("links_fonts rtf");
    assert_eq!(lf_doc.title(), "Test 中 title");
    assert_eq!(lf_doc.text(), "AWeb bold Back Date result");
    let link_count = lf_doc
        .nodes()
        .iter()
        .filter(|n| n.kind == NodeKind::Link)
        .count();
    assert_eq!(link_count, 3);

    // Embedded PNG picture (hex + binary)
    let fb2 = open(fixtures_dir().join("rich.fb2")).expect("rich.fb2");
    let png = fb2.resource_bytes(0).expect("png");
    let mut rtf_bin = format!(
        "{{\\rtf1 A{{\\pict\\pngblip\\picwgoal360\\pichgoal180\\bin{} ",
        png.len()
    )
    .into_bytes();
    rtf_bin.extend_from_slice(&png);
    rtf_bin.extend_from_slice(b"}B}");
    let p_doc = parse_rtf(&rtf_bin).expect("rtf bin png");
    assert_eq!(p_doc.text(), "AB");
    assert_eq!(p_doc.resources()[0].media_type, "image/png");
    assert_eq!(p_doc.resource_bytes(0).expect("copied png"), png);

    let mut hex = String::new();
    for &b in &png {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02x}");
    }
    let rtf_hex = format!(
        "{{\\rtf1 A{{\\*\\shppict{{\\pict\\pngblip\\picwgoal360\\pichgoal180 {hex}}}}}{{\\nonshppict{{\\pict\\pngblip {hex}}}}}B}}"
    );
    let ph_doc = parse_rtf(rtf_hex.as_bytes()).expect("rtf hex png");
    assert_eq!(ph_doc.text(), "AB");
    assert_eq!(ph_doc.resources().len(), 1);

    // Invalid RTF cases
    for bad in [
        r"{\rtf1{\colortbl;\red256\green0\blue0;}\cf1 bad}",
        r"{\rtf1\cf1 missing color}",
        r"{\rtf1\fs0 invalid size}",
        r"{\rtf1{\pict\pngblip 89504e4}",
        r"{\rtf1{\pict\pngblip 0001020304050607}",
        r"{\rtf1{\pict\pngblip ZZ}",
    ] {
        assert_eq!(
            parse_rtf(bad.as_bytes()).unwrap_err().status,
            Status::Format,
            "{bad}"
        );
    }
}

#[test]
fn mobi_codecs_and_kf8_fixtures() {
    let sample = open(fixtures_dir().join("sample.mobi")).expect("sample.mobi");
    assert_ne!(sample.text(), "");

    let valid = [
        "mobi-huff.mobi",
        "mobi-huff-trailers.mobi",
        "mobi-huff-split.mobi",
        "mobi-huff-many-trailers.mobi",
        "mobi-raw-trailers.mobi",
        "mobi-palmdoc-trailers.mobi",
    ];
    for name in valid {
        let d = open(fixtures_dir().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(d.text(), "HUFF native reading.", "{name}");
    }
    assert_eq!(
        open(fixtures_dir().join("mobi-huff-cp1252.mobi"))
            .expect("cp1252")
            .text(),
        "Café"
    );
    assert_eq!(
        open(fixtures_dir().join("mobi-huff-recursive.mobi"))
            .expect("rec")
            .text(),
        "Recursive"
    );
    assert_eq!(
        open(fixtures_dir().join("mobi-huff-long-code.mobi"))
            .expect("long")
            .text(),
        "X"
    );
    assert_eq!(
        open(fixtures_dir().join("mobi-huff-short-code.mobi"))
            .expect("short")
            .text(),
        "X"
    );
    assert_eq!(
        open(fixtures_dir().join("mobi-huff-depth-64.mobi"))
            .expect("d64")
            .text(),
        "X"
    );
    assert_eq!(
        open(fixtures_dir().join("mobi-palmdoc-overlap.mobi"))
            .expect("ov")
            .text(),
        "AAAAAAAAAAA"
    );
    assert_eq!(
        open(fixtures_dir().join("mobi-huff-depth-65.mobi"))
            .unwrap_err()
            .status,
        Status::Limit
    );
    assert_eq!(
        open(fixtures_dir().join("mobi-huff-expansion.mobi"))
            .unwrap_err()
            .status,
        Status::Limit
    );

    let bad = [
        "mobi-huff-cycle.mobi",
        "mobi-huff-zero-length.mobi",
        "mobi-huff-bad-offset.mobi",
        "mobi-huff-truncated-phrase.mobi",
        "mobi-huff-missing-dict.mobi",
        "mobi-huff-bad-code.mobi",
        "mobi-huff-bad-prefix.mobi",
        "mobi-palmdoc-cross-record.mobi",
        "mobi-palmdoc-truncated.mobi",
        "mobi-bad-directory.mobi",
        "mobi-bad-trailer.mobi",
    ];
    for name in bad {
        let err = open(fixtures_dir().join(name)).unwrap_err();
        assert_eq!(err.status, Status::Format, "{name}: {err}");
    }

    // All 6 kf8-encoding-* and kf8-limit-* fixtures are deliberately invalid (tests/test_kf8.c).
    for (name, expected) in [
        ("kf8-encoding-guide.azw3", Status::Encoding),
        ("kf8-encoding-title-invalid.azw3", Status::Encoding),
        ("kf8-encoding-title-nul.azw3", Status::Encoding),
        ("kf8-limit-font.azw3", Status::Limit),
        ("kf8-limit-guide.azw3", Status::Limit),
        ("kf8-limit-title.azw3", Status::Limit),
    ] {
        let err = open(fixtures_dir().join(name)).unwrap_err();
        assert_eq!(err.status, expected, "{name}: {err}");
    }

    // KF8 valid fixtures & full kf8-* panic-free scan
    let mut kf8_files = Vec::new();
    collect_ext(&fixtures_dir(), "azw3", &mut kf8_files);
    kf8_files.sort();
    assert!(!kf8_files.is_empty(), "expected kf8 azw3 fixtures");
    let mut valid_ok = 0usize;
    let mut bad_rejected = 0usize;
    let mut panics = Vec::new();
    for path in &kf8_files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let Ok(bytes) = fs::read(path) else {
            continue;
        };
        let outcome = catch_unwind(AssertUnwindSafe(|| parse_mobi(&bytes)));
        match outcome {
            Ok(Ok(_)) => {
                assert!(
                    !name.starts_with("kf8-bad-"),
                    "bad KF8 fixture accepted: {name}"
                );
                valid_ok += 1;
            }
            Ok(Err(_)) => {
                if name.starts_with("kf8-bad-") {
                    bad_rejected += 1;
                }
            }
            Err(_) => panics.push(name),
        }
    }
    println!(
        "KF8 fixture scan: total={}, valid_ok={}, bad_rejected={}, panics={}",
        kf8_files.len(),
        valid_ok,
        bad_rejected,
        panics.len()
    );
    assert!(panics.is_empty(), "KF8 panics: {panics:?}");
    assert!(
        valid_ok >= 10,
        "expected valid KF8 fixtures to open, got {valid_ok}"
    );
    assert!(
        bad_rejected >= 10,
        "expected bad KF8 fixtures to fail, got {bad_rejected}"
    );
}

#[test]
fn document_construct_anchor_cfi_export_and_pagination() {
    // 1. Atomic Document::create construction
    let input = DocumentInput {
        title: "Host supplied document".to_owned(),
        nodes: vec![
            NodeInput {
                kind: NodeKind::Document,
                parent: None,
                name: None,
                text: None,
                attributes: vec![],
            },
            NodeInput {
                kind: NodeKind::Chapter,
                parent: Some(0),
                name: Some("unit".to_owned()),
                text: None,
                attributes: vec![],
            },
            NodeInput {
                kind: NodeKind::Heading,
                parent: Some(1),
                name: None,
                text: None,
                attributes: vec![],
            },
            NodeInput {
                kind: NodeKind::Text,
                parent: Some(2),
                name: None,
                text: Some("Heading".to_owned()),
                attributes: vec![],
            },
            NodeInput {
                kind: NodeKind::Paragraph,
                parent: Some(1),
                name: None,
                text: None,
                attributes: vec![Attribute::new("id", "paragraph")],
            },
            NodeInput {
                kind: NodeKind::Text,
                parent: Some(4),
                name: None,
                text: Some("  alpha \t".to_owned()),
                attributes: vec![],
            },
            NodeInput {
                kind: NodeKind::Link,
                parent: Some(4),
                name: Some("reference".to_owned()),
                text: None,
                attributes: vec![Attribute::new("href", "../aux%23%25%3F.unit#note")],
            },
            NodeInput {
                kind: NodeKind::Text,
                parent: Some(6),
                name: None,
                text: Some("中文".to_owned()),
                attributes: vec![],
            },
            NodeInput {
                kind: NodeKind::Text,
                parent: Some(4),
                name: None,
                text: Some(" \n tail  ".to_owned()),
                attributes: vec![],
            },
            NodeInput {
                kind: NodeKind::Chapter,
                parent: Some(0),
                name: None,
                text: None,
                attributes: vec![],
            },
            NodeInput {
                kind: NodeKind::Note,
                parent: Some(9),
                name: Some("host-note".to_owned()),
                text: None,
                attributes: vec![Attribute::new("id", "note")],
            },
            NodeInput {
                kind: NodeKind::Text,
                parent: Some(10),
                name: None,
                text: Some("Aux text.".to_owned()),
                attributes: vec![],
            },
        ],
        chapters: vec![
            ChapterInput {
                id: "main".to_owned(),
                path: "chapters/main.unit".to_owned(),
                root: 1,
                in_reading_order: true,
            },
            ChapterInput {
                id: "notes".to_owned(),
                path: "aux#%?.unit".to_owned(),
                root: 9,
                in_reading_order: false,
            },
        ],
        resources: vec![
            ResourceInput {
                id: "missing".to_owned(),
                path: "attachments/missing".to_owned(),
                media_type: "application/octet-stream".to_owned(),
                properties: String::new(),
                data: None,
            },
            ResourceInput {
                id: "empty".to_owned(),
                path: "attachments/empty".to_owned(),
                media_type: "application/octet-stream".to_owned(),
                properties: String::new(),
                data: Some(Vec::new()),
            },
        ],
    };
    let doc = Document::create(&input).expect("create");
    assert_eq!(doc.text(), "Heading\nalpha 中文 tail");
    assert_eq!(
        doc.resolve(0, "../aux%23%25%3F.unit#note")
            .expect("resolve"),
        (None, Some(10))
    );
    assert_eq!(
        doc.resolve(1, "chapters/main.unit#paragraph")
            .expect("resolve"),
        (None, Some(4))
    );
    assert_eq!(doc.resource_bytes(1).expect("empty"), [] as [u8; 0]);
    assert_eq!(doc.resource_bytes(0).unwrap_err().status, Status::Format);

    // Pagination input snapshot
    let page_in = doc.pagination_input(None).expect("pagination input");
    assert_eq!(page_in.spine_chapters, vec![0]);
    assert_eq!(page_in.blocks.len(), 2);
    assert_eq!(page_in.blocks[0].heading, 1);
    assert_eq!(page_in.blocks[1].text, "alpha 中文 tail");

    // 2. Anchor + W3C Web Annotation JSON round-trip
    let left = "abcdefghijklmnopqrstuvwxyzABCDEF";
    let right = "0123456789abcdefghijklmnopqrstuv";
    let orig = parse_txt(format!("before-{left}TARGET{right}-after").as_bytes()).expect("txt");
    let start = orig.text().find("TARGET").unwrap();
    let anchor = Anchor::create(&orig, start, start + 6).expect("anchor create");
    assert_eq!(anchor.exact.as_deref(), Some("TARGET"));
    assert_eq!(anchor.prefix.as_deref(), Some(left));
    assert_eq!(anchor.suffix.as_deref(), Some(right));
    let m = anchor.resolve(&orig, None).expect("resolve");
    assert_eq!(m.state, AnchorState::Found);
    assert_eq!(m.range, Some((start, start + 6)));

    let shifted = parse_txt(format!("Inserted. before-{left}TARGET{right}-after").as_bytes())
        .expect("shifted");
    let m2 = anchor.resolve(&shifted, None).expect("resolve shifted");
    assert_eq!(m2.state, AnchorState::Found);
    assert_eq!(
        m2.range,
        Some((start + "Inserted. ".len(), start + "Inserted. ".len() + 6))
    );

    let ann = TextAnnotation {
        id: Some("ann-1".to_owned()),
        source: "book".to_owned(),
        text: "Note body".to_owned(),
        anchor,
    };
    let json = ann.export_json().expect("export json");
    let ann2 = TextAnnotation::import_json(json.as_bytes()).expect("import json");
    assert_eq!(ann2.id.as_deref(), Some("ann-1"));
    assert_eq!(ann2.text, "Note body");
    assert_eq!(ann2.anchor.exact, ann.anchor.exact);

    // 3. All 63 EPUB CFI 1.1 vectors in tests/cfi-vectors.tsv
    let tsv = fs::read_to_string(repo_root().join("tests").join("cfi-vectors.tsv"))
        .expect("cfi-vectors.tsv");
    let mut vectors = 0usize;
    for line in tsv.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (code_s, cfi_str) = trimmed.split_once('\t').expect("tab");
        let code: u32 = code_s.parse().expect("code");
        vectors += 1;
        match Cfi::parse(cfi_str) {
            Ok(parsed) => {
                assert_eq!(code, 0, "expected error {code} for {cfi_str}");
                let ser = parsed.serialize();
                assert!(Cfi::parse(&ser).is_ok(), "re-parse failed for {ser}");
            }
            Err((diag, _)) => {
                assert_ne!(code, 0, "expected valid for {cfi_str}, got {diag:?}");
                let expected = match code {
                    1 => CfiErrorCode::Syntax,
                    2 => CfiErrorCode::Number,
                    3 => CfiErrorCode::Escape,
                    4 => CfiErrorCode::Assertion,
                    5 => CfiErrorCode::Range,
                    _ => panic!("unknown code {code}"),
                };
                assert_eq!(diag.code, expected, "diagnostic mismatch on {cfi_str}");
            }
        }
    }
    assert_eq!(vectors, 63);

    // 4. CFI round-trip on sample.epub
    let epub = open(fixtures_dir().join("sample.epub")).expect("sample.epub");
    let pt = epub.cfi_point_at(0, 0, None).expect("cfi point");
    let cfi = epub.cfi_create_quoted(0, pt, 8, None).expect("cfi create");
    let (ch_resolved, pt_resolved) = epub.cfi_resolve(&cfi, None).expect("cfi resolve");
    assert_eq!(ch_resolved, 0);
    assert_eq!(pt_resolved.node, pt.node);

    // 5. All text-profile exports, HTML bundle, and Control cancellation
    for fmt in [
        Format::Txt,
        Format::Html,
        Format::Fb2,
        Format::Rtf,
        Format::Epub,
        Format::Docx,
    ] {
        let bytes =
            export_document(&doc, fmt, None).unwrap_or_else(|e| panic!("export {fmt:?}: {e}"));
        let back = open_memory(fmt, &bytes).unwrap_or_else(|e| panic!("reopen {fmt:?}: {e}"));
        assert!(
            !back.text().is_empty(),
            "empty text after roundtrip {fmt:?}"
        );
    }
    // Verify export_html_bundle on a document whose resources are all populated (doc intentionally has a missing resource).
    assert_eq!(
        export_html_bundle(&doc, None).unwrap_err().status,
        Status::Format
    );
    let (bundle, entry) = export_html_bundle(&epub, None).expect("html bundle");
    assert!(entry.starts_with("exreader-index-"));
    assert!(
        zip::ZipArchive::new(Cursor::new(bundle))
            .expect("bundle zip")
            .index_for_name(&entry)
            .is_some()
    );

    let cancelled = Control {
        cancelled: Some(&|| true),
        progress: None,
    };
    assert_eq!(
        export_document(&doc, Format::Html, Some(&cancelled))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    let _ = SearchOptions::default();
}

fn collect_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_ext(&path, ext, out);
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        {
            out.push(path);
        }
    }
}
