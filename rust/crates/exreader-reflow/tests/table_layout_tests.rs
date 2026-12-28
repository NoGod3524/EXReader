// SPDX-License-Identifier: MIT

//! Table layout, header repetition, fragmentation and resource limits.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use exreader_core::bitmap::Bitmap;
use exreader_core::document::Document;
use exreader_core::error::{Error, Format, Status};
use exreader_reflow::{
    BOX_BORDER, BoxKind, FontSet, Layout, LayoutConfig, LayoutOptions, Pager, render_page_color,
};

const RESET: &str =
    "html,body,table,tr,td,th,div,p {margin:0;padding:0;border:0;font-size:14px;line-height:1.2}";
const RED: u32 = 0xff00_00ff;
const BLUE: u32 = 0x0000_ffff;

fn fixture_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures")
        .join(rel)
}

fn primary_font() -> Arc<FontSet> {
    Arc::new(FontSet::open(fixture_path("fonts/primary.ttf")).expect("primary font"))
}

fn open_html(body: &str) -> Arc<Document> {
    let html = format!("<html><body>{body}</body></html>");
    Arc::new(exreader_formats::open_memory(Format::Html, html.as_bytes()).expect("parse html"))
}

fn try_layout(body: &str, cfg: &LayoutConfig) -> Result<(Arc<Document>, Layout), Error> {
    let doc = open_html(body);
    let layout = Layout::create_ex(&doc, Some(primary_font()), cfg, None)?;
    Ok((doc, layout))
}

fn layout_html(body: &str, cfg: &LayoutConfig) -> (Arc<Document>, Layout) {
    try_layout(body, cfg).expect("layout")
}

/// The HTML reader drops `<style>` content, so tests style documents through `user_css`.
fn config(w: f32, h: f32, margin: f32, css: &str) -> LayoutConfig {
    LayoutConfig {
        page: LayoutOptions {
            width: w,
            height: h,
            margin,
            font_size: 14.0,
            line_height: 1.2,
            paragraph_spacing: 0.0,
        },
        user_css: Some(css.to_owned()),
        ..LayoutConfig::default()
    }
}

fn node(doc: &Document, id: &str) -> usize {
    doc.nodes()
        .iter()
        .position(|n| n.attribute("id") == Some(id))
        .expect("node id")
}

fn cell_box<'a>(doc: &Document, layout: &'a Layout, id: &str) -> &'a exreader_reflow::LayoutBox {
    let node_id = node(doc, id);
    layout
        .boxes()
        .iter()
        .find(|b| b.node == node_id && b.kind == BoxKind::Cell && (b.flags & BOX_BORDER) == 0)
        .expect("cell box")
}

fn pixel(bmp: &Bitmap, x: u32, y: u32) -> u32 {
    let off = y as usize * bmp.stride as usize + x as usize * 4;
    u32::from_be_bytes(bmp.pixels[off..off + 4].try_into().expect("rgba"))
}

/// Pages on which any glyph of `text` appears, with the number of glyphs per page.
fn glyph_pages(doc: &Document, layout: &Layout, text: &str) -> Vec<usize> {
    let source = doc
        .nodes()
        .iter()
        .find(|n| n.text.as_deref() == Some(text))
        .expect("text node");
    let range = source.start.expect("start")..source.end.expect("end");
    let mut pages = vec![0; layout.pages().len()];
    for glyph in layout.glyphs() {
        if range.contains(&glyph.start) {
            pages[glyph.page] += 1;
        }
    }
    pages
}

fn body_rows(count: usize) -> String {
    (0..count).fold(String::new(), |mut rows, i| {
        write!(rows, "<tr><td>b{i}</td></tr>").expect("write row");
        rows
    })
}

