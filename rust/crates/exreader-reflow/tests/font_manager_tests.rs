// SPDX-License-Identifier: MIT
//! Discovery, coverage compaction, immutable chains and index replacement.
use exreader_core::error::Status;
use exreader_reflow::{FontInput, font_manager::*};
use std::fs;
use std::path::PathBuf;

const LATIN: &str = "EXR FM Latin Serif";
const CJK: &str = "EXR FM CJK Serif";
const SANS: &str = "EXR FM CJK Sans";

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/font_manager")
        .join(name)
}

fn options(files: &[&str]) -> FontManagerOptions {
    FontManagerOptions {
        locations: files
            .iter()
            .map(|name| FontLocation::file(fixture(name)))
            .collect(),
        serif_families: Some(format!("serif, {LATIN}")),
        sans_serif_families: Some(SANS.into()),
        fallback_families: vec![CJK.into(), SANS.into()],
        ..FontManagerOptions::default()
    }
}

#[test]
fn requested_styles_and_coverage_preserve_first_matching_face() {
    let mut opts = options(&[
        "latin-serif.ttf",
        "cjk-serif.ttf",
        "cjk-sans.ttf",
        "cjk-serif-italic.ttf",
        "cjk-serif-bold.ttf",
    ]);
    opts.locations
        .extend((0..40).map(|_| FontLocation::file(fixture("cjk-serif.ttf"))));
    let m = FontManager::create(&opts).unwrap();
    assert_eq!(m.summary().families, 3);
    assert_eq!(m.summary().files, 45);
    assert!(m.has_family("测试宋体"));
    assert_eq!(m.chain(LATIN, 0).len(), 5);
    assert_eq!(m.face(0).unwrap().scripts, FONT_SCRIPT_LATIN);
    assert_eq!(
        m.face(3).unwrap().scripts,
        FONT_SCRIPT_OTHER | FONT_SCRIPT_CJK
    );
    for (family, style, ch, idx, step) in [
        (LATIN, 0, 'A', 0, FontStep::Requested),
        (LATIN, 0, '中', 1, FontStep::Fallback),
        (LATIN, 0, '樓', 2, FontStep::Fallback),
        ("missing", 0, '龍', 4, FontStep::Fallback),
        (CJK, 0, '龍', 4, FontStep::FamilyStyle),
        (CJK, 1, '中', 4, FontStep::Requested),
        (CJK, 2, 'α', 3, FontStep::Requested),
        ("serif", 0, 'A', 0, FontStep::Requested),
        ("sans-serif", 0, '樓', 2, FontStep::Requested),
        (LATIN, 2, 'A', 0, FontStep::Requested),
    ] {
        let pick = m.pick(family, style, ch as u32).unwrap();
        assert_eq!((pick.face, pick.step), (Some(idx), step));
        assert!(m.face_covers(idx, ch as u32));
    }
    assert_eq!(m.pick("", 0, 0xd800).unwrap_err().status, Status::Argument);
    assert_eq!(m.pick("", 0, 0x0010_ffff).unwrap().step, FontStep::None);
    let (font, map) = m.create_font(LATIN, 0).unwrap();
    assert_eq!(
        map[font.pick_face_for_char('中', &[SANS], true, true).unwrap()],
        1
    );
    opts.fallback_families.clear();
    let m = FontManager::create(&opts).unwrap();
    assert_eq!(
        m.pick("missing", 0, 'A' as u32).unwrap().step,
        FontStep::Serif
    );
    assert_eq!(
        m.pick("missing", 0, '樓' as u32).unwrap().step,
        FontStep::SansSerif
    );
}

