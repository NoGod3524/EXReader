// SPDX-License-Identifier: MIT
//! Element defaults, invalid declarations, titles and pictures in EPUB flow.
//! Expected ranges and positions were measured with the C API: a 720 by 1040
//! page, 36 pixel margins, 24 pixel Noto Sans, 1.3 leading and 10 pixel
//! paragraph spacing.
use exreader_core::error::Format;
use exreader_reflow::css::StyleSheet;
use exreader_reflow::{BlockKind, BoxKind, FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::{
    io::{Cursor, Write},
    sync::Arc,
};
use zip::{ZipWriter, write::SimpleFileOptions};

const WORDS: &str = "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu. ";

fn sample(body: &str) -> Arc<exreader_core::document::Document> {
    let html = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>{body}</body></html>"#);
    let mut picture = Vec::new();
    image::RgbImage::new(180, 120)
        .write_to(&mut Cursor::new(&mut picture), image::ImageFormat::Png)
        .unwrap();
    let mut book = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in [
        ("mimetype", b"application/epub+zip".as_slice()),
        (
            "META-INF/container.xml",
            br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="a.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        ),
        (
            "a.opf",
            br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata/><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/><item id="i" href="i.png" media-type="image/png"/></manifest><spine><itemref idref="a"/></spine></package>"#,
        ),
        ("a.xhtml", html.as_bytes()),
        ("i.png", &picture),
    ] {
        book.start_file(
            name,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        book.write_all(data).unwrap();
    }
    let data = book.finish().unwrap().into_inner();
    Arc::new(exreader_formats::open_memory(Format::Epub, &data).unwrap())
}

/// Lay out the whole document and require identical pages from the pager.
fn layout(body: &str, css: &str) -> Layout {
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
    for (i, expected) in all.pages().iter().enumerate() {
        let page = pager.next(None).unwrap().unwrap();
        let actual = page.pages()[0];
        assert_eq!(
            (actual.start, actual.end),
            (expected.start, expected.end),
            "{body} {css}"
        );
        let whole = all.lines().iter().filter(|l| l.page == i);
        assert!(
            page.lines()
                .iter()
                .map(|l| (l.start, l.end, l.y))
                .eq(whole.map(|l| (l.start, l.end, l.y))),
            "{body} {css}"
        );
    }
    assert!(pager.next(None).unwrap().is_none());
    all
}

/// Page, range and origin of every line.
fn check(body: &str, css: &str, expected: &[(usize, usize, usize, f32, f32)]) -> Layout {
    let all = layout(body, css);
    let lines = all.lines();
    assert_eq!(lines.len(), expected.len(), "{body} {css} {lines:?}");
    for (line, &(page, start, end, x, y)) in lines.iter().zip(expected) {
        assert_eq!(
            (line.page, line.start, line.end),
            (page, start, end),
            "{body} {css}"
        );
        assert!(
            (line.x - x).abs() < 0.06 && (line.y - y).abs() < 0.06,
            "{body} {css}: ({}, {}) instead of ({x}, {y})",
            line.x,
            line.y
        );
    }
    all
}

#[test]
fn blocks_interrupt_an_inline_parent() {
    let inline = ".k{display:inline}";
    // The wrapper contributes neither margins nor padding.
    check(
        "<div>x<span class=\"k\">y<p>AB</p>z</span></div>",
        ".k{margin:40px;padding:30px}p{margin:0 5%}",
        &[
            (0, 0, 2, 36., 36.),
            (0, 3, 5, 68.4, 70.),
            (0, 6, 7, 36., 104.),
        ],
    );
    // Any depth, with text on both sides and a following sibling.
    check(
        "<div>A<span>B<b>C<div>D</div>E</b>F</span>G</div>",
        "",
        &[
            (0, 0, 3, 36., 36.),
            (0, 4, 5, 36., 70.),
            (0, 6, 9, 36., 104.),
        ],
    );
    let table = "<div class=\"k\">x<table><tr><td>A</td><td>B</td></tr></table>y</div>";
    let all = layout(table, inline);
    let y = all.lines().iter().map(|l| l.y).collect::<Vec<_>>();
    assert_eq!(y, [36., 70., 70., 104.]);
    // An ordinary inline element stays on its line.
    check(
        "<p>AB <span class=\"k\">CD</span> EF</p>",
        inline,
        &[(0, 0, 8, 36., 36.)],
    );
}

#[test]
fn inline_wrapped_blocks_flow_inside_a_cell() {
    let all = layout(
        "<table><tr><td><span>B<div>CD</div></span></td></tr></table>",
        "",
    );
    let lines = all.lines();
    assert_eq!(lines.len(), 2);
    assert!((lines[1].y - lines[0].y - 34.).abs() < 0.01);
}

#[test]
fn sdk_element_defaults_are_minimal() {
    // One em of the inherited size, with no default list or item margins.
    let list = "<ul><li>AB</li><li>CD</li></ul><p>EF</p>";
    let rows = |x: f32| [(0, 0, 2, x, 36.), (0, 3, 5, x, 70.), (0, 6, 8, 36., 104.)];
    check(list, "", &rows(60.));
    check(list, "ul{padding:0}", &rows(36.));
    // Quotations, centered elements and presentational alignment are neutral.
    check(
        "<blockquote>AB</blockquote><center>CD</center><p align=\"right\">EF</p>",
        "",
        &[
            (0, 0, 2, 36., 36.),
            (0, 3, 5, 36., 70.),
            (0, 6, 8, 36., 104.),
        ],
    );
    // A rule is an empty inline element unless the author changes it.
    let rule = "<p>AB</p><hr/><p>CD</p>";
    let gap = "hr{margin:1em 0}";
    check(rule, gap, &[(0, 0, 2, 36., 36.), (0, 3, 5, 36., 80.)]);
    let block = format!("{gap}hr{{display:block}}");
    check(rule, &block, &[(0, 0, 2, 36., 36.), (0, 3, 5, 36., 128.)]);
    // Notes keep the surrounding size.
    let all = layout("<p>A<sup>1</sup><sub>2</sub></p>", "");
    assert!(all.glyphs().iter().all(|g| (g.size - 24.).abs() < 0.001));
}

#[test]
fn standalone_cascade_keeps_browser_defaults() {
    let doc = sample("<ul><li>A<sup>1</sup></li></ul>");
    let cfg = LayoutConfig::default();
    let sheet = StyleSheet::compute(&doc, 20., 1.3, 10., cfg.direction, true, None, None).unwrap();
    let style = |tag: &str| {
        let at = doc
            .nodes()
            .iter()
            .position(|n| n.html_tag(doc.format()) == tag)
            .unwrap();
        sheet.get(at)
    };
    assert!((style("ul").padding[3] - 30.).abs() < 0.001);
    assert!((style("sup").font_size - 14.4).abs() < 0.001);
}

#[test]
fn unsupported_values_leave_the_previous_declaration() {
    let line = |x: f32| [(0, 0, 2, x, 36.)];
    for (css, x) in [
        ("p{margin-left:20px}p{margin-left:-5px}", 56.),
        ("p{margin-left:20px}p{margin:0 0 0 1cm}", 56.),
        ("p{margin-left:20px}p{margin-left:0}", 36.),
        ("p{padding-left:1em}p{padding-left:12}", 60.),
        ("p{text-indent:30px}p{text-indent:-30px}", 66.),
        ("p{text-indent:30px}p{text-indent:10%}", 66.),
        ("p{margin-left:auto;width:300px}", 384.),
        ("p{margin:0 auto;max-width:300px}", 210.),
        (
            "body{text-align:center}p{text-align:left}p{text-align:inherit}",
            344.5,
        ),
    ] {
        check("<p>AB</p>", css, &line(x));
    }
    for (css, size) in [
        ("p{font-size:20}", 24.),
        ("p{font-size:20px}", 20.),
        ("p{font-size:.1em}", 24.),
    ] {
        let all = layout("<p>AB</p>", css);
        assert!((all.glyphs()[0].size - size).abs() < 0.001, "{css}");
    }
    // Unsupported display keywords do not undo an earlier supported one.
    let span = "<p>AB <span>CD</span> EF</p>";
    for keyword in ["inline-block", "flex", "list-item"] {
        let all = layout(span, &format!("span{{display:{keyword}}}"));
        assert_eq!(all.lines().len(), 1, "{keyword}");
        let all = layout(
            span,
            &format!("span{{display:block}}span{{display:{keyword}}}"),
        );
        assert_eq!(all.lines().len(), 3, "{keyword}");
    }
}

#[test]
fn break_keywords_are_exact() {
    let body = "<p>AB</p><p class=\"n\">CD</p>";
    for (css, pages) in [
        (".n{page-break-before:always}", 2),
        (".n{break-before:page}", 2),
        (
            "p.n{page-break-before:always}p.n{page-break-before:avoid}",
            2,
        ),
        (
            "p.n{page-break-before:always}p.n{page-break-before:auto}",
            1,
        ),
        (".n{break-before:avoid-page}", 1),
        (".n{page-break-before:left}", 1),
    ] {
        assert_eq!(layout(body, css).pages().len(), pages, "{css}");
    }
}

#[test]
fn a_title_opens_its_page_before_its_padding() {
    let css = "h2{margin-top:40px;padding-top:20px}";
    let all = check(
        "<p>AB</p><h2>CD</h2><p>EF</p>",
        css,
        &[
            (0, 0, 2, 36., 36.),
            (1, 3, 5, 36., 56.),
            (1, 6, 8, 36., 111.),
        ],
    );
    assert_eq!((all.pages()[1].start, all.pages()[1].end), (3, 8));
    // Before any content the margin applies and no page is skipped.
    check("<h2>CD</h2>", css, &[(0, 0, 2, 36., 96.)]);
}

#[test]
fn a_title_element_opens_one_chapter() {
    let title = "<div class=\"title\"><p>CD</p><h3>EF</h3></div>";
    let all = layout(&format!("<p>AB</p>{title}<p>GH</p>"), "");
    assert_eq!(all.pages().len(), 2);
    assert!(all.lines()[1..].iter().all(|l| l.page == 1));
    let opening = all
        .blocks()
        .iter()
        .filter(|b| b.kind == BlockKind::Title)
        .map(|b| (b.chapter_index, b.starts_chapter))
        .collect::<Vec<_>>();
    assert_eq!(opening, [(2, true), (2, false)]);
    // A title class makes a block of an inline element.
    check(
        "<p>AB <span class=\"title\">CD</span> EF</p>",
        "",
        &[
            (0, 0, 2, 36., 36.),
            (1, 2, 5, 36., 36.),
            (1, 5, 8, 36., 70.),
        ],
    );
    // An empty title still advances the page and gives it a source start.
    let all = layout("<p>AB</p><h2></h2><p>CD</p>", "h2{padding-top:20px}");
    let second = all.pages()[1];
    assert_eq!((second.start, second.end), (2, 5));
    assert!((all.lines()[1].y - 66.).abs() < 0.01);
}

#[test]
fn a_title_in_a_float_does_not_break_the_page() {
    let body = format!("<p>AB</p><h2>C</h2><p>{WORDS}</p>");
    let all = layout(&body, "h2{float:left;width:100px}");
    assert_eq!(all.pages().len(), 1);
}

fn picture(all: &Layout) -> (f32, f32, f32, f32) {
    let b = all.boxes().iter().find(|b| b.kind == BoxKind::Image);
    let b = b.expect("picture");
    (b.x, b.y, b.width, b.height)
}

#[test]
fn a_picture_interrupts_its_sentence() {
    let body = "<p>AB <img src=\"i.png\" alt=\"\"/> CD</p>";
    let all = check(body, "", &[(0, 0, 2, 36., 36.), (0, 2, 5, 36., 190.)]);
    assert_eq!(picture(&all), (36., 70., 180., 120.));
    // It follows the text alignment and keeps its proportions.
    for (css, expected) in [
        ("p{text-align:center}", (270., 70., 180., 120.)),
        ("p{text-align:right}", (504., 70., 180., 120.)),
        ("img{width:90px;height:20px}", (36., 70., 30., 20.)),
        ("img{height:60px}", (36., 70., 90., 60.)),
        ("img{width:900px}", (36., 70., 648., 432.)),
        ("img{max-width:90px}", (36., 70., 90., 60.)),
        (
            "img{margin:20px 30px;padding:5px;border:2px solid red}",
            (73., 97., 180., 120.),
        ),
    ] {
        let actual = picture(&layout(body, css));
        for (a, b) in [
            (actual.0, expected.0),
            (actual.1, expected.1),
            (actual.2, expected.2),
            (actual.3, expected.3),
        ] {
            assert!((a - b).abs() < 0.01, "{css}: {actual:?}");
        }
    }
}

#[test]
fn svg_pictures_use_their_namespaced_reference() {
    let all = layout(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\"><image width=\"90\" height=\"60\" xlink:href=\"i.png\"/></svg>",
        "",
    );
    assert_eq!(picture(&all), (36., 36., 90., 60.));
    let missing = layout("<img src=\"none.png\" alt=\"\"/>", "");
    assert_eq!(picture(&missing), (36., 36., 160., 80.));
}
