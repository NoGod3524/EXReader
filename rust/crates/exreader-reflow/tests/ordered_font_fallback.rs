// SPDX-License-Identifier: MIT
//! Host fallback order and line metrics for bold runs.
use exreader_core::error::Format;
use exreader_reflow::{FontInput, FontSet, Layout, LayoutConfig, LayoutOptions};
use std::sync::Arc;

fn fonts() -> Arc<FontSet> {
    let inputs = [
        include_bytes!("../../../../tests/fixtures/fonts/fallback.ttf").as_slice(),
        include_bytes!("../../../../tests/fixtures/font_manager/cjk-serif.ttf").as_slice(),
        include_bytes!("../../../../tests/fixtures/font_manager/cjk-serif-bold.ttf").as_slice(),
        include_bytes!("../../../../tests/fixtures/font_manager/cjk-serif-italic.ttf").as_slice(),
    ]
    .map(|bytes| FontInput::from_vec(bytes.to_vec(), 0));
    Arc::new(FontSet::create(&inputs).unwrap())
}

#[test]
fn style_matching_requires_a_requested_family() {
    let fonts = fonts();
    for families in [&[][..], &["Missing"][..]] {
        assert_eq!(
            fonts.pick_face_for_char('中', families, true, false),
            Some(1)
        );
        assert_eq!(
            fonts.pick_face_for_char('中', families, false, true),
            Some(1)
        );
        assert_eq!(
            fonts.pick_face_for_char('龍', families, true, false),
            Some(2)
        );
    }
    let families = ["Missing", "EXR FM CJK Serif"];
    assert_eq!(
        fonts.pick_face_for_char('中', &families, true, false),
        Some(2)
    );
    assert_eq!(
        fonts.pick_face_for_char('中', &families, false, true),
        Some(3)
    );
}

#[test]
fn bold_space_keeps_the_first_covering_faces_line_height() {
    let doc = exreader_formats::open_memory(
        Format::Html,
        "<html><body><p>中 α</p><p class='named'>中 α</p></body></html>".as_bytes(),
    )
    .unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            font_size: 20.,
            line_height: 1.2,
            ..LayoutOptions::default()
        },
        user_css: Some("p{font-weight:bold} .named{font-family:'EXR FM CJK Serif'}".to_owned()),
        ..LayoutConfig::default()
    };
    let layout = Layout::create_ex(&doc, Some(fonts()), &config, None).unwrap();
    let faces: Vec<_> = layout.glyphs().iter().map(|g| g.font_index).collect();
    assert_eq!(faces, [1, 0, 3, 2, 2, 3]);
    // The host's first face needs 1.6 em for the space. The explicitly named
    // family fits within the CSS line height of 1.2 em.
    assert_eq!(layout.lines().len(), 2);
    assert_eq!(layout.lines()[0].height, 32.);
    assert_eq!(layout.lines()[1].height, 24.);
}
