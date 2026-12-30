// SPDX-License-Identifier: MIT
//! OpenType shaping for the nine Indic scripts supported by the SDK.
//!
//! The byte interval belongs to the entire syllable, even for a broken
//! syllable with a dotted circle or a font without a conjunct glyph. Form
//! selection depends on what that particular font can actually ligate.

use super::{Fault, Item, Limits, Read, Run, ShapeOptions, VARIATIONS};
use icu_properties::{CodePointMapData, props::IndicSyllabicCategory as Isc};
use unicode_normalization::char::canonical_combining_class;

mod side;
mod southeast;

use side::Side;

use Category::{
    Consonant, Joiner, Killer, Matra, Medial, Modifier, NonJoiner, Nukta, Other, Register, Repha,
    Symbol, Virama,
};
use Position::{
    Accent, AfterPost, AfterSub, Base, BeforeSub, Below, End, Post, PreBase, PreMatra, Reph, Start,
};

/// The ordering of positions is also the sorting order before substitution.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Position {
    Start,
    Reph,
    PreMatra,
    PreBase,
    Base,
    AfterBase,
    BeforeSub,
    Below,
    AfterSub,
    Post,
    AfterPost,
    Accent,
    #[default]
    End,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Category {
    #[default]
    Other,
    Consonant,
    Medial,
    Repha,
    Virama,
    Nukta,
    Matra,
    Killer,
    Modifier,
    Symbol,
    Register,
    Joiner,
    NonJoiner,
}

impl Category {
    fn of(c: char) -> Self {
        if matches!(c as u32, 0xa0 | 0xd7 | 0x9fc | 0xc80 | 0xd04 | 0x25cc) {
            return Consonant;
        }
        match CodePointMapData::<Isc>::new().get(c) {
            Isc::Consonant
            | Isc::ConsonantDead
            | Isc::ConsonantHeadLetter
            | Isc::ConsonantInitialPostfixed
            | Isc::ConsonantWithStacker
            | Isc::ConsonantPlaceholder
            | Isc::Number
            | Isc::NumberJoiner
            | Isc::BrahmiJoiningNumber
            | Isc::Vowel
            | Isc::VowelIndependent => Consonant,
            Isc::ConsonantMedial
            | Isc::ConsonantFinal
            | Isc::ConsonantSubjoined
            | Isc::ConsonantSucceedingRepha => Medial,
            Isc::ConsonantPrecedingRepha => Repha,
            Isc::Virama | Isc::InvisibleStacker => Virama,
            Isc::Nukta => Nukta,
            Isc::VowelDependent => Matra,
            Isc::ConsonantKiller | Isc::PureKiller => Killer,
            Isc::Bindu
            | Isc::Visarga
            | Isc::GeminationMark
            | Isc::SyllableModifier
            | Isc::ToneMark
            | Isc::CantillationMark => Modifier,
            Isc::Avagraha | Isc::ModifyingLetter => Symbol,
            Isc::RegisterShifter => Register,
            Isc::Joiner => Joiner,
            Isc::NonJoiner => NonJoiner,
            _ => Other,
        }
    }

    fn consonant(self) -> bool {
        matches!(self, Consonant | Medial)
    }

    fn joiner(self) -> bool {
        matches!(self, Joiner | NonJoiner)
    }

    fn matra(self) -> bool {
        matches!(self, Matra | Killer)
    }

