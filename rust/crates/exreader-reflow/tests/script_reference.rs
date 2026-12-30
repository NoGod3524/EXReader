// SPDX-License-Identifier: MIT
//! Bengali, Tamil, Telugu, Kannada, Malayalam, Thai, Khmer and Myanmar shaping
//! against the generated HarfBuzz table used by `tests/test_wp7_scripts.c`.

use std::collections::HashMap;
use std::path::PathBuf;

use exreader_core::text::Direction;
use exreader_reflow::{FontSet, GLYPH_HIDDEN, ShapeOptions, ShapedGlyph};

/// Position tolerance of the C client, in pixels at 200 pixels per em.
const TOLERANCE: f32 = 1.5;

struct ReferenceGlyph {
    glyph: u32,
    cluster_start: usize,
    /// Advance x/y followed by offset x/y.
    position: [f32; 4],
}

struct ReferenceCase {
    font: String,
    script: u32,
    text: String,
    glyphs: Vec<ReferenceGlyph>,
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/wp7")
}

fn options(script: u32) -> ShapeOptions<'static> {
    ShapeOptions {
        font_size: 200.0,
        direction: Direction::Ltr,
        script,
        ..ShapeOptions::default()
    }
}

/// Decode the octal escapes of a C string literal.
fn c_string(literal: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = literal.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        if first == b'\\' {
            let digits = std::str::from_utf8(&tail[..3]).unwrap();
            bytes.push(u8::from_str_radix(digits, 8).unwrap());
            rest = &tail[3..];
        } else {
            bytes.push(first);
            rest = tail;
        }
    }
    String::from_utf8(bytes).unwrap()
}

fn parse_case(line: &str) -> Option<ReferenceCase> {
    let line = line.trim_start().strip_prefix("{\"")?;
    let (font, line) = line.split_once("\",\"")?;
    let (script, line) = line.split_once("\",\"")?;
    let (text, line) = line.split_once("\",")?;
    let numbers: Vec<f32> = line
        .split(|c: char| !matches!(c, '0'..='9' | '.' | '-'))
        .filter(|field| !field.is_empty())
        .map(|field| field.parse().unwrap())
        .collect();
    let text = c_string(text);
    assert_eq!(text.len(), numbers[0] as usize);
    let glyphs: Vec<_> = numbers[2..]
        .as_chunks::<7>()
        .0
        .iter()
        .map(|&[glyph, start, _, ax, ay, x, y]| ReferenceGlyph {
            glyph: glyph as u32,
            cluster_start: start as usize,
            position: [ax, ay, x, y],
        })
        .collect();
    assert_eq!(glyphs.len(), numbers[1] as usize);
    Some(ReferenceCase {
        font: font.to_owned(),
        script: u32::from_be_bytes(script.as_bytes().try_into().unwrap()),
        text,
        glyphs,
    })
}

fn matches_reference(shaped: &[ShapedGlyph], case: &ReferenceCase) -> bool {
    let visible: Vec<_> = shaped
        .iter()
        .filter(|g| g.flags & GLYPH_HIDDEN == 0)
        .collect();
    visible.len() == case.glyphs.len()
        && visible.is_sorted_by_key(|g| g.start)
        && visible.iter().zip(&case.glyphs).all(|(got, want)| {
            let position = [got.advance_x, got.advance_y, got.offset_x, got.offset_y];
            got.glyph == want.glyph
                && (got.start..got.end).contains(&want.cluster_start)
                && position
                    .iter()
                    .zip(want.position)
                    .all(|(a, b)| (a - b).abs() <= TOLERANCE)
        })
}

