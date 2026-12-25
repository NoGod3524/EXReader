// SPDX-License-Identifier: MIT
//! EPUB page starts distinguish first-line breaks and resumed structural blocks.
use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::{
    io::{Cursor, Write},
    sync::Arc,
};
use zip::{ZipWriter, write::SimpleFileOptions};

fn sample(body: &str) -> Arc<exreader_core::document::Document> {
    let html = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>{body}</body></html>"#);
    let mut book = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="a.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        ),
        (
            "a.opf",
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata/><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/></spine></package>"#,
        ),
        ("a.xhtml", html.as_str()),
    ] {
        book.start_file(
            name,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        book.write_all(text.as_bytes()).unwrap();
    }
    let data = book.finish().unwrap().into_inner();
    Arc::new(exreader_formats::open_memory(Format::Epub, &data).unwrap())
}

fn layout_and_replay(body: &str, css: &str) -> Layout {
    let doc = sample(body);
    let font = Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    let cfg = LayoutConfig {
        page: LayoutOptions {
            width: 720.,
            height: 1040.,
            margin: 36.,
            font_size: 24.,
            line_height: 1.3,
            paragraph_spacing: 10.,
        },
        user_css: Some(css.to_owned()),
        ..LayoutConfig::default()
    };
    let all = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();
    let mut pager = Pager::create(doc, Some(font), &cfg).unwrap();
    for expected in all.pages() {
        let page = pager.next(None).unwrap().unwrap();
        let actual = page.pages()[0];
        assert_eq!(
            (actual.start, actual.end, actual.line_count),
            (expected.start, expected.end, expected.line_count),
            "{css}"
        );
        for b in page.boxes() {
            assert!(
                actual.start <= b.start && b.end <= actual.end,
                "{css} {b:?}"
            );
        }
    }
    assert!(pager.next(None).unwrap().is_none());
    all
}

#[test]
fn decoration_does_not_extend_a_new_epub_page_to_the_previous_separator() {
    let body = format!("<div>{}</div>", "<p>ABC</p>".repeat(50));
    for css in [
        "",
        "div{background:white}",
        "p{background:white}",
        "body{background:white}",
    ] {
        let all = layout_and_replay(&body, css);
        let ranges = all
            .pages()
            .iter()
            .map(|p| (p.start, p.end))
            .collect::<Vec<_>>();
        assert_eq!(ranges, [(0, 87), (88, 175), (176, 199)], "{css}");
    }
}
#[test]
fn page_break_in_empty_cell_resumes_after_the_top_margin() {
    let body = "<table><tbody><tr><td><p>A</p></td><td><p></p></td></tr><tr><td><p>C</p></td><td><p>D</p></td></tr></tbody></table>";
    for (margin, y) in [(862, 96.), (870, 126.)] {
        let css = format!(
            "table{{display:block;margin-top:{margin}px}}td{{padding:6px 12px}}p{{margin:24px 0}}"
        );
        let all = layout_and_replay(body, &css);
        assert_eq!(all.pages().len(), 2);
        assert_eq!((all.pages()[1].start, all.pages()[1].end), (1, 5));
        assert!((all.lines()[1].y - y).abs() < 0.001, "{margin}");
    }
}

#[test]
fn nested_vertical_blocks_share_the_parent_inline_interval() {
    let body = format!("<div><p>{}</p></div>", "A".repeat(42));
    for (rule, end, y) in [
        ("", 42, 36.),
        (
            "html{max-height:280px;margin:auto 0;padding:10px 0}",
            18,
            380.,
        ),
        (
            "html{max-height:280px;margin:auto 0;padding:10px 0}div{margin-bottom:80px}",
            13,
            380.,
        ),
        (
            "div{height:220px;margin:14px 0;padding:2px 0}p{padding-top:12px}",
            13,
            64.,
        ),
        (
            "div{max-height:50%;margin-top:auto;margin-bottom:12px}p{margin:10% 0}",
            25,
            556.4,
        ),
        (
            "html{max-height:60%;margin:auto 0}div{max-height:50%;margin:auto 0}",
            19,
            374.8,
        ),
    ] {
        let css = format!("html{{writing-mode:vertical-rl}}{rule}");
        let all = layout_and_replay(&body, &css);
        assert_eq!(all.lines()[0].end, end, "{css}");
        for line in all.lines() {
            assert!((line.y - y).abs() < 0.001, "{css} {line:?}");
        }
    }
}

#[test]
fn ruby_annotation_rows_share_the_first_logical_offset() {
    let body = "<p>A<ruby>B<rt>C</rt></ruby>D</p>".repeat(50);
    for (css, step) in [
        ("body{background:white}", 75),
        ("html{writing-mode:vertical-rl}body{background:white}", 50),
        ("html{writing-mode:vertical-rl}p{margin:0}", 60),
    ] {
        let layout = layout_and_replay(&body, css);
        for (i, page) in layout.pages().iter().enumerate() {
            assert_eq!(
                (page.start, page.end),
                (i * step, ((i + 1) * step).min(250) - 1),
                "{css}"
            );
        }
    }
}

#[test]
fn deferred_break_after_survives_empty_blocks_and_skips_hidden_siblings() {
    let css = "div{page-break-after:always}p{margin-top:2em}";
    for (body, counts, y) in [
        ("<div></div><p>ABC</p>", &[0, 1][..], 36.),
        ("<div></div><div></div><p>ABC</p>", &[0, 0, 1][..], 36.),
        ("<div>X</div><p>ABC</p>", &[1, 1][..], 36.),
        ("<p>ABC</p><div></div>", &[1][..], 84.),
        ("<div></div>XYZ", &[0, 1][..], 36.),
        ("<div></div><span>ABC</span>", &[0, 1][..], 36.),
        (
            "<div></div><p style='display:none'>Z</p><p>ABC</p>",
            &[0, 1][..],
            36.,
        ),
    ] {
        let all = layout_and_replay(body, css);
        assert_eq!(
            all.pages().iter().map(|p| p.line_count).collect::<Vec<_>>(),
            counts,
            "{body}"
        );
        assert!((all.lines().last().unwrap().y - y).abs() < 0.001, "{body}");
    }
}

