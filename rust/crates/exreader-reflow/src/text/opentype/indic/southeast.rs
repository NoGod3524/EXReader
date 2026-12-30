// SPDX-License-Identifier: MIT

//! Syllable boundaries and positional features for Khmer and Myanmar.
//! Unlike the nine Indic models, neither script inserts a dotted circle
//! for a standalone mark. Their language systems also have different
//! feature order and different rules about crossing syllables.

use super::{Item, Position, Read, Run, ShapeOptions, Side, same_syllable};
use Class::{
    Accent, Asat, Base, Consonant, Joiner, LeftVowel, LowerVowel, Mark, MedialRa, Other, Ra,
    Register, Selector, Stacker,
};
use icu_properties::{CodePointMapData, props::IndicSyllabicCategory as Isc};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Class {
    #[default]
    Other,
    Consonant,
    Ra,
    Base,
    Stacker,
    Register,
    Joiner,
    LeftVowel,
    LowerVowel,
    Mark,
    Asat,
    MedialRa,
    Accent,
    Selector,
}

fn class(item: &Item) -> Class {
    item.role.southeast
}

impl Class {
    fn of(ch: char, khmer: bool) -> Self {
        let cp = u32::from(ch);
        if cp == 0x25cc {
            return Base;
        }
        if khmer {
            match cp {
                0x179a => return Ra,
                0x17d2 => return Stacker,
                0x17c9 | 0x17ca | 0x17cc => return Register,
                0x17c6..=0x17c8 | 0x17cb | 0x17cd..=0x17d1 | 0x17d3 | 0x17dd => return Mark,
                0x17d9 => return Base,
                _ => {}
            }
        } else {
            match cp {
                0x1004 | 0x101b | 0x105a => return Ra,
                0x104e => return Consonant,
                0x1040 | 0x104a => return Base,
                0x1032 | 0x1036 => return Accent,
                0x103a => return Asat,
                0x103c => return MedialRa,
                0x1038
                | 0x103b
                | 0x103d
                | 0x103e
                | 0x105e..=0x1060
                | 0x1063
                | 0x1064
                | 0x1069..=0x106d
                | 0x1082
                | 0x1087..=0x108d
                | 0x108f
                | 0x1090
                | 0x109a..=0x109c
                | 0xaa7b => return Mark,
                0xfe00..=0xfe0f => return Selector,
                _ => {}
            }
        }
        match CodePointMapData::<Isc>::new().get(ch) {
            Isc::Consonant
            | Isc::ConsonantDead
            | Isc::ConsonantHeadLetter
            | Isc::ConsonantSubjoined => Consonant,
            Isc::Vowel | Isc::VowelIndependent => {
                if khmer {
                    Consonant
                } else {
                    Base
                }
            }
            Isc::Virama | Isc::InvisibleStacker if !khmer => Stacker,
            Isc::ConsonantPlaceholder | Isc::Number if !khmer => Base,
            Isc::CantillationMark if !khmer => Accent,
            Isc::Joiner | Isc::NonJoiner if khmer => Joiner,
            Isc::VowelDependent => match Side::of(cp) {
                Side::Left => LeftVowel,
                Side::Bottom if !khmer => LowerVowel,
                _ => Mark,
            },
            Isc::Bindu if khmer && Side::of(cp) == Side::Left => LeftVowel,
            Isc::Bindu
            | Isc::Visarga
            | Isc::SyllableModifier
            | Isc::ToneMark
            | Isc::CantillationMark
            | Isc::Nukta => Mark,
            _ => Other,
        }
    }
    fn base(self) -> bool {
        matches!(self, Consonant | Ra | Base)
    }
}

/// The kinzi prefix consists of nga, ra or great sa followed by asat
/// and virama. It moves after the consonant during initial reordering.
fn kinzi(items: &[Item]) -> bool {
    items.len() >= 3
        && class(&items[0]) == Ra
        && class(&items[1]) == Asat
        && class(&items[2]) == Stacker
}

fn syllable(items: &[Item], khmer: bool) -> usize {
    let mut i = if !khmer && kinzi(items) { 3 } else { 0 };
    if !items.get(i).is_some_and(|item| class(item).base()) {
        return 1;
    }
    i += 1;
    while let Some(item) = items.get(i) {
        match class(item) {
            Stacker
                if items
                    .get(i + 1)
                    .is_some_and(|item| matches!(class(item), Consonant | Ra)) =>
            {
                i += 2;
            }
            Stacker if khmer => return i + 1,
            Other | Consonant | Ra | Base => break,
            _ => i += 1,
        }
    }
    i
}

