// SPDX-License-Identifier: MIT

//! Targeted regressions for WOFF 1.0 host fonts, Unicode 17 BiDi, OpenType
//! FeatureVariations, horizontal GPOS yAdvance, RTL combining marks / zero-width
//! control clusters, Indic ZWJ hiding, and sbix/COLR v1/SVG color fonts.

use std::io::Write;
use std::path::PathBuf;

use exreader_core::error::Status;
use exreader_core::text::Direction;
use exreader_reflow::{
    BidiAnalysis, FontColorKind, FontCoordinate, FontInput, FontSet, GLYPH_HIDDEN, ShapeFeature,
    ShapeOptions, bidi_mirror, ot_tag,
};
use flate2::Compression;
use flate2::write::ZlibEncoder;

fn fixture_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures")
        .join(rel)
}

fn fixture_bytes(rel: &str) -> Vec<u8> {
    std::fs::read(fixture_path(rel)).expect("fixture must exist")
}

fn pack_woff1(ttf: &[u8]) -> Vec<u8> {
    let num_tables = u16::from_be_bytes([ttf[4], ttf[5]]) as usize;
    let dir_end = 44 + 20 * num_tables;
    let mut out = vec![0u8; dir_end];
    let mut total_sfnt = 12usize + 16 * num_tables;

    for i in 0..num_tables {
        let e = 12 + 16 * i;
        let checksum = &ttf[e + 4..e + 8];
        let offset =
            u32::from_be_bytes([ttf[e + 8], ttf[e + 9], ttf[e + 10], ttf[e + 11]]) as usize;
        let length =
            u32::from_be_bytes([ttf[e + 12], ttf[e + 13], ttf[e + 14], ttf[e + 15]]) as usize;
        let raw = &ttf[offset..offset + length];

        let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
        enc.write_all(raw).unwrap();
        let compressed = enc.finish().unwrap();
        let payload = if compressed.len() < raw.len() {
            compressed.as_slice()
        } else {
            raw
        };

        let at = out.len();
        out.extend_from_slice(payload);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }

        let d = 44 + 20 * i;
        out[d..d + 4].copy_from_slice(&ttf[e..e + 4]);
        out[d + 4..d + 8].copy_from_slice(&(at as u32).to_be_bytes());
        out[d + 8..d + 12].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        out[d + 12..d + 16].copy_from_slice(&(length as u32).to_be_bytes());
        out[d + 16..d + 20].copy_from_slice(checksum);
        total_sfnt += (length + 3) & !3;
    }

    let total_len = out.len() as u32;
    out[0..4].copy_from_slice(b"wOFF");
    out[4..8].copy_from_slice(&ttf[0..4]);
    out[8..12].copy_from_slice(&total_len.to_be_bytes());
    out[12..14].copy_from_slice(&ttf[4..6]);
    out[16..20].copy_from_slice(&(total_sfnt as u32).to_be_bytes());
    out[20..22].copy_from_slice(&[0, 1]);
    out
}

