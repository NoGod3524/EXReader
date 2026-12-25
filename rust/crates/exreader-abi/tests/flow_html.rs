// SPDX-License-Identifier: MIT
//! Standalone C HTML layout and Rust document styles are separate contracts.
use exreader_abi::{raw::*, *};
use std::{
    ffi::CString,
    path::PathBuf,
    ptr::{null, null_mut},
};

#[test]
fn html_layout_from_disk_and_memory_uses_same_sdk_heading_and_user_css() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures");
    let path = root.join("complex-text.html");
    let bytes = std::fs::read(&path).unwrap();
    let font_path = CString::new(root.join("fonts/primary.ttf").to_str().unwrap()).unwrap();
    let html_path = CString::new(path.to_str().unwrap()).unwrap();
    let mut font = null_mut();
    let mut disk = null_mut();
    let mut memory = null_mut();
    // SAFETY: all path buffers, HTML bytes and font handles remain live until
    // the last layout is released. The borrowed page is queried before free.
    unsafe {
        assert_eq!(
            exr_font_open(font_path.as_ptr(), &mut font, null_mut()),
            EXR_OK
        );
        assert_eq!(
            exr_document_open(html_path.as_ptr(), &mut disk, null_mut()),
            EXR_OK
        );
        assert_eq!(
            exr_document_open_memory(
                EXR_HTML,
                bytes.as_ptr().cast(),
                bytes.len(),
                &mut memory,
                null_mut()
            ),
            EXR_OK
        );
        for doc in [disk, memory] {
            let mut config = exr_layout_config_defaults();
            config.page.font_size = 18.;
            for (css, expected) in [(null(), 24.3), (c"h1{font-size:21px}".as_ptr(), 21.)] {
                config.user_css = css;
                let mut whole = null_mut();
                assert_eq!(
                    exr_layout_create_ex(doc, font, &config, &mut whole, null_mut()),
                    EXR_OK
                );
                let mut pager = null_mut();
                let mut page = null();
                assert_eq!(
                    exr_pager_create(doc, font, &config, &mut pager, null_mut()),
                    EXR_OK
                );
                assert_eq!(exr_pager_get(pager, 0, &mut page, null_mut()), EXR_OK);
                for layout in [whole.cast_const(), page] {
                    let mut count = 0;
                    let glyphs = exr_layout_glyphs(layout, &mut count);
                    assert!(count > 0 && !glyphs.is_null());
                    assert!(((*glyphs).size - expected).abs() < 0.001);
                }
                exr_pager_free(pager);
                exr_layout_free(whole);
            }
            exr_document_free(doc);
        }
        exr_font_free(font);
    }
}

#[test]
fn structured_html_keeps_author_rules_for_tables_and_inline_content() {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/fonts/primary.ttf");
    let source = CString::new(path.to_str().unwrap()).unwrap();
    let mut font = null_mut();
    // SAFETY: owned input buffers and the font remain live for each layout.
    unsafe {
        assert_eq!(
            exr_font_open(source.as_ptr(), &mut font, null_mut()),
            EXR_OK
        );
        for (html, expected) in [
            // The XML declaration selects the XHTML parser, which loads head styles.
            (
                "<?xml version='1.0'?><html xmlns='http://www.w3.org/1999/xhtml'><head><style>td{font-size:26px}</style></head><body><table><tr><td>A</td></tr></table></body></html>",
                26.,
            ),
            // The tolerant HTML reader accepts inline styles and skips head styles.
            (
                "<html><head><style>td{font-size:26px}</style></head><body><table><tr><td>A</td></tr></table></body></html>",
                exr_layout_config_defaults().page.font_size,
            ),
            (
                "<html><body><table><tr><td style='font-size:26px'>A</td></tr></table></body></html>",
                26.,
            ),
            (
                "<html><body><p style='font-size:26px'>A</p></body></html>",
                26.,
            ),
        ] {
            let mut doc = null_mut();
            let mut layout = null_mut();
            assert_eq!(
                exr_document_open_memory(
                    EXR_HTML,
                    html.as_ptr().cast(),
                    html.len(),
                    &mut doc,
                    null_mut()
                ),
                EXR_OK
            );
            assert_eq!(
                exr_layout_create(doc, font, null(), &mut layout, null_mut()),
                EXR_OK
            );
            let mut count = 0;
            let glyphs = exr_layout_glyphs(layout, &mut count);
            assert_eq!(count, 1);
            assert!(!glyphs.is_null());
            assert!(((*glyphs).size - expected).abs() < 0.001);
            exr_layout_free(layout);
            exr_document_free(doc);
        }
        exr_font_free(font);
    }
}
