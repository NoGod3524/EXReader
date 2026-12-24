// SPDX-License-Identifier: MIT

//! Comprehensive integration tests covering all 46 `include/exr/edit.h` contracts,
//! mirroring `tests/test_docx_edit.c`, `test_docx_edit_io.py`,
//! `test_docx_edit_table_image.py`, `test_docx_edit_e3.py`,
//! `test_docx_edit_e4.py`, `test_docx_edit_insert_run.py`,
//! `test_docx_edit_footnotes.py`, `test_docx_edit_images_e5.py`,
//! `test_docx_header_footer.py`, and all repository DOCX fixtures.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use exreader_core::error::Status;
use exreader_formats::docx_edit::{
    EDIT_ALIGN, EDIT_BOLD, EDIT_COLOR, EDIT_FONT, EDIT_INDENT, EDIT_ITALIC, EDIT_KEEP_LINES,
    EDIT_KEEP_NEXT, EDIT_NUMBERING, EDIT_PAGE_BEFORE, EDIT_SIZE, EDIT_SPACING, EditAlignment,
    EditBlock, EditBlockKind, EditBorders, EditCell, EditDocument, EditImage, EditImageFormat,
    EditLineRule, EditOptions, EditParaProps, EditPart, EditRow, EditRun, EditRunKind,
    EditRunProps, EditSection, EditTable,
};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const WS: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const WP: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const SECT: &str = "<w:sectPr><w:pgSz w:w=\"12240\" w:h=\"15840\"/><w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\"/></w:sectPr>";
const GRID: &str = "<w:tblGrid><w:gridCol w:w=\"2400\"/><w:gridCol w:w=\"2400\"/></w:tblGrid>";
const DRAWING: &str = "<w:r><w:drawing><a:blip r:embed=\"image1\"/></w:drawing></w:r>";

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
}

fn png_bytes(width: u32, height: u32) -> Vec<u8> {
    fn chunk(kind: [u8; 4], payload: &[u8], out: &mut Vec<u8>) {
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&kind);
        out.extend_from_slice(payload);
        let mut crc_buf = Vec::with_capacity(4 + payload.len());
        crc_buf.extend_from_slice(&kind);
        crc_buf.extend_from_slice(payload);
        out.extend_from_slice(&crc32fast::hash(&crc_buf).to_be_bytes());
    }
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut raw = Vec::with_capacity((1 + width as usize * 3) * height as usize);
    for _ in 0..height {
        raw.push(0);
        raw.extend(std::iter::repeat_n([0x12, 0x34, 0x56], width as usize).flatten());
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(&raw).unwrap();
    let idat = enc.finish().unwrap();
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(*b"IHDR", &ihdr, &mut out);
    chunk(*b"IDAT", &idat, &mut out);
    chunk(*b"IEND", &[], &mut out);
    out
}

fn bmp_bytes() -> Vec<u8> {
    let mut out = Vec::with_capacity(58);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&58u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&1i32.to_le_bytes());
    out.extend_from_slice(&1i32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(&[0x00, 0x00, 0xff, 0x00]);
    out
}

fn gif_bytes() -> Vec<u8> {
    let frame = [
        0x2c, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02,
    ];
    let mut out = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xff\x00\x00\x00\xff\x00".to_vec();
    out.extend_from_slice(&frame);
    out.extend_from_slice(&[0x44, 0x01, 0x00]);
    out.extend_from_slice(&frame);
    out.extend_from_slice(&[0x4c, 0x01, 0x00, 0x3b]);
    out
}

fn unzip(data: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut z = ZipArchive::new(Cursor::new(data)).expect("open zip");
    let mut map = BTreeMap::new();
    for i in 0..z.len() {
        let mut entry = z.by_index(i).expect("entry");
        let name = entry.name().to_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).expect("read");
        assert!(map.insert(name, bytes).is_none(), "duplicate zip member");
    }
    map
}

fn repack(parts: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let mut cur = Cursor::new(Vec::new());
    {
        let mut z = ZipWriter::new(&mut cur);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, bytes) in parts {
            z.start_file(name, opts).expect("start");
            z.write_all(bytes).expect("write");
        }
        z.finish().expect("finish");
    }
    cur.into_inner()
}

fn package(body: &str, strict: bool, prefix: &str) -> Vec<u8> {
    let w_ns = if strict { WS } else { W };
    let doc_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><w:document xmlns:w=\"{w_ns}\" xmlns:r=\"{R}\" xmlns:x=\"urn:unknown\" xmlns:a=\"{A}\"><w:body>{body}</w:body></w:document>"
    )
    .replace("w:", &format!("{prefix}:"))
    .replace("xmlns:w=", &format!("xmlns:{prefix}="));
    let mut parts = BTreeMap::new();
    parts.insert(
        "[Content_Types].xml".to_owned(),
        b"<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"xml\" ContentType=\"application/xml\"/><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>".to_vec(),
    );
    parts.insert(
        "_rels/.rels".to_owned(),
        format!("<Relationships xmlns=\"{REL}\"><Relationship Id=\"doc\" Type=\"{R}/officeDocument\" Target=\"word/document.xml\"/></Relationships>").into_bytes(),
    );
    parts.insert("word/document.xml".to_owned(), doc_xml.into_bytes());
    parts.insert(
        "word/_rels/document.xml.rels".to_owned(),
        format!("<Relationships xmlns=\"{REL}\"><Relationship Id=\"image1\" Type=\"{R}/image\" Target=\"media/image1.png\"/><Relationship Id=\"fn\" Type=\"{R}/footnotes\" Target=\"footnotes.xml\"/><Relationship Id=\"en\" Type=\"{R}/endnotes\" Target=\"endnotes.xml\"/><Relationship Id=\"numbering\" Type=\"{R}/numbering\" Target=\"numbering.xml\"/></Relationships>").into_bytes(),
    );
    parts.insert(
        "word/numbering.xml".to_owned(),
        format!("<w:numbering xmlns:w=\"{w_ns}\"><w:abstractNum w:abstractNumId=\"0\"><w:lvl w:ilvl=\"2\"><w:start w:val=\"1\"/><w:numFmt w:val=\"decimal\"/><w:lvlText w:val=\"%3.\"/></w:lvl></w:abstractNum><w:num w:numId=\"5\"><w:abstractNumId w:val=\"0\"/></w:num></w:numbering>").into_bytes(),
    );
    parts.insert(
        "word/footnotes.xml".to_owned(),
        format!("<w:footnotes xmlns:w=\"{w_ns}\"><w:footnote w:id=\"1\"><w:p><w:r><w:t>footnote</w:t></w:r></w:p></w:footnote></w:footnotes>").into_bytes(),
    );
    parts.insert(
        "word/endnotes.xml".to_owned(),
        format!("<w:endnotes xmlns:w=\"{w_ns}\"><w:endnote w:id=\"2\"><w:p><w:r><w:t>endnote</w:t></w:r></w:p></w:endnote></w:endnotes>").into_bytes(),
    );
    parts.insert(
        "word/styles.xml".to_owned(),
        format!("<w:styles xmlns:w=\"{w_ns}\"><w:style w:type=\"paragraph\" w:styleId=\"Normal\"><w:rPr><w:color w:val=\"112233\"/></w:rPr></w:style></w:styles>").into_bytes(),
    );
    parts.insert("word/media/image1.png".to_owned(), png_bytes(1, 1));
    parts.insert(
        "customXml/item1.xml".to_owned(),
        b"<unknown xmlns=\"urn:custom\"> untouched </unknown>".to_vec(),
    );
    parts.insert("custom/data.bin".to_owned(), b"\0\xffbinary\r\n".to_vec());
    repack(&parts)
}