    fn broken(self) -> bool {
        matches!(self, Nukta | Virama | Matra | Modifier | Killer | Register)
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Role {
    pub(super) syllable: u32,
    category: Category,
    southeast: southeast::Class,
    position: Position,
    pub(super) ligated: bool,
}

impl Role {
    /// A conjunct occupies the latest positional class among its components.
    pub(super) fn absorb(&mut self, other: Self) {
        self.position = self.position.max(other.position);
    }

    fn halant(self) -> bool {
        self.category == Virama && !self.ligated
    }
}

/// The legacy and modern tags share a model. The script selected in GSUB
/// decides which set of half forms to enable.
#[derive(Clone, Copy)]
pub(super) struct Model {
    tag: [u8; 4],
    ra: char,
    pub(super) virama: char,
    pub(super) halant: u32,
}

impl Model {
    pub(super) fn for_script(script: u32) -> Option<Self> {
        let (tag, ra, virama) = match &script.to_be_bytes() {
            b"dev2" | b"deva" => (*b"dev2", '\u{930}', '\u{94d}'),
            b"bng2" | b"beng" => (*b"bng2", '\u{9b0}', '\u{9cd}'),
            b"gur2" | b"guru" => (*b"gur2", '\u{a30}', '\u{a4d}'),
            b"gjr2" | b"gujr" => (*b"gjr2", '\u{ab0}', '\u{acd}'),
            b"ory2" | b"orya" => (*b"ory2", '\u{b30}', '\u{b4d}'),
            b"tml2" | b"taml" => (*b"tml2", '\u{bb0}', '\u{bcd}'),
            b"tel2" | b"telu" => (*b"tel2", '\u{c30}', '\u{c4d}'),
            b"knd2" | b"knda" => (*b"knd2", '\u{cb0}', '\u{ccd}'),
            b"mlm2" | b"mlym" => (*b"mlm2", '\u{d30}', '\u{d4d}'),
            _ => return None,
        };
        Some(Self {
            tag,
            ra,
            virama,
            halant: 0,
        })
    }

    pub(super) fn modern(self) -> u32 {
        u32::from_be_bytes(self.tag)
    }

    fn matra_by_base(self) -> bool {
        matches!(&self.tag, b"tml2" | b"mlm2")
    }

    fn position(self, category: Category, scalar: char) -> Position {
        match category {
            Consonant | Medial | Repha => Base,
            Modifier | Symbol => Accent,
            Matra | Killer => matra_position(self.tag, scalar as u32),
            // A halant, joiner or nukta takes the position of the preceding
            // consonant in the initial reordering below.
            _ => End,
        }
    }
}

fn matra_position(tag: [u8; 4], c: u32) -> Position {
    let side = Side::of(c);
    if matches!(side, Side::Left | Side::VisualLeft) {
        return PreMatra;
    }
    match &tag {
        b"bng2" if side == Side::Right => AfterPost,
        b"tml2" | b"mlm2" if side == Side::Bottom => AfterPost,
        b"bng2" | b"tml2" | b"mlm2" => AfterSub,
        b"tel2" if side == Side::Right && c > 0xc42 => AfterSub,
        b"knd2" if side == Side::Right && (0xcc3..=0xcd6).contains(&c) => AfterSub,
        b"tel2" | b"knd2" => BeforeSub,
        _ if matches!(side, Side::Top | Side::Bottom) => AfterSub,
        _ => AfterPost,
    }
}

/// Matras split by the SDK plus the eight Devanagari nukta exclusions.
/// The other composition exclusions (e.g. Bengali RRA) stay intact.
pub(super) fn decompose(ch: char) -> bool {
    matches!(ch as u32,0x958..=0x95f | 0x9cb..=0x9cc | 0xbca..=0xbcc | 0xc48 | 0xcc0 | 0xcc7..=0xcc8 | 0xcca..=0xccb | 0xd4a..=0xd4c)
}

fn syllable_length(items: &[Item]) -> usize {
    let first = items[0].role.category;
    if first == Other || first.joiner() {
        return 1;
    }
    let mut pending = matches!(first, Virama | Repha);
    for (i, item) in items.iter().enumerate().skip(1) {
        let category = item.role.category;
        match category {
            Consonant | Medial if pending => pending = false,
            Virama => pending = true,
            Matra | Killer | Modifier => pending = false,
            NonJoiner if pending => return i + 1,
            Nukta | Joiner | NonJoiner => (),
            _ => return i,
        }
    }
    items.len()
}

impl Run<'_> {
    pub(super) fn prepare_indic(&mut self, model: Model, circle: u32) -> Read<()> {
        // Sort only non-starters. Canonical order does not move a mark
        // into the preceding syllable, even in a long malformed input.
        let mut marks = 0;
        for i in 0..self.items.len() {
            self.charge(1)?;
            let item = &mut self.items[i];
            item.role.category = Category::of(item.scalar);
            item.role.position = model.position(item.role.category, item.scalar);
            if canonical_combining_class(item.scalar) == 0 {
                if i > marks + 1 {
                    self.items[marks..i].sort_by_key(|it| canonical_combining_class(it.scalar));
                }
                marks = i + 1;
            }
        }
        if self.items.len() > marks + 1 {
            self.items[marks..].sort_by_key(|it| canonical_combining_class(it.scalar));
        }
        self.mark_syllables(syllable_length, circle)
    }

    /// Share one source range across every glyph of a syllable, even if
    /// substitutions or reordering later remove its first or last scalar.
    fn mark_syllables(&mut self, length: impl Fn(&[Item]) -> usize, circle: u32) -> Read<()> {
        let mut serial = 0;
        let mut start = 0;
        // Record insertions first, then expand from the back. A document
        // full of broken syllables must not copy the whole suffix per mark.
        let mut circles = Vec::new();
        while start < self.items.len() {
            self.charge(1)?;
            let len = length(&self.items[start..]);
            let syllable = &mut self.items[start..start + len];
            let lo = syllable.iter().map(|it| it.start).min().unwrap();
            let hi = syllable.iter().map(|it| it.end).max().unwrap();
            serial += 1;
            if circle != 0 && syllable[0].role.category.broken() {
                circles.push(start);
            }
            for item in syllable {
                item.role.syllable = serial;
                (item.start, item.end) = (lo, hi);
            }
            start += len;
        }
        if !circles.is_empty() {
            let len = self.items.len();
            if len + circles.len() > Limits::MAX_ITEMS {
                return Err(Fault::Limit);
            }
            self.items.resize(len + circles.len(), self.items[0]);
            let mut end = len;
            while let Some(at) = circles.pop() {
                let mut item = self.items[at];
                self.items.copy_within(at..end, at + circles.len() + 1);
                item.glyph = circle;
                item.scalar = '\u{25cc}';
                item.hidden = false;
                item.role.category = Consonant;
                self.items[at + circles.len()] = item;
                end = at;
            }
        }
        Ok(())
    }
}

const REPH: u8 = 1;
const PREF: u8 = 2;
const BELOW: u8 = 4;
const ABOVE: u8 = 8;
const HALF: u8 = 16;
const POST: u8 = 32;
const INITIAL: u8 = 64;

const EARLY: [(&[u8; 4], u8); 11] = [
    (b"nukt", 0),
    (b"akhn", 0),
    (b"rphf", REPH),
    (b"rkrf", 0),
    (b"pref", PREF),
    (b"blwf", BELOW),
    (b"abvf", ABOVE),
    (b"half", HALF),
    (b"pstf", POST),
    (b"vatu", 0),
    (b"cjct", 0),
];
const LATE: [(&[u8; 4], u8); 9] = [
    (b"init", INITIAL),
    (b"pres", 0),
    (b"abvs", 0),
    (b"blws", 0),
    (b"psts", 0),
    (b"haln", 0),
    (b"rlig", 0),
    (b"calt", 0),
    (b"clig", 0),
];

fn same_syllable(a: &Item, b: &Item) -> bool {
    a.role.syllable == b.role.syllable
}

impl Run<'_> {
    pub(super) fn substitute_indic(
        &mut self,
        model: Model,
        legacy: bool,
        options: &ShapeOptions<'_>,
        apply: impl Fn(&mut Self, u32, u8, u32) -> Read<bool>,
    ) -> Read<()> {
        let enabled = |tag, default| {
            options
                .features
                .iter()
                .rev()
                .find(|f| f.tag == tag)
                .map_or(default, |f| f.value)
        };
        let stage = |run: &mut Self, tag: &[u8; 4], mask, default| {
            let tag = u32::from_be_bytes(*tag);
            apply(run, tag, mask, enabled(tag, default))
        };
        self.per_syllable = true;
        stage(self, b"locl", 0, 1)?;
        stage(self, b"ccmp", 0, 1)?;
        self.order_indic(model, legacy, |run, tag| {
            let tag = u32::from_be_bytes(*tag);
            if enabled(tag, 1) != 0 {
                apply(run, tag, 0, 1)?;
            }
            Ok(())
        })?;
        for (tag, mask) in EARLY {
            stage(self, tag, mask, 1)?;
        }
        self.charge(self.items.len())?;
        let mut word_start = true;
        for syllable in self.items.chunk_by_mut(same_syllable) {
            final_order(syllable, model, word_start);
            word_start = syllable.last().is_some_and(|it| it.role.category == Other);
        }
        for (tag, mask) in LATE {
            stage(self, tag, mask, 1)?;
        }
        stage(self, b"liga", 0, 0)?;
        for f in options.features {
            let tag = &f.tag.to_be_bytes();
            if f.tag != VARIATIONS
                && !matches!(tag, b"ccmp" | b"locl" | b"liga")
                && !EARLY.iter().chain(&LATE).any(|(name, _)| *name == tag)
            {
                apply(self, f.tag, 0, enabled(f.tag, 1))?;
            }
        }
        self.per_syllable = false;
        Ok(())
    }