#[test]
fn empty_epub_blocks_do_not_reserve_a_declared_height() {
    for contents in ["", "<br/><br/><br/><br/>", "<span></span>", "<p></p>"] {
        let markup = format!("<p>A</p><div>{contents}</div><p>B</p>");
        let layout = layout_and_replay(&markup, "div{height:4em}p{margin:0}");
        assert_eq!(layout.lines().len(), 2);
        assert!((layout.lines()[1].y - 70.).abs() < 0.001, "{contents}");
    }
}

#[test]
fn transparent_and_painted_parents_reserve_the_same_padding() {
    let body = format!("<div>{}</div>", "<p>ABC</p>".repeat(50));
    for css in [
        "body{padding-bottom:45px}",
        "body{padding-bottom:45px;background:white}",
        "body{padding-bottom:30px}div{padding-bottom:15px}",
    ] {
        let layout = layout_and_replay(&body, css);
        let ranges = layout
            .pages()
            .iter()
            .map(|p| (p.start, p.end))
            .collect::<Vec<_>>();
        assert_eq!(ranges, [(0, 83), (84, 167), (168, 199)], "{css}");
        if !css.contains("background") {
            assert_eq!(layout.boxes(), []);
        }
    }
}

#[test]
fn margin_overflow_and_a_later_forced_break_are_separate_boundaries() {
    for (count, expected) in [(4, &[1, 1][..]), (5, &[1, 0, 1][..])] {
        let body = format!("<p>A</p>{}<div>B</div>", "<p></p>".repeat(count));
        let all = layout_and_replay(&body, "div{page-break-before:always}p{margin:100px 0}");
        assert_eq!(
            all.pages().iter().map(|p| p.line_count).collect::<Vec<_>>(),
            expected
        );
        assert!((all.lines()[1].y - 36.).abs() < 0.001);
    }
}

#[test]
fn overlapping_pages_report_their_own_text_and_close_at_document_end() {
    let font = Arc::new(
        FontSet::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    let check = |body: &str, extra: &str, expected: &[(usize, usize, usize)]| {
        let doc = sample(body);
        let cfg = LayoutConfig {
            page: LayoutOptions {
                width: 240.,
                height: 172.,
                margin: 10.,
                font_size: 16.,
                line_height: 1.25,
                paragraph_spacing: 0.,
            },
            user_css: Some(format!(
                "html,body,p,div,table,tr,td{{margin:0;padding:0;border:0}}\
                 body{{font-size:14px;line-height:20px}}\
                 div{{float:left;width:80px;background:#ffe080}}{extra}"
            )),
            ..LayoutConfig::default()
        };
        let whole = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();
        let ranges = whole
            .pages()
            .iter()
            .map(|p| (p.start, p.end, p.line_count))
            .collect::<Vec<_>>();
        assert_eq!(ranges, expected, "{body}");
        assert_eq!(whole.pages().last().unwrap().end, doc.text().len());
        for glyph in whole.glyphs() {
            assert_eq!(whole.page_at(glyph.start), Some(glyph.page));
        }
        let mut pager = Pager::create(doc.clone(), Some(font.clone()), &cfg).unwrap();
        for &(start, end, lines) in expected {
            let view = pager.next(None).unwrap().unwrap();
            let page = view.pages()[0];
            assert_eq!((page.start, page.end, page.line_count), (start, end, lines));
            assert!(
                view.boxes()
                    .iter()
                    .all(|b| start <= b.start && b.end <= end)
            );
        }
        assert!(pager.next(None).unwrap().is_none());
        // Sequential and cached pagination are separate pager modes.
        let mut pager = Pager::create(doc, Some(font.clone()), &cfg).unwrap();
        pager.set_cache(1, 262_144).unwrap();
        pager.set_checkpoints(16, 1_048_576, 1).unwrap();
        for (i, &(start, end, _)) in expected.iter().enumerate().rev() {
            let view = pager.get(i, None).unwrap();
            assert_eq!((view.pages()[0].start, view.pages()[0].end), (start, end));
        }
    };
    // The short main paragraph is already visible alongside the first
    // fragment. Only the last page again reaches the document's end.
    let body = format!("<div>{}</div><p>A</p>", "<p>A</p>".repeat(30));
    check(
        &body,
        "",
        &[
            (0, 61, 8),
            (14, 27, 7),
            (28, 41, 7),
            (42, 55, 7),
            (56, 61, 2),
        ],
    );
    check(
        "<div><p>A</p></div><p>B</p>",
        "div{height:500px}",
        &[(0, 3, 2), (0, 1, 0), (0, 1, 0), (0, 3, 0)],
    );
    let words = "A ".repeat(125);
    check(
        &format!("<div><p>{words}</p></div><p>AAA</p><p style='page-break-before:always'>End</p>"),
        "",
        &[(0, 253, 8), (84, 257, 8), (168, 257, 7)],
    );
    check(
        &format!("<div><p>{words}</p></div><p style='clear:both'>AAA</p>"),
        "",
        &[(0, 84, 7), (84, 168, 7), (168, 249, 7), (250, 253, 1)],
    );
}