fn para_xml(text: &str, extra: &str) -> String {
    format!(
        "<w:p><w:pPr><w:spacing w:line=\"480\" w:lineRule=\"auto\"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii=\"Times New Roman\" w:hAnsi=\"Times New Roman\"/><w:sz w:val=\"24\"/></w:rPr><w:t>{text}</w:t></w:r>{extra}</w:p>"
    )
}

fn cell_xml(text: &str, pr: &str, extra: &str) -> String {
    let tc_pr = if pr.is_empty() {
        String::new()
    } else {
        format!("<w:tcPr>{pr}</w:tcPr>")
    };
    format!("<w:tc>{tc_pr}{}{extra}</w:tc>", para_xml(text, ""))
}

fn row_xml(idx: usize) -> String {
    format!(
        "<w:tr>{}{}</w:tr>",
        cell_xml(&format!("A{idx}"), "", ""),
        cell_xml(&format!("B{idx}"), "", "")
    )
}

fn table_doc(first_row: &str, grid: &str) -> Vec<u8> {
    package(
        &format!(
            "<w:tbl><w:tblPr><w:tblW w:w=\"4800\" w:type=\"dxa\"/></w:tblPr>{grid}{first_row}{}</w:tbl>{SECT}",
            row_xml(1)
        ),
        false,
        "w",
    )
}

fn paragraphs(doc: &EditDocument) -> Vec<EditBlock> {
    (0..doc.block_count())
        .filter_map(|i| doc.block_at(i).cloned())
        .filter(|b| b.kind == EditBlockKind::Paragraph)
        .collect()
}

fn block_text(b: &EditBlock) -> String {
    b.runs
        .iter()
        .filter(|r| r.kind == EditRunKind::Text)
        .map(|r| r.text.as_str())
        .collect()
}

fn snapshot_eq(a: &EditDocument, b: &EditDocument) {
    assert_eq!(a.block_count(), b.block_count());
    for i in 0..a.block_count() {
        assert_eq!(a.block_at(i), b.block_at(i));
    }
    assert_eq!(a.sections(), b.sections());
    assert_eq!(a.parts(), b.parts());
}

fn snapshot_doc(d: &EditDocument) -> EditDocument {
    let blocks: Vec<EditBlock> = (0..d.block_count())
        .map(|i| d.block_at(i).unwrap().clone())
        .collect();
    EditDocument::create(d.sections(), &blocks, d.parts(), None).expect("snapshot")
}

fn seed_doc() -> EditDocument {
    let mut s0 = EditSection::letter_default();
    s0.id = 10;
    "rIdHeader".clone_into(&mut s0.header_refs[0]);
    "rIdFooterEven".clone_into(&mut s0.footer_refs[2]);
    let mut s1 = s0.clone();
    s1.id = 11;
    s1.landscape = true;
    s1.page_width = 15840;
    s1.page_height = 12240;

    let mut r0 = EditRun::text("alpha");
    r0.id = 30;
    r0.props = EditRunProps {
        present: EDIT_FONT | EDIT_SIZE | EDIT_BOLD,
        font: "Aptos".to_owned(),
        size_half_points: 24,
        color_rgb: 0,
        bold: true,
        italic: false,
    };
    let mut r1 = EditRun::opaque(
        b"<w:r><w:drawing><a:blip r:embed=\"rIdImage\"/></w:drawing></w:r>".to_vec(),
    );
    r1.id = 31;
    let mut r2 = EditRun::text("omega");
    r2.id = 32;

    let b0 = EditBlock {
        id: 20,
        section_id: 10,
        kind: EditBlockKind::Paragraph,
        runs: vec![r0, r1, r2],
        opaque_xml: b"<w:tabs><w:tab w:val=\"left\" w:pos=\"720\"/></w:tabs>".to_vec(),
        ..Default::default()
    };
    let b1 = EditBlock {
        id: 21,
        section_id: 10,
        kind: EditBlockKind::Table,
        opaque_xml: b"<w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>".to_vec(),
        ..Default::default()
    };
    let b2 = EditBlock {
        id: 22,
        section_id: 11,
        kind: EditBlockKind::PageBreak,
        ..Default::default()
    };
    let b3 = EditBlock {
        id: 23,
        section_id: 11,
        kind: EditBlockKind::Paragraph,
        ..Default::default()
    };
    let parts = vec![
        EditPart {
            id: 40,
            name: "word/media/image1.png".to_owned(),
            data: Arc::from([137u8, 80, 78, 71, 0, 13, 10, 255].as_slice()),
        },
        EditPart {
            id: 41,
            name: "word/_rels/document.xml.rels".to_owned(),
            data: Arc::from(
                b"<Relationships><Relationship Id=\"rIdImage\" Target=\"media/image1.png\"/></Relationships>".as_slice(),
            ),
        },
        EditPart {
            id: 42,
            name: "word/header1.xml".to_owned(),
            data: Arc::from(b"<w:hdr/>".as_slice()),
        },
    ];
    EditDocument::create(&[s0, s1], &[b0, b1, b2, b3], &parts, None).expect("seed")
}

