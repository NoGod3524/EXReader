// SPDX-License-Identifier: MIT
//! One source character expanded by GSUB stays on one side of a line break.
use exreader_core::error::Format;
use exreader_reflow::{FontInput, FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::sync::Arc;

#[test]
fn multiple_substitution_preserves_the_break_before_the_cluster() {
    // Activate the fixture's optional x -> two glyphs as a required
    // substitution. Keep feature tags unique and sorted.
    let mut data = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/shaping/shaping.ttf"),
    )
    .unwrap();
    for (old, new) in [(b"rlig", b"rclt"), (b"ss01", b"rlig")] {
        let pos = data.windows(4).position(|tag| tag == old).unwrap();
        data[pos..pos + 4].copy_from_slice(new);
    }
    let font = Arc::new(FontSet::create(&[FontInput::from_vec(data, 0)]).unwrap());
    let doc = Arc::new(
        exreader_formats::open_memory(Format::Html, b"<html><body><p>A xA</p></body></html>")
            .unwrap(),
    );
    for (width, counts) in [(42, &[2, 3][..]), (49, &[5][..])] {
        let config = LayoutConfig {
            page: LayoutOptions {
                width: 720.,
                height: 80.,
                margin: 20.,
                font_size: 20.,
                line_height: 1.3,
                paragraph_spacing: 0.,
            },
            user_css: Some(format!(
                "p{{margin:0;font-size:20px;line-height:40px;width:{width}px}}"
            )),
            ..LayoutConfig::default()
        };
        let whole = Layout::create_ex(&doc, Some(font.clone()), &config, None).unwrap();
        let mut pager = Pager::create(doc.clone(), Some(font.clone()), &config).unwrap();
        let expected: Vec<_> = whole.glyphs().iter().map(|g| g.start).collect();
        assert_eq!(expected, [0, 1, 2, 2, 3]);
        let mut offsets = vec![];
        for &n in counts {
            let page = pager.next(None).unwrap().unwrap();
            assert_eq!(page.glyphs().len(), n);
            offsets.extend(page.glyphs().iter().map(|g| g.start));
        }
        assert_eq!(offsets, expected);
        assert!(pager.next(None).unwrap().is_none());
    }
}