fn assert_paged_equals_whole(doc: &Arc<Document>, whole: &Layout, cfg: &LayoutConfig) {
    let mut pager = Pager::create(Arc::clone(doc), Some(primary_font()), cfg).expect("pager");
    let mut count = 0;
    while let Some(page) = pager.next(None).expect("next page") {
        let a = render_page_color(whole, None, count).expect("render whole");
        let b = render_page_color(&page, None, 0).expect("render paged");
        assert_eq!(a.pixels, b.pixels, "page {count}");
        count += 1;
    }
    assert_eq!(count, whole.pages().len());
}

#[test]
fn table_auto_shrink_to_fit_and_centering() {
    let css = format!("{RESET} table {{margin-left:auto;margin-right:auto}}");
    let cfg = config(420.0, 160.0, 10.0, &css);
    let (doc, layout) = layout_html(
        "<table><tr><td id=\"a\">A</td><td id=\"b\">AAA</td></tr></table>",
        &cfg,
    );
    let a = cell_box(&doc, &layout, "a");
    let b = cell_box(&doc, &layout, "b");
    assert!((a.width - 7.0).abs() < 0.05, "a.width={}", a.width);
    assert!((b.width - 21.0).abs() < 0.05, "b.width={}", b.width);
    assert!((a.x - 196.0).abs() < 0.05, "a.x={}", a.x);
    assert!((b.x - (a.x + a.width)).abs() < 0.05);
}

#[test]
fn table_border_spacing_horizontal_and_vertical() {
    let css = format!(
        "{RESET} table {{width:200px;table-layout:fixed;border-spacing:7px 11px;background:white}} \
         td {{height:30px;background:#c0d0e0}}"
    );
    let cfg = config(420.0, 180.0, 10.0, &css);
    let (doc, layout) = layout_html(
        "<table><tr><td id=\"a\">A</td><td id=\"b\">A</td></tr>\
         <tr><td id=\"c\">A</td><td id=\"d\">A</td></tr></table>",
        &cfg,
    );
    let a = cell_box(&doc, &layout, "a");
    let b = cell_box(&doc, &layout, "b");
    let c = cell_box(&doc, &layout, "c");
    assert!((a.x - 17.0).abs() < 0.05);
    assert!((a.y - 21.0).abs() < 0.05);
    assert!((a.width - 89.5).abs() < 0.05);
    assert!((a.height - 30.0).abs() < 0.05);
    assert!((b.x - a.x - a.width - 7.0).abs() < 0.05);
    assert!((c.y - a.y - a.height - 11.0).abs() < 0.05);
}

#[test]
fn table_box_contains_its_own_border_and_padding() {
    let css =
        format!("{RESET} table {{width:100px;border:5px solid blue;padding:3px;background:white}}");
    let cfg = config(200.0, 100.0, 10.0, &css);
    let (doc, layout) = layout_html("<table id=\"t\"><tr><td id=\"a\">A</td></tr></table>", &cfg);
    let table = node(&doc, "t");
    let outer = layout
        .boxes()
        .iter()
        .find(|b| b.node == table && b.kind == BoxKind::Block)
        .expect("table box");
    let cell = cell_box(&doc, &layout, "a");
    assert!((outer.y - 10.0).abs() < 0.05, "outer.y={}", outer.y);
    assert!((cell.y - outer.y - 8.0).abs() < 0.05, "cell.y={}", cell.y);
    let below = outer.y + outer.height - cell.y - cell.height;
    assert!((below - 8.0).abs() < 0.05, "below={below}");
}