#[test]
fn edit_model_core_transactions_history_and_fuzz() {
    assert_eq!(EditDocument::defaults().undo_depth, 100);
    let mut doc = seed_doc();
    let before = snapshot_doc(&doc);

    // Split UTF-8 / paragraph & run props / undo-redo
    doc.split_paragraph(20, 0, 2).unwrap();
    assert_eq!(doc.block_at(0).unwrap().id, 20);
    assert_eq!(doc.block_at(0).unwrap().runs[0].text, "al");
    assert_eq!(doc.block_at(0).unwrap().runs[0].id, 30);
    assert_eq!(doc.block_at(1).unwrap().runs[0].text, "pha");
    assert_ne!(doc.block_at(1).unwrap().runs[0].id, 30);
    assert_eq!(doc.block_at(1).unwrap().runs[1].id, 31);
    let after = snapshot_doc(&doc);
    doc.undo().unwrap();
    snapshot_eq(&doc, &before);
    doc.redo().unwrap();
    snapshot_eq(&doc, &after);
    doc.undo().unwrap();

    // Paragraph & run props
    let pp = EditParaProps {
        present: EDIT_ALIGN
            | EDIT_INDENT
            | EDIT_SPACING
            | EDIT_KEEP_NEXT
            | EDIT_KEEP_LINES
            | EDIT_PAGE_BEFORE
            | EDIT_NUMBERING,
        alignment: EditAlignment::Justify,
        indent_left: 720,
        indent_right: 0,
        indent_first_line: -360,
        space_before: 120,
        space_after: 240,
        line: 360,
        line_rule: EditLineRule::Auto,
        keep_next: true,
        keep_lines: true,
        page_break_before: true,
        numbering_id: 12,
        numbering_level: 2,
    };
    doc.set_paragraph_props(20, &pp).unwrap();
    assert_eq!(&doc.find_block(20).unwrap().props, &pp);
    let rp = EditRunProps {
        present: EDIT_FONT | EDIT_SIZE | EDIT_BOLD | EDIT_ITALIC | EDIT_COLOR,
        font: "Noto Serif".to_owned(),
        size_half_points: 30,
        color_rgb: 0x0012_3456,
        bold: false,
        italic: true,
    };
    doc.set_run_props(20, 0, &rp).unwrap();
    assert_eq!(&doc.find_block(20).unwrap().runs[0].props, &rp);
    doc.undo().unwrap();
    doc.undo().unwrap();
    snapshot_eq(&doc, &before);

    // Delete table via delete_block is unsupported
    assert_eq!(
        doc.delete_block(21).unwrap_err().status,
        Status::Unsupported
    );

    // Rollback + latched failure + never reused IDs
    let tx = doc.begin().unwrap();
    assert!(doc.begin().is_err());
    assert_eq!(doc.undo().unwrap_err().status, Status::Argument);
    let mut rolled_id = 0;
    for _ in 0..9 {
        rolled_id = doc
            .insert_paragraph(20, &[EditRun::text("must disappear")], None)
            .unwrap();
    }
    assert_eq!(
        doc.set_paragraph_props(u64::MAX, &pp).unwrap_err().status,
        Status::Argument
    );
    assert_eq!(doc.delete_block(20).unwrap_err().status, Status::Argument);
    doc.rollback(tx).unwrap();
    snapshot_eq(&doc, &before);
    let fresh = doc
        .insert_paragraph(0, &[EditRun::text("fresh")], None)
        .unwrap();
    assert!(fresh > rolled_id);
    doc.undo().unwrap();

    // History depth 100 / 3 / 0
    let mut hist = EditDocument::create(&[], &[], &[], None).unwrap();
    let mut last = 0;
    for _ in 0..120 {
        last = hist
            .insert_paragraph(last, &[EditRun::text("history")], None)
            .unwrap();
    }
    for _ in 0..100 {
        hist.undo().unwrap();
    }
    assert_eq!(hist.block_count(), 20);
    assert_eq!(hist.undo().unwrap_err().status, Status::Argument);
    for _ in 0..100 {
        hist.redo().unwrap();
    }
    assert_eq!(hist.block_count(), 120);
    hist.undo().unwrap();
    hist.insert_paragraph(0, &[EditRun::text("branch")], None)
        .unwrap();
    assert_eq!(hist.redo().unwrap_err().status, Status::Argument);

    let mut h3 = EditDocument::create(&[], &[], &[], Some(EditOptions { undo_depth: 3 })).unwrap();
    for _ in 0..5 {
        h3.insert_paragraph(0, &[EditRun::text("d3")], None)
            .unwrap();
    }
    for _ in 0..3 {
        h3.undo().unwrap();
    }
    assert_eq!(h3.undo().unwrap_err().status, Status::Argument);
    assert_eq!(h3.block_count(), 2);

    let mut h0 = EditDocument::create(&[], &[], &[], Some(EditOptions { undo_depth: 0 })).unwrap();
    h0.insert_paragraph(0, &[EditRun::text("no hist")], None)
        .unwrap();
    assert_eq!(h0.undo().unwrap_err().status, Status::Argument);

    // 300-step deterministic mixed fuzz checking exact snapshot undo/redo
    let mut fdoc = seed_doc();
    let mut state = 12_345u32;
    for step in 0..300u32 {
        let bef = snapshot_doc(&fdoc);
        let n = fdoc.block_count();
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let idx = (state as usize) % n;
        let b = fdoc.block_at(idx).unwrap().clone();
        let tx = fdoc.begin().unwrap();
        if step % 5 == 0 || b.kind != EditBlockKind::Paragraph {
            fdoc.insert_paragraph(b.id, &[EditRun::text("rand")], None)
                .unwrap();
        } else if step % 5 == 1 {
            let p = EditParaProps {
                present: EDIT_ALIGN,
                alignment: match step % 4 {
                    1 => EditAlignment::Center,
                    2 => EditAlignment::Right,
                    3 => EditAlignment::Justify,
                    _ => EditAlignment::Left,
                },
                ..Default::default()
            };
            fdoc.set_paragraph_props(b.id, &p).unwrap();
        } else if step % 5 == 2 && b.runs.first().is_some_and(|r| r.kind == EditRunKind::Text) {
            let r = EditRunProps {
                present: EDIT_ITALIC,
                italic: step % 2 == 1,
                ..Default::default()
            };
            fdoc.set_run_props(b.id, 0, &r).unwrap();
        } else if step % 5 == 3 {
            fdoc.split_paragraph(b.id, b.runs.len(), 0).unwrap();
        } else {
            fdoc.delete_block(b.id).unwrap();
        }
        fdoc.commit(tx).unwrap();
        let aft = snapshot_doc(&fdoc);
        fdoc.undo().unwrap();
        snapshot_eq(&fdoc, &bef);
        fdoc.redo().unwrap();
        snapshot_eq(&fdoc, &aft);
    }

    // Deleting an image anchor that occupied an entire opaque run removes the 0-byte run.
    let anchor_run = EditRun {
        id: 40,
        kind: EditRunKind::OpaqueRun,
        text: String::new(),
        props: EditRunProps::default(),
        opaque_xml: b"<w:drawing/>".to_vec(),
    };
    let tail_run = EditRun {
        id: 41,
        kind: EditRunKind::Text,
        text: "tail".to_owned(),
        props: EditRunProps::default(),
        opaque_xml: Vec::new(),
    };
    let p_blk = EditBlock {
        id: 50,
        kind: EditBlockKind::Paragraph,
        runs: vec![anchor_run, tail_run],
        ..Default::default()
    };
    let im_blk = EditBlock {
        id: 51,
        kind: EditBlockKind::Image,
        opaque_xml: b"<w:drawing/>".to_vec(),
        image: Some(EditImage {
            data: Arc::from(png_bytes(1, 1)),
            width_emu: 9525,
            height_emu: 9525,
            format: EditImageFormat::Png,
            anchor_run_id: 40,
            anchor_offset: 0,
        }),
        ..Default::default()
    };
    let mut ad = EditDocument::create(&[], &[p_blk, im_blk], &[], None).unwrap();
    ad.delete_block(51).unwrap();
    assert_eq!(ad.block_count(), 1);
    assert_eq!(ad.find_block(50).unwrap().runs.len(), 1);
    assert_eq!(ad.find_block(50).unwrap().runs[0].id, 41);
    assert!(ad.memory_bytes() > 0);

    // UTF-8 boundary split rejection
    let mut u = EditDocument::create(&[], &[], &[], None).unwrap();
    let uid = u
        .insert_paragraph(0, &[EditRun::text("A\u{4e2d}\u{1f600}Z")], None)
        .unwrap();
    assert_eq!(
        u.split_paragraph(uid, 0, 2).unwrap_err().status,
        Status::Argument
    );
    u.split_paragraph(uid, 0, 4).unwrap();
    assert_eq!(u.block_at(0).unwrap().runs[0].text, "A\u{4e2d}");
    assert_eq!(u.block_at(1).unwrap().runs[0].text, "\u{1f600}Z");
}