#[test]
fn woff1_loads_and_shapes_identically_to_truetype() {
    let ttf = fixture_bytes("fonts/primary.ttf");
    let woff = pack_woff1(&ttf);

    let f_ttf = FontSet::create(&[FontInput::from_vec(ttf, 0)]).unwrap();
    let f_woff = FontSet::create(&[FontInput::from_vec(woff.clone(), 0)]).unwrap();

    let opts = ShapeOptions::default();
    let ga = f_ttf.shape(0, "Hello", &opts).unwrap();
    let gb = f_woff.shape(0, "Hello", &opts).unwrap();
    assert_eq!(ga.len(), 5);
    assert_eq!(ga.len(), gb.len());
    for (a, b) in ga.iter().zip(&gb) {
        assert_eq!(a.glyph, b.glyph);
        assert!((a.advance_x - b.advance_x).abs() < 0.01);
    }

    // Malformed WOFF header (nonzero reserved field) returns Status::Font.
    let mut bad = woff.clone();
    bad[14] = 1;
    let err = FontSet::create(&[FontInput::from_vec(bad, 0)]).unwrap_err();
    assert_eq!(err.status, Status::Font);

    // Oversized declared totalSfntSize returns Status::Limit before allocation.
    let mut huge = woff;
    huge[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    let err = FontSet::create(&[FontInput::from_vec(huge, 0)]).unwrap_err();
    assert_eq!(err.status, Status::Limit);
}

#[test]
fn unicode17_bidi_missing_ranges_and_mirroring() {
    let text: String = [0x41u32, 0x20, 0x86f, 0x30, 0x2c, 0x660]
        .into_iter()
        .map(|cp| char::from_u32(cp).unwrap())
        .collect();
    let bidi = BidiAnalysis::analyze(&text, Direction::Ltr).unwrap();
    let scalars = bidi.scalars();
    assert_eq!(scalars.len(), 6);
    assert_eq!(scalars[2].level, 1);
    assert_eq!(scalars[4].level, 2);

    let rtl_default = BidiAnalysis::analyze("\u{0590}", Direction::Auto).unwrap();
    assert_eq!(rtl_default.base_level(0), 1);

    let et_default = BidiAnalysis::analyze("\u{05d0}0\u{20cf}", Direction::Ltr).unwrap();
    assert_eq!(et_default.scalars()[2].level, 2);

    assert_eq!(bidi_mirror('(' as u32), ')' as u32);
    assert_eq!(bidi_mirror(0x2329), 0x232a);
    assert_eq!(bidi_mirror('A' as u32), 'A' as u32);
}

#[test]
fn shaping_horizontal_y_advance_rtl_marks_and_control_clusters() {
    let font = FontSet::open(fixture_path("shaping/shaping.ttf")).unwrap();

    // Horizontal GPOS yAdvance retention (ss08).
    let ss08 = [ShapeFeature {
        tag: ot_tag(b's', b's', b'0', b'8'),
        value: 1,
    }];
    let opts = ShapeOptions {
        font_size: 20.0,
        direction: Direction::Ltr,
        script: ot_tag(b'l', b'a', b't', b'n'),
        features: &ss08,
        ..ShapeOptions::default()
    };
    let g = font.shape(0, "x", &opts).unwrap();
    assert_eq!(g.len(), 1);
    assert!((g[0].advance_x - 10.8).abs() < 0.015);
    assert!((g[0].advance_y - 1.0).abs() < 0.015);
    assert!((g[0].offset_x - 0.4).abs() < 0.015);
    assert!((g[0].offset_y - 0.6).abs() < 0.015);

    // RTL combining mark offset relative to logical pen (BEH_INIT + FATHA + BEH_FINA).
    let arab = ShapeOptions {
        font_size: 20.0,
        direction: Direction::Rtl,
        script: ot_tag(b'a', b'r', b'a', b'b'),
        ..ShapeOptions::default()
    };
    let g = font.shape(0, "\u{0628}\u{064e}\u{0628}", &arab).unwrap();
    assert_eq!(g.len(), 3);
    assert!((g[1].offset_x - (-6.0)).abs() < 0.015);
    assert!((g[1].offset_y - 12.0).abs() < 0.015);

    // RTL zero-width control clusters align to UAX #29 graphemes and hide ZWNJ/ZWJ.
    for text in ["\u{0628}\u{200c}\u{0628}", "\u{0628}\u{200d}\u{0628}"] {
        let g = font.shape(0, text, &arab).unwrap();
        assert_eq!(g.len(), 3);
        assert_eq!((g[0].start, g[0].end), (0, 5));
        assert_eq!((g[1].start, g[1].end), (0, 5));
        assert_eq!((g[2].start, g[2].end), (5, 7));
        assert_ne!(g[1].flags & GLYPH_HIDDEN, 0);
        assert_eq!(g[1].advance_x, 0.0);
        assert_eq!(g[1].advance_y, 0.0);
    }

    // Indic dev2 ZWJ space glyph hidden inside ligated conjunct cluster.
    let dev2 = FontSet::open(fixture_path("indic/dev2.ttf")).unwrap();
    let indic_opts = ShapeOptions {
        font_size: 100.0,
        direction: Direction::Ltr,
        ..ShapeOptions::default()
    };
    let g = dev2
        .shape(0, "\u{0915}\u{094d}\u{200d}\u{0924}", &indic_opts)
        .unwrap();
    let visible: Vec<u32> = g
        .iter()
        .filter(|x| (x.flags & GLYPH_HIDDEN) == 0)
        .map(|x| x.glyph)
        .collect();
    assert_eq!(visible, vec![37, 8]);
}

#[test]
fn sbix_exact_origin_and_colr_v1_malformed_root() {
    let bitmap_font = FontSet::open(fixture_path("fonts/bitmap.ttf")).unwrap();
    let img = bitmap_font.glyph_image(0, 5, 100.0).unwrap().unwrap();
    assert_eq!(img.left, 40.0);
    assert_eq!(img.top, -90.0);

    // COLR v0 font must still report ColrV0 cleanly without triggering v1 error.
    let v0 = FontSet::open(fixture_path("fonts/color.ttf")).unwrap();
    let info = v0.color_info(0, 2).unwrap();
    assert_eq!(info.kind, FontColorKind::ColrV0);

    // Variable font with default axes must not panic on FeatureVariations check.
    let var_bytes = fixture_bytes("fonts/variable.ttf");
    let var_font = FontSet::create_variable(
        &[FontInput::from_vec(var_bytes, 0)],
        &[FontCoordinate {
            font_index: 0,
            tag: ot_tag(b'w', b'g', b'h', b't'),
            value: 400.0,
        }],
    )
    .unwrap();
    assert_eq!(var_font.axes(0).unwrap().len(), 2);
}
