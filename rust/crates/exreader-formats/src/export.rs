// SPDX-License-Identifier: MIT

//! Text-profile export (`TXT`, `HTML`, `FB2`, `RTF`, `EPUB`, `DOCX`),
//! structure-preserving EPUB export, and HTML bundle export mirroring
//! `src/export_text.c` and `src/export_epub.c`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{Cursor, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use exreader_core::document::{DocNavigation, Document, NodeKind};
use exreader_core::error::{
    Control, Error, Format, Limits, Result, Stage, check_cancelled, poll_control,
};
use exreader_core::text::{
    canonical_path, has_token, is_valid_xml_text, resolve_path, uri_path, xml_escape,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::archive::{has_zip_member, open_zip};
use crate::epub::is_manifest_alias_type;
use crate::navigation::document_navigation;
use crate::xml::validate_xml_bytes;

const XML_NS_URI: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NS_URI: &str = "http://www.w3.org/2000/xmlns/";
const DOCX_RPR: &str = "<w:rPr><w:rFonts w:ascii=\"Times New Roman\" w:hAnsi=\"Times New Roman\" w:eastAsia=\"Times New Roman\"/><w:sz w:val=\"24\"/><w:szCs w:val=\"24\"/></w:rPr>";
const DOCX_SPACING: &str =
    "<w:spacing w:before=\"0\" w:after=\"120\" w:line=\"480\" w:lineRule=\"auto\"/>";

/// Export a structured document's normalized text projection into `format`.
pub fn export_document(
    doc: &Document,
    format: Format,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    check_cancelled(control)?;
    let modified = export_timestamp();
    let title = if doc.title.is_empty() {
        "Untitled"
    } else {
        doc.title.as_str()
    };
    if matches!(
        format,
        Format::Html | Format::Fb2 | Format::Epub | Format::Docx
    ) {
        if format != Format::Docx && !is_valid_xml_text(title) {
            return Err(Error::encoding(
                "Export title contains characters forbidden in XML 1.0",
            ));
        }
        if !is_valid_xml_text(&doc.text) {
            return Err(Error::encoding(
                "Export document text contains characters forbidden in XML 1.0",
            ));
        }
    }
    if format == Format::Txt {
        return Ok(doc.text.as_bytes().to_vec());
    }

    let mut body = String::new();
    match format {
        Format::Html | Format::Epub => {
            body.push_str(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>",
            );
            body.push_str(&escape_text_export(title));
            body.push_str("</title></head><body>");
            write_blocks(&mut body, doc, "<p>", "</p>\n", control)?;
            body.push_str("</body></html>");
        }
        Format::Fb2 => {
            body.push_str(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><FictionBook xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\"><description><title-info><genre>unrecognised</genre><author><nickname>Unknown</nickname></author><book-title>",
            );
            body.push_str(&escape_text_export(title));
            body.push_str(
                "</book-title><lang>und</lang></title-info></description><body><section>",
            );
            write_blocks(&mut body, doc, "<p>", "</p>\n", control)?;
            body.push_str("</section></body></FictionBook>");
        }
        Format::Rtf => {
            body.push_str("{\\rtf1\\ansi\\ansicpg1252\\uc1 ");
            for (idx, ch) in doc.text.chars().enumerate() {
                if idx.is_multiple_of(4096) {
                    check_cancelled(control)?;
                }
                match ch {
                    '\n' => body.push_str("\\par\n"),
                    '\\' | '{' | '}' => {
                        body.push('\\');
                        body.push(ch);
                    }
                    c if (' '..='\x7e').contains(&c) => body.push(c),
                    c if (c as u32) <= 0xffff => {
                        let cp = i32::try_from(c as u32).unwrap_or(0);
                        let signed = if cp > 32_767 { cp - 65_536 } else { cp };
                        let _ = write!(body, "\\u{signed}?");
                    }
                    c => {
                        let v = (c as u32) - 0x10_000;
                        let hi = 0xd800 + i32::try_from(v >> 10).unwrap_or(0) - 65_536;
                        let lo = 0xdc00 + i32::try_from(v & 1023).unwrap_or(0) - 65_536;
                        let _ = write!(body, "\\u{hi}?\\u{lo}?");
                    }
                }
            }
            body.push('}');
        }
        Format::Docx => {
            body.push_str(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><w:body>",
            );
            write_docx_body(&mut body, doc, control)?;
            body.push_str(
                "<w:sectPr><w:headerReference w:type=\"default\" r:id=\"rId1\"/><w:pgSz w:w=\"12240\" w:h=\"15840\"/><w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\" w:header=\"720\" w:footer=\"720\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>",
            );
        }
        _ => return Err(Error::format("This export format is not implemented")),
    }
    poll_control(control, Stage::Export, 1, 1)?;
    if !matches!(format, Format::Epub | Format::Docx) {
        return Ok(body.into_bytes());
    }

    let mut out = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut out);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        if format == Format::Docx {
            let types = "<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/><Override PartName=\"/word/header1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml\"/><Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/></Types>";
            let rels = "<?xml version=\"1.0\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"r1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>";
            let doc_rels = "<?xml version=\"1.0\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/header\" Target=\"header1.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/></Relationships>";
            let styles = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:docDefaults><w:rPrDefault>{DOCX_RPR}</w:rPrDefault></w:docDefaults><w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/>{DOCX_RPR}</w:style></w:styles>"
            );
            let header = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><w:hdr xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:p><w:pPr><w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/><w:jc w:val=\"right\"/>{DOCX_RPR}</w:pPr><w:fldSimple w:instr=\" PAGE \" w:dirty=\"true\"><w:r>{DOCX_RPR}<w:t>1</w:t></w:r></w:fldSimple></w:p></w:hdr>"
            );
            zip_write(&mut zip, "[Content_Types].xml", types.as_bytes(), deflated)?;
            zip_write(&mut zip, "_rels/.rels", rels.as_bytes(), deflated)?;
            zip_write(
                &mut zip,
                "word/_rels/document.xml.rels",
                doc_rels.as_bytes(),
                deflated,
            )?;
            zip_write(&mut zip, "word/header1.xml", header.as_bytes(), deflated)?;
            zip_write(&mut zip, "word/styles.xml", styles.as_bytes(), deflated)?;
            zip_write(&mut zip, "word/document.xml", body.as_bytes(), deflated)?;
        } else {
            let container = "<?xml version=\"1.0\"?><container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\"><rootfiles><rootfile full-path=\"OEBPS/book.opf\" media-type=\"application/oebps-package+xml\"/></rootfiles></container>";
            let nav = "<?xml version=\"1.0\"?><html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\"><head><title>Contents</title></head><body><nav epub:type=\"toc\"><ol><li><a href=\"text.xhtml\">Text</a></li></ol></nav></body></html>";
            let crc = crc32fast::hash(doc.text.as_bytes());
            let opf = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"id\"><metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:identifier id=\"id\">urn:exreader:{crc:08x}</dc:identifier><dc:title>{}</dc:title><dc:language>und</dc:language><meta property=\"dcterms:modified\">{modified}</meta></metadata><manifest><item id=\"text\" href=\"text.xhtml\" media-type=\"application/xhtml+xml\"/><item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/></manifest><spine><itemref idref=\"text\"/></spine></package>",
                escape_text_export(title),
            );
            zip_write(&mut zip, "mimetype", b"application/epub+zip", stored)?;
            zip_write(
                &mut zip,
                "META-INF/container.xml",
                container.as_bytes(),
                deflated,
            )?;
            zip_write(&mut zip, "OEBPS/book.opf", opf.as_bytes(), deflated)?;
            zip_write(&mut zip, "OEBPS/nav.xhtml", nav.as_bytes(), deflated)?;
            zip_write(&mut zip, "OEBPS/text.xhtml", body.as_bytes(), deflated)?;
        }
        zip.finish()
            .map_err(|err| Error::limit(format!("ZIP finalization failed: {err}")))?;
    }
    let bytes = out.into_inner();
    if bytes.len() as u64 > Limits::MAX_INPUT {
        return Err(Error::limit("Export output exceeds 128 MiB limit"));
    }
    Ok(bytes)
}