#[test]
fn table_collapsed_borders_and_conflict_resolution() {
    let css = format!(
        "{RESET} table {{width:200px;table-layout:fixed;border-collapse:collapse}} \
         td {{height:40px;border:2px solid blue;background:white}} #a {{border-right:6px solid red}}"
    );
    let cfg = config(420.0, 180.0, 10.0, &css);
    let (doc, layout) = layout_html(
        "<table><tr><td id=\"a\">A</td><td id=\"b\">A</td></tr>\
         <tr><td id=\"c\">A</td><td id=\"d\">A</td></tr></table>",
        &cfg,
    );
    let a = cell_box(&doc, &layout, "a");
    let b = cell_box(&doc, &layout, "b");
    assert!((a.x - 11.0).abs() < 0.05);
    assert!((a.y - 11.0).abs() < 0.05);
    assert!((a.width - 99.0).abs() < 0.05);
    assert!((a.height - 42.0).abs() < 0.05);
    assert!(a.border_width.abs() < f32::EPSILON);
    let border_count = layout
        .boxes()
        .iter()
        .filter(|bx| (bx.flags & BOX_BORDER) != 0)
        .count();
    assert_eq!(border_count, 12);
    let bmp = render_page_color(&layout, None, 0).expect("render");
    // 6px red right border of #a wins over 2px blue left border of #b.
    assert_eq!(pixel(&bmp, b.x as u32, 30), RED);
}

#[test]
fn right_to_left_tables_break_column_ties_in_every_writing_mode() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for (direction, winner) in [("ltr", RED), ("rtl", BLUE)] {
            let css = format!(
                "{RESET} html {{writing-mode:{mode}}} \
                 table {{border-collapse:collapse;direction:{direction}}} \
                 td {{border:6px solid red;background:white}} #b {{border-color:blue}}"
            );
            let cfg = config(200.0, 200.0, 0.0, &css);
            let (_, layout) = layout_html(
                "<table><tr><td>A</td><td id=\"b\">A</td></tr></table>",
                &cfg,
            );
            // The edge both cells share is the only border between their centres.
            let bmp = render_page_color(&layout, None, 0).expect("render");
            let shared = layout
                .boxes()
                .iter()
                .filter(|b| (b.flags & BOX_BORDER) != 0)
                .filter(|b| {
                    let (near, far) = if mode == "horizontal-tb" {
                        (b.width, b.height)
                    } else {
                        (b.height, b.width)
                    };
                    near < far
                })
                .collect::<Vec<_>>();
            let along = |b: &&&exreader_reflow::LayoutBox| {
                if mode == "horizontal-tb" { b.x } else { b.y }
            };
            let mut sorted = shared.iter().collect::<Vec<_>>();
            sorted.sort_by(|a, b| along(a).total_cmp(&along(b)));
            assert_eq!(sorted.len(), 3, "{mode} {direction}");
            let middle = sorted[1];
            let x = (middle.x + middle.width / 2.0) as u32;
            let y = (middle.y + middle.height / 2.0) as u32;
            assert_eq!(pixel(&bmp, x, y), winner, "{mode} {direction}");
        }
    }
}

#[test]
fn a_paragraph_keeps_its_direction_in_every_window() {
    // Cells and paragraphs over 4096 bytes are shaped a window at a time, and
    // the later windows start with letters of the other direction.
    let (latin, hebrew) = ("abc ", "\u{5e9}\u{5dc}\u{5d5}\u{5dd} ");
    let cfg = config(200.0, 200.0, 0.0, RESET);
    for (first, then, rtl) in [(latin, hebrew, false), (hebrew, latin, true)] {
        for (open, close, repeat) in [
            ("<table><tr><td>", "</td></tr></table>", 60),
            ("<p>", "</p>", 900),
        ] {
            let body = format!(
                "{open}{}{}{close}",
                first.repeat(repeat),
                then.repeat(repeat)
            );
            let (_, layout) = layout_html(&body, &cfg);
            let edge = |line: &exreader_reflow::Line| {
                if rtl { line.x + line.width } else { line.x }
            };
            let start = edge(&layout.lines()[0]);
            for line in layout.lines() {
                assert!((edge(line) - start).abs() < 0.05, "{open} rtl={rtl}");
            }
        }
    }
}

