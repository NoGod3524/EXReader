// SPDX-License-Identifier: MIT

//! Tall rows with independently paginated cell contents.

use exreader_reflow::{BoxKind, FontSet, LayoutConfig, LayoutOptions, Pager, Publication};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

fn pager(case: u32) -> Pager {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let font = FontSet::open(root.join("bindings/assets/NotoSans-Regular.ttf")).unwrap();
    let book = Publication::open(root.join(format!("tests/fixtures/table-fragments-{case}.epub")))
        .unwrap();
    let cfg = LayoutConfig {
        document_css: true,
        page: LayoutOptions {
            width: 240.,
            height: 172.,
            margin: 10.,
            font_size: 16.,
            line_height: 1.25,
            paragraph_spacing: 0.,
        },
        ..LayoutConfig::default()
    };
    Pager::create(book.load(0).unwrap(), Some(Arc::new(font)), &cfg).unwrap()
}

#[test]
fn staggered_columns_advance_without_blank_or_duplicate_fragments() {
    // Public C pager, first four pages. The two cells have 20- and 27-pixel
    // lines and different baselines. Neither cell can choose the other's cut.
    for (case, first_lines, first_end, advance, first_glyphs, later_lines) in [
        (1, 11, 980, 20, 68, 12),  // padding and borders
        (6, 18, 992, 32, 152, 19), // vertical-rl
        (7, 18, 992, 32, 152, 19), // vertical-lr
        (8, 13, 982, 20, 77, 12),  // float
        (9, 10, 976, 20, 64, 12),  // image
    ] {
        let mut pager = pager(case);
        let mut images = 0;
        let mut seen = HashSet::new();
        for index in 0..4 {
            let layout = pager.get(index, None).unwrap();
            let page = layout.pages()[0];
            let expected_lines = if index == 0 { first_lines } else { later_lines };
            assert_eq!(page.line_count, expected_lines, "case {case}, page {index}");
            assert_eq!(
                page.end,
                first_end + index * advance,
                "case {case}, page {index}"
            );
            if index == 0 {
                assert_eq!(layout.glyphs().len(), first_glyphs, "case {case}");
            }
            for glyph in layout.glyphs() {
                assert!(
                    seen.insert((glyph.node, glyph.start, glyph.end)),
                    "case {case}, page {index}"
                );
            }
            images += layout
                .boxes()
                .iter()
                .filter(|b| b.kind == BoxKind::Image)
                .count();
        }
        assert_eq!(images, usize::from(case == 9));
    }
}