#[test]
fn docx_io_roundtrip_namespaces_sections_and_errors() {
    let body = format!(
        "{}{}{}{}{}{SECT}",
        para_xml(
            "alpha &amp; 中文",
            &format!(
                "{DRAWING}<w:r><w:footnoteReference w:id=\"1\"/><w:endnoteReference w:id=\"2\"/></w:r>"
            )
        ),
        "<w:tbl x:extra=\"table\"><w:tr><w:tc><w:p><w:r><w:t>cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl>",
        "<x:unknown x:flag=\"1\"><w:p><w:r><w:t>retained</w:t></w:r></w:p></x:unknown>",
        "<w:p><w:pPr><w:pStyle w:val=\"Normal\"/><w:sectPr><w:pgSz w:w=\"12240\" w:h=\"15840\"/><w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\"/><w:cols w:num=\"2\"/></w:sectPr></w:pPr><w:r><w:t>beta</w:t></w:r></w:p>",
        para_xml("gamma", ""),
    );
    let source = package(&body, false, "w");
    let mut doc = EditDocument::read_docx(&source, None).expect("read");
    let saved1 = doc.write_docx().expect("write1");
    let saved2 = doc.write_docx().expect("write2");
    assert_eq!(saved1, saved2, "repeated writes must be byte-identical");
    let src_parts = unzip(&source);
    let out_parts = unzip(&saved1);
    assert_eq!(
        src_parts.keys().collect::<Vec<_>>(),
        out_parts.keys().collect::<Vec<_>>()
    );
    for (k, v) in &src_parts {
        if k != "word/document.xml" {
            assert_eq!(out_parts[k], *v, "unmodified part {k} changed");
        }
    }
    let out_xml = String::from_utf8(out_parts["word/document.xml"].clone()).unwrap();
    assert!(out_xml.contains("<x:unknown x:flag=\"1\">"));
    assert!(out_xml.contains("x:extra=\"table\""));

    // Properties edit & reopen
    let p0 = &paragraphs(&doc)[0];
    let pp = EditParaProps {
        present: 127,
        alignment: EditAlignment::Right,
        indent_left: 120,
        indent_right: 240,
        indent_first_line: -720,
        space_before: 60,
        space_after: 120,
        line: 360,
        line_rule: EditLineRule::Exact,
        keep_next: true,
        keep_lines: true,
        page_break_before: true,
        numbering_id: 5,
        numbering_level: 2,
    };
    let rp = EditRunProps {
        present: 31,
        font: "Calibri".to_owned(),
        size_half_points: 28,
        color_rgb: 0x0012_3456,
        bold: true,
        italic: true,
    };
    doc.set_paragraph_props(p0.id, &pp).unwrap();
    doc.set_run_props(p0.id, 0, &rp).unwrap();
    let edited = doc.write_docx().unwrap();
    let reopened = EditDocument::read_docx(&edited, None).unwrap();
    let q0 = &paragraphs(&reopened)[0];
    assert_eq!(q0.props, pp);
    assert_eq!(q0.runs[0].props, rp);

    // Strict & custom prefix namespace roundtrip
    for strict in [false, true] {
        let src = package(&format!("{}{SECT}", para_xml("prefix", "")), strict, "z");
        let mut d = EditDocument::read_docx(&src, None).unwrap();
        let pid = paragraphs(&d)[0].id;
        d.set_paragraph_props(
            pid,
            &EditParaProps {
                present: EDIT_ALIGN | EDIT_INDENT | EDIT_SPACING,
                indent_first_line: 720,
                space_after: 120,
                line: 480,
                ..Default::default()
            },
        )
        .unwrap();
        let w = d.write_docx().unwrap();
        let _ = EditDocument::read_docx(&w, None).unwrap();
    }

    // Section-scope opaque bindings preserved across insert/split/delete
    let sect_scoped = format!(
        "<w:p xmlns:q=\"{W}\" xmlns:v=\"{R}\" xmlns:x=\"urn:section-only\"><w:pPr><q:sectPr><q:pgSz q:w=\"12240\" q:h=\"15840\"/><q:pgMar q:top=\"1440\" q:right=\"1440\" q:bottom=\"1440\" q:left=\"1440\"/><x:opaque v:flag=\"keep\"><q:cols q:num=\"2\"/></x:opaque></q:sectPr></w:pPr><w:r><w:t>alpha</w:t></w:r></w:p><w:p><w:r><w:t>beta</w:t></w:r></w:p><w:sectPr/>"
    );
    let scoped_pkg = package(&sect_scoped, false, "w");
    for action in ["insert", "split", "delete"] {
        let mut m = EditDocument::read_docx(&scoped_pkg, None).unwrap();
        let fid = paragraphs(&m)[0].id;
        match action {
            "insert" => {
                m.insert_paragraph(fid, &[], None).unwrap();
            }
            "split" => {
                m.split_paragraph(fid, 0, 2).unwrap();
            }
            _ => {
                m.delete_block(fid).unwrap();
            }
        }
        let bytes = m.write_docx().unwrap();
        let xml = String::from_utf8(unzip(&bytes)["word/document.xml"].clone()).unwrap();
        assert!(xml.contains("<x:opaque v:flag=\"keep\"><q:cols q:num=\"2\"/></x:opaque>"));
        let _ = EditDocument::read_docx(&bytes, None).unwrap();
    }

    // Errors: garbage, truncated, UTF-16 XML
    assert!(EditDocument::read_docx(b"garbage", None).is_err());
    assert!(EditDocument::read_docx(&source[..100], None).is_err());
    let mut u16_parts = unzip(&source);
    let u16_xml = String::from_utf8(u16_parts["word/document.xml"].clone())
        .unwrap()
        .replace("encoding=\"UTF-8\"", "encoding=\"UTF-16\"");
    let mut u16_bytes = vec![0xff, 0xfe];
    for unit in u16_xml.encode_utf16() {
        u16_bytes.extend_from_slice(&unit.to_le_bytes());
    }
    u16_parts.insert("word/document.xml".to_owned(), u16_bytes);
    assert!(EditDocument::read_docx(&repack(&u16_parts), None).is_err());
}

