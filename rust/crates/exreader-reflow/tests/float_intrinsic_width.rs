// SPDX-License-Identifier: MIT
//! Automatic float widths and the hyphens and ligatures of their final lines.
use exreader_core::{
    document::Document,
    error::{Control, Error, Format, Stage, Status},
};
use exreader_reflow::{BoxKind, FontInput, FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::{
    cell::Cell,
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
fn nested_definite_blocks_reuse_only_successful_checks_on_this_page() {
    let depth = 8;
    let body = format!(
        "{}{}{}",
        "<table><tr><td><div style='width:360px'>".repeat(depth),
        "word ".repeat(128).trim_end(),
        "</div></td></tr></table>".repeat(depth),
    );
    let doc = book(
        "table,tr,td,div{margin:0;padding:0;border:0;border-spacing:0}",
        &body,
    );
    let fonts = fonts(&[NOTO]);
    let cfg = config(800., 8., 14.);
    let mut pager = Pager::create(doc.clone(), Some(fonts.clone()), &cfg).unwrap();
    // Each one-cell table reports one column measurement. Count visits
    // instead of relying on a timing threshold.
    let visits = Cell::new(0);
    let progress = |stage: Stage, done: u64, total: u64| {
        if (stage, done, total) == (Stage::Layout, 0, 1) {
            visits.set(visits.get() + 1);
        }
    };
    let cancel = || visits.get() >= depth;
    let mut control = Control {
        cancelled: Some(&cancel),
        progress: Some(&progress),
    };
    assert_eq!(pager.next(Some(&control)).unwrap_err(), Error::cancelled());
    control.cancelled = None;
    visits.set(0);
    let page = pager.next(Some(&control)).unwrap().unwrap();
    let paged = visits.get();
    assert!((depth..=depth * depth).contains(&paged), "{paged} probes");
    assert_eq!(page.glyphs().len(), 639);
    assert!(pager.next(None).unwrap().is_none());

    visits.set(0);
    let full = Layout::create_ex(&doc, Some(fonts.clone()), &cfg, Some(&control)).unwrap();
    assert_eq!(visits.get(), paged);
    assert_eq!(full.lines(), page.lines());
    assert_eq!(full.boxes(), page.boxes());

    // The uncontrolled width trial can reuse a measured cell. Its
    // geometry must never replace the ink in the resulting page.
    let fast = Layout::create_ex(&doc, Some(fonts.clone()), &cfg, None).unwrap();
    let mut pager = Pager::create(doc, Some(fonts), &cfg).unwrap();
    for result in [fast, pager.next(None).unwrap().unwrap()] {
        assert_eq!(result.lines(), page.lines());
        assert_eq!(result.boxes(), page.boxes());
        assert_eq!(result.glyphs(), page.glyphs());
    }
    assert!(pager.next(None).unwrap().is_none());
}

#[test]
fn definite_blocks_validate_descendants_during_column_measurement() {
    let fonts = fonts(&[NOTO]);
    let cfg = config(200., 0., 14.);
    let status = |first: &str, last: &str| {
        let table = format!("<table><tr><td>{first}</td><td>{last}</td></tr></table>");
        let doc = book("table,tr,td,div{margin:0;padding:0;border:0}", &table);
        let result = Layout::create_ex(&doc, Some(fonts.clone()), &cfg, None);
        let mut pager = Pager::create(doc, Some(fonts.clone()), &cfg).unwrap();
        let status = result.err().map(|err| err.status);
        assert_eq!(status, pager.next(None).err().map(|err| err.status));
        status
    };
    // A definite block has already left intrinsic mode. Its child float
    // must fit before we can even measure the next cell's padding.
    let float =
        r#"<div style="width:10px"><div style="float:left;width:9px;margin:5px">A</div></div>"#;
    let padding = r#"<div style="padding:120px">A</div>"#;
    assert_eq!(status(float, padding), Some(Status::Limit));
    assert_eq!(status(padding, float), Some(Status::Argument));

    // An auto-sized cell contributes the ruby's intrinsic width without
    // placing it. Check the other cell before trying to fit that ruby.
    let ruby = format!("<ruby>{}<rt>a</rt></ruby>", "A".repeat(47));
    let narrow = r#"<div style="width:20px"><div style="padding:11px">A</div></div>"#;
    assert_eq!(status(&ruby, narrow), Some(Status::Argument));
    assert_eq!(status(&ruby, "A"), Some(Status::Limit));
}

#[test]
fn split_cell_retries_a_float_without_losing_the_first_table_error() {
    let fonts = fonts(&[NOTO]);
    let mut cfg = config(160., 0., 14.);
    cfg.page.height = 60.;
    let tall = "A<br/>".repeat(12);
    let first = format!(
        r#"<tr><td><div style="float:left;width:58px">{tall}A</div></td>
        <td>A<span style="float:left">Foo</span></td></tr>"#
    );
    let table =
        |rows: &str| format!(r#"<table style="width:140px;table-layout:fixed">{rows}</table>"#);
    let narrow = r#"<tr><td style="padding:70px">X</td><td>Y</td></tr>"#;
    let retry = table(&first);
    let valid = table("<tr><td>X</td><td>Y</td></tr>");
    let invalid = table(narrow);
    let overflow = Error::limit("Floating content contains an item larger than a page");
    let width = Error::argument("CSS leaves no content width");
    for (body, expected) in [
        // A successful retry keeps all the glyphs, including a following table.
        (retry.clone(), Ok(17)),
        (format!("{retry}{valid}"), Ok(19)),
        (table(&format!("{first}{narrow}")), Err(overflow.clone())),
        (format!("{retry}{invalid}"), Err(overflow.clone())),
        // A later automatic table can fail while measuring its columns.
        (
            format!(r#"{retry}<table><tr><td style="padding:90px">X</td></tr></table>"#),
            Err(overflow),
        ),
        // No earlier float in this block, or the failure is outside a table.
        (invalid.clone(), Err(width.clone())),
        (format!("<div>{retry}</div>{invalid}"), Err(width.clone())),
        (
            format!(r#"{retry}<div style="padding:90px">X</div>"#),
            Err(width),
        ),
        // A structural limit still reports its own cause.
        (
            format!(r#"{retry}<table><tr><td colspan="65">X</td></tr></table>"#),
            Err(Error::limit("Table column declarations exceed 64 columns")),
        ),
    ] {
        let doc = book("p{margin:0}", &body);
        let result = Layout::create_ex(&doc, Some(fonts.clone()), &cfg, None).map(|layout| {
            assert!(layout.pages().len() > 1);
            layout.glyphs().len()
        });
        let mut pager = Pager::create(doc, Some(fonts.clone()), &cfg).unwrap();
        let paged = (|| {
            let mut count = 0;
            while let Some(page) = pager.next(None)? {
                count += page.glyphs().len();
            }
            Ok::<_, Error>(count)
        })();
        assert_eq!(result, expected, "{body}");
        assert_eq!(paged, expected, "{body}");
        if let Err(error) = expected {
            // Cancellation and replay of the failed page keep the checkpoint.
            let cancel = Control::with_cancel(&|| true);
            assert_eq!(pager.next(Some(&cancel)).unwrap_err(), Error::cancelled());
            assert_eq!(pager.next(None).unwrap_err(), error);
        }
    }
}

#[test]
fn a_float_continued_by_its_declared_extent_keeps_its_read_position() {
    let fonts = fonts(&[NOTO]);
    let mut cfg = config(180., 0., 20.);
    cfg.page.height = 180.;
    for (mode, block) in [
        ("horizontal-tb", "height"),
        ("vertical-rl", "width"),
        ("vertical-lr", "width"),
    ] {
        let css = format!(
            "html{{writing-mode:{mode}}}table,tr,td,div{{padding:0;margin:0;border:0}}\
             div{{float:left;{block}:240px}}"
        );
        for content in ["", "<br/><br/>", "C"] {
            let body = format!(
                "<table><tr><td colspan='2'>A</td></tr>\
                <tr><td>B</td><td><div>{content}</div></td></tr></table>"
            );
            let doc = book(&css, &body);
            // An unread float reopens at zero. Once it has read C the
            // enclosing row still starts earlier, at B.
            let start = if content == "C" {
                doc.text().find('B').unwrap()
            } else {
                0
            };
            let whole = Layout::create_ex(&doc, Some(fonts.clone()), &cfg, None).unwrap();
            assert_eq!(whole.pages().len(), 2, "{mode} {content}");
            assert_eq!(whole.pages()[1].start, start, "{mode} {content}");
            let mut pager = Pager::create(doc, Some(fonts.clone()), &cfg).unwrap();
            for expected in whole.pages() {
                let page = pager.next(None).unwrap().unwrap();
                let actual = page.pages()[0];
                assert_eq!((actual.start, actual.end), (expected.start, expected.end));
            }
            assert!(pager.next(None).unwrap().is_none());
        }
    }
}

#[test]
fn the_first_mark_beside_a_float_uses_its_final_spacing() {
    let face = include_bytes!("../../../../tests/fixtures/fonts/cjk-punctuation.ttf");
    let fonts = fonts(&[face]);
    let mut cfg = config(100., 0., 20.);
    cfg.page.height = 100.;
    // Horizontal closing marks share an em. A vertical mark can give up
    // only the two pixels of empty space after its ink in this face.
    for (mode, inline, block, first) in [
        ("horizontal-tb", "width", "height", 10.),
        ("vertical-rl", "height", "width", 18.),
        ("vertical-lr", "height", "width", 18.),
    ] {
        for (room, clip) in [(first + 1., first + 1.), (first - 1., 100.)] {
            let size = 100. - room;
            let css = format!(
                "html{{writing-mode:{mode}}}table,td,div{{padding:0;margin:0;border:0}}\
                 table{{table-layout:fixed;{inline}:100px;border-spacing:0}}\
                 div{{float:right;{inline}:{size}px;{block}:40px}}"
            );
            let doc = book(&css, "<table><tr><td><div/>。。</td></tr></table>");
            let page = layout(&doc, &fonts, &cfg);
            let mark = page.glyphs()[0];
            assert_eq!(page.lines().len(), 1, "{mode} {room}");
            assert!((mark.advance - first).abs() < 0.01, "{mode} {room}");
            let actual = mark.clip_right - mark.clip_left;
            assert!((actual - clip).abs() < 0.01, "{mode} {room} got {actual}");
        }
    }
}

#[test]
fn a_hidden_character_interrupts_the_terminal_punctuation_run() {
    let face = include_bytes!("../../../../tests/fixtures/fonts/cjk-punctuation.ttf");
    let fonts = fonts(&[face]);
    let cfg = config(60., 0., 20.);
    let arrange = |tail: &str| {
        let doc = book("p{margin:0;text-indent:0}", &format!("<p>甲甲{tail}</p>"));
        layout(&doc, &fonts, &cfg)
    };
    for count in [3, 96] {
        let marks = "。".repeat(count);
        for tail in [marks.clone(), format!("{marks}\u{2060}")] {
            let page = arrange(&tail);
            assert_eq!(page.lines().len(), 1);
            assert!((page.lines()[0].width - 60.).abs() < 0.01);
        }
        // Only the three marks after the word joiner can still share an em.
        let page = arrange(&format!("{marks}\u{2060}。。。"));
        let widths: Vec<_> = page
            .glyphs()
            .iter()
            .filter(|g| g.codepoint == u32::from('。'))
            .map(|g| g.advance)
            .collect();
        assert_eq!(widths.len(), count + 3);
        assert!(widths[..count].iter().sum::<f32>() > 20.);
        assert!((widths[count..].iter().sum::<f32>() - 20.).abs() < 0.01);
    }
}

#[test]
fn table_indent_sees_han_past_a_float_but_not_past_a_break() {
    let han = include_bytes!("../../../../tests/fixtures/fonts/vertical-hani.ttf");
    let fonts = fonts(&[NOTO, han]);
    for mode in ["vertical-lr", "vertical-rl", "horizontal-tb"] {
        let vertical = mode != "horizontal-tb";
        let css = format!(
            "html{{writing-mode:{mode}}}table{{width:auto;border:1px dashed;\
             border-collapse:separate;font-size:14px}}p{{margin:7px}}span{{float:left;width:25%}}"
        );
        for (suffix, expected) in [
            ("一", 37.662_72),
            ("<b>一</b>一", 37.662_72),
            (
                "<br/>一二三四五六七八九十",
                if vertical { 33.757_54 } else { 30.701_48 },
            ),
        ] {
            let body = format!(
                r#"<table><tr><td><p>um T14<span>AW</span>{suffix}</p></td><td style="padding:20px">AWTA</td><td>Mnmum2026illuminationnea</td></tr></table>"#
            );
            let doc = book(&css, &body);
            let mut cfg = config(200., 0., 16.);
            cfg.page.height = 1200.;
            cfg.page.line_height = 1.5;
            cfg.page.paragraph_spacing = 6.;
            if vertical {
                std::mem::swap(&mut cfg.page.width, &mut cfg.page.height);
            }
            let page = layout(&doc, &fonts, &cfg);
            let cell = page
                .boxes()
                .iter()
                .find(|b| b.kind == BoxKind::Cell)
                .unwrap();
            let extent = if vertical { cell.height } else { cell.width };
            assert!(
                (extent - expected).abs() < 0.001,
                "{mode} {suffix}: {extent}"
            );
        }
    }
}

#[test]
fn upright_intrinsic_measurement_keeps_breaks_and_text_after_a_float() {
    let han = include_bytes!("../../../../tests/fixtures/fonts/vertical-hani.ttf");
    let plain = fonts(&[NOTO, han]);
    // Distinguish the hani-specific vertical stop from the unscripted
    // stop. The fixture has a single advance followed by all bearings.
    let bytes = han.to_vec();
    let record = bytes[12..]
        .as_chunks::<16>()
        .0
        .iter()
        .find(|row| row.starts_with(b"vmtx"))
        .unwrap();
    let offset = u32::from_be_bytes(record[8..12].try_into().unwrap()) as usize;
    let shift = |id: usize| {
        let mut face = bytes.clone();
        let bearing = offset + 2 + 2 * id;
        face[bearing..bearing + 2].copy_from_slice(&(-350_i16).to_be_bytes());
        fonts(&[NOTO, &face])
    };
    let shifted = shift(9);
    let unformed = shift(6);
    for mode in ["vertical-rl", "vertical-lr"] {
        let css = format!(
            "html{{writing-mode:{mode}}}table,td{{padding:0;margin:0;border:0;border-spacing:0}}"
        );
        // The first pair may break. Its vertical kern only applies on the
        // final line. In the second case the trailing A resolves the levels
        // of the stops before the float and gives them the Han script.
        // A trailing Hebrew letter instead separates the marks from Han.
        // Trying the kern before those marks fit would lose a whole line.
        for (font, text, tail, height, lines) in [
            (&plain, "א甲甲。", "A", 72., 3),
            (&shifted, "א甲。。。", "A", 60., 4),
            (&unformed, "א甲甲、、", "א", 72., 4),
        ] {
            let body = format!(
                "<table><tr><td>{text}<span style='float:left'>A</span>{tail}</td></tr></table>"
            );
            let doc = book(&css, &body);
            let mut cfg = config(620., 0., 20.);
            cfg.page.height = 620.;
            cfg.page.line_height = 1.5;
            let page = layout(&doc, font, &cfg);
            let cell = page
                .boxes()
                .iter()
                .find(|b| b.kind == BoxKind::Cell)
                .unwrap();
            assert!(
                (cell.height - height).abs() < 0.001,
                "{mode} {text}: {}",
                cell.height
            );
            assert_eq!(page.lines().len(), lines, "{mode} {text}");
        }
    }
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
fn upright_soft_hyphen_breaks_before_ligatures_are_restored() {
    let fonts = fonts(&[NOTO]);
    for mode in ["vertical-lr", "vertical-rl"] {
        for (extent, hyphens, breaks) in [
            (81., "manual", true),
            (85., "manual", false),
            (81., "none", false),
        ] {
            let css = format!(
                "html{{writing-mode:{mode}}}p{{margin:0;text-indent:0;text-orientation:upright;hyphens:{hyphens}}}"
            );
            let doc = book(&css, "<p>of&#xAD;ice</p>");
            let mut cfg = config(480., 0., 17.);
            cfg.page.height = extent;
            cfg.page.line_height = 1.75;
            let page = layout(&doc, &fonts, &cfg);
            let glyphs = page.glyphs();
            if breaks {
                assert_eq!(page.lines().len(), 2);
                assert_eq!((page.lines()[0].end, page.lines()[1].start), (4, 4));
                assert_eq!(glyphs[2].codepoint, 0xad);
                assert!((glyphs[2].advance - 17.).abs() < 0.001);
                assert_eq!((glyphs[2].start, glyphs[2].end), (2, 4));
            } else {
                assert_eq!(page.lines().len(), 1);
                // The fi ligature now covers the unselected soft hyphen too.
                assert_eq!((glyphs[1].start, glyphs[1].end), (1, 5));
                assert!((page.lines()[0].height - 68.).abs() < 0.001);
            }
        }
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

#[test]
fn intrinsic_measurement_starts_fresh_bidi_after_a_float() {
    let cjk = include_bytes!("../../../../tests/fixtures/fonts/cjk-punctuation.ttf");
    let fonts = fonts(&[NOTO, cjk]);
    for mode in ["vertical-lr", "vertical-rl"] {
        let css = format!(
            "html{{writing-mode:{mode}}}table,tr,td{{padding:0;margin:0;border:0;border-spacing:0}}"
        );
        let mut cfg = config(600., 0., 12.);
        cfg.page.height = 600.;
        cfg.page.line_height = 1.2;
        // Without preceding Hebrew leaking across the float into intrinsic
        // bidi analysis, 「 and 」 are not mirrored and 」 followed by ，
        // compresses by half an em (54 px instead of 60 px at 12 px).
        let plain = book(&css, "<table><tr><td>甲「甲」，</td></tr></table>");
        let plain_page = layout(&plain, &fonts, &cfg);
        let plain_cell = plain_page
            .boxes()
            .iter()
            .find(|b| b.kind == BoxKind::Cell)
            .unwrap();
        assert!(
            (plain_cell.height - 54.).abs() < 0.01,
            "{mode} plain: {}",
            plain_cell.height
        );

        for body in [
            "<table><tr><td>ר<span style=\"float:left;\" />甲「甲」，</td></tr></table>",
            "<table><tr><td>ר<span style=\"float:left;\" />甲「甲」，<span style=\"float:left;\" />甲</td></tr></table>",
        ] {
            let doc = book(&css, body);
            let page = layout(&doc, &fonts, &cfg);
            let cell = page
                .boxes()
                .iter()
                .find(|b| b.kind == BoxKind::Cell)
                .unwrap();
            assert!(
                (cell.height - 54.).abs() < 0.01,
                "{mode} {body}: got {}, want 54",
                cell.height
            );
        }
    }
}
