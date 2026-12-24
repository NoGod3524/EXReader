// SPDX-License-Identifier: MIT

//! Built-in `hyph-en-us` pattern hyphenation tests mirroring `tests/test_hyphen_builtin.c`.

use std::path::Path;
use std::sync::Arc;

use exreader_core::document::{
    Attribute, ChapterInput, Document, DocumentInput, NodeInput, NodeKind,
};
use exreader_reflow::{FontSet, Hyphenator, Layout, LayoutConfig, LayoutOptions};

fn render_breaks(h: &Hyphenator, lang: &str, word: &str) -> String {
    let bits = h.breaks(lang, word, None).expect("breaks");
    let mut out = String::new();
    for (i, b) in word.bytes().enumerate() {
        if bits[i] != 0 {
            out.push('-');
        }
        out.push(b as char);
    }
    out
}

#[test]
fn builtin_hyphenation_rules_and_language_gating() {
    let h = Hyphenator::builtin(0, 0).expect("builtin hyphenator");
    let hyph = render_breaks(&h, "en-US", "hyphenation");
    assert!(
        hyph == "hy-phen-ation" || hyph == "hyphen-ation",
        "got {hyph}"
    );
    let algo = render_breaks(&h, "en", "algorithm");
    assert!(algo == "al-go-rithm" || algo == "algo-rithm", "got {algo}");
    assert!(render_breaks(&h, "en", "extraordinarily").contains('-'));

    let word = "international";
    let base = h.breaks("en", word, None).unwrap();
    assert!(base.contains(&1));
    for (i, &bit) in base.iter().enumerate() {
        if bit != 0 {
            assert!(
                i >= 3 && word.len() - i >= 3,
                "break too close to edge: {i}"
            );
        }
    }
    assert_eq!(base, h.breaks("en-US", word, None).unwrap());
    assert_eq!(base, h.breaks("EN-us-x-edition", word, None).unwrap());

    assert_eq!(render_breaks(&h, "en", "cat"), "cat");
    assert_eq!(render_breaks(&h, "en", "table"), "table");
    assert_eq!(render_breaks(&h, "zh", "hyphenation"), "hyphenation");
    assert_eq!(render_breaks(&h, "de", "hyphenation"), "hyphenation");
    assert_eq!(render_breaks(&h, "", "hyphenation"), "hyphenation");

    let loose = Hyphenator::builtin(2, 2).expect("loose builtin");
    let loose_bits = loose.breaks("en", word, None).unwrap();
    let count_base: usize = base.iter().map(|&x| usize::from(x)).sum();
    let count_loose: usize = loose_bits.iter().map(|&x| usize::from(x)).sum();
    for (&a, &b) in base.iter().zip(loose_bits.iter()) {
        assert!(a == 0 || b != 0);
    }
    assert!(count_loose >= count_base);
}

#[test]
fn builtin_hyphenation_layout_smoke() {
    let font_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/fonts/latin-hyphen.ttf");
    let font = Arc::new(FontSet::open(&font_path).expect("latin-hyphen.ttf"));
    let text =
        "extraordinarily internationalization unbelievable characteristically misunderstanding ";
    let nodes = vec![
        NodeInput {
            kind: NodeKind::Document,
            parent: None,
            name: None,
            text: None,
            attributes: Vec::new(),
        },
        NodeInput {
            kind: NodeKind::Chapter,
            parent: Some(0),
            name: None,
            text: None,
            attributes: Vec::new(),
        },
        NodeInput {
            kind: NodeKind::Paragraph,
            parent: Some(1),
            name: Some("p".to_owned()),
            text: None,
            attributes: vec![
                Attribute {
                    name: "lang".to_owned(),
                    value: "en".to_owned(),
                },
                Attribute {
                    name: "style".to_owned(),
                    value: "hyphens:auto".to_owned(),
                },
            ],
        },
        NodeInput {
            kind: NodeKind::Text,
            parent: Some(2),
            name: None,
            text: Some(text.to_owned()),
            attributes: Vec::new(),
        },
    ];
    let chapters = vec![ChapterInput {
        id: "hyphen".to_owned(),
        path: "hyphen.unit".to_owned(),
        root: 1,
        in_reading_order: true,
    }];
    let doc = Document::create(&DocumentInput {
        title: "Hyphens".to_owned(),
        nodes,
        chapters,
        resources: Vec::new(),
    })
    .unwrap();
    let h = Arc::new(Hyphenator::builtin(0, 0).unwrap());
    let cfg_plain = LayoutConfig {
        page: LayoutOptions {
            width: 90.0,
            height: 200.0,
            margin: 10.0,
            font_size: 14.0,
            line_height: 20.0 / 14.0,
            paragraph_spacing: 0.0,
        },
        user_css: Some(
            "html,body,p{margin:0;padding:0;font-size:14px;line-height:20px}".to_owned(),
        ),
        ..LayoutConfig::default()
    };
    let mut cfg_hyph = cfg_plain.clone();
    cfg_hyph.hyphenator = Some(h);
    let layout_plain = Layout::create_ex(&doc, Some(Arc::clone(&font)), &cfg_plain, None).unwrap();
    let layout_hyph = Layout::create_ex(&doc, Some(font), &cfg_hyph, None).unwrap();
    assert_ne!(layout_plain.pages(), []);
    assert_ne!(layout_hyph.pages(), []);
}