#[test]
fn docx_tables_cell_splits_grid_widths_and_protection() {
    // Cell split, find_block, set_run_text, insert_run, column width tx, undo/redo, reopen
    let src = table_doc(&row_xml(0), GRID);
    let mut doc = EditDocument::read_docx(&src, None).unwrap();
    let tid = (0..doc.block_count())
        .map(|i| doc.block_at(i).unwrap())
        .find(|b| b.kind == EditBlockKind::Table)
        .unwrap()
        .id;
    let pid = doc.table_cell_paragraph(tid, 0, 0, 0).unwrap().id;
    doc.split_paragraph(pid, 0, 1).unwrap();
    assert_eq!(doc.table_cell_block_count(tid, 0, 0), 2);
    let p0 = doc.table_cell_block_at(tid, 0, 0, 0).unwrap();
    let p1 = doc.table_cell_block_at(tid, 0, 0, 1).unwrap();
    assert_eq!(block_text(p0), "A");
    assert_eq!(block_text(p1), "0");
    let p1_id = p1.id;
    assert_eq!(block_text(doc.find_block(p1_id).unwrap()), "0");
    doc.set_run_text(p1_id, 0, "B2").unwrap();
    assert_eq!(block_text(doc.find_block(p1_id).unwrap()), "B2");

    // insert_run requires matching active transaction
    assert_eq!(
        doc.insert_run(None, p1_id, 0, "X", None)
            .unwrap_err()
            .status,
        Status::Argument
    );
    let mut other = EditDocument::read_docx(&src, None).unwrap();
    let wrong_tx = other.begin().unwrap();
    let tx = doc.begin().unwrap();
    assert_eq!(
        doc.table_set_column_width(Some(&wrong_tx), tid, 0, 3000)
            .unwrap_err()
            .status,
        Status::Argument
    );
    assert_eq!(doc.commit(tx).unwrap_err().status, Status::Argument);
    other.rollback(wrong_tx).unwrap();

    let tx = doc.begin().unwrap();
    doc.insert_run(Some(&tx), p1_id, 1, "!", None).unwrap();
    doc.table_set_column_width(Some(&tx), tid, 0, 3000).unwrap();
    doc.commit(tx).unwrap();
    assert_eq!(block_text(doc.find_block(p1_id).unwrap()), "B2!");
    let t = doc.find_block(tid).unwrap().table.as_ref().unwrap();
    assert_eq!(t.column_widths.as_deref(), Some(&[3000, 2400][..]));
    assert_eq!(t.width_twips, 5400);

    // Table width, borders, insert/delete row, reopen
    doc.table_set_borders(tid, EditBorders::Double).unwrap();
    doc.table_insert_row(tid, None).unwrap();
    assert_eq!(
        doc.find_block(tid)
            .unwrap()
            .table
            .as_ref()
            .unwrap()
            .rows
            .len(),
        3
    );
    doc.table_delete_row(tid, 0).unwrap();
    let saved = doc.write_docx().unwrap();
    let reopened = EditDocument::read_docx(&saved, None).unwrap();
    let rt = (0..reopened.block_count())
        .find_map(|i| reopened.block_at(i).unwrap().table.as_ref())
        .unwrap();
    assert_eq!(rt.borders, EditBorders::Double);
    assert_eq!(rt.column_widths.as_deref(), Some(&[3000, 2400][..]));
    assert_eq!(rt.width_twips, 5400);

    // Vertical merge chain protection
    let vmerge = format!(
        "<w:tr>{}{}</w:tr><w:tr>{}{}</w:tr>",
        cell_xml("start", "<w:vMerge w:val=\"restart\"/>", ""),
        cell_xml("side0", "", ""),
        cell_xml("", "<w:vMerge/>", ""),
        cell_xml("side1", "", ""),
    );
    let mut vdoc = EditDocument::read_docx(&table_doc(&vmerge, GRID), None).unwrap();
    let vtid = (0..vdoc.block_count())
        .map(|i| vdoc.block_at(i).unwrap())
        .find(|b| b.kind == EditBlockKind::Table)
        .unwrap()
        .id;
    assert_eq!(
        vdoc.table_insert_row(vtid, Some(0)).unwrap_err().status,
        Status::Unsupported
    );
    assert_eq!(
        vdoc.table_delete_row(vtid, 0).unwrap_err().status,
        Status::Unsupported
    );
    assert_eq!(
        vdoc.table_delete_row(vtid, 1).unwrap_err().status,
        Status::Unsupported
    );
    vdoc.table_set_cell_text(vtid, 1, 1, &[EditRun::text("changed side")])
        .unwrap();
    let vsaved = vdoc.write_docx().unwrap();
    let vxml = String::from_utf8(unzip(&vsaved)["word/document.xml"].clone()).unwrap();
    assert!(vxml.contains("changed side"));
    assert!(vxml.contains("<w:vMerge/>"));

    // New table created from scratch
    let p_blk = EditBlock {
        kind: EditBlockKind::Paragraph,
        ..Default::default()
    };
    let table_blk = EditBlock {
        kind: EditBlockKind::Table,
        table: Some(EditTable {
            rows: vec![EditRow {
                cells: vec![
                    EditCell {
                        blocks: vec![p_blk],
                        ..Default::default()
                    },
                    EditCell::default(),
                ],
                ..Default::default()
            }],
            column_count: 2,
            width_twips: 6000,
            borders: EditBorders::Double,
            changed: 0,
            column_widths: None,
        }),
        ..Default::default()
    };
    let mut ndoc = EditDocument::create(&[], &[table_blk], &[], None).unwrap();
    let ntid = ndoc.block_at(0).unwrap().id;
    ndoc.table_set_cell_text(ntid, 0, 0, &[EditRun::text("新表 & < >")])
        .unwrap();
    ndoc.table_insert_row(ntid, Some(0)).unwrap();
    let nsaved = ndoc.write_docx().unwrap();
    let nreopen = EditDocument::read_docx(&nsaved, None).unwrap();
    let nt = nreopen.block_at(0).unwrap().table.as_ref().unwrap();
    assert_eq!(nt.rows.len(), 2);
    assert_eq!(block_text(&nt.rows[0].cells[0].blocks[0]), "新表 & < >");
}