    /// Probe the very same GSUB interpreter used for the real run. A
    /// single-glyph alternate is not proof of a two-component form.
    fn order_indic(
        &mut self,
        model: Model,
        legacy: bool,
        apply: impl Fn(&mut Self, &[u8; 4]) -> Read<()>,
    ) -> Read<()> {
        let mut items = std::mem::take(&mut self.items);
        let saved = (self.ligatures, self.next);
        self.probing = true;
        self.charge(items.len())?;
        let mut pairs = std::collections::HashMap::new();
        let mut pair = |tag: &[u8; 4], one: u32, two: u32| {
            let key = (*tag, one, two);
            if let Some(&found) = pairs.get(&key) {
                return Ok(found);
            }
            self.items.clear();
            self.items.push(Item::new(0, 1, '\0', one));
            self.items.push(Item::new(0, 1, '\0', two));
            apply(self, tag)?;
            let found = self.items.len() == 1 && self.items[0].role.ligated;
            if pairs.len() < 256 {
                pairs.insert(key, found);
            }
            Ok(found)
        };
        let h = model.halant;
        if h != 0 {
            for item in &mut items {
                if item.role.position == Base && item.role.category.consonant() {
                    let glyph = item.glyph;
                    let mut form = |tag: &[u8; 4]| {
                        Ok::<_, Fault>(pair(tag, h, glyph)? || pair(tag, glyph, h)?)
                    };
                    if form(b"blwf")? || form(b"vatu")? {
                        item.role.position = Below;
                    } else if form(b"pstf")? || form(b"pref")? {
                        item.role.position = Post;
                    }
                }
            }
        }
        for group in items.chunk_by_mut(same_syllable) {
            initial_order(group, model, legacy, &mut pair)?;
        }
        self.items = items;
        (self.ligatures, self.next) = saved;
        self.probing = false;
        Ok(())
    }
}

