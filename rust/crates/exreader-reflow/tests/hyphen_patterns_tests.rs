// SPDX-License-Identifier: MIT
//! Replacements, folded source spans and recursive compound patterns.
// Decomposed Unicode input verifies offsets into the original byte sequence.
#![allow(clippy::unicode_not_nfc)]
use exreader_core::error::Status;
use exreader_reflow::*;
use std::sync::Arc;
fn patterns(lang: &str, rules: &str, policy: HyphenCasePolicy) -> Hyphenator {
    Hyphenator::from_patterns(
        &[HyphenPatternInput {
            language: lang.into(),
            patterns: rules.into(),
            left_min: 1,
            right_min: 1,
        }],
        0,
        policy,
    )
    .unwrap()
}
#[test]
fn canonical_and_folded_byte_offsets() {
    for (lang, rule, word, want) in [
        ("fr", ".é1té.", "ÉTÉ", 3),
        ("ko", ".가1나.", "가나", 6),
        ("hi", ".क़1x.", "क़x", 3),
        ("tr", ".i1b.", "İb", 3),
        ("el", ".ο1ς.", "ΟΣ", 2),
        ("en", ".ﬃ1x.", "FFIx", 3),
        ("de", "mass1e", "Maße", 4),
        ("de", "mas1se", "Maße", 0),
        ("xx", "👩1‍💻", "👩‍💻", 0),
        ("fr", ".e1́x.", "éx", 0),
    ] {
        let d = patterns(lang, rule, HyphenCasePolicy::Literal);
        let p = d.query(lang, word, None).unwrap();
        assert_eq!(p.first().map_or(0, |v| v.point), want, "{rule} {word}");
    }
}
#[test]
fn spelling_and_language_sensitive_case() {
    for (lang, rule, word, point, start, end, before, after) in [
        (
            "de",
            ".aaaa1aaaa./ß=ﬃ,4,2",
            "AAAAAAAA",
            4,
            3,
            5,
            "SS",
            "FFI",
        ),
        ("de", ".aaaa1aaaa./ß=ﬃ,1,5", "Aaaaaaaa", 4, 0, 5, "Ss", "ﬃ"),
        ("en", ".aaaa1aaaa./=,1,5", "Aaaaaaaa", 4, 0, 6, "", "A"),
        ("en", ".aaaa1ab́cc./=,1,5", "Aaaaab́cc", 4, 0, 8, "", "B́"),
        ("en", ".中1abbbb./x=y,2,0", "中Abbbb", 3, 3, 4, "X", "ya"),
        (
            "tr-TR",
            ".ıııı1ıııı./i=ı,4,2",
            "IIIIIIII",
            4,
            3,
            5,
            "İ",
            "I",
        ),
        ("az", ".ıııı1ıııı./I=İ,4,2", "ıııııııı", 8, 6, 10, "ı", "i"),
        ("lt", ".aaaa1aaaa./Í=J,4,2", "aaaaaaaa", 4, 3, 5, "i̇́", "j"),
        ("el", ".αααα1αααα./Σ=,4,5", "αααααααα", 8, 6, 16, "ς", ""),
        ("el", ".αααα1αααα./Σ=β,4,5", "αααααααα", 8, 6, 16, "σ", "β"),
    ] {
        let d = patterns(lang, rule, HyphenCasePolicy::Word);
        let p = d.query(lang, word, None).unwrap();
        assert_eq!(
            p,
            [HyphenBreak {
                point,
                start,
                end,
                before: before.into(),
                after: after.into()
            }],
            "{lang} {word}"
        );
        assert!(d.breaks(lang, word, None).unwrap().iter().all(|&x| x == 0));
    }
}
#[test]
fn conflict_resolution_and_compound_recursion() {
    for (rule, word, points) in [
        ("a1a/aa=a a2a", "aaaaaa", vec![]),
        ("a1a/aa=a a1a/ab=a", "aaaaaa", vec![]),
        ("a1a/aa=a a1a", "aaaaaa", vec![1, 2, 3, 4, 5]),
        ("a1a/aa=a a1a/ab=a a3a/aa=a", "aaaaaa", vec![1, 2, 3, 4, 5]),
        (
            "abcd1efgh\nNEXTLEVEL\n.ab1cd.\n.ef1gh.",
            "abcdefgh",
            vec![2, 4, 6],
        ),
        (
            "NOHYPHEN xy\nNEXTLEVEL\na1 b1 x1 y1 c1",
            "abxycd",
            vec![1, 3, 5],
        ),
        (
            "efg1hijk/gg=h,3,2\n.abcd1efgg.\nNEXTLEVEL\n.ab1cd.\n.hi1jk.",
            "abcdefghijk",
            vec![2, 4, 7, 9],
        ),
        ("a1", "aaaa’aaaa", vec![1, 2, 3, 8, 9, 10]),
        (".é1té./é=t,1,2", "été", vec![3]),
        (".a1ﬃ./aa=ﬃ,1,2", "affi", vec![1]),
    ] {
        let d = patterns("und", rule, HyphenCasePolicy::Literal);
        assert_eq!(
            d.query("und", word, None)
                .unwrap()
                .iter()
                .map(|b| b.point)
                .collect::<Vec<_>>(),
            points,
            "{rule}"
        );
    }
}
#[test]
fn checked_provider_and_dictionary_failures() {
    let h = Hyphenator::from_callback(Arc::new(|lang, _, b, _| {
        assert_eq!(lang, "en-us");
        b[1] = 1;
        Ok(())
    }));
    assert_eq!(
        h.query("EN-US", "éé", None).unwrap_err().status,
        Status::Format
    );
    assert_eq!(h.query("EN-US", "áb", None).unwrap(), Vec::new());
    for token in [
        "a11b",
        "a1a/aa",
        "a1a/a==a",
        "a1a/a=a,0,2",
        "a1a/a=a,1",
        "a1a/a=a,3,1",
        "a1a/a=a,1,0",
        "a1a1a/a=a",
        "a2a/a=a",
        ".e1́a./x=a,1,2",
        "NOHYPHEN -,",
        "NEXTLEVEL NEXTLEVEL",
    ] {
        let input = HyphenPatternInput {
            language: "en".into(),
            patterns: token.into(),
            left_min: 1,
            right_min: 1,
        };
        assert!(
            Hyphenator::from_patterns(&[input], 0, HyphenCasePolicy::Literal).is_err(),
            "{token}"
        );
    }
}

