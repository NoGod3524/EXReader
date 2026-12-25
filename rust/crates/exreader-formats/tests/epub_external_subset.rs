// SPDX-License-Identifier: MIT
//! Strict XML compatibility for an EPUB whose external DTD is not read.
use exreader_core::error::{Format, Status};
use exreader_formats::{EpubIndex, open_memory};
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

fn book(prolog: &str, body: &str) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let chapter = format!(
        r#"{prolog}<html xmlns="http://www.w3.org/1999/xhtml"><body><p>{body}</p></body></html>"#
    );
    for (path, source) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="a.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        ),
        (
            "a.opf",
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata/><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/></spine></package>"#,
        ),
        ("a.xhtml", chapter.as_str()),
    ] {
        zip.start_file(
            path,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        zip.write_all(source.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

const SYSTEM: &str = r#"<!DOCTYPE html SYSTEM "urn:example">"#;

#[test]
fn external_subset_skips_unknown_references_without_decoding_html() {
    for dtd in [SYSTEM, r#"<!DOCTYPE html PUBLIC "TEST" "urn:example">"#] {
        let data = book(
            dtd,
            r#"A&nbsp;B&custom;C&amp;D&#33;<span title="left&missing;right" id='a&missing;b'>x</span><!--&skip;--><![CDATA[&literal;]]>"#,
        );
        let index = EpubIndex::open_memory(&data, None).unwrap();
        let chapter = index.load_part(0, None).unwrap();
        assert_eq!(chapter.text().trim(), "ABC&D!x&literal;");
        let span = chapter
            .nodes()
            .iter()
            .find(|node| node.attribute("id") == Some("ab"))
            .unwrap();
        assert_eq!(span.attribute("title"), Some("leftright"));
        assert_eq!(
            chapter.text(),
            open_memory(Format::Epub, &data).unwrap().text()
        );
        assert_eq!(
            chapter.text(),
            open_memory(Format::EpubText, &data).unwrap().text()
        );
    }
}
#[test]
fn invalid_references_and_entity_declarations_remain_errors() {
    for (prolog, text) in [
        ("", "&unknown;"),
        ("<!DOCTYPE html>", "&unknown;"),
        (
            r#"<?xml version="1.0" standalone="yes"?><!DOCTYPE html SYSTEM "urn:test">"#,
            "&unknown;",
        ),
        (
            r#"<!DOCTYPE html SYSTEM "urn:test" [<!ENTITY foo "bad">]>"#,
            "&foo;",
        ),
        (r#"<!DOCTYPE html SYSTEM "urn:test">&missing;"#, "x"),
        (SYSTEM, "&1bad;"),
        (SYSTEM, "&bad:foo;"),
        (SYSTEM, "&bad"),
        (SYSTEM, "&#0;"),
        (SYSTEM, "&unknown;<broken>"),
        ("<!-- <!DOCTYPE html SYSTEM 'urn:test'> -->", "&unknown;"),
    ] {
        let data = book(prolog, text);
        let index = EpubIndex::open_memory(&data, None).unwrap();
        assert_eq!(
            index.load_part(0, None).unwrap_err().status,
            Status::Format,
            "{prolog}: {text}"
        );
        assert_eq!(
            open_memory(Format::Epub, &data).unwrap_err().status,
            Status::Format
        );
    }
}