/// Structure-preserving EPUB 3 export mirroring `exr_document_export_epub`.
pub fn export_epub(doc: &Document, control: Option<&Control<'_>>) -> Result<Vec<u8>> {
    let (bytes, _) = export_package(doc, control, false)?;
    Ok(bytes)
}

/// Structure-preserving HTML bundle ZIP export returning `(zip_bytes, entry_path)`.
pub fn export_html_bundle(
    doc: &Document,
    control: Option<&Control<'_>>,
) -> Result<(Vec<u8>, String)> {
    export_package(doc, control, true)
}

/// Serialize a single DOM node (or document/chapter root's children) as strict XML.
pub(crate) fn serialize_xml_node(
    doc: &Document,
    root: usize,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    if root >= doc.nodes.len() {
        return Err(Error::argument("Invalid XML serialization input"));
    }
    let placeholders: BTreeSet<usize> = doc.media.iter().filter_map(|m| m.placeholder).collect();
    let mut visited = 0usize;
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    let node = &doc.nodes[root];
    if matches!(node.kind, NodeKind::Chapter | NodeKind::Document) {
        let mut child = node.first_child;
        while let Some(ci) = child {
            write_xml_tree(
                doc,
                &placeholders,
                true,
                ci,
                0,
                &mut visited,
                control,
                &mut out,
            )?;
            child = doc.nodes[ci].next_sibling;
        }
    } else {
        write_xml_tree(
            doc,
            &placeholders,
            true,
            root,
            0,
            &mut visited,
            control,
            &mut out,
        )?;
    }
    let bytes = out.into_bytes();
    validate_xml_bytes(&bytes)?;
    Ok(bytes)
}

