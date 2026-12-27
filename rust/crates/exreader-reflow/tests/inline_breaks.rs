// SPDX-License-Identifier: MIT
//! Forced inline markup flushes content without synthesizing empty lines. The
//! positions are those of the native library.
use exreader_core::document::Document;
use exreader_core::error::Format;
use exreader_reflow::{Layout, LayoutConfig, LayoutOptions, Pager};
use std::io::{Cursor, Write as _};
use std::sync::Arc;
use zip::{ZipWriter, write::SimpleFileOptions};

fn epub(body: &str) -> Document {
    let chapter = format!(
        "<html xmlns='http://www.w3.org/1999/xhtml'><head><title>T</title></head>{body}</html>"
    );
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            "<container xmlns='urn:oasis:names:tc:opendocument:xmlns:container' version='1.0'>\
             <rootfiles><rootfile full-path='book.opf' \
             media-type='application/oebps-package+xml'/></rootfiles></container>",
        ),
        (
            "book.opf",
            "<package xmlns='http://www.idpf.org/2007/opf' version='3.0'><manifest>\
             <item id='c' href='c.xhtml' media-type='application/xhtml+xml'/></manifest>\
             <spine><itemref idref='c'/></spine></package>",
        ),
        ("c.xhtml", &chapter),
    ] {
        let stored = zip::CompressionMethod::Stored;
        let options = SimpleFileOptions::default().compression_method(stored);
        zip.start_file(name, options).unwrap();
        zip.write_all(data.as_bytes()).unwrap();
    }
    let data = zip.finish().unwrap().into_inner();
    exreader_formats::open_memory(Format::Epub, &data).unwrap()
}

fn html(body: &str) -> Document {
    let markup = format!("<html>{body}</html>");
    exreader_formats::open_memory(Format::Html, markup.as_bytes()).unwrap()
}

/// Left edge and top of each line, which a pager must repeat.
fn lines(doc: Document, css: &str) -> Vec<[f32; 2]> {
    let doc = Arc::new(doc);
    let cfg = LayoutConfig {
        page: LayoutOptions {
            width: 720.,
            height: 1040.,
            margin: 36.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 10.,
        },
        user_css: Some(css.to_owned()),
        ..LayoutConfig::default()
    };
    let all = Layout::create_ex(&doc, None, &cfg, None).unwrap();
    let mut pager = Pager::create(doc.clone(), None, &cfg).unwrap();
    let page = pager.next(None).unwrap().unwrap();
    assert_eq!(page.lines(), all.lines());
    assert!(pager.next(None).unwrap().is_none());
    all.lines().iter().map(|line| [line.x, line.y]).collect()
}

#[test]
fn only_pending_content_advances_at_a_markup_break() {
    // Standalone HTML has a paragraph in each of these lines.
    for (content, book, page) in [
        ("ABC<br/>DEF", &[36., 60., 94.][..], &[36., 70., 104.][..]),
        ("ABC<br/><br/>DEF", &[36., 60., 94.], &[36., 70., 104.]),
        ("ABC<br/>\n<br/>DEF", &[36., 60., 94.], &[36., 70., 104.]),
        ("<br/>ABC", &[36., 70.], &[36., 70.]),
        ("ABC<br/>", &[36., 70.], &[36., 70.]),
        ("<br/><br/>", &[46.], &[36.]),
    ] {
        let body = format!("<body><div><p>{content}</p><p>XYZ</p></div></body>");
        for (doc, tops) in [(epub(&body), book), (html(&body), page)] {
            let found: Vec<_> = lines(doc, "").iter().map(|line| line[1]).collect();
            assert_eq!(found, tops, "{content}");
        }
    }
}

#[test]
fn lines_of_standalone_prose_are_paragraphs() {
    let body = "<body>天地玄黄<br>宇宙洪荒<br><br>\nabc<p>日月</p>盈昃</body>";
    let indented = [
        [76., 36.],
        [76., 70.],
        [36., 104.],
        [76., 138.],
        [76., 172.],
    ];
    assert_eq!(lines(html(body), ""), indented);
    // An authored indent only opens the element which has it.
    let body = "<body><p style='text-indent:5px;margin:0'>天地<br>宇宙</p><p>日月</p></body>";
    assert_eq!(lines(html(body), ""), [[41., 36.], [36., 60.], [76., 84.]]);
    // Structure and alignment of the author remain.
    let body = "<body><h2>天地<br>宇宙</h2></body>";
    assert!(
        lines(html(body), "h2{margin:0}")
            .iter()
            .all(|line| (line[0] - 36.).abs() < 0.001)
    );
    let body = "<body><div style='text-align:center'>天地<br>宇宙</div></body>";
    assert!(
        lines(html(body), "")
            .iter()
            .all(|line| (line[0] - 340.).abs() < 0.001)
    );
}