/// Reverse the sequence of pre-base signs without separating their marks.
fn reverse_signs(items: &mut [Item], is_sign: impl Fn(&Item) -> bool) {
    items.reverse();
    let mut start = 0;
    for i in 0..items.len() {
        if is_sign(&items[i]) {
            items[start..=i].reverse();
            start = i + 1;
        }
    }
}

fn base_index(items: &[Item]) -> usize {
    items
        .iter()
        .position(|it| it.role.position >= Base)
        .unwrap_or(items.len())
}

/// Identify a reph and the base, sort matras and subjoined consonants
/// around it, and limit each positional form to its eligible syllable part.
fn initial_order(
    items: &mut [Item],
    model: Model,
    legacy: bool,
    pair: &mut impl FnMut(&[u8; 4], u32, u32) -> Read<bool>,
) -> Read<()> {
    let len = items.len();
    for item in items.iter_mut() {
        item.form = 0;
    }
    let mut prefix = 0;
    if model.tag == *b"mlm2" && items[0].role.category == Repha {
        prefix = 1;
    } else if len >= 3 && items[0].scalar == model.ra && items[1].role.category == Virama {
        let third = items[2].role.category;
        let candidate = match &model.tag {
            b"mlm2" => false,
            b"tel2" => third == Joiner,
            _ => !third.joiner(),
        };
        if candidate && pair(b"rphf", items[0].glyph, items[1].glyph)? {
            prefix = 2;
        }
    }
    if prefix > 0 {
        while prefix < len && items[prefix].role.category.joiner() {
            prefix += 1;
        }
    }
    let mut base = 0;
    let mut below = false;
    for i in (prefix..len).rev() {
        let role = items[i].role;
        if role.category.consonant() {
            base = i;
            if role.position != Below && (role.position != Post || below) {
                break;
            }
            below |= role.position == Below;
        } else if i > 0 && role.category == Joiner && items[i - 1].role.category == Virama {
            break;
        }
    }
    for item in &mut items[..base] {
        item.role.position = item.role.position.min(PreBase);
    }
    items[base].role.position = Base;
    if prefix > 0 && (base != 0 || prefix > 2) {
        items[0].role.position = Reph;
    }

    // Older fonts encode a subjoined form as consonant + halant.
    if legacy && let Some(i) = (base + 1..len).find(|&i| items[i].role.category == Virama) {
        let mut j = len - 1;
        while j > i
            && !items[j].role.category.consonant()
            && !(model.tag == *b"knd2" && items[j].role.category == Virama)
        {
            j -= 1;
        }
        if j > i && items[j].role.category != Virama {
            items[i..=j].rotate_left(1);
        }
    }
    let mut last = Start;
    let mut preceding = Start;
    for i in 0..len {
        let role = items[i].role;
        if matches!(
            role.category,
            Nukta | Virama | Register | Medial | Joiner | NonJoiner
        ) {
            items[i].role.position =
                if role.category == Virama && last == PreMatra && preceding != Start {
                    preceding
                } else {
                    last
                };
        } else if role.position != Accent {
            if role.category == Killer && i > 0 && items[i - 1].role.category == Modifier {
                items[i - 1].role.position = role.position;
            }
            last = role.position;
        }
        if items[i].role.position != PreMatra {
            preceding = items[i].role.position;
        }
    }
    let mut anchor = base;
    for i in base + 1..len {
        let role = items[i].role;
        if role.category.consonant() {
            for item in &mut items[anchor + 1..i] {
                if item.role.position < Accent {
                    item.role.position = role.position;
                }
            }
            anchor = i;
        } else if role.category.matra() {
            anchor = i;
        }
    }
    items.sort_by_key(|item| item.role.position);
    let base = base_index(items);
    if let Some(i) = items[..base]
        .iter()
        .position(|it| it.role.position == PreMatra)
    {
        let len = items[i..base]
            .iter()
            .take_while(|it| it.role.position == PreMatra)
            .count();
        reverse_signs(&mut items[i..i + len], |it| it.role.category.matra());
    }
    let mask = if legacy || matches!(&model.tag, b"tel2" | b"knd2") {
        HALF
    } else {
        HALF | BELOW
    };
    for (i, item) in items.iter_mut().enumerate() {
        if item.role.position == Reph {
            item.form |= REPH;
        }
        if i < base {
            item.form |= mask;
        }
        if i > base {
            item.form |= BELOW | ABOVE | POST;
        }
    }
    if legacy && model.tag == *b"dev2" {
        for i in 0..base.saturating_sub(1) {
            if items[i].scalar == model.ra
                && items[i + 1].role.category == Virama
                && (i + 2 == base || items[i + 2].role.category != Joiner)
            {
                items[i].form |= BELOW;
                items[i + 1].form |= BELOW;
            }
        }
    }
    for i in base + 1..len - 1 {
        if pair(b"pref", items[i].glyph, items[i + 1].glyph)? {
            items[i].form |= PREF;
            items[i + 1].form |= PREF;
            break;
        }
    }
    // ZWNJ suppresses the half form of the preceding consonant.
    let mut end = len;
    for i in (0..len).rev() {
        if items[i].role.category == NonJoiner {
            end = i;
        } else if end != len {
            items[i].form &= !HALF;
            if items[i].role.category.consonant() {
                end = len;
            }
        }
    }
    Ok(())
}