fn escape_text_export(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

fn write_blocks(
    out: &mut String,
    doc: &Document,
    before: &str,
    after: &str,
    control: Option<&Control<'_>>,
) -> Result<()> {
    for (i, block) in doc.blocks.iter().enumerate() {
        if i.trailing_zeros() >= 6 {
            poll_control(control, Stage::Export, i as u64, doc.blocks.len() as u64)?;
        }
        out.push_str(before);
        out.push_str(&escape_text_export(&doc.text[block.start..block.end]));
        out.push_str(after);
    }
    poll_control(
        control,
        Stage::Export,
        doc.blocks.len() as u64,
        doc.blocks.len() as u64,
    )
}

fn write_docx_body(out: &mut String, doc: &Document, control: Option<&Control<'_>>) -> Result<()> {
    let center = format!(
        "<w:p><w:pPr>{DOCX_SPACING}<w:ind w:firstLine=\"0\"/><w:jc w:val=\"center\"/>{DOCX_RPR}</w:pPr>"
    );
    let date_para = format!(
        "{center}<w:fldSimple w:instr=\" DATE \" w:dirty=\"true\"><w:r>{DOCX_RPR}</w:r></w:fldSimple></w:p>\n"
    );
    let has_title = doc.blocks.first().is_some_and(|b| b.heading != 0);
    if !has_title {
        out.push_str(&date_para);
    }
    for (i, block) in doc.blocks.iter().enumerate() {
        if i.trailing_zeros() >= 6 {
            poll_control(control, Stage::Export, i as u64, doc.blocks.len() as u64)?;
        }
        let text = &doc.text[block.start..block.end];
        if i > 0
            && block.heading != 0
            && matches!(
                text.to_ascii_lowercase().as_str(),
                "references" | "works cited" | "bibliography"
            )
        {
            out.push_str("<w:p><w:r>");
            out.push_str(DOCX_RPR);
            out.push_str("<w:br w:type=\"page\"/></w:r></w:p>\n");
        }
        if block.heading != 0 {
            out.push_str(&center);
        } else {
            out.push_str("<w:p><w:pPr>");
            out.push_str(DOCX_SPACING);
            out.push_str("<w:ind w:firstLine=\"720\"/><w:jc w:val=\"left\"/></w:pPr>");
        }
        out.push_str("<w:r>");
        out.push_str(DOCX_RPR);
        out.push_str("<w:t xml:space=\"preserve\">");
        out.push_str(&escape_text_export(text));
        out.push_str("</w:t></w:r></w:p>\n");
        if i == 0 && has_title {
            out.push_str(&date_para);
        }
    }
    poll_control(
        control,
        Stage::Export,
        doc.blocks.len() as u64,
        doc.blocks.len() as u64,
    )
}

fn zip_write<W: Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    name: &str,
    data: &[u8],
    options: SimpleFileOptions,
) -> Result<()> {
    zip.start_file(name, options)
        .map_err(|err| Error::limit(format!("ZIP member start failed ({name}): {err}")))?;
    zip.write_all(data)
        .map_err(|err| Error::limit(format!("ZIP member write failed ({name}): {err}")))
}

