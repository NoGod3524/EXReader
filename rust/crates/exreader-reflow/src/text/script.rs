// SPDX-License-Identifier: MIT
//! Script of a run and the language system it selects in a layout table.
//!
//! A table applies the features of the script or else of `DFLT`. Shapers also
//! try `latn` and look for `vert` in every script, which the SDK does not.
use std::collections::BTreeSet;

use icu_properties::{CodePointMapData, PropertyNamesShort, props::Script};
use skrifa::raw::tables::layout::{FeatureList, FeatureRecord, LangSys, ScriptList};
use skrifa::raw::{FontRef, TableProvider as _};

use super::{Tag, ot_tag_bytes};

/// Older and newer tag of the scripts with two shaping models. The SDK tries
/// the newer one first.
const TWO_MODELS: [[&[u8; 4]; 2]; 10] = [
    [b"dev2", b"deva"],
    [b"bng2", b"beng"],
    [b"gur2", b"guru"],
    [b"gjr2", b"gujr"],
    [b"ory2", b"orya"],
    [b"tml2", b"taml"],
    [b"tel2", b"telu"],
    [b"knd2", b"knda"],
    [b"mlm2", b"mlym"],
    [b"mym2", b"mymr"],
];

/// The script which shaping of a scalar needs, unless it adapts to others.
pub(crate) fn script_of(codepoint: u32) -> Option<Script> {
    match CodePointMapData::<Script>::new().get32(codepoint) {
        Script::Common | Script::Inherited | Script::Unknown => None,
        // Both syllabaries have one tag.
        Script::Hiragana => Some(Script::Katakana),
        script => Some(script),
    }
}

/// The requested script tag, or that of the first script in a text. It is zero
/// for common text.
pub(super) fn requested(tag: u32, text: &str) -> u32 {
    if tag != 0 {
        return tag;
    }
    let script = text.chars().find_map(|c| script_of(u32::from(c)));
    let name = script.and_then(|s| PropertyNamesShort::<Script>::new().get(s));
    let tag = match name {
        None => return 0,
        Some("Laoo") => *b"lao ",
        Some("Nkoo") => *b"nko ",
        Some("Vaii") => *b"vai ",
        Some("Yiii") => *b"yi  ",
        Some(name) => name
            .to_ascii_lowercase()
            .as_bytes()
            .try_into()
            .unwrap_or([0; 4]),
    };
    u32::from_be_bytes(tag)
}

/// Whether shaping orders the letters of a script within their syllables.
pub(super) fn reorders(script: u32) -> bool {
    let tag = ot_tag_bytes(script);
    &tag == b"khmr" || TWO_MODELS.iter().any(|tags| tags.contains(&&tag))
}

/// Whether the marks of a script keep the width which their font gives them.
pub(super) fn keeps_mark_widths(script: u32) -> bool {
    reorders(script) && !matches!(&ot_tag_bytes(script), b"mymr" | b"mym2")
}

/// The tags of a script in the order in which a font is searched for them.
pub(super) fn models(script: u32) -> [u32; 2] {
    let tag = ot_tag_bytes(script);
    let tags = TWO_MODELS.iter().find(|tags| tags.contains(&&tag));
    tags.map_or([script; 2], |tags| tags.map(|tag| u32::from_be_bytes(*tag)))
}

/// The language system for a script, where zero stands for common text.
pub(super) fn lang_sys<'a>(
    list: &ScriptList<'a>,
    script: u32,
    language: u32,
) -> Option<LangSys<'a>> {
    let default = u32::from_be_bytes(*b"DFLT");
    let found = models(script)
        .into_iter()
        .chain([default])
        .find_map(|tag| {
            let mut records = list.script_records().iter();
            let record = records.find(|r| r.script_tag() == Tag::new(&ot_tag_bytes(tag)))?;
            record.script(list.offset_data()).ok()
        })?;
    if language != 0 {
        let tag = Tag::new(&ot_tag_bytes(language));
        let mut records = found.lang_sys_records().iter();
        if let Some(record) = records.find(|r| r.lang_sys_tag() == tag) {
            return record.lang_sys(found.offset_data()).ok();
        }
    }
    found.default_lang_sys().transpose().ok().flatten()
}

/// Features of one layout table.
#[derive(Default)]
pub(super) struct Features {
    /// Those of any script.
    pub all: BTreeSet<Tag>,
    /// Those of the selected language system.
    pub selected: BTreeSet<Tag>,
}

impl Features {
    fn new(
        scripts: &ScriptList<'_>,
        features: &FeatureList<'_>,
        script: u32,
        language: u32,
    ) -> Self {
        let records = features.feature_records();
        let selected = lang_sys(scripts, script, language).map(|system| {
            let own = system
                .feature_indices()
                .iter()
                .map(|i| usize::from(i.get()));
            own.filter_map(|i| Some(records.get(i)?.feature_tag()))
                .collect()
        });
        Self {
            all: records.iter().map(FeatureRecord::feature_tag).collect(),
            selected: selected.unwrap_or_default(),
        }
    }

    pub(super) fn substitution(font: &FontRef<'_>, script: u32, language: u32) -> Self {
        let lists = font
            .gsub()
            .ok()
            .and_then(|table| Some((table.script_list().ok()?, table.feature_list().ok()?)));
        lists.map_or_else(Self::default, |(s, f)| Self::new(&s, &f, script, language))
    }

    pub(super) fn positioning(font: &FontRef<'_>, script: u32, language: u32) -> Self {
        let lists = font
            .gpos()
            .ok()
            .and_then(|table| Some((table.script_list().ok()?, table.feature_list().ok()?)));
        lists.map_or_else(Self::default, |(s, f)| Self::new(&s, &f, script, language))
    }
}

/// The presentation form which a shaper substitutes for punctuation in a
/// column if the font has no `vert` feature. The SDK keeps the original.
pub(super) fn vertical_form(ch: char) -> Option<char> {
    let form = match u32::from(ch) {
        0x2013 => 0xfe32,
        0x2014 => 0xfe31,
        0x2025 => 0xfe30,
        0x2026 => 0xfe19,
        0x3001 => 0xfe11,
        0x3002 => 0xfe12,
        0x3008 => 0xfe3f,
        0x3009 => 0xfe40,
        0x300a => 0xfe3d,
        0x300b => 0xfe3e,
        0x300c => 0xfe41,
        0x300d => 0xfe42,
        0x300e => 0xfe43,
        0x300f => 0xfe44,
        0x3010 => 0xfe3b,
        0x3011 => 0xfe3c,
        0x3014 => 0xfe39,
        0x3015 => 0xfe3a,
        0x3016 => 0xfe17,
        0x3017 => 0xfe18,
        0xfe4f => 0xfe34,
        0xff01 => 0xfe15,
        0xff08 => 0xfe35,
        0xff09 => 0xfe36,
        0xff0c => 0xfe10,
        0xff1a => 0xfe13,
        0xff1b => 0xfe14,
        0xff1f => 0xfe16,
        0xff3b => 0xfe47,
        0xff3d => 0xfe48,
        0xff3f => 0xfe33,
        0xff5b => 0xfe37,
        0xff5d => 0xfe38,
        _ => return None,
    };
    char::from_u32(form)
}
