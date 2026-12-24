// SPDX-License-Identifier: MIT

//! Integration tests for W3C SSML 1.0 chunk generation mirroring
//! `tests/test_ssml.c`.

use std::io::Write;
use std::sync::Arc;

use exreader_core::document::{ChapterInput, Document, DocumentInput, NodeInput, NodeKind};
use exreader_core::error::Format;
use exreader_core::error::{Control, Status};
use exreader_core::text::Direction;
use exreader_formats::open_memory;
use exreader_reflow::{Part, Publication, SsmlChunk, SsmlPosition, document_ssml};

fn build_epub(xhtml: &str) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("mimetype", stored).unwrap();
        zip.write_all(b"application/epub+zip").unwrap();
        zip.start_file("META-INF/container.xml", stored).unwrap();
        zip.write_all(br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
        zip.start_file("book.opf", stored).unwrap();
        zip.write_all(br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="id">ssml</dc:identifier><dc:title>SSML</dc:title><dc:language>zh</dc:language></metadata><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/></spine></package>"#).unwrap();
        zip.start_file("a.xhtml", stored).unwrap();
        zip.write_all(xhtml.as_bytes()).unwrap();
        zip.finish().unwrap();
    }
    cursor.into_inner()
}

fn open_pub(xhtml: &str) -> Publication {
    let bytes = build_epub(xhtml);
    Publication::open_memory(Format::Epub, &bytes).unwrap()
}

/// Extract plain spoken text and element counts from an SSML XML chunk.
fn parse_ssml(chunk: &SsmlChunk) -> (String, usize, usize, usize) {
    let mut text = String::new();
    let mut p = 0usize;
    let mut s = 0usize;
    let mut breaks = 0usize;
    let mut i = 0usize;
    let raw = chunk.ssml.as_bytes();
    while i < raw.len() {
        if raw[i] == b'<' {
            let close = chunk.ssml[i..].find('>').expect("well-formed tag") + i;
            let tag = &chunk.ssml[i + 1..close];
            if tag == "p" || tag.starts_with("p ") {
                p += 1;
            } else if tag == "s" || tag.starts_with("s ") {
                s += 1;
            } else if tag.starts_with("break") {
                breaks += 1;
            }
            i = close + 1;
        } else {
            let next_tag = chunk.ssml[i..].find('<').map_or(raw.len(), |off| i + off);
            let piece = &chunk.ssml[i..next_tag];
            text.push_str(
                &piece
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&amp;", "&"),
            );
            i = next_tag;
        }
    }
    assert_eq!(text.chars().count(), chunk.characters);
    assert_eq!(s, chunk.sentences.len());
    (text, p, s, breaks)
}

