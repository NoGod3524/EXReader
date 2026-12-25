// SPDX-License-Identifier: MIT
//! Positioning adjustments must survive pixel fitting and line reshaping.
use exreader_core::error::Format;
use exreader_reflow::{FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::{path::Path, sync::Arc};

#[test]
fn opentype_pairs_keep_fractional_adjustments_at_line_boundaries() {
    let font = Arc::new(
        FontSet::open(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap(),
    );
    let text = "AVATAR To WA TA va yo ".repeat(15);
    let doc = Arc::new(exreader_formats::open_memory(Format::Txt, text.as_bytes()).unwrap());
    // Public C SDK measurements for the initial AV, VA, AT and TA pairs.
    for (size, expected) in [
        (16., [9.36, 9.36, 8.88, 7.88]),
        (24., [14.04, 13.04, 13.32, 11.32]),
        (36., [21.56, 20.56, 20.48, 17.48]),
    ] {
        let config = LayoutConfig {
            page: LayoutOptions {
                width: 212.,
                height: 184.,
                margin: 12.,
                font_size: size,
                line_height: 1.3,
                paragraph_spacing: 10.,
            },
            ..LayoutConfig::default()
        };
        let layout = Layout::create_ex(&doc, Some(font.clone()), &config, None).unwrap();
        assert!(layout.pages().len() > 1);
        for (glyph, advance) in layout.glyphs().iter().take(4).zip(expected) {
            assert!(
                (glyph.advance - advance).abs() < 0.001,
                "size {size}, offset {}",
                glyph.start
            );
        }
        let mut pager = Pager::create(doc.clone(), Some(font.clone()), &config).unwrap();
        let mut index = 0;
        for expected in layout.pages() {
            let page = pager.next(None).unwrap().unwrap();
            assert_eq!(
                (page.pages()[0].start, page.pages()[0].end),
                (expected.start, expected.end)
            );
            for g in page.glyphs() {
                let original = &layout.glyphs()[index];
                assert_eq!((g.start, g.end), (original.start, original.end));
                assert!((g.advance - original.advance).abs() < 0.001);
                index += 1;
            }
        }
        assert_eq!(index, layout.glyphs().len());
        assert!(pager.next(None).unwrap().is_none());
    }
}