#[test]
fn builtin_cancellation_and_owned_result_accounting() {
    let stopped = || true;
    let control = exreader_core::error::Control::with_cancel(&stopped);
    assert_eq!(
        Hyphenator::builtin_with_control(0, 0, true, Some(&control))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    let result = patterns("und", "a1", HyphenCasePolicy::Literal)
        .query("und", &"a".repeat(256), None)
        .unwrap();
    assert_eq!(result.len(), 255);
    assert!((1..256 * 1024).contains(&hyphenation_memory_size(&result)));
}

#[test]
fn compound_minima_conflict_semantics_and_conditional_right_child() {
    let sdk = |rules: &str, left_min: u32, right_min: u32| {
        Hyphenator::from_sdk_patterns(
            &[HyphenPatternInput {
                language: "und".into(),
                patterns: rules.into(),
                left_min,
                right_min,
            }],
            0,
            HyphenCasePolicy::Literal,
            None,
        )
        .unwrap()
    };

    // Level-0 compound cuts ignore compound minima; explicit zero stays zero.
    let compound = sdk(
        "LEFTHYPHENMIN 1\nRIGHTHYPHENMIN 1\nCOMPOUNDLEFTHYPHENMIN 0\nCOMPOUNDRIGHTHYPHENMIN 3\nabcd1efgh\n.ab1cd.\nNEXTLEVEL\na1 b1 c1 d1 e1 f1 g1 h1",
        0,
        0,
    );
    let pts: Vec<usize> = compound
        .query("und", "abcdefgh", None)
        .unwrap()
        .into_iter()
        .map(|b| b.point)
        .collect();
    assert_eq!(pts, vec![2, 4, 5, 6, 7]);

    // A zero-width no-op rewrite still conflicts with a different equal-weight rewrite.
    let conflict = sdk("a3b/=,2,0\ncaa3b/xyx=xxy,3,2", 1, 1);
    assert_eq!(conflict.query("und", "caab", None).unwrap(), Vec::new());
    let uncontested = sdk("a3b/=,2,0", 1, 1);
    assert_eq!(
        uncontested.breaks("und", "ab", None).unwrap(),
        vec![0, 1, 0]
    );

    // Conditional compound recursion applies `before` only to the left stem,
    // keeping the right part intact without prepending `after`.
    let cond = sdk(
        "LEFTHYPHENMIN 1\nRIGHTHYPHENMIN 1\nCOMPOUNDLEFTHYPHENMIN 0\nCOMPOUNDRIGHTHYPHENMIN 0\n.fmbdoaqt1ehcingp./y=yz,7,2\n.fmbdo1ay.\nNEXTLEVEL\n.eh1cingp.",
        0,
        0,
    );
    let cond_breaks = cond.query("und", "fmbdoaqtehcingp", None).unwrap();
    assert_eq!(
        cond_breaks,
        vec![
            HyphenBreak {
                point: 5,
                start: 5,
                end: 5,
                before: String::new(),
                after: String::new(),
            },
            HyphenBreak {
                point: 8,
                start: 6,
                end: 8,
                before: "y".into(),
                after: "yz".into(),
            },
            HyphenBreak {
                point: 10,
                start: 10,
                end: 10,
                before: String::new(),
                after: String::new(),
            },
        ]
    );

    // Non-anchor literal dots do not match edge anchors, glue suppresses breaks,
    // and multiple odd weights outside the rewrite range remain valid ordinary weights.
    let anchored = sdk(".ab1cd.", 1, 1);
    assert_eq!(anchored.query("und", "x.abcd.y", None).unwrap(), Vec::new());
    let multi = sdk("a1b2c3d/x=y,3,1", 1, 1);
    assert_eq!(
        multi.query("und", "abcd", None).unwrap(),
        vec![
            HyphenBreak {
                point: 1,
                start: 1,
                end: 1,
                before: String::new(),
                after: String::new(),
            },
            HyphenBreak {
                point: 3,
                start: 2,
                end: 3,
                before: "x".into(),
                after: "y".into(),
            },
        ]
    );
    let glued = sdk("a1\u{2060}b", 1, 1);
    assert_eq!(glued.query("und", "a\u{2060}b", None).unwrap(), Vec::new());

    // Exact diagnostic offset and error message for malformed extra range fields.
    let err = Hyphenator::from_sdk_patterns(
        &[HyphenPatternInput {
            language: "hu".into(),
            patterns: "UTF-8\n.mas5száz8s3zok1ni/sz=3,1,1,14".into(),
            left_min: 0,
            right_min: 0,
        }],
        0,
        HyphenCasePolicy::Literal,
        None,
    )
    .unwrap_err();
    assert_eq!(err.status, Status::Format);
    assert!(err.message.starts_with("Pattern at byte 6:"));
    assert!(err.message.contains("Invalid discretionary range number"));
}