#[test]
fn south_and_southeast_asian_glyphs_match_the_reference() {
    let source = std::fs::read_to_string(fixtures().join("reference.h")).unwrap();
    let mut fonts = HashMap::new();
    let mut cases = 0;
    let mut failures = Vec::new();
    for case in source.lines().filter_map(parse_case) {
        cases += 1;
        let font = fonts
            .entry(case.font.clone())
            .or_insert_with(|| FontSet::open(fixtures().join("fonts").join(&case.font)).unwrap());
        let shaped = font.shape(0, &case.text, &options(case.script)).unwrap();
        if !matches_reference(&shaped, &case) {
            let want: Vec<_> = case.glyphs.iter().map(|g| (g.glyph, g.position)).collect();
            failures.push(format!(
                "{} {:?}: got {shaped:?}, expected {want:?}",
                case.font, case.text
            ));
        }
    }
    assert_eq!(cases, 800);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Character ranges are part of the SDK contract. HarfBuzz's visible
/// glyph comparison above does not check the end of each range.
#[test]
fn every_glyph_owns_the_syllable_even_without_a_ligature() {
    let examples: &[(&str, &[u8; 4], &str, &[u32])] = &[
        ("taml-real.ttf", b"taml", "க்த", &[77, 25]),
        ("knda-synthetic.ttf", b"knd2", "ಕ್ಖ್ಗ", &[70, 56, 72, 56, 74]),
        // Leading halant. The dotted circle uses the same source range.
        ("beng-real.ttf", b"beng", "্গ", &[6, 70, 27]),
        // Split vowel, pre-base ra, and a following subscript consonant.
        ("khmr-real.ttf", b"khmr", "កើ", &[131, 49, 109]),
        ("khmr-real.ttf", b"khmr", "ក្រេ", &[131, 220, 49]),
        ("khmr-real.ttf", b"khmr", "ក្កេ", &[131, 49, 183]),
        // Kinzi, medial ra, and a pre-base vowel.
        ("mymr-real.ttf", b"mymr", "င်္ကြေ", &[372, 200, 4, 189]),
        ("mymr-real.ttf", b"mymr", "က္ကေ", &[372, 4, 211]),
    ];
    for &(name, script, text, ids) in examples {
        let font = FontSet::open(fixtures().join("fonts").join(name)).unwrap();
        let opts = options(u32::from_be_bytes(*script));
        // A newline guarantees a grapheme boundary. A space before a
        // leading halant would itself belong to the next grapheme.
        let word = format!("{text}\n{text}");
        for size in [12., 17.5, 200.] {
            let options = ShapeOptions {
                font_size: size,
                ..opts
            };
            let glyphs = font.shape_sdk(0, &word, &options, false).unwrap();
            assert_eq!(glyphs.len(), 2 * ids.len() + 1, "{word:?}");
            for (start, index) in [(0, 0), (text.len() + 1, ids.len() + 1)] {
                for (i, &id) in ids.iter().enumerate() {
                    let g = &glyphs[index + i];
                    assert_eq!(
                        (g.start, g.end, g.glyph),
                        (start, start + text.len(), id),
                        "{word:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn indic_joiners_can_block_or_participate_in_a_substitution() {
    let font = FontSet::open(fixtures().join("fonts/knda-real.ttf")).unwrap();
    let opts = options(u32::from_be_bytes(*b"knda"));
    let terminal = font.shape_sdk(0, "ಕ್\u{200d}", &opts, false).unwrap();
    assert_eq!(terminal.len(), 2);
    let control = &terminal[1];
    assert_ne!(control.flags & GLYPH_HIDDEN, 0);
    assert_eq!((control.start, control.end, control.glyph), (0, 9, 654));
    assert_eq!(control.advance_x, 0.);
    let joined = font.shape_sdk(0, "ಕ್\u{200d}ಖ", &opts, false).unwrap();
    let split = font.shape_sdk(0, "ಕ್\u{200c}ಖ", &opts, false).unwrap();
    let records = |run: &[ShapedGlyph]| {
        run.iter()
            .map(|g| (g.start, g.end, g.glyph))
            .collect::<Vec<_>>()
    };
    assert_eq!(records(&joined), [(0, 12, 214), (0, 12, 24)]);
    assert_eq!(records(&split), [(0, 9, 214), (0, 9, 653), (9, 12, 24)]);
}

/// This font selects Ra-phala through contextual format 3 lookups.
#[test]
fn cross_script_marks_keep_their_unicode_side_and_cluster() {
    // Each font lacks the foreign mark. The SDK still moves its .notdef
    // glyph with the other pre-base vowels of the syllable. Thai vowels
    // in visual order move in Indic shaping, but not Khmer or Myanmar.
    for (script, text, expected) in [
        (b"khmr", "ក\u{93f}", [0, 49]),
        (b"khmr", "ក\u{e40}", [49, 0]),
        (b"mymr", "က\u{17c1}", [0, 4]),
        (b"mymr", "က\u{e40}", [4, 0]),
        (b"beng", "ক\u{1031}", [0, 25]),
        (b"beng", "ক\u{e40}", [0, 25]),
    ] {
        let name = std::str::from_utf8(script).unwrap();
        let font = FontSet::open(fixtures().join(format!("fonts/{name}-real.ttf"))).unwrap();
        let glyphs = font
            .shape_sdk(0, text, &options(u32::from_be_bytes(*script)), false)
            .unwrap();
        assert_eq!(glyphs.len(), expected.len(), "{text:?}");
        for (g, gid) in glyphs.iter().zip(expected) {
            assert_eq!((g.start, g.end, g.glyph), (0, text.len(), gid), "{text:?}");
        }
    }
}

#[test]
fn bengali_final_ra_forms_a_ra_phala() {
    let path = fixtures().join("fonts/beng-real.ttf");
    let font = FontSet::open(&path).unwrap();
    let glyphs = |text: &str| -> Vec<u32> {
        font.shape(0, text, &options(u32::from_be_bytes(*b"beng")))
            .unwrap()
            .iter()
            .map(|g| g.glyph)
            .collect()
    };
    assert_eq!(glyphs("ক্র"), [154, 346, 320]);
    assert_eq!(glyphs("ক্রা"), [154, 346, 320, 59]);
    assert_eq!(glyphs("ক্র "), [154, 346, 320, 7]);
    // An independent Ra keeps its full form.
    assert_eq!(glyphs("কর"), [25, 51]);
    // The lookup rewrite is private to the shaper.
    assert_eq!(*font.source(0).unwrap().data, std::fs::read(path).unwrap());
}
