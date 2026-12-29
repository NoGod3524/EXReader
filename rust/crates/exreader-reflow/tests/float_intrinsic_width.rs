// SPDX-License-Identifier: MIT
//! Automatic float widths and the hyphens and ligatures of their final lines.
use exreader_core::{
    document::Document,
    error::{Format, Status},
};
use exreader_reflow::{BoxKind, FontInput, FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::{
    io::{Cursor, Write},
    sync::Arc,
};
use zip::{ZipWriter, write::SimpleFileOptions};

/// Letters and hyphens of 0.5 em. It has no soft hyphen.
const LATIN: &[u8] = include_bytes!("../../../../tests/fixtures/fonts/latin-hyphen.ttf");
/// Has ligatures for fi and ffi.
const NOTO: &[u8] = include_bytes!("../../../../bindings/assets/NotoSans-Regular.ttf");

fn fonts(faces: &[&[u8]]) -> Arc<FontSet> {
    let inputs: Vec<_> = faces
        .iter()
        .map(|bytes| FontInput::from_vec(bytes.to_vec(), 0))
        .collect();
    Arc::new(FontSet::create(&inputs).unwrap())
}

fn book(css: &str, body: &str) -> Arc<Document> {
    let page = format!(
        r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><style>{css}</style></head><body>{body}</body></html>"#
    );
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
        ("a.xhtml", page.as_str()),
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

fn config(width: f32, margin: f32, font_size: f32) -> LayoutConfig {
    LayoutConfig {
        page: LayoutOptions {
            width,
            height: 800.,
            margin,
            font_size,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        ..LayoutConfig::default()
    }
}

/// Lay out a book in one piece and check that its pager agrees.
fn layout(doc: &Arc<Document>, fonts: &Arc<FontSet>, config: &LayoutConfig) -> Layout {
    let whole = Layout::create_ex(doc, Some(fonts.clone()), config, None).unwrap();
    let mut pager = Pager::create(doc.clone(), Some(fonts.clone()), config).unwrap();
    let page = pager.next(None).unwrap().unwrap();
    assert_eq!(whole.pages().len(), 1);
    assert_eq!(page.lines(), whole.lines());
    assert_eq!(page.boxes(), whole.boxes());
    whole
}

/// Source text, start and width of each line. A visible hyphen is a dash.
fn lines(doc: &Document, layout: &Layout) -> Vec<(String, f32, f32)> {
    let rows = layout.lines().iter().map(|line| {
        let last = layout.glyphs()[line.glyph_start..][..line.glyph_count].last();
        let mut text = doc.text()[line.start..line.end].to_owned();
        if last.is_some_and(|g| g.codepoint == 0xad && g.advance > 0.) {
            text.pop();
            text.push('-');
        }
        (text.replace('\u{ad}', ""), line.x, line.width)
    });
    rows.collect()
}

fn row(text: &str, x: f32, width: f32) -> (String, f32, f32) {
    (text.to_owned(), x, width)
}

#[test]
fn vertical_float_maximum_uses_the_containing_height_before_padding() {
    let fonts = fonts(&[NOTO]);
    // The page has 760px of inline space, of which 25% is 190px.
    for mode in ["vertical-rl", "vertical-lr"] {
        for (maximum, expected) in [("25%", 206.), ("120px", 136.)] {
            let css = format!(
                "html{{writing-mode:{mode}}}div{{float:left;height:100%;max-height:{maximum};\
                 padding:8px 0;background:#eee}}"
            );
            let doc = book(&css, "<div>A</div><p>B</p>");
            let page = layout(&doc, &fonts, &config(360., 20., 20.));
            let block = &page.boxes()[0];
            assert_eq!(block.kind, BoxKind::Block);
            assert!((block.height - expected).abs() < 0.01, "{mode} {maximum}");
        }
    }
}

#[test]
fn intrinsic_float_size_respects_the_maximum_on_a_fixed_size_child() {
    let fonts = fonts(&[NOTO]);
    for (mode, axis, maximum, expected) in [
        ("horizontal-tb", "width", "100px", 100.),
        ("vertical-rl", "height", "100px", 100.),
        ("horizontal-tb", "width", "25%", 80.),
        ("vertical-lr", "height", "25%", 190.),
    ] {
        let css = format!(
            "html{{writing-mode:{mode}}}div{{float:left;background:#eee}}\
             p{{margin:0;{axis}:240px;max-{axis}:{maximum}}}"
        );
        let doc = book(&css, "<div><p>A</p></div>");
        let page = layout(&doc, &fonts, &config(360., 20., 20.));
        let block = &page.boxes()[0];
        assert_eq!(block.kind, BoxKind::Block);
        let inline = if axis == "width" {
            block.width
        } else {
            block.height
        };
        assert!(
            (inline - expected).abs() < 0.01,
            "{mode} {maximum}: {inline}"
        );
    }
}

#[test]
fn a_soft_hyphen_which_does_not_fit_is_not_painted() {
    let fonts = fonts(&[LATIN, NOTO]);
    // The float can take 92 of the 100 pixels and its padding leaves 52. Five
    // letters fit, but not with their hyphen, so the line ends in front of
    // the last one. Eight more pixels hold the hyphen.
    for (word, width, expected) in [
        ("Brere&#xAD;e", 120., [("Brer", 40.), ("ee", 20.)]),
        ("Brere&#xAD;ee", 120., [("Brer", 40.), ("eee", 30.)]),
        ("Brere&#xAD;ee", 128., [("Brere-", 60.), ("ee", 20.)]),
    ] {
        let doc = book(
            "div{padding:0 1em}.f{float:right;margin:4px}",
            &format!("<div class=\"f\">{word}</div>"),
        );
        let page = layout(&doc, &fonts, &config(width, 10., 20.));
        let expected = expected.map(|(text, extent)| row(text, 34., extent));
        assert_eq!(lines(&doc, &page), expected, "{word} {width}");
    }
}

#[test]
fn finished_lines_stay_inside_a_shrunk_float() {
    let body = "Christopher fi office res&#xAD;p";
    let css = "div{border:2px double #888}.f{float:left;margin:0 8px 4px 0}";
    let doc = book(css, &format!("<div class=\"f\">{body}</div>"));
    let fonts = fonts(&[NOTO]);
    let mut endings = Vec::new();
    for width in 90..280 {
        let page = layout(&doc, &fonts, &config(width as f32, 20., 17.5));
        let float = page.boxes().iter().find(|b| b.kind == BoxKind::Block);
        let float = float.unwrap();
        assert!(float.x + float.width + 8. <= width as f32 - 20. + 0.01);
        let rows = lines(&doc, &page);
        for (text, x, extent) in &rows {
            assert!((x - float.x - 2.).abs() < 0.01, "{width}: {text}");
            assert!(*extent <= float.width - 4. + 0.01, "{width}: {text}");
        }
        let text: String = rows.iter().map(|row| row.0.replace('-', "")).collect();
        assert_eq!(text, "Christopher fi office resp");
        endings.push(rows[0].0.clone());
    }
    // Widening the page first moves the syllable up with its hyphen, and
    // then the rest of the word.
    endings.dedup();
    let last = &endings[endings.len() - 3..];
    assert_eq!(
        last,
        [
            "Christopher fi office ",
            "Christopher fi office res-",
            "Christopher fi office resp"
        ]
    );
}

#[test]
fn automatic_minimum_includes_the_hyphen() {
    let fonts = fonts(&[LATIN, NOTO]);
    // The word needs 60 pixels with its hyphen and 80 on one line.
    for (first, expected) in [
        (35, &[("Brere-", 45., 60.), ("eee", 45., 30.)][..]),
        (45, &[("Brereeee", 10., 80.)]),
    ] {
        let doc = book(
            &format!(".a{{float:left;width:{first}px}}.f{{float:left}}"),
            "<div class=\"a\">B</div><div class=\"f\">Brere&#xAD;eee</div>",
        );
        let page = layout(&doc, &fonts, &config(120., 10., 20.));
        let expected: Vec<_> = expected.iter().map(|&(t, x, w)| row(t, x, w)).collect();
        assert_eq!(lines(&doc, &page)[1..], expected, "{first}");
    }
}

#[test]
fn indivisible_content_wider_than_its_float_is_still_rejected() {
    let fonts = fonts(&[LATIN, NOTO]);
    // Letters of 10 pixels in a content box of 8.
    let doc = book(
        ".f{float:right;margin:4px;padding:0 42px}",
        "<div class=\"f\">Brere&#xAD;e</div>",
    );
    let error = Layout::create_ex(&doc, Some(fonts), &config(120., 10., 20.), None).unwrap_err();
    assert_eq!(error.status, Status::Limit);
    assert_eq!(
        error.message,
        "Floating content exceeds its containing inline extent"
    );
}

#[test]
fn auto_table_beside_float_or_floating_re_resolves_percentage_cell_padding() {
    let fonts = fonts(&[LATIN]);
    // LATIN advances are 10 px at 20 px. In a 480 px inline extent, 5% padding
    // on each side adds 48 px, yielding a 58 px assigned table extent. When the
    // table stays automatic while laid out, 5% of 58 px is 2.9 px per side
    // (15.8 px total) instead of keeping 58 px.
    for mode in ["horizontal-tb", "vertical-lr"] {
        let (width, height) = if mode == "vertical-lr" {
            (320., 480.)
        } else {
            (480., 320.)
        };
        let css = format!(
            "html{{writing-mode:{mode}}}td{{padding:5%;vertical-align:top;background:#eee}}"
        );
        let inline_of = |cell: &exreader_reflow::LayoutBox| {
            if mode == "vertical-lr" {
                cell.height
            } else {
                cell.width
            }
        };
        let cfg = LayoutConfig {
            page: LayoutOptions {
                width,
                height,
                margin: 0.,
                font_size: 20.,
                line_height: 1.2,
                paragraph_spacing: 0.,
            },
            ..LayoutConfig::default()
        };
        let plain = book(&css, "<table><tr><td>A</td></tr></table>");
        let plain_page = layout(&plain, &fonts, &cfg);
        assert!(
            (inline_of(&plain_page.boxes()[0]) - 58.).abs() < 0.01,
            "{mode}"
        );

        for (body, expected) in [
            (
                r#"<span style="float:right;width:60px"></span><table><tr><td>A</td></tr></table>"#,
                if mode == "vertical-lr" { 15.8 } else { 58. },
            ),
            (
                r#"<span style="float:right;width:60px;height:60px"></span><table><tr><td>A</td></tr></table>"#,
                15.8,
            ),
            (
                r#"<table style="float:left"><tr><td>A</td></tr></table>"#,
                15.8,
            ),
            (
                r#"<span style="float:right;width:60px"></span><table style="width:100px"><tr><td>A</td></tr></table>"#,
                if mode == "vertical-lr" { 15.8 } else { 100. },
            ),
        ] {
            let doc = book(&css, body);
            let page = layout(&doc, &fonts, &cfg);
            let cell = &page.boxes()[0];
            assert_eq!(cell.kind, BoxKind::Cell);
            assert!(
                (inline_of(cell) - expected).abs() < 0.01,
                "{mode} {body}: got {}, want {expected}",
                inline_of(cell)
            );
        }
    }
}