fn is_ncname_start(c: char) -> bool {
    let u = c as u32;
    c == '_'
        || c.is_ascii_alphabetic()
        || matches!(
            u,
            0xc0..=0xd6
                | 0xd8..=0xf6
                | 0xf8..=0x2ff
                | 0x370..=0x37d
                | 0x37f..=0x1fff
                | 0x200c..=0x200d
                | 0x2070..=0x218f
                | 0x2c00..=0x2fef
                | 0x3001..=0xd7ff
                | 0xf900..=0xfdcf
                | 0xfdf0..=0xfffd
                | 0x10000..=0xeffff
        )
}

fn split_xml_name(expanded: &str) -> Result<(&str, &str)> {
    let (ns, local) = match expanded.rsplit_once('|') {
        Some((u, l)) => (u, l),
        None => ("", expanded),
    };
    if local.is_empty()
        || (!ns.is_empty() && ns.contains('|'))
        || (expanded.contains('|') && ns.is_empty())
    {
        return Err(Error::format(format!(
            "Model name is not serializable XML: {expanded}"
        )));
    }
    for (idx, ch) in local.char_indices() {
        let ok = if idx == 0 {
            is_ncname_start(ch)
        } else {
            let u = ch as u32;
            is_ncname_start(ch)
                || matches!(ch, '-' | '.' | '0'..='9')
                || u == 0xb7
                || (0x300..=0x36f).contains(&u)
                || (0x203f..=0x2040).contains(&u)
        };
        if !ok {
            return Err(Error::format(format!(
                "Model name is not serializable XML: {expanded}"
            )));
        }
    }
    if ns == XMLNS_NS_URI {
        return Err(Error::format(format!(
            "Model name is not serializable XML: {expanded}"
        )));
    }
    Ok((ns, local))
}

fn xml_escape_checked(s: &str, control: Option<&Control<'_>>) -> Result<String> {
    if !is_valid_xml_text(s) {
        return Err(Error::format("EPUB value contains invalid XML characters"));
    }
    if s.len() > 4096 {
        check_cancelled(control)?;
    }
    Ok(xml_escape(s))
}

#[allow(clippy::too_many_arguments)]
fn write_xml_tree(
    doc: &Document,
    placeholders: &BTreeSet<usize>,
    custom_ns: bool,
    index: usize,
    depth: usize,
    visited: &mut usize,
    control: Option<&Control<'_>>,
    out: &mut String,
) -> Result<()> {
    if depth > 256 {
        return Err(Error::limit("XML depth exceeds 256"));
    }
    if visited.is_multiple_of(256) {
        poll_control(control, Stage::Export, *visited as u64, 0)?;
    }
    *visited += 1;
    let node = &doc.nodes[index];
    if node.kind == NodeKind::Text {
        if placeholders.contains(&index) {
            return Ok(());
        }
        let text = node.text.as_deref().unwrap_or("");
        out.push_str(&xml_escape_checked(text, control)?);
        return Ok(());
    }
    let tag = node
        .name
        .as_deref()
        .unwrap_or_else(|| node.kind.fallback_tag());
    let (ns, local) = split_xml_name(tag)?;
    let default_ns = if !ns.is_empty() {
        ns
    } else if node.name.is_none()
        || (!custom_ns && !matches!(doc.format, Format::Custom | Format::Epub))
    {
        "http://www.w3.org/1999/xhtml"
    } else {
        ""
    };
    out.push('<');
    out.push_str(local);
    out.push_str(" xmlns=\"");
    out.push_str(&xml_escape_checked(default_ns, control)?);
    out.push('"');
    for (i, attr) in node.attributes.iter().enumerate() {
        let (ans, alocal) = split_xml_name(&attr.name)?;
        if ans.is_empty() && alocal == "xmlns" {
            return Err(Error::format(
                "Explicit xmlns attributes cannot be serialized",
            ));
        }
        let prefix = if ans.is_empty() {
            String::new()
        } else if ans == XML_NS_URI {
            "xml:".to_owned()
        } else {
            let p = format!("a{i}");
            out.push_str(" xmlns:");
            out.push_str(&p);
            out.push_str("=\"");
            out.push_str(&xml_escape_checked(ans, control)?);
            out.push('"');
            format!("{p}:")
        };
        out.push(' ');
        out.push_str(&prefix);
        out.push_str(alocal);
        out.push_str("=\"");
        out.push_str(&xml_escape_checked(&attr.value, control)?);
        out.push('"');
    }
    out.push('>');
    let mut child = node.first_child;
    while let Some(ci) = child {
        write_xml_tree(
            doc,
            placeholders,
            custom_ns,
            ci,
            depth + 1,
            visited,
            control,
            out,
        )?;
        child = doc.nodes[ci].next_sibling;
    }
    out.push_str("</");
    out.push_str(local);
    out.push('>');
    Ok(())
}