#[test]
fn padding_of_a_spanned_row_moves_to_the_next_page_whole() {
    // The second row starts 151px down the first page of its group.
    let css = format!(
        "{RESET} table {{border-spacing:0}} td {{line-height:16.8px}} \
         #e {{padding:40px 0}}"
    );
    let cfg = config(200.0, 200.0, 0.0, &css);
    let body = format!(
        "<table><tr><td>{}a</td><td rowspan=\"2\">b</td></tr>\
         <tr><td id=\"e\"></td></tr></table><p>tail</p>",
        "a<br>".repeat(8)
    );
    let (doc, layout) = layout_html(&body, &cfg);
    let cell = node(&doc, "e");
    let parts = layout
        .boxes()
        .iter()
        .filter(|b| b.node == cell && b.kind == BoxKind::Cell)
        .map(|b| (b.page, b.height))
        .collect::<Vec<_>>();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[1].0, 1);
    assert!((parts[1].1 - 80.0).abs() < 0.05, "{parts:?}");
    let tail = layout.lines().last().expect("tail");
    assert!((tail.y - 80.0).abs() < 0.05, "tail.y={}", tail.y);
}

#[test]
fn padding_under_a_float_is_not_split_by_the_cells_of_a_nested_context() {
    // The empty float leaves 18px of the first page to the table, less than
    // the padding in its second cell.
    let css = "body {margin:0} td {padding:1px} table {border-spacing:2px}                html {writing-mode:vertical-rl} p {text-indent:2em;margin:.5em 0}                #p {margin:.5em;padding:1em;border:2px solid red;font-size:120%}";
    let mut cfg = config(90.0, 200.0, 0.0, css);
    (cfg.page.font_size, cfg.page.line_height) = (12.0, 1.75);
    cfg.page.paragraph_spacing = 6.0;
    let body = format!(
        "<div style=\"float:left;width:72px\"></div><table><tr><td>{}</td>\
         <td id=\"c\"><p id=\"p\">{}</p></td><td colspan=\"2\"></td></tr></table>",
        "A".repeat(17),
        "\u{7532}".repeat(5),
    );
    let font = Arc::new(FontSet::open(fixture_path("fonts/vertical-vrt2.ttf")).expect("font"));
    let doc = open_html(&body);
    let layout = Layout::create_ex(&doc, Some(font), &cfg, None).expect("layout");
    let cell = node(&doc, "c");
    let pages: Vec<_> = (layout.boxes().iter())
        .filter(|b| b.node == cell)
        .map(|b| b.page)
        .collect();
    assert!(
        !pages.is_empty() && pages.iter().all(|&page| page > 0),
        "{pages:?}"
    );
}

#[test]
fn table_repeated_thead_and_pager_checkpoint_equivalence() {
    let mut rows = String::new();
    for i in 0..10 {
        write!(rows, "<tr><td>Row {i}</td><td>Value {i}</td></tr>").expect("write row");
    }
    let body = format!(
        "<table><thead><tr><th>HEAD</th><th>COL</th></tr></thead><tbody>{rows}</tbody></table>"
    );
    let css = format!(
        "{RESET} table {{width:180px;table-layout:fixed;border-collapse:collapse}} \
         th {{border-top:4px solid red;border-bottom:2px solid blue;background:white}} \
         td {{background:white}}"
    );
    let cfg = config(200.0, 64.0, 5.0, &css);
    let (doc, whole) = layout_html(&body, &cfg);
    assert!(whole.pages().len() >= 3);
    assert_eq!(
        glyph_pages(&doc, &whole, "HEAD"),
        vec![4; whole.pages().len()]
    );

    let mut pager = Pager::create(Arc::clone(&doc), Some(primary_font()), &cfg).expect("pager");
    pager
        .set_checkpoints(16, 1024 * 1024, 1)
        .expect("checkpoints");
    for page_idx in [whole.pages().len() - 1, 1, 0, whole.pages().len() / 2] {
        let paged = pager.get(page_idx, None).expect("get page");
        let img_whole = render_page_color(&whole, None, page_idx).expect("render whole");
        let img_paged = render_page_color(paged, None, 0).expect("render paged");
        assert_eq!(img_whole.stride, img_paged.stride);
        assert_eq!(img_whole.height, img_paged.height);
        assert_eq!(img_whole.pixels, img_paged.pixels, "page {page_idx}");
    }
    assert!(pager.stats().restored_checkpoints > 0);
}