#[test]
fn docx_footnotes_headers_footers_and_images() {
    // Footnotes: insert/edit/reopen/delete/renumber/undo/strict/root-relative
    for (strict, prefix) in [(false, "w"), (false, "q"), (true, "w")] {
        let raw = package(
            "<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>A中文B</w:t></w:r></w:p>",
            strict,
            prefix,
        );
        let mut parts = unzip(&raw);
        parts.remove("word/footnotes.xml");
        let rels_s = String::from_utf8(parts["word/_rels/document.xml.rels"].clone())
            .unwrap()
            .replace(
                &format!(
                    "<Relationship Id=\"fn\" Type=\"{R}/footnotes\" Target=\"footnotes.xml\"/>"
                ),
                "",
            );
        parts.insert(
            "word/_rels/document.xml.rels".to_owned(),
            rels_s.into_bytes(),
        );
        let mut doc = EditDocument::read_docx(&repack(&parts), None).unwrap();
        let pid = paragraphs(&doc)[0].id;
        let first = doc.footnote_insert(pid, 0, 1, "").unwrap();
        assert_eq!(block_text(doc.find_block(pid).unwrap()), "A中文B");
        doc.footnote_set_text(first, "note1").unwrap();
        let rc = doc.find_block(pid).unwrap().runs.len();
        let second = doc.footnote_insert(pid, rc, 0, "note2 & <text>").unwrap();
        assert_eq!(doc.footnote_count(), 2);
        let saved = doc.write_docx().unwrap();
        let out_parts = unzip(&saved);
        assert!(out_parts.contains_key("word/footnotes.xml"));
        assert_eq!(out_parts["custom/data.bin"], parts["custom/data.bin"]);
        doc.footnote_delete(first).unwrap();
        assert_eq!(doc.footnote_at(0).unwrap().id, second);
        assert_eq!(doc.footnote_at(0).unwrap().number, 1);
        doc.undo().unwrap();
        assert_eq!(doc.footnote_count(), 2);
        doc.redo().unwrap();
        let reopened = EditDocument::read_docx(&doc.write_docx().unwrap(), None).unwrap();
        assert_eq!(reopened.footnote_count(), 1);
        assert_eq!(reopened.footnote_at(0).unwrap().text, "note2 & <text>");
    }

    // Root-relative footnotes target
    let mut rparts = unzip(&package(
        "<w:p><w:r><w:t>Root</w:t></w:r><w:r><w:footnoteReference w:id=\"1\"/></w:r></w:p>",
        false,
        "w",
    ));
    rparts.insert(
        "word/_rels/document.xml.rels".to_owned(),
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><Relationships xmlns=\"{REL}\"><Relationship Id=\"rFn\" Type=\"{R}/footnotes\" Target=\"/word/footnotes.xml\"/></Relationships>").into_bytes(),
    );
    let mut rdoc = EditDocument::read_docx(&repack(&rparts), None).unwrap();
    assert_eq!(rdoc.footnote_count(), 1);
    let fid = rdoc.footnote_at(0).unwrap().id;
    rdoc.footnote_set_text(fid, "updated").unwrap();
    let rsaved = rdoc.write_docx().unwrap();
    let rreopen = EditDocument::read_docx(&rsaved, None).unwrap();
    assert_eq!(rreopen.footnote_at(0).unwrap().text, "updated");

    // Headers / footers / flags / variants / multiline / rich header preservation
    let orig = package(
        "<w:p><w:r><w:t>body retained</w:t></w:r></w:p><w:sectPr/>",
        false,
        "w",
    );
    let mut hdoc = EditDocument::read_docx(&orig, None).unwrap();
    let sec = hdoc.sections()[0].id;
    assert_eq!(hdoc.header_footer_flags(sec).unwrap(), (false, false));
    hdoc.set_header_footer_text(sec, false, 0, "HDR").unwrap();
    hdoc.set_header_footer_text(sec, true, 0, "FTR").unwrap();
    hdoc.set_header_footer_flags(sec, true, true).unwrap();
    assert_eq!(hdoc.header_footer_flags(sec).unwrap(), (true, true));
    hdoc.set_header_footer_text(sec, false, 1, "FIRST & <中>")
        .unwrap();
    hdoc.set_header_footer_text(sec, false, 0, "\nHDR\n\n")
        .unwrap();
    let hsaved = hdoc.write_docx().unwrap();
    let hreopen = EditDocument::read_docx(&hsaved, None).unwrap();
    let rsec = hreopen.sections()[0].id;
    assert_eq!(
        hreopen.header_footer_text(rsec, false, 0).unwrap(),
        "\nHDR\n\n"
    );
    assert_eq!(
        hreopen.header_footer_text(rsec, false, 1).unwrap(),
        "FIRST & <中>"
    );
    assert_eq!(hreopen.header_footer_text(rsec, true, 0).unwrap(), "FTR");
    assert_eq!(hreopen.header_footer_flags(rsec).unwrap(), (true, true));
    hdoc.set_header_footer_text(sec, false, 0, "changed")
        .unwrap();
    hdoc.undo().unwrap();
    assert_eq!(hdoc.header_footer_text(sec, false, 0).unwrap(), "\nHDR\n\n");

    // Rich existing header9 preserved
    let mut rich_parts = unzip(&orig);
    rich_parts.insert(
        "word/document.xml".to_owned(),
        String::from_utf8(rich_parts["word/document.xml"].clone())
            .unwrap()
            .replace(
                "<w:sectPr/>",
                "<w:sectPr><w:headerReference w:type=\"default\" r:id=\"richHdr\"/></w:sectPr>",
            )
            .into_bytes(),
    );
    rich_parts.insert(
        "word/_rels/document.xml.rels".to_owned(),
        String::from_utf8(rich_parts["word/_rels/document.xml.rels"].clone())
            .unwrap()
            .replace(
                "</Relationships>",
                &format!("<Relationship Id=\"richHdr\" Type=\"{R}/header\" Target=\"header9.xml\"/></Relationships>"),
            )
            .into_bytes(),
    );
    rich_parts.insert(
        "[Content_Types].xml".to_owned(),
        String::from_utf8(rich_parts["[Content_Types].xml"].clone())
            .unwrap()
            .replace(
                "</Types>",
                "<Override PartName=\"/word/header9.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml\"/></Types>",
            )
            .into_bytes(),
    );
    let fld = "<w:fldSimple w:instr=\" PAGE \"><w:r><w:t>1</w:t></w:r></w:fldSimple>";
    let tbl =
        "<w:tbl><w:tr><w:tc><w:p><w:r><w:t>table retained</w:t></w:r></w:p></w:tc></w:tr></w:tbl>";
    rich_parts.insert(
        "word/header9.xml".to_owned(),
        format!("<w:hdr xmlns:w=\"{W}\"><w:p><w:r><w:rPr><w:b/></w:rPr><w:t>old</w:t></w:r>{fld}</w:p>{tbl}</w:hdr>").into_bytes(),
    );
    let mut rhd = EditDocument::read_docx(&repack(&rich_parts), None).unwrap();
    let rhd_sec = rhd.sections()[0].id;
    rhd.set_header_footer_text(rhd_sec, false, 0, "new & 中文")
        .unwrap();
    let rhd_out = unzip(&rhd.write_docx().unwrap());
    let h9 = String::from_utf8(rhd_out["word/header9.xml"].clone()).unwrap();
    assert!(h9.contains(fld) && h9.contains(tbl) && h9.contains("new &amp; 中文"));

    // Images: PNG, BMP, GIF, CMYK/YCCK/progressive JPEG, invalid rejection, duplicate anchors
    let img_src = package(&format!("{}{SECT}", para_xml("before", "")), false, "w");
    for (fmt, payload) in [
        (EditImageFormat::Png, png_bytes(1, 1)),
        (EditImageFormat::Bmp, bmp_bytes()),
        (EditImageFormat::Gif, gif_bytes()),
        (
            EditImageFormat::Jpeg,
            fs::read(fixtures_dir().join("pdf-images/baseline.jpg")).unwrap(),
        ),
        (
            EditImageFormat::Jpeg,
            fs::read(fixtures_dir().join("pdf-images/cmyk.jpg")).unwrap(),
        ),
        (
            EditImageFormat::Jpeg,
            fs::read(fixtures_dir().join("pdf-images/ycck.jpg")).unwrap(),
        ),
        (
            EditImageFormat::Jpeg,
            fs::read(fixtures_dir().join("pdf-images/cmyk-progressive.jpg")).unwrap(),
        ),
    ] {
        let mut idoc = EditDocument::read_docx(&img_src, None).unwrap();
        let im_id = idoc.insert_image(0, &payload, 12.5, 24.25).unwrap();
        let im_blk = idoc.find_block(im_id).unwrap();
        let im = im_blk.image.as_ref().unwrap();
        assert_eq!(im.format, fmt);
        assert_eq!((im.width_emu, im.height_emu), (158_750, 307_975));
        assert_eq!(&*im.data, payload.as_slice());
        assert_eq!(idoc.image_position(im_blk).unwrap(), (0, 0, 0));
        let bad = idoc.insert_image(0, b"not an image", 10.0, 10.0);
        assert_eq!(bad.unwrap_err().status, Status::Format);
        let saved = idoc.write_docx().unwrap();
        let reopened = EditDocument::read_docx(&saved, None).unwrap();
        let rim = (0..reopened.block_count())
            .find_map(|i| reopened.block_at(i).unwrap().image.as_ref())
            .unwrap();
        assert_eq!(rim.format, fmt);
        assert_eq!(&*rim.data, payload.as_slice());
    }

    // Duplicate anchors in same mixed run + delete one + undo/redo
    let single_draw = format!(
        "<w:drawing xmlns:wp=\"{WP}\"><wp:anchor><wp:extent cx=\"123456\" cy=\"234567\"/><a:blip r:embed=\"image1\"/></wp:anchor></w:drawing>"
    );
    let mixed_body = format!(
        "<w:p><w:r><w:t>left</w:t>{single_draw}{single_draw}<w:t>right</w:t></w:r></w:p>{SECT}"
    );
    let mut mdoc = EditDocument::read_docx(&package(&mixed_body, false, "w"), None).unwrap();
    let imgs: Vec<EditBlock> = (0..mdoc.block_count())
        .map(|i| mdoc.block_at(i).unwrap().clone())
        .filter(|b| b.kind == EditBlockKind::Image)
        .collect();
    assert_eq!(imgs.len(), 2);
    let pos0 = mdoc.image_position(mdoc.block_at(1).unwrap()).unwrap();
    let pos1 = mdoc.image_position(mdoc.block_at(2).unwrap()).unwrap();
    assert_eq!((pos0.0, pos0.1), (pos1.0, pos1.1));
    assert!(pos0.2 < pos1.2);
    mdoc.delete_image(imgs[0].id).unwrap();
    assert_eq!(
        (0..mdoc.block_count())
            .filter(|&i| mdoc.block_at(i).unwrap().kind == EditBlockKind::Image)
            .count(),
        1
    );
    let msaved =
        String::from_utf8(unzip(&mdoc.write_docx().unwrap())["word/document.xml"].clone()).unwrap();
    assert_eq!(msaved.matches("<w:drawing").count(), 1);
    assert!(msaved.contains("left") && msaved.contains("right"));
    mdoc.undo().unwrap();
    assert_eq!(
        (0..mdoc.block_count())
            .filter(|&i| mdoc.block_at(i).unwrap().kind == EditBlockKind::Image)
            .count(),
        2
    );

    // Media pruning & shared media reference across header rels
    let shared_body = format!(
        "{}{}{SECT}",
        para_xml("one", DRAWING),
        para_xml("two", DRAWING)
    );
    let mut sparts = unzip(&package(&shared_body, false, "w"));
    sparts.insert(
        "word/_rels/header1.xml.rels".to_owned(),
        format!("<Relationships xmlns=\"{REL}\"><Relationship Id=\"h\" Type=\"{R}/image\" Target=\"media/image1.png\"/></Relationships>").into_bytes(),
    );
    sparts.insert(
        "word/header1.xml".to_owned(),
        format!("<w:hdr xmlns:w=\"{W}\"/>").into_bytes(),
    );
    let mut sdoc = EditDocument::read_docx(&repack(&sparts), None).unwrap();
    let pids: Vec<u64> = paragraphs(&sdoc).into_iter().map(|p| p.id).collect();
    sdoc.delete_image(pids[0]).unwrap();
    assert!(unzip(&sdoc.write_docx().unwrap()).contains_key("word/media/image1.png"));
    sdoc.delete_image(pids[1]).unwrap();
    assert!(
        unzip(&sdoc.write_docx().unwrap()).contains_key("word/media/image1.png"),
        "media still referenced by header1.xml.rels must survive"
    );

    // 200 drawings referencing one 1600x900 PNG decode cached (fast single decode)
    let big_png = png_bytes(1600, 900);
    let mut rep_body = String::new();
    for _ in 0..200 {
        rep_body.push_str(&para_xml("p", DRAWING));
    }
    rep_body.push_str(SECT);
    let mut rparts = unzip(&package(&rep_body, false, "w"));
    rparts.insert("word/media/image1.png".to_owned(), big_png);
    let started = Instant::now();
    let rep_doc = EditDocument::read_docx(&repack(&rparts), None).unwrap();
    let elapsed = started.elapsed();
    assert_eq!(
        (0..rep_doc.block_count())
            .filter(|&i| rep_doc.block_at(i).unwrap().kind == EditBlockKind::Image)
            .count(),
        200
    );
    assert!(elapsed.as_secs() < 5, "media cache missed: {elapsed:?}");
}