fn serialize_chapter(
    doc: &Document,
    placeholders: &BTreeSet<usize>,
    ch_idx: usize,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    let root = doc.chapters[ch_idx].root;
    let first = doc.nodes[root].first_child;
    let first_tag = first.map_or("", |ci| doc.nodes[ci].html_tag(doc.format));
    let wrapped = first_tag != "html";
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    if wrapped {
        out.push_str("<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>");
        out.push_str(&xml_escape_checked(&doc.title, control)?);
        out.push_str("</title></head><body>");
    }
    let mut visited = 0usize;
    let mut child = first;
    while let Some(ci) = child {
        write_xml_tree(
            doc,
            placeholders,
            false,
            ci,
            0,
            &mut visited,
            control,
            &mut out,
        )?;
        child = doc.nodes[ci].next_sibling;
    }
    if wrapped {
        out.push_str("</body></html>");
    }
    let bytes = out.into_bytes();
    validate_xml_bytes(&bytes).map_err(|_| Error::format("Model cannot be serialized as XHTML"))?;
    Ok(bytes)
}

#[derive(Clone)]
struct ExportMember {
    path: String,
    media_type: String,
    properties: String,
    chapter: Option<usize>,
    resource: Option<usize>,
}

fn check_epub_unencrypted(doc: &Document) -> Result<()> {
    if let Some(raw) = doc.archive_bytes() {
        let zip = open_zip(raw)?;
        if has_zip_member(&zip, "META-INF/encryption.xml")
            || has_zip_member(&zip, "META-INF/rights.xml")
        {
            return Err(Error::format(
                "Structured export requires unencrypted, unobfuscated resources",
            ));
        }
    }
    Ok(())
}

fn write_ncx_nav_html(
    doc: &Document,
    out: &mut String,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let entries = document_navigation(doc, control)?;
    if entries.is_empty() {
        return Err(Error::format("NCX has no navigation entries"));
    }
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); entries.len()];
    let mut roots: Vec<(String, usize)> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        if let Some(p) = e.parent {
            children[p].push(i);
        } else {
            roots.push((e.role.clone(), i));
        }
    }
    roots.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut current_role: Option<&str> = None;
    for (role, idx) in &roots {
        if current_role != Some(role.as_str()) {
            if current_role.is_some() {
                out.push_str("</ol></nav>");
            }
            out.push_str("<nav epub:type=\"");
            out.push_str(&xml_escape_checked(role, control)?);
            out.push_str("\"><ol>");
            current_role = Some(role.as_str());
        }
        write_nav_item(&entries, &children, *idx, 0, out, control)?;
    }
    if current_role.is_some() {
        out.push_str("</ol></nav>");
    }
    Ok(())
}

fn write_nav_item(
    entries: &[DocNavigation],
    children: &[Vec<usize>],
    at: usize,
    depth: usize,
    out: &mut String,
    control: Option<&Control<'_>>,
) -> Result<()> {
    if depth > 256 {
        return Err(Error::limit("Navigation depth exceeds 256"));
    }
    let e = &entries[at];
    out.push_str("<li>");
    if e.href.is_empty() {
        out.push_str("<span>");
        out.push_str(&xml_escape_checked(&e.label, control)?);
        out.push_str("</span>");
    } else {
        out.push_str("<a href=\"");
        if let Some(resolved) = resolve_path(&e.base, &e.href) {
            out.push_str(&uri_path(&resolved));
            if let Some(pos) = e.href.find('#') {
                out.push_str(&xml_escape_checked(&e.href[pos..], control)?);
            }
        } else {
            out.push_str(&xml_escape_checked(&e.href, control)?);
        }
        out.push_str("\">");
        out.push_str(&xml_escape_checked(&e.label, control)?);
        out.push_str("</a>");
    }
    if !children[at].is_empty() {
        out.push_str("<ol>");
        for &ch in &children[at] {
            write_nav_item(entries, children, ch, depth + 1, out, control)?;
        }
        out.push_str("</ol>");
    }
    out.push_str("</li>");
    Ok(())
}

