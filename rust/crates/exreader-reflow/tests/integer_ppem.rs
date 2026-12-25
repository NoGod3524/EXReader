// SPDX-License-Identifier: MIT
//! Integer ppem is an outline scaler setting, not an adjustment to GPOS.
use exreader_core::error::Format;
use exreader_reflow::{FontInput, FontSet, Layout, LayoutConfig, LayoutOptions};
use std::sync::Arc;

fn font(integer: bool, layout_tables: bool) -> Arc<FontSet> {
    let mut data = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../bindings/assets/NotoSans-Regular.ttf"),
    )
    .unwrap();
    let n = usize::from(u16::from_be_bytes([data[4], data[5]]));
    if !layout_tables {
        for table in data[12..12 + n * 16].as_chunks_mut::<16>().0 {
            if &table[..4] == b"GSUB" || &table[..4] == b"GPOS" {
                table[0] = b'X';
            }
        }
    }
    let head = data[12..12 + n * 16]
        .as_chunks::<16>()
        .0
        .iter()
        .find(|e| &e[..4] == b"head")
        .unwrap();
    let flags = u32::from_be_bytes(head[8..12].try_into().unwrap()) as usize + 17;
    data[flags] = (data[flags] & !8) | (u8::from(integer) << 3);
    Arc::new(FontSet::create(&[FontInput::from_vec(data, 0)]).unwrap())
}

fn widths(font: &Arc<FontSet>, size: &str, text: &str, mode: &str) -> Vec<f32> {
    let html = format!("<html><body><p>{text}</p></body></html>");
    let doc = exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap();
    let config = LayoutConfig {
        page: LayoutOptions {
            width: 1500.,
            height: 1040.,
            margin: 36.,
            font_size: 24.,
            line_height: 1.3,
            paragraph_spacing: 10.,
        },
        user_css: Some(format!(
            "html{{writing-mode:{mode}}}p{{font-size:{size}px}}"
        )),
        ..LayoutConfig::default()
    };
    Layout::create_ex(&doc, Some(font.clone()), &config, None)
        .unwrap()
        .glyphs()
        .iter()
        .map(|g| g.advance)
        .collect()
}

#[test]
fn truetype_native_ppem_uses_the_rounded_character_size() {
    let frac = font(false, true);
    let int = font(true, true);
    let letters = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    // 21.495 rounds to 21.5 in 26.6 before the nearest-pixel step.
    for (size, a, b) in [
        ("11.5", 346., 359.),
        ("21.49", 649., 638.),
        ("21.495", 650., 669.),
        ("21.5", 650., 669.),
        ("21.816", 656., 669.),
        ("22", 669., 669.),
        ("32.724", 990., 999.),
    ] {
        for (face, expected) in [(&frac, a), (&int, b)] {
            let advances = widths(face, size, letters, "horizontal-tb");
            assert_eq!(advances.len(), 52);
            let total: f32 = advances.iter().sum();
            assert!((total - expected).abs() < 0.01, "{size} {total}");
        }
    }
    let plain = font(true, false);
    let no_tables = widths(&plain, "32.724", letters, "horizontal-tb");
    assert!((no_tables.iter().sum::<f32>() - 999.).abs() < 0.01);
    let pair = widths(&int, "32.724", "AVATAR", "horizontal-tb");
    assert!((pair[0] - 19.691).abs() < 0.001);
    assert!((pair[5] - 21.).abs() < 0.001);
    // A sideways run rotates the horizontal shape, including its pair
    // adjustments and the integer ppem of its instructed advances.
    for (face, last) in [(&frac, 20.), (&int, 21.)] {
        for mode in ["horizontal-tb", "vertical-lr", "vertical-rl"] {
            let advances = widths(face, "32.724", "AVATAR", mode);
            assert_eq!(advances.len(), 6);
            for (actual, expected) in advances
                .iter()
                .zip([19.691, 18.691, 18.7093, 15.7093, 21., last])
            {
                assert!((actual - expected).abs() < 0.001, "{mode} {advances:?}");
            }
        }
    }
}
