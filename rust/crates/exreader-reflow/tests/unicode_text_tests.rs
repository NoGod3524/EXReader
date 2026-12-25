// SPDX-License-Identifier: MIT
//! Conformance fixtures for source byte offsets and vertical orientation.
use exreader_core::text::Direction;
use exreader_reflow::{
    BOUNDARY_GRAPHEME, BOUNDARY_LINE, BidiAnalysis, is_vertical_upright_default, text_analyze,
};
fn fixture(name: &str) -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures")
            .join(name),
    )
    .unwrap()
}
fn scalar(s: &str) -> char {
    char::from_u32(u32::from_str_radix(s, 16).unwrap()).unwrap()
}
fn records(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(|l| l.split('#').next().unwrap_or_default().trim())
        .filter(|l| !l.is_empty())
}
#[test]
fn vertical_orientation() {
    let mut mismatches = Vec::new();
    for record in records(&fixture("unicode/VerticalOrientation.txt")) {
        let (range, kind) = record.split_once(';').unwrap();
        let range = range.trim();
        let (a, b) = range.split_once("..").unwrap_or((range, range));
        let expected = matches!(kind.trim(), "U" | "Tu");
        for cp in u32::from_str_radix(a, 16).unwrap()..=u32::from_str_radix(b, 16).unwrap() {
            if let Some(ch) = char::from_u32(cp)
                && is_vertical_upright_default(ch) != expected
            {
                mismatches.push(cp);
            }
        }
    }
    assert_eq!(
        mismatches.len(),
        0,
        "{:x?}",
        &mismatches[..mismatches.len().min(25)]
    );
}
fn check_breaks(name: &str, flag: u8) {
    let mut failed = 0;
    for record in records(&fixture(name)) {
        let mut text = String::new();
        let mut expected = Vec::new();
        for token in record.split_whitespace() {
            match token {
                "÷" => expected.push(text.len()),
                "×" => {}
                hex => text.push(scalar(hex)),
            }
        }
        let map = text_analyze(&text).unwrap();
        let actual: Vec<_> = map
            .iter()
            .enumerate()
            .filter_map(|(i, b)| (b & flag != 0).then_some(i))
            .collect();
        if flag == BOUNDARY_LINE {
            expected.retain(|&i| map[i] & BOUNDARY_GRAPHEME != 0);
        }
        if actual != expected {
            if failed < 10 {
                eprintln!("{record}, got {actual:?} wanted {expected:?}");
            }
            failed += 1;
        }
    }
    assert_eq!(failed, 0);
}
#[test]
fn grapheme_breaks() {
    check_breaks("unicode/GraphemeBreakTest.txt", BOUNDARY_GRAPHEME);
}
#[test]
fn line_breaks() {
    check_breaks("unicode/LineBreakTest.txt", BOUNDARY_LINE);
}
#[test]
fn bidi_character_levels() {
    let mut failed = 0;
    let mut cases = 0;
    for line in records(&fixture("bidi/BidiCharacterTest.txt")) {
        cases += 1;
        let fields: Vec<_> = line.split(';').collect();
        let text: String = fields[0].split_whitespace().map(scalar).collect();
        let direction = match fields[1] {
            "0" => Direction::Ltr,
            "1" => Direction::Rtl,
            _ => Direction::Auto,
        };
        let bidi = BidiAnalysis::analyze(&text, direction).unwrap();
        let base = fields[2].parse::<u32>().unwrap();
        for (index, scalar) in bidi.scalars().iter().enumerate() {
            assert_eq!(bidi.base_level(index), base);
            assert_eq!(
                text[scalar.start..scalar.end].chars().next().unwrap() as u32,
                scalar.codepoint
            );
        }
        let expected: Vec<u32> = fields[3]
            .split_whitespace()
            .map(|n| n.parse().unwrap_or(u32::MAX))
            .collect();
        let wanted: Vec<usize> = fields[4]
            .split_whitespace()
            .map(|n| n.parse().unwrap())
            .collect();
        let actual: Vec<u32> = bidi.scalars().iter().map(|s| s.level).collect();
        let order = bidi.reorder(0, actual.len()).unwrap();
        if actual != expected || order != wanted {
            if failed < 6 {
                eprintln!("{line} got {actual:?} {order:?}");
            }
            failed += 1;
        }
    }
    assert_eq!(cases, 91_707);
    assert_eq!(failed, 0);
}

