// SPDX-License-Identifier: MIT
//! Publisher markup used by legacy MOBI and reconstructed KF8 chapters.
use exreader_core::document::{Document, Resource};
use exreader_core::error::{Format, Result, Status};
use exreader_formats::xml::parse_xml_chapter;

fn chapter(xml: &str) -> Result<(Document, Vec<(usize, usize)>)> {
    let mut doc = Document::new_empty(Format::Mobi);
    doc.resources.push(Resource {
        id: "part".into(),
        path: "part0000.xhtml".into(),
        media_type: "application/xhtml+xml".into(),
        properties: String::new(),
        data: None,
    });
    let mut starts = Vec::new();
    parse_xml_chapter(
        &mut doc,
        xml.as_bytes(),
        0,
        true,
        true,
        "html",
        Some(&mut |at, node| {
            starts.push((at, node));
            Ok(())
        }),
    )?;
    Ok((doc, starts))
}

fn classic_document(html: &[u8], version: u32, encoding: u32) -> Document {
    let mut data = vec![0; 338];
    data[60..68].copy_from_slice(b"BOOKMOBI");
    data[77] = 2;
    data[78..82].copy_from_slice(&94_u32.to_be_bytes());
    data[86..90].copy_from_slice(&338_u32.to_be_bytes());
    let header = &mut data[94..];
    header[1] = 1;
    header[9] = 1;
    header[10] = 16;
    header[16..20].copy_from_slice(b"MOBI");
    for (at, value) in [
        (4, html.len() as u32),
        (20, 228),
        (28, encoding),
        (36, version),
        (104, version),
        (108, 2),
    ] {
        header[at..at + 4].copy_from_slice(&value.to_be_bytes());
    }
    data.extend_from_slice(html);
    exreader_formats::open_memory(Format::Mobi, &data).unwrap()
}

#[test]
fn numeric_references_accept_both_cases_in_text_and_attributes() {
    let html = br#"<html><body><p><a href="ch&#x41;&#X4a;&#x4B;">bee&#xAD;hive&#173;&#xad;&#X4E2D;&#x1f4D6;</a></p></body></html>"#;
    for version in [6, 7] {
        for encoding in [65001, 1252] {
            let doc = classic_document(html, version, encoding);
            assert_eq!(doc.text(), "bee\u{ad}hive\u{ad}\u{ad}中📖");
            let link = doc.nodes().iter().find_map(|n| n.attribute("href"));
            assert_eq!(link, Some("chAJK"));
        }
    }
}

#[test]
fn malformed_numeric_references_remain_literal() {
    let html = b"<p>&#x;&#x0;&#xD800;&#X110000;&#xG;&#1A;&#x+41;&#x4E2D</p>";
    let doc = classic_document(html, 6, 65001);
    assert_eq!(
        doc.text(),
        "&#x;&#x0;&#xD800;&#X110000;&#xG;&#1A;&#x+41;&#x4E2D"
    );
}

#[test]
fn classic_mobi_preserves_block_hints_and_authored_css() {
    let html = br#"<html><body><p width="28" height="1em">One</p>
        <p align="right" width="2EM" style="text-align:left;text-indent:3px">Two</p>
        <div align=" CENTER "><p width="0">Three</p></div>
        <p width="1em;color:red" align="center;display:none" height="-4em">Four</p>
        <p width="10001" height="20%">Five</p><center>Six</center>
        <img width="32" height="16"/></body></html>"#;
    for version in [6_u32, 7] {
        let doc = classic_document(html, version, 65001);
        let declarations: Vec<_> = doc
            .nodes()
            .iter()
            .filter_map(|n| n.attribute("style"))
            .collect();
        assert_eq!(
            declarations,
            [
                "text-indent:28px;margin-top:1em;",
                "text-align:right;text-indent:2em;text-align:left;text-indent:3px",
                "text-align:center;",
                "text-indent:0px;",
                "display:block;text-align:center;",
            ]
        );
        let image = doc
            .nodes()
            .iter()
            .find(|n| n.name.as_deref() == Some("img"))
            .unwrap();
        assert_eq!(image.attribute("width"), Some("32"));
        assert_eq!(image.attribute("height"), Some("16"));
        assert_eq!(image.attribute("style"), None);
    }
}

#[test]
fn kf8_uses_original_offsets_after_skipping_external_references() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.1//EN" "http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd">
<html xmlns="http://www.w3.org/1999/xhtml"><body>
<p>前&nbsp;后 &lt; &#65;</p><!-- <a>&nbsp;</a> -->
<p title="x&missing;y"><![CDATA[<tag>&nbsp;]]>&nbsp;<span id="dest">End</span></p>
<br/></body></html>"#;
    let (doc, starts) = chapter(xml).unwrap();
    let tags = ["<html ", "<body>", "<p>", "<p title=", "<span ", "<br/>"];
    assert_eq!(starts.len(), tags.len());
    for ((offset, _), tag) in starts.iter().zip(tags) {
        assert_eq!(*offset, xml.find(tag).unwrap(), "{tag}");
    }
    assert_eq!(doc.nodes[starts[3].1].attribute("title"), Some("xy"));
    let text: String = doc
        .nodes()
        .iter()
        .filter_map(|n| n.text.as_deref())
        .collect();
    assert!(text.contains("前后 < A"));
    assert!(text.contains("<tag>&nbsp;"));
}

#[test]
fn kf8_keeps_standalone_and_declared_entities_strict() {
    for prolog in [
        "",
        "<!DOCTYPE html>",
        r#"<?xml version="1.0" standalone="yes"?><!DOCTYPE html SYSTEM "urn:test">"#,
        r#"<!DOCTYPE html SYSTEM "urn:test" [<!ENTITY nbsp "bad">]>"#,
    ] {
        let xml = format!("{prolog}<html><body><p>x&nbsp;y</p></body></html>");
        assert_eq!(chapter(&xml).err().unwrap().status, Status::Format);
    }
}