#[test]
fn collections_color_discovery_and_embedded_tail() {
    let m = FontManager::create(&options(&["collection.ttc"])).unwrap();
    assert_eq!(m.summary().faces, 2);
    assert_eq!(m.face(1).unwrap().face_index, 1);
    let m = FontManager::create(&options(&[
        "latin-serif.ttf",
        "supplement.ttf",
        "emoji.ttf",
        "many-scripts.ttc",
    ]))
    .unwrap();
    let (font, map) = m.create_font("serif", 0).unwrap();
    assert_eq!(font.count(), 32);
    for cp in [0x0002_0001, 0xfa17, 0xac00, 0x0001_f600, 0x0f40, 0x2211] {
        let pick = m.pick(LATIN, 0, cp).unwrap();
        assert_eq!(pick.step, FontStep::Discovered);
        let pos = pick.chain_position.unwrap();
        assert_eq!(map[pos], pick.face.unwrap());
        assert!(font.has_glyph(pos, cp));
    }
    assert_eq!(m.pick(LATIN, 0, 0x0001_f600).unwrap().face, Some(2));
    let embedded = FontInput::from_vec(fs::read(fixture("cjk-serif-bold.ttf")).unwrap(), 0);
    let expanded = font.with_extra_faces(&[embedded]).unwrap();
    assert_eq!(expanded.count(), 32);
    assert_eq!(
        expanded.pick_face_for_char('龍', &[CJK], false, false),
        Some(31)
    );
    assert_eq!(expanded.pick_face_for_char('A', &[], true, true), Some(0));
}

#[test]
fn cache_hit_corruption_recovery_changed_and_removed_files() {
    let id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("exreader-fm-{}-{id}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let cfg = dir.join("fonts.conf");
    let cache = dir.join("index.cache");
    let sibling = dir.join("index.tmp");
    let latin = dir.join("例.ttf");
    let serif = dir.join("serif.ttf");
    fs::copy(fixture("latin-serif.ttf"), &latin).unwrap();
    fs::copy(fixture("cjk-serif.ttf"), &serif).unwrap();
    fs::write(&sibling, b"keep").unwrap();
    fs::write(
        &cfg,
        "version = 1 # test\nfont_file = 例.ttf\nfont_file = serif.ttf\ncache = index.cache\n",
    )
    .unwrap();
    let open = || FontManager::open(&cfg).unwrap();
    let first = open();
    assert_eq!(first.summary().cache, FontCacheStatus::Miss);
    assert!(first.summary().cache_written);
    let hit = open().summary();
    assert_eq!(
        (
            hit.cache,
            hit.parsed_files,
            hit.cached_files,
            hit.cache_written
        ),
        (FontCacheStatus::Hit, 0, 2, false)
    );
    for pos in [8, 30] {
        let mut data = fs::read(&cache).unwrap();
        data[pos] ^= 1;
        fs::write(&cache, data).unwrap();
        assert_eq!(open().summary().cache, FontCacheStatus::Miss);
    }
    let mut data = fs::read(&latin).unwrap();
    data.push(0);
    fs::write(&latin, data).unwrap();
    let (_, map) = first.create_font(LATIN, 0).unwrap();
    assert_eq!(map, [1]);
    let partial = open().summary();
    assert_eq!(
        (partial.cache, partial.parsed_files, partial.cached_files),
        (FontCacheStatus::Partial, 1, 1)
    );
    fs::write(
        &cfg,
        "version = 1\nfont_file = serif.ttf\ncache = index.cache\n",
    )
    .unwrap();
    let reduced = open().summary();
    assert_eq!(
        (
            reduced.cached_files,
            reduced.parsed_files,
            reduced.cache_written
        ),
        (1, 0, true)
    );
    assert_eq!(fs::read(&sibling).unwrap(), b"keep");
    fs::write(&cfg, "version = 1\nfont_file = \n").unwrap();
    let err = FontManager::open(&cfg).unwrap_err();
    assert_eq!(err.status, Status::Format);
    assert!(err.message.contains("line 2"));
    for file in [latin, serif, sibling, cache, cfg] {
        fs::remove_file(file).unwrap();
    }
    fs::remove_dir(dir).unwrap();
}