#[test]
fn docx_edit_and_real_corpus_fixtures_roundtrip_stable() {
    // Verify docx-edit/manifest.json fixtures exactly
    let edit_dir = fixtures_dir().join("docx-edit");
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(edit_dir.join("manifest.json")).unwrap()).unwrap();
    let tmp = std::env::temp_dir().join(format!("exreader_docx_edit_fix_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    for entry in manifest["fixtures"].as_array().unwrap() {
        let name = entry["path"].as_str().unwrap();
        let src_path = edit_dir.join(name);
        let doc = EditDocument::open_docx(&src_path, None)
            .unwrap_or_else(|e| panic!("open docx-edit/{name}: {e}"));
        assert_eq!(
            doc.sections().len(),
            entry["sections"].as_u64().unwrap() as usize,
            "{name} sections"
        );
        let body_paras = (0..doc.block_count())
            .filter(|&i| doc.block_at(i).unwrap().kind == EditBlockKind::Paragraph)
            .count();
        assert_eq!(
            body_paras,
            entry["body_paragraphs"].as_u64().unwrap() as usize,
            "{name} body_paragraphs"
        );
        let tables = (0..doc.block_count())
            .filter(|&i| doc.block_at(i).unwrap().kind == EditBlockKind::Table)
            .count();
        assert_eq!(
            tables,
            entry["tables"].as_u64().unwrap() as usize,
            "{name} tables"
        );
        let images = (0..doc.block_count())
            .filter(|&i| doc.block_at(i).unwrap().kind == EditBlockKind::Image)
            .count();
        assert_eq!(
            images,
            entry["images"].as_u64().unwrap() as usize,
            "{name} images"
        );
        assert_eq!(
            doc.footnote_count(),
            entry["footnotes"].as_u64().unwrap() as usize,
            "{name} footnotes"
        );

        // Durable write to separate path + reopen + repeated load-save stability
        let out_path = tmp.join(name);
        let written_len = doc
            .write_docx_file(&out_path, Some(&src_path))
            .unwrap_or_else(|e| panic!("write docx-edit/{name}: {e}"));
        assert!(written_len > 0);
        // Must refuse overwriting source path
        assert_eq!(
            doc.write_docx_file(&src_path, Some(&src_path))
                .unwrap_err()
                .status,
            Status::Argument
        );
        let saved1 = fs::read(&out_path).unwrap();
        let reopened = EditDocument::read_docx(&saved1, None).unwrap();
        let saved2 = reopened.write_docx().unwrap();
        assert_eq!(
            unzip(&saved1),
            unzip(&saved2),
            "{name} load-save cycle must be stable"
        );
    }
    let _ = fs::remove_dir_all(&tmp);

    // sample.docx omits _rels/.rels: parse_docx succeeds, while EditDocument requires _rels/.rels per exr_edit_main_part.
    let sample_data = fs::read(fixtures_dir().join("sample.docx")).unwrap();
    assert!(exreader_formats::parse_docx(&sample_data).is_ok());
    assert_eq!(
        EditDocument::read_docx(&sample_data, None)
            .unwrap_err()
            .status,
        Status::Format
    );

    // Exercise rich.docx and all 60 docx-real/{argon,synthetic}/*.docx
    let mut paths = vec![fixtures_dir().join("rich.docx")];
    for sub in ["argon", "synthetic"] {
        let dir = fixtures_dir().join("docx-real").join(sub);
        let mut group: Vec<PathBuf> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "docx"))
            .collect();
        group.sort();
        paths.extend(group);
    }
    assert_eq!(paths.len(), 61);
    let mut roundtripped = 0usize;
    let mut failures = Vec::new();
    for path in &paths {
        let label = path.file_name().unwrap().to_string_lossy().into_owned();
        let data = fs::read(path).unwrap();
        let doc = match EditDocument::read_docx(&data, None) {
            Ok(d) => d,
            Err(e) => {
                failures.push(format!("read_docx {label}: {e}"));
                continue;
            }
        };
        let saved1 = match doc.write_docx() {
            Ok(b) => b,
            Err(e) => {
                failures.push(format!("write_docx {label}: {e}"));
                continue;
            }
        };
        let reopened = match EditDocument::read_docx(&saved1, None) {
            Ok(d) => d,
            Err(e) => {
                failures.push(format!("reopen {label}: {e}"));
                continue;
            }
        };
        let saved2 = match reopened.write_docx() {
            Ok(b) => b,
            Err(e) => {
                failures.push(format!("rewrite {label}: {e}"));
                continue;
            }
        };
        if unzip(&saved1) != unzip(&saved2) {
            failures.push(format!("{label} repeated load-save diverged"));
            continue;
        }
        // Unmodified parts must match original archive byte-for-byte (main part may differ).
        let orig_map = unzip(&data);
        let saved_map = unzip(&saved1);
        let main_name = if orig_map.contains_key("Content/main.xml") {
            "Content/main.xml"
        } else {
            "word/document.xml"
        };
        if orig_map.len() != saved_map.len() {
            failures.push(format!(
                "{label} part count changed: {} -> {}",
                orig_map.len(),
                saved_map.len()
            ));
            continue;
        }
        for (k, v) in &orig_map {
            if k != main_name && saved_map.get(k) != Some(v) {
                failures.push(format!("{label} part {k} mutated on no-op"));
                break;
            }
        }
        roundtripped += 1;
    }
    assert!(
        failures.is_empty(),
        "{roundtripped}/61 passed; failures:\n{}",
        failures.join("\n")
    );
    assert_eq!(roundtripped, 61);
}