fn export_package(
    doc: &Document,
    control: Option<&Control<'_>>,
    html_bundle: bool,
) -> Result<(Vec<u8>, String)> {
    if doc.chapters.is_empty() || doc.chapters.len() + doc.resources.len() > 9_996 {
        return Err(Error::limit("Structured export requires 1..9996 members"));
    }
    check_cancelled(control)?;
    let modified = export_timestamp();
    check_epub_unencrypted(doc)?;
    if !doc.chapters.iter().any(|c| c.in_spine) {
        return Err(Error::format("EPUB requires a reading order"));
    }
    let placeholders: BTreeSet<usize> = doc.media.iter().filter_map(|m| m.placeholder).collect();

    let mut raw_members: Vec<ExportMember> =
        Vec::with_capacity(doc.chapters.len() + doc.resources.len());
    let mut existing_paths: BTreeSet<String> = BTreeSet::new();
    for (i, r) in doc.resources.iter().enumerate() {
        existing_paths.insert(r.path.clone());
        raw_members.push(ExportMember {
            path: r.path.clone(),
            media_type: r.media_type.clone(),
            properties: r.properties.clone(),
            chapter: None,
            resource: Some(i),
        });
    }
    for ch in &doc.chapters {
        if !ch.path.is_empty() {
            existing_paths.insert(ch.path.clone());
        }
    }
    let mut chapter_paths: Vec<String> = Vec::with_capacity(doc.chapters.len());
    for (i, ch) in doc.chapters.iter().enumerate() {
        let p = if ch.path.is_empty() {
            let mut suffix = 0usize;
            loop {
                let candidate = format!("exreader-chapter-{i}-{suffix}.xhtml");
                if !existing_paths.contains(&candidate) {
                    existing_paths.insert(candidate.clone());
                    break candidate;
                }
                suffix += 1;
            }
        } else {
            ch.path.clone()
        };
        chapter_paths.push(p.clone());
        raw_members.push(ExportMember {
            path: p,
            media_type: "application/xhtml+xml".to_owned(),
            properties: String::new(),
            chapter: Some(i),
            resource: None,
        });
    }

    let archive_backed = matches!(doc.format, Format::Epub | Format::EpubText)
        && doc.resource_loader().is_some()
        && doc.resources.iter().all(|r| r.data.is_none());
    let mut merged: BTreeMap<String, ExportMember> = BTreeMap::new();
    for m in raw_members {
        if !canonical_path(&m.path) || m.path == "mimetype" || m.path.starts_with("META-INF/") {
            return Err(Error::format("Invalid or reserved EPUB member path"));
        }
        if let Some(prev) = merged.get_mut(&m.path) {
            if prev.resource.is_some() && m.resource.is_some() {
                // Manifest aliases share one archive member. Preserve the cover role
                // even when another alias supplied properties first.
                if archive_backed
                    && prev.media_type == m.media_type
                    && is_manifest_alias_type(&m.media_type)
                {
                    if prev.properties.is_empty() || has_token(Some(&m.properties), "cover-image") {
                        prev.properties = m.properties;
                    }
                    continue;
                }
                return Err(Error::format("Conflicting resource paths"));
            }
            if (prev.resource.is_some()
                && prev.chapter.is_none()
                && prev.media_type != "application/xhtml+xml")
                || (m.resource.is_some() && m.media_type != "application/xhtml+xml")
            {
                return Err(Error::format(
                    "Chapter path conflicts with a non-XHTML resource",
                ));
            }
            if let Some(ch_idx) = m.chapter {
                if let Some(prev_ch) = prev.chapter {
                    let a = serialize_chapter(doc, &placeholders, prev_ch, control)?;
                    let b = serialize_chapter(doc, &placeholders, ch_idx, control)?;
                    if a != b {
                        return Err(Error::format("Different chapters share a path"));
                    }
                } else {
                    prev.chapter = Some(ch_idx);
                }
                "application/xhtml+xml".clone_into(&mut prev.media_type);
            } else {
                prev.resource = m.resource;
                prev.properties = m.properties;
            }
        } else {
            merged.insert(m.path.clone(), m);
        }
    }
    let members: Vec<ExportMember> = merged.into_values().collect();
    let member_index: BTreeMap<&str, usize> = members
        .iter()
        .enumerate()
        .map(|(i, m)| (m.path.as_str(), i))
        .collect();

    let mut total = 0usize;
    let mut add_checked = |zip: &mut ZipWriter<&mut Cursor<Vec<u8>>>,
                           path: &str,
                           data: &[u8],
                           opts: SimpleFileOptions|
     -> Result<()> {
        if data.len() > 32 * 1024 * 1024
            || data.len() > (Limits::MAX_INPUT as usize).saturating_sub(total)
        {
            return Err(Error::limit("EPUB expansion exceeds limits"));
        }
        total += data.len();
        zip_write(zip, path, data, opts)
    };

    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut cursor = Cursor::new(Vec::new());
    let entry_path: String;

    if html_bundle {
        let mut idx = 0usize;
        entry_path = loop {
            let candidate = format!("exreader-index-{idx}.xhtml");
            if !member_index.contains_key(candidate.as_str()) {
                break candidate;
            }
            idx += 1;
        };
        let mut nav = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\"><head><title>{}</title></head><body><h1>{}</h1><nav aria-label=\"Reading order\"><ol>",
            xml_escape_checked(&doc.title, control)?,
            xml_escape_checked(&doc.title, control)?,
        );
        for (i, ch) in doc.chapters.iter().enumerate() {
            if ch.in_spine {
                let label = if ch.id.is_empty() {
                    &chapter_paths[i]
                } else {
                    &ch.id
                };
                let _ = write!(
                    nav,
                    "<li><a href=\"{}\">{}</a></li>",
                    uri_path(&chapter_paths[i]),
                    xml_escape_checked(label, control)?,
                );
            }
        }
        nav.push_str("</ol></nav>");
        if doc.has_ncx {
            write_ncx_nav_html(doc, &mut nav, control)?;
        }
        for m in &members {
            if has_token(Some(&m.properties), "nav") {
                let _ = write!(
                    nav,
                    "<p><a rel=\"contents\" href=\"{}\">Contents</a></p>",
                    uri_path(&m.path),
                );
            }
        }
        nav.push_str("</body></html>");
        {
            let mut zip = ZipWriter::new(&mut cursor);
            for (i, m) in members.iter().enumerate() {
                poll_control(control, Stage::Export, i as u64, members.len() as u64)?;
                let bytes = if let Some(ch_idx) = m.chapter {
                    serialize_chapter(doc, &placeholders, ch_idx, control)?
                } else {
                    doc.resource_bytes(m.resource.unwrap())?
                };
                add_checked(&mut zip, &m.path, &bytes, deflated)?;
            }
            add_checked(&mut zip, &entry_path, nav.as_bytes(), deflated)?;
            zip.finish()
                .map_err(|err| Error::limit(format!("ZIP finalization failed: {err}")))?;
        }
        poll_control(
            control,
            Stage::Export,
            members.len() as u64,
            members.len() as u64,
        )?;
    } else {
        let mut idx = 0usize;
        let package_path = loop {
            let candidate = format!("exreader-package-{idx}.opf");
            if !member_index.contains_key(candidate.as_str()) {
                break candidate;
            }
            idx += 1;
        };
        let mut n_idx = 0usize;
        let nav_path = loop {
            let candidate = format!("exreader-navigation-{n_idx}.xhtml");
            if !member_index.contains_key(candidate.as_str()) {
                break candidate;
            }
            n_idx += 1;
        };
        entry_path = package_path.clone();
        let container = format!(
            "<?xml version=\"1.0\"?><container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\"><rootfiles><rootfile full-path=\"{package_path}\" media-type=\"application/oebps-package+xml\"/></rootfiles></container>"
        );
        let crc = crc32fast::hash(doc.text.as_bytes());
        let mut opf = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"id\"><metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:identifier id=\"id\">urn:exreader:{crc:08x}</dc:identifier><dc:title>{}</dc:title><dc:language>und</dc:language><meta property=\"dcterms:modified\">{modified}</meta></metadata><manifest>",
            xml_escape_checked(&doc.title, control)?,
        );
        let mut has_nav = false;
        {
            let mut zip = ZipWriter::new(&mut cursor);
            add_checked(&mut zip, "mimetype", b"application/epub+zip", stored)?;
            add_checked(
                &mut zip,
                "META-INF/container.xml",
                container.as_bytes(),
                deflated,
            )?;
            for (i, m) in members.iter().enumerate() {
                poll_control(control, Stage::Export, i as u64, members.len() as u64)?;
                let bytes = if let Some(ch_idx) = m.chapter {
                    serialize_chapter(doc, &placeholders, ch_idx, control)?
                } else {
                    doc.resource_bytes(m.resource.unwrap())?
                };
                add_checked(&mut zip, &m.path, &bytes, deflated)?;
                let _ = write!(
                    opf,
                    "<item id=\"r{i}\" href=\"{}\" media-type=\"{}\" properties=\"{}\"/>",
                    uri_path(&m.path),
                    xml_escape_checked(&m.media_type, control)?,
                    xml_escape_checked(&m.properties, control)?,
                );
                if has_token(Some(&m.properties), "nav") {
                    has_nav = true;
                }
            }
            if !has_nav {
                let mut nav = String::from(
                    "<?xml version=\"1.0\"?><html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\"><head><title>Contents</title></head><body>",
                );
                if doc.has_ncx {
                    write_ncx_nav_html(doc, &mut nav, control)?;
                } else {
                    nav.push_str("<nav epub:type=\"toc\"><ol>");
                    for (i, ch) in doc.chapters.iter().enumerate() {
                        if ch.in_spine {
                            let label = if ch.id.is_empty() {
                                &chapter_paths[i]
                            } else {
                                &ch.id
                            };
                            let _ = write!(
                                nav,
                                "<li><a href=\"{}\">{}</a></li>",
                                uri_path(&chapter_paths[i]),
                                xml_escape_checked(label, control)?,
                            );
                        }
                    }
                    nav.push_str("</ol></nav>");
                }
                nav.push_str("</body></html>");
                add_checked(&mut zip, &nav_path, nav.as_bytes(), deflated)?;
                let _ = write!(
                    opf,
                    "<item id=\"nav\" href=\"{nav_path}\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>"
                );
            }
            opf.push_str("</manifest><spine");
            if doc.has_ncx
                && let Some(ncx_res) = doc.ncx_resource
                && let Some(&mi) = member_index.get(doc.resources[ncx_res].path.as_str())
            {
                let _ = write!(opf, " toc=\"r{mi}\"");
            }
            opf.push('>');
            for (i, ch) in doc.chapters.iter().enumerate() {
                if ch.in_spine {
                    let mi = member_index[chapter_paths[i].as_str()];
                    let linear = if ch.linear { "yes" } else { "no" };
                    let _ = write!(opf, "<itemref idref=\"r{mi}\" linear=\"{linear}\"/>");
                }
            }
            opf.push_str("</spine></package>");
            add_checked(&mut zip, &package_path, opf.as_bytes(), deflated)?;
            zip.finish()
                .map_err(|err| Error::limit(format!("ZIP finalization failed: {err}")))?;
        }
        poll_control(
            control,
            Stage::Export,
            members.len() as u64,
            members.len() as u64,
        )?;
    }
    let bytes = cursor.into_inner();
    if bytes.len() as u64 > Limits::MAX_INPUT {
        return Err(Error::limit("Structured export exceeds 128 MiB limit"));
    }
    Ok((bytes, entry_path))
}

/// Format current UTC time as `YYYY-MM-DDTHH:MM:SSZ` without external dependencies.
fn export_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let sod = secs % 86_400;
    let hh = sod / 3600;
    let mm = (sod % 3600) / 60;
    let ss = sod % 60;
    // Civil date from Unix epoch days (Howard Hinnant algorithm).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = i64::try_from(yoe).unwrap_or(0) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}