const PRE: u8 = 1;
const BELOW: u8 = 2;
const ABOVE: u8 = 4;
const POST: u8 = 8;
const FOLLOWING: u8 = 16;

impl Run<'_> {
    pub(in super::super) fn prepare_southeast(&mut self, khmer: bool) -> Read<()> {
        for i in 0..self.items.len() {
            self.charge(1)?;
            let item = &mut self.items[i];
            item.role.southeast = Class::of(item.scalar, khmer);
        }
        self.mark_syllables(|items| syllable(items, khmer), 0)
    }

    fn reorder_khmer(&mut self) -> Read<()> {
        let mut start = 0;
        while start < self.items.len() {
            let mut end = start + 1;
            while end < self.items.len() && same_syllable(&self.items[start], &self.items[end]) {
                end += 1;
            }
            self.charge(end - start)?;
            let mut stacks = 0;
            let mut mask = ABOVE | BELOW | POST;
            let mut i = start + 1;
            while i < end {
                self.items[i].form |= mask;
                match class(&self.items[i]) {
                    Stacker if stacks <= 2 && i + 1 < end => {
                        stacks += 1;
                        if class(&self.items[i + 1]) == Ra {
                            self.charge(i - start)?;
                            self.items[i].form |= PRE;
                            self.items[i + 1].form |= mask | PRE;
                            self.items[start..i + 2].rotate_right(2);
                            mask |= FOLLOWING;
                            stacks = 2;
                            i += 1;
                        }
                    }
                    LeftVowel => {
                        self.charge(i - start)?;
                        self.items[start..=i].rotate_right(1);
                    }
                    _ => {}
                }
                i += 1;
            }
            start = end;
        }
        Ok(())
    }
    pub(in super::super) fn substitute_southeast(
        &mut self,
        khmer: bool,
        options: &ShapeOptions<'_>,
        apply: impl Fn(&mut Self, u32, u8, u32) -> Read<bool>,
    ) -> Read<()> {
        let stage = |run: &mut Self, name: &[u8; 4], mask| {
            let tag = u32::from_be_bytes(*name);
            let enabled = options
                .features
                .iter()
                .rev()
                .find(|f| f.tag == tag)
                .map_or(1, |f| f.value);
            apply(run, tag, mask, enabled)
        };
        self.per_syllable = true;
        stage(self, b"locl", 0)?;
        stage(self, b"ccmp", 0)?;
        if khmer {
            self.reorder_khmer()?;
            for (name, mask) in [
                (b"pref", PRE),
                (b"blwf", BELOW),
                (b"abvf", ABOVE),
                (b"pstf", POST),
                (b"cfar", FOLLOWING),
            ] {
                stage(self, name, mask)?;
            }
        } else {
            self.charge(self.items.len())?;
            for group in self.items.chunk_by_mut(same_syllable) {
                reorder_myanmar(group);
            }
            for name in [b"rphf", b"pref", b"blwf", b"pstf"] {
                stage(self, name, 0)?;
            }
            self.per_syllable = false;
        }
        for name in [b"pres", b"abvs", b"blws", b"psts"] {
            stage(self, name, 0)?;
        }
        if khmer {
            stage(self, b"clig", 0)?;
        }
        self.per_syllable = false;
        Ok(())
    }
}

fn reorder_myanmar(items: &mut [Item]) {
    let prefix = kinzi(items);
    let base = if prefix {
        3
    } else {
        items
            .iter()
            .position(|item| class(item).base())
            .unwrap_or(0)
    };
    let mut pos = Position::AfterBase;
    for i in 0..items.len() {
        items[i].role.position = match i.cmp(&base) {
            std::cmp::Ordering::Less if prefix => Position::AfterBase,
            std::cmp::Ordering::Less => Position::PreBase,
            std::cmp::Ordering::Equal => Position::Base,
            std::cmp::Ordering::Greater => match class(&items[i]) {
                MedialRa => Position::PreBase,
                LeftVowel => Position::PreMatra,
                Selector => items[i - 1].role.position,
                LowerVowel if pos == Position::AfterBase || pos == Position::Below => {
                    pos = Position::Below;
                    pos
                }
                Accent if pos == Position::Below => Position::BeforeSub,
                _ => {
                    if pos == Position::Below {
                        pos = Position::AfterSub;
                    }
                    pos
                }
            },
        };
    }
    items.sort_by_key(|item| item.role.position);
    let left = items
        .iter()
        .take_while(|it| it.role.position == Position::PreMatra)
        .count();
    super::reverse_signs(&mut items[..left], |item| class(item) == LeftVowel);
}