#[test]
fn ssml_structure_chunks_omissions_parts_and_contracts() {
    // Structure
    let p = open_pub(
        "<html lang='zh'><body><p>甲。乙！丙？丁；A.B!C? &amp;&lt;&gt;😀</p><p lang='en'>Hello. <span xml:lang='zh-CN'>中文。</span> End!</p></body></html>",
    );
    let c = document_ssml(&p, SsmlPosition::default(), 0, 0, None).unwrap();
    let (text, ps, ss, breaks) = parse_ssml(&c);
    assert_eq!(ps, 2);
    assert!(ss >= 10);
    assert!(breaks >= 1);
    assert!(c.ssml.contains("xml:lang=\"zh-CN\""));
    assert!(c.ssml.contains("xml:lang=\"en-US\""));
    assert!(text.contains("&<>😀"));
    assert!(!c.ssml.contains("font"));
    assert!(c.ssml.contains("time=\"300ms\""));
    for sent in &c.sentences {
        assert!(sent.ssml_start < sent.ssml_end);
    }

    // Chunks: 800-char budget over 4000 * "甲😀"
    let mut xml = String::from("<html><body><p>");
    for _ in 0..4_000 {
        xml.push_str("甲😀");
    }
    xml.push_str("</p></body></html>");
    let p = open_pub(&xml);
    let mut at = SsmlPosition::default();
    let mut total = 0usize;
    for i in 0..10 {
        let c = document_ssml(&p, at, 800, 0, None).unwrap();
        let (t, _, _, _) = parse_ssml(&c);
        assert_eq!(c.characters, 800);
        assert_eq!(t.len(), 2_800);
        assert_eq!(&t, &xml[15 + total..15 + total + t.len()]);
        assert_eq!(c.sentences[0].start_offset, total);
        total += t.len();
        assert_eq!(c.sentences.last().unwrap().end_offset, total);
        at = c.next;
        assert_eq!(c.end, i == 9);
    }
    assert_eq!(total, 28_000);

    // 1-char stepping
    let p = open_pub("<html><body><p>甲😀。&amp;</p><p>乙。</p></body></html>");
    let mut at = SsmlPosition::default();
    let mut all = String::new();
    for i in 0..30 {
        let c = document_ssml(&p, at, 1, 0, None).unwrap();
        let (t, _, _, _) = parse_ssml(&c);
        assert!(c.characters <= 1);
        all.push_str(&t);
        at = c.next;
        if c.end {
            break;
        }
        assert!(i < 29);
    }
    assert_eq!(all, "甲😀。&乙。");

    // Omissions and hints
    let p = open_pub(
        "<html xmlns:epub='http://www.idpf.org/2007/ops' lang='en'><body><p>A<img src='x'/><img src='y'/>B<a epub:type='noteref' href='#n'>99</a>C.</p><table><tr><td>secret table</td></tr></table><aside id='n' role='doc-footnote'>secret note</aside><p>D.</p></body></html>",
    );
    let c = document_ssml(&p, SsmlPosition::default(), 0, 0, None).unwrap();
    let (t, _, _, _) = parse_ssml(&c);
    assert_eq!(t, "ABC.D.");
    let mut all = String::new();
    let mut at = SsmlPosition::default();
    for i in 0..30 {
        let c = document_ssml(&p, at, 8, 7, None).unwrap();
        let (t, _, _, _) = parse_ssml(&c);
        assert!(c.characters <= 8);
        all.push_str(&t);
        at = c.next;
        if c.end {
            break;
        }
        assert!(i < 29);
    }
    assert_eq!(all, "AImage.Image.BNote.C.Table.Note.D.");

    // Multi-part skipping non-linear and directory-only EOF lookahead
    let loads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let loads_cb = Arc::clone(&loads);
    let texts = ["A\x01B.\n\nC.", "must not speak this", "\n", "末尾。"];
    let parts = vec![
        Part {
            id: "a".to_owned(),
            path: "a.txt".to_owned(),
            linear: true,
        },
        Part {
            id: "aux".to_owned(),
            path: "aux.txt".to_owned(),
            linear: false,
        },
        Part {
            id: "empty".to_owned(),
            path: "empty.txt".to_owned(),
            linear: true,
        },
        Part {
            id: "b".to_owned(),
            path: "b.txt".to_owned(),
            linear: true,
        },
    ];
    let pub_multi = Publication::create(
        "Multi",
        parts,
        Direction::Ltr,
        Arc::new(move |idx| {
            loads_cb.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if idx == 2 {
                let doc = Document::create(&DocumentInput {
                    title: "Empty".to_owned(),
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
                    ],
                    chapters: vec![ChapterInput {
                        id: "empty".to_owned(),
                        path: "empty.txt".to_owned(),
                        root: 1,
                        in_reading_order: true,
                    }],
                    ..Default::default()
                })?;
                return Ok(Arc::new(doc));
            }
            Ok(Arc::new(open_memory(Format::Txt, texts[idx].as_bytes())?))
        }),
        None,
    )
    .unwrap();
    let c = document_ssml(&pub_multi, SsmlPosition::default(), 3, 0, None).unwrap();
    let (t, _, _, _) = parse_ssml(&c);
    assert_eq!(t, "AB.");
    assert!(c.ssml.contains("300ms"));
    assert_eq!(loads.load(std::sync::atomic::Ordering::Relaxed), 1);
    let c = document_ssml(&pub_multi, c.next, 800, 0, None).unwrap();
    let (t, _, _, _) = parse_ssml(&c);
    assert_eq!(t, "C.");
    assert_eq!(c.next.part, 2);
    assert!(!c.end);
    assert_eq!(loads.load(std::sync::atomic::Ordering::Relaxed), 2);
    let c = document_ssml(&pub_multi, c.next, 800, 0, None).unwrap();
    let (t, _, _, _) = parse_ssml(&c);
    assert_eq!(t, "末尾。");
    assert!(c.end && c.next.part == 4);
    assert_eq!(loads.load(std::sync::atomic::Ordering::Relaxed), 4);

    // Contracts
    let p = open_pub("<html><body><p>中文。</p></body></html>");
    assert_eq!(
        document_ssml(
            &p,
            SsmlPosition {
                part: 0,
                offset: 1,
                node: 0
            },
            0,
            0,
            None
        )
        .unwrap_err()
        .status,
        Status::Argument
    );
    assert_eq!(
        document_ssml(&p, SsmlPosition::default(), 65_537, 0, None)
            .unwrap_err()
            .status,
        Status::Argument
    );
    assert_eq!(
        document_ssml(&p, SsmlPosition::default(), 0, 8, None)
            .unwrap_err()
            .status,
        Status::Argument
    );
    assert_eq!(
        document_ssml(&p, SsmlPosition::default(), 1, 1, None)
            .unwrap_err()
            .status,
        Status::Argument
    );
    let stop = || true;
    let ctrl = Control::with_cancel(&stop);
    assert_eq!(
        document_ssml(&p, SsmlPosition::default(), 0, 0, Some(&ctrl))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    let c = document_ssml(
        &p,
        SsmlPosition {
            part: 1,
            offset: 0,
            node: 0,
        },
        0,
        0,
        None,
    )
    .unwrap();
    let (t, _, _, _) = parse_ssml(&c);
    assert!(t.is_empty() && c.end);
}