fn reph_target(items: &[Item], model: Model, base: usize) -> usize {
    let tag = &model.tag;
    let halant = || {
        (1..base).find(|&i| items[i].role.halant()).map(|i| {
            if i + 1 < base && items[i + 1].role.category.joiner() {
                i + 1
            } else {
                i
            }
        })
    };
    if tag != b"tml2"
        && let Some(at) = halant()
    {
        return at;
    }
    if base < items.len() && !matches!(tag, b"tml2" | b"tel2" | b"gur2" | b"knd2") {
        let mut i = base;
        while i + 1 < items.len() {
            let pos = items[i + 1].role.position;
            if matches!(tag, b"ory2" | b"mlm2") {
                if pos > Base {
                    break;
                }
            } else if matches!(pos, Post | AfterPost | Accent) {
                break;
            }
            i += 1;
        }
        return i;
    }
    if let Some(at) = halant() {
        return at;
    }
    let mut last = items.len() - 1;
    while last > 0 && items[last].role.position >= Accent {
        last -= 1;
    }
    if items[last].role.halant() {
        let mut at = base + 1;
        while at < last {
            if items[at].role.category.matra() {
                last -= 1;
            }
            at += 1;
        }
    }
    last
}

fn move_matras(items: &mut [Item], model: Model, base: usize) {
    if base == 0 {
        return;
    }
    let mut target = base - 1;
    if !model.matra_by_base() {
        loop {
            let role = items[target].role;
            if role.halant() && role.position != PreMatra {
                if target + 1 == items.len() || items[target + 1].role.category != Joiner {
                    break;
                }
            } else if role.category.matra() || role.category == Virama {
                return;
            }
            if target == 0 {
                return;
            }
            target -= 1;
        }
    }
    if items[target].role.position == PreMatra {
        return;
    }
    // Keep the relative order of multiple signs and of intervening
    // consonants even when substitutions have removed a halant.
    items[..=target].sort_by_key(|item| item.role.position == PreMatra);
}