fn class_sample(name: &str) -> char {
    match name {
        "L" => 'a',
        "R" => 'א',
        "AL" => 'ب',
        "EN" => '1',
        "ES" => '+',
        "ET" => '$',
        "AN" => '١',
        "CS" => ',',
        "NSM" => '\u{301}',
        "BN" => '\u{ad}',
        "B" => '\n',
        "S" => '\t',
        "WS" => ' ',
        "ON" => '!',
        "LRE" => '\u{202a}',
        "RLE" => '\u{202b}',
        "LRO" => '\u{202d}',
        "RLO" => '\u{202e}',
        "PDF" => '\u{202c}',
        "LRI" => '\u{2066}',
        "RLI" => '\u{2067}',
        "FSI" => '\u{2068}',
        "PDI" => '\u{2069}',
        _ => panic!("Unknown bidirectional class {name}"),
    }
}
#[test]
fn bidi_class_levels_and_visual_order() {
    let mut levels = Vec::new();
    let mut order = Vec::new();
    let mut failed = 0;
    let mut cases = 0;
    for record in records(&fixture("bidi/BidiTest.txt")) {
        if let Some(data) = record.strip_prefix("@Levels:") {
            levels = data
                .split_whitespace()
                .map(|v| v.parse::<u32>().unwrap_or(u32::MAX))
                .collect();
        } else if let Some(data) = record.strip_prefix("@Reorder:") {
            order = data
                .split_whitespace()
                .map(|v| v.parse::<usize>().unwrap())
                .collect();
        } else {
            let (letters, dirs) = record.split_once(';').unwrap();
            let text: String = letters.split_whitespace().map(class_sample).collect();
            let mask = u8::from_str_radix(dirs.trim(), 16).unwrap();
            for (bit, direction) in [
                (1, Direction::Auto),
                (2, Direction::Ltr),
                (4, Direction::Rtl),
            ] {
                if mask & bit == 0 {
                    continue;
                }
                cases += 1;
                let bidi = BidiAnalysis::analyze(&text, direction).unwrap();
                if !bidi
                    .scalars()
                    .iter()
                    .map(|s| s.level)
                    .eq(levels.iter().copied())
                    || bidi.reorder(0, levels.len()).unwrap() != order
                {
                    if failed < 6 {
                        eprintln!(
                            "{record} {direction:?} expected {levels:?} got {:?}",
                            bidi.scalars().iter().map(|s| s.level).collect::<Vec<_>>()
                        );
                    }
                    failed += 1;
                }
            }
        }
    }
    assert_eq!(cases, 770_241);
    assert_eq!(failed, 0);
}
#[test]
fn bidi_line_end_reset_keeps_paragraph_levels() {
    let bidi = BidiAnalysis::analyze("א A B", Direction::Auto).unwrap();
    assert_eq!(bidi.scalars()[3].level, 2);
    assert_eq!(bidi.reorder(2, 2).unwrap(), [3, 2]);
    assert_eq!(bidi.scalars()[3].level, 2);
}

#[test]
fn protected_spans_and_long_emoji_sequences() {
    use exreader_reflow::BOUNDARY_GLUE;
    for (text, first) in [
        ("A\u{2060}\u{301}B", 1),
        ("A\u{feff}\u{301}B", 1),
        ("“甲”", 3),
        ("‘甲’", 3),
    ] {
        let map = text_analyze(text).unwrap();
        for i in [first, 6] {
            assert_eq!(map[i] & (BOUNDARY_LINE | BOUNDARY_GLUE), BOUNDARY_GLUE);
        }
    }
    let text = format!("👩{}\u{200d}💻", "\u{301}".repeat(60_001));
    let map = text_analyze(&text).unwrap();
    assert!(map[1..text.len()].iter().all(|&v| v == 0));
    let flags = "🇦".repeat(60_001);
    let map = text_analyze(&flags).unwrap();
    for i in 0..60_001 {
        assert_eq!(map[4 * i] & BOUNDARY_GRAPHEME != 0, i % 2 == 0);
    }
}