#[test]
fn repeated_collapsed_header_keeps_both_grid_lines() {
    let cfg = config(
        200.0,
        64.0,
        5.0,
        "table {border-collapse:collapse} \
         th {border-top:4px solid red;border-bottom:2px solid blue;background:white}",
    );
    let body = format!(
        "<table><thead><tr><th>HEAD</th></tr></thead>{}</table>",
        body_rows(6)
    );
    let (doc, layout) = layout_html(&body, &cfg);
    // The lines around the header leave room for one row on each page, and
    // none next to the first header.
    assert_eq!(glyph_pages(&doc, &layout, "HEAD"), [4; 7]);
    for page in 1..layout.pages().len() {
        let bmp = render_page_color(&layout, None, page).expect("render");
        assert_eq!(pixel(&bmp, 20, 5), RED, "page {page}");
        assert!(
            (10..34).any(|y| pixel(&bmp, 20, y) == BLUE),
            "page {page} lost the header's bottom line"
        );
    }
}

#[test]
fn header_moved_to_a_new_page_is_not_printed_twice() {
    let css = format!("{RESET}div{{padding-bottom:50px}}");
    let cfg = config(200.0, 100.0, 10.0, &css);
    let body = format!(
        "<div>Lead</div>\
         <table><thead><tr><th>HEAD</th></tr></thead>{}</table>",
        body_rows(6)
    );
    let (doc, layout) = layout_html(&body, &cfg);
    let pages = glyph_pages(&doc, &layout, "HEAD");
    assert_eq!(pages[0], 0);
    assert!(pages[1..].iter().all(|&n| n == 4), "{pages:?}");
    assert_paged_equals_whole(&doc, &layout, &cfg);
}

#[test]
fn repeated_headers_leave_room_for_one_line() {
    // Two header rows leave 20.4px, more than one 16.8px body line.
    let cfg = config(200.0, 64.0, 5.0, &format!("{RESET} table {{width:100px}}"));
    let body = format!(
        "<table><thead><tr><th colspan=\"2\">TOP</th></tr><tr><th>L</th><th>R</th></tr></thead>{}</table>",
        body_rows(6)
    );
    let (doc, layout) = layout_html(&body, &cfg);
    assert_eq!(glyph_pages(&doc, &layout, "TOP"), [3; 7]);
    for i in 0..6 {
        let pages = glyph_pages(&doc, &layout, &format!("b{i}"));
        assert_eq!(pages.iter().sum::<usize>(), 2, "row {i}: {pages:?}");
    }
    assert_paged_equals_whole(&doc, &layout, &cfg);

    // Cell padding takes the rest. No line could ever be placed.
    let css = format!("{RESET} table {{width:100px}} td,th {{padding:2px}}");
    let err = try_layout(&body, &config(200.0, 64.0, 5.0, &css)).expect_err("too tall");
    assert_eq!(err.status, Status::Limit);
}

#[test]
fn oversized_rows_and_gaps_always_advance() {
    let cell = "<table><tr><td>A</td></tr></table>";
    let head = "<table><thead><tr><th>H</th></tr></thead><tr><td>A</td></tr></table>";
    for (css, body, count) in [
        ("td {height:9000px}", cell, 180),
        ("th {height:20px} td {height:9000px}", head, 300),
        ("table {border-spacing:10px} td {height:9000px}", cell, 181),
        (
            "table {border-collapse:collapse} td {height:9000px;border:10px solid blue}",
            cell,
            201,
        ),
        // Lengths above 10000px are not valid, so the row keeps its content.
        ("td {height:10001px}", cell, 1),
        ("td {height:1e30px}", cell, 1),
        ("td {height:infpx}", cell, 1),
    ] {
        let cfg = config(120.0, 60.0, 5.0, &format!("{RESET} {css}"));
        let (doc, layout) = layout_html(body, &cfg);
        assert_eq!(layout.pages().len(), count, "{css}");
        assert!(
            layout
                .boxes()
                .iter()
                .all(|b| b.y >= 4.95 && b.y + b.height <= 55.05),
            "{css}: box outside the page"
        );
        let shown: usize = glyph_pages(&doc, &layout, body_text(body)).iter().sum();
        assert_eq!(shown, body_text(body).len(), "{css}: text lost or repeated");
    }
}

