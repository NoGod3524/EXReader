// SPDX-License-Identifier: MIT
//! Selection and semantic blocks after standalone HTML projection.
use exreader_core::error::Format;
use exreader_reflow::{BlockKind, Layout, LayoutConfig, LayoutOptions};

fn layout(html: &str) -> (String, Layout) {
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 320.,
            height: 240.,
            margin: 0.,
            font_size: 20.,
            line_height: 1.2,
            paragraph_spacing: 0.,
        },
        user_css: Some("p{margin:0;text-indent:0}".to_owned()),
        ..LayoutConfig::default()
    };
    let layout = Layout::create_ex(&doc, None, &config, None).unwrap();
    (doc.text().to_owned(), layout)
}

#[test]
fn cjk_spaces_have_selectable_source_ranges() {
    let (text, layout) = layout("<p>甲  <em>“A”</em>\t乙</p>");
    assert_eq!(text, "甲 “A” 乙");
    let line = layout.lines()[0];
    for (start, _) in text.match_indices(' ') {
        let glyph = layout.glyphs().iter().find(|g| g.start == start).unwrap();
        assert_eq!(glyph.end, start + 1);
        assert_eq!(glyph.codepoint, u32::from(' '));
        let rects = layout.selection_rects(line.page, start, start + 1);
        assert_eq!(rects, [[glyph.x, line.y, glyph.advance, line.height]]);
        assert_eq!(
            layout.hit_test(
                line.page,
                glyph.x + glyph.advance * 0.25,
                line.y + line.height * 0.5,
            ),
            Some(start)
        );
    }
}

#[test]
fn a_paragraph_is_one_block_and_can_be_a_title() {
    // The native library folds source lines before it looks for titles.
    let (text, layout) =
        layout("<p>甲 乙\n第一章 引子\n\u{3000}\u{3000}丁 戊</p><p>第二章 引子</p>");
    assert_eq!(text, "甲 乙 第一章 引子 \u{3000}\u{3000}丁 戊\n第二章 引子");
    let kinds: Vec<_> = layout.blocks().iter().map(|b| b.kind).collect();
    assert_eq!(kinds, [BlockKind::Body, BlockKind::Title]);
    let title = &layout.blocks()[1];
    assert_eq!(&text[title.start..title.end], "第二章 引子");
}