/// Locate the surviving base after the positional substitutions, then move
/// left vowels, reph and the pre-base form in that order.
fn final_order(items: &mut [Item], model: Model, word_start: bool) {
    let len = items.len();
    let mut base = base_index(items);
    let pref = |it: &Item| it.form & PREF != 0;
    let mut try_pref = true;
    if let Some(i) = (base + 1..len).find(|&i| pref(&items[i]))
        && !items[i].role.ligated
    {
        base = i;
        while base < len && items[base].role.halant() {
            base += 1;
        }
        if base < len {
            items[base].role.position = Base;
        }
        try_pref = false;
    }
    if model.tag == *b"mlm2" {
        let mut i = base + 1;
        while i < len {
            while i < len && items[i].role.category.joiner() {
                i += 1;
            }
            if i == len || !items[i].role.halant() {
                break;
            }
            i += 1;
            while i < len && items[i].role.category.joiner() {
                i += 1;
            }
            if i < len && items[i].role.category.consonant() && items[i].role.position == Below {
                base = i;
                items[base].role.position = Base;
            }
            i += 1;
        }
    }
    if base > 0 && base < len && items[base].role.position > Base {
        base -= 1;
    }
    if base == len && items[base - 1].role.category == Joiner {
        base -= 1;
    }
    while base < len && base > 0 && matches!(items[base].role.category, Nukta | Virama) {
        base -= 1;
    }
    move_matras(items, model, base);
    let first = items[0].role;
    let reph = if model.tag == *b"mlm2" {
        first.category == Repha
    } else {
        (first.category == Repha) ^ first.ligated
    };
    if len > 1 && first.position == Reph && reph {
        let target = reph_target(items, model, base);
        items[..=target].rotate_left(1);
        if base > 0 && base <= target {
            base -= 1;
        }
    }
    if try_pref
        && let Some(i) = (base + 1..len).find(|&i| pref(&items[i]))
        && items[i].role.ligated
    {
        let mut target = base;
        if !model.matra_by_base() {
            while target > 0 {
                let prev = items[target - 1].role.category;
                if prev.matra() || prev == Virama {
                    break;
                }
                target -= 1;
            }
        }
        if target > 0 && items[target - 1].role.halant() && items[target].role.category.joiner() {
            target += 1;
        }
        items[target..=i].rotate_right(1);
    }
    if word_start && items[0].role.position == PreMatra {
        items[0].form |= INITIAL;
    }
}
