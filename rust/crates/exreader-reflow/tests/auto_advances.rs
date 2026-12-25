// SPDX-License-Identifier: MIT
//! Default horizontal hint selection at the TrueType program boundary.
use exreader_core::error::Format;
use exreader_reflow::{FontInput, FontSet, Layout, LayoutConfig, LayoutOptions, Pager};
use std::sync::Arc;

// Replace programs only in a private copy. Zero bytes are valid SVTCA
// instructions, and a renamed table is invisible to a TrueType reader.
fn program(font: &mut [u8], tag: [u8; 4], length: u32) {
    let count = usize::from(u16::from_be_bytes([font[4], font[5]]));
    let entry = font[12..12 + 16 * count]
        .as_chunks_mut::<16>()
        .0
        .iter_mut()
        .find(|e| e[..4] == tag)
        .unwrap();
    if length == 0 {
        entry[0] = b'X';
        return;
    }
    let offset = u32::from_be_bytes(entry[8..12].try_into().unwrap()) as usize;
    assert!(u32::from_be_bytes(entry[12..16].try_into().unwrap()) >= length);
    entry[12..16].copy_from_slice(&length.to_be_bytes());
    font[offset..offset + length as usize].fill(0);
}

#[test]
fn advance_cache_tracks_size_and_respects_native_programs() {
    let bytes = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../bindings/assets/NotoSans-Regular.ttf"),
    )
    .unwrap();
    let doc=Arc::new(exreader_formats::open_memory(Format::Html,b"<html><body><p>abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ</p></body></html>").unwrap());
    for (fpgm, prep, auto) in [(0, 0, true), (0, 7, true), (0, 8, false), (1, 7, false)] {
        let mut data = bytes.clone();
        program(&mut data, *b"fpgm", fpgm);
        program(&mut data, *b"prep", prep);
        let font = Arc::new(FontSet::create(&[FontInput::from_vec(data, 0)]).unwrap());
        // Compare with the SDK, including a return to the first scale.
        for (size, expected) in [
            (24., if auto { 720. } else { 730. }),
            (36., if auto { 1084. } else { 1085. }),
            (24., if auto { 720. } else { 730. }),
        ] {
            let cfg = LayoutConfig {
                page: LayoutOptions {
                    width: 1600.,
                    height: 400.,
                    font_size: size,
                    ..LayoutOptions::default()
                },
                ..LayoutConfig::default()
            };
            let layout = Layout::create_ex(&doc, Some(font.clone()), &cfg, None).unwrap();
            let mut pager = Pager::create(doc.clone(), Some(font.clone()), &cfg).unwrap();
            let page = pager.next(None).unwrap().unwrap();
            assert_eq!(page.glyphs(), layout.glyphs());
            assert_eq!(layout.glyphs().len(), 52);
            let width: f32 = layout.glyphs().iter().map(|g| g.advance).sum();
            assert!(
                (width - expected).abs() < 0.01,
                "{fpgm} {prep} {size} {width}"
            );
        }
    }
}