#[test]
fn rows_which_can_never_fit_are_rejected() {
    let head = "<table><thead><tr><th>H</th></tr></thead><tr><td>A</td></tr></table>";
    for (css, body) in [
        (
            "td {line-height:900px}",
            "<table><tr><td>A B C</td></tr></table>",
        ),
        (
            "table {border-spacing:4000px}",
            "<table><tr><td>A</td></tr></table>",
        ),
        (
            "table {border-collapse:collapse} td {border:900px solid blue}",
            "<table><tr><td>A</td></tr></table>",
        ),
        ("th {height:47px} td {height:9000px}", head),
    ] {
        let cfg = config(120.0, 60.0, 5.0, &format!("{RESET} {css}"));
        let status = try_layout(body, &cfg).err().map(|e| e.status);
        assert_eq!(status, Some(Status::Limit), "{css}");
    }
}

/// Text of the only `<td>` in `body`.
fn body_text(body: &str) -> &str {
    let start = body.find("<td>").expect("cell") + 4;
    &body[start..start + body[start..].find('<').expect("cell end")]
}

#[test]
fn table_dimension_limits() {
    let cfg = config(420.0, 120.0, 10.0, RESET);
    let status = |body: &str| try_layout(body, &cfg).err().map(|e| e.status);
    assert_eq!(
        status("<table><col span=\"65\"/><tr><td>A</td></tr></table>"),
        Some(Status::Limit)
    );
    let rows = |n: usize| format!("<table>{}</table>", "<tr><td>A</td></tr>".repeat(n));
    assert_eq!(status(&rows(4096)), None);
    assert_eq!(status(&rows(4097)), Some(Status::Limit));

    let nested = |n: usize| {
        format!(
            "{}A{}",
            "<table><tr><td>".repeat(n),
            "</td></tr></table>".repeat(n)
        )
    };
    assert_eq!(status(&nested(8)), None);
    assert_eq!(status(&nested(9)), Some(Status::Limit));
}

#[test]
fn float_budget_counts_live_floats_of_a_formatting_context() {
    let cfg = config(520.0, 100.0, 10.0, RESET);
    let float = |text: &str| format!("<div style=\"float:left;width:1px\">{text}</div>");
    let row = |counts: &[usize]| {
        let cells = counts.iter().fold(String::new(), |mut cells, &n| {
            write!(cells, "<td>{}</td>", float("").repeat(n)).expect("write cell");
            cells
        });
        format!("<tr>{cells}</tr>")
    };
    let error = |body: &str| try_layout(&format!("{body}<p>After</p>"), &cfg).err();

    // An empty float occupies nothing, so it never becomes a live one.
    for body in [
        float("").repeat(129),
        format!("<table>{}{}</table>", row(&[128]), row(&[128])),
        format!("<table>{}</table>", row(&[64, 64, 1])),
        format!("{}<table>{}</table>", float(""), row(&[64, 64])),
    ] {
        assert!(error(&body).is_none());
    }
    // Neither does a float which has ended count any longer.
    let sequential = format!("{}<p style=\"clear:both\">x</p>", float("i"));
    assert!(
        error(&format!(
            "<table><tr><td>{}</td></tr></table>",
            sequential.repeat(200)
        ))
        .is_none()
    );

    assert!(error(&float("i").repeat(128)).is_none());
    let err = error(&float("i").repeat(129)).expect("float limit");
    assert_eq!(err.status, Status::Limit);
    assert!(err.message.contains("128 live floats"), "{err:?}");
}

#[test]
fn huge_fixed_row_streams_all_text_with_cell_borders() {
    let css = format!(
        "{RESET} table {{width:160px;table-layout:fixed}} \
         td {{border:2px solid blue;background:white}}"
    );
    let cfg = config(180.0, 200.0, 10.0, &css);
    let text = "Abc def ".repeat(1500);
    let body = format!("<table><tr><td id=\"a\">{text}</td><td id=\"b\">Peer</td></tr></table>");
    let (doc, layout) = layout_html(&body, &cfg);
    let pages = layout.pages().len();
    assert!(pages > 10);

    let cell = node(&doc, "a");
    let source = &doc.nodes()[doc.nodes()[cell].first_child.expect("text")];
    let (start, end) = (source.start.expect("start"), source.end.expect("end"));
    let mut lines: Vec<_> = layout
        .lines()
        .iter()
        .filter(|l| l.start >= start && l.end <= end)
        .map(|l| (l.start, l.end))
        .collect();
    lines.sort_unstable();
    assert_eq!(lines[0].0, start);
    assert!(
        lines
            .windows(2)
            .all(|w| w[0].1 <= w[1].0 && w[1].0 - w[0].1 <= 1),
        "lines must cover the text once"
    );
    assert!(end - lines.last().expect("line").1 <= 1);

    // Side borders continue on every fragment; the peer cell stays as tall as its row.
    let peer = node(&doc, "b");
    for page in 0..pages {
        let heights: Vec<f32> = [cell, peer]
            .iter()
            .map(|&n| {
                layout
                    .boxes()
                    .iter()
                    .find(|b| b.page == page && b.node == n && b.kind == BoxKind::Cell)
                    .expect("cell fragment")
                    .height
            })
            .collect();
        assert!((heights[0] - heights[1]).abs() < 0.01, "page {page}");
        let bmp = render_page_color(&layout, None, page).expect("render");
        assert_eq!(pixel(&bmp, 10, 20), BLUE, "page {page}");
    }
    assert_paged_equals_whole(&doc, &layout, &cfg);
}

#[test]
fn image_taller_than_the_page_is_drawn_once() {
    let cfg = config(200.0, 60.0, 5.0, RESET);
    let (doc, layout) = layout_html(
        "<table><tr><td><p>Before</p><img src=\"missing.png\"/><p>After</p></td></tr></table>",
        &cfg,
    );
    let images: Vec<_> = layout
        .boxes()
        .iter()
        .filter(|b| b.kind == BoxKind::Image)
        .collect();
    assert_eq!(images.len(), 1);
    assert!(images[0].y + images[0].height <= 55.05);
    assert_eq!(glyph_pages(&doc, &layout, "After").iter().sum::<usize>(), 5);
}

#[test]
fn table_fragments_12_matches_cpp_consumer_contract() {
    let epub = fixture_path("table-fragments-12.epub");
    let doc = Arc::new(exreader_formats::open(&epub).expect("open table-fragments-12"));
    let mut cfg = config(
        180.0,
        100.0,
        10.0,
        "html,body,p,table,tr,td {margin:0;padding:0;font-size:14px;line-height:20px}",
    );
    cfg.page.line_height = 20.0 / 14.0;
    let mut pager = Pager::create(doc, Some(primary_font()), &cfg).expect("pager");
    pager
        .set_checkpoints(32, 8 * 1024 * 1024, 1)
        .expect("checkpoints");
    let p20 = pager.get(20, None).expect("page 20");
    assert_eq!(p20.pages().len(), 1);
    let p2 = pager.get(2, None).expect("page 2");
    let bmp = render_page_color(p2, None, 0).expect("render page 2");
    assert_eq!((bmp.width, bmp.height), (180, 100));
    assert!(pager.stats().restored_checkpoints > 0);
}
