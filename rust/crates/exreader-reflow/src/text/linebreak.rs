// SPDX-License-Identifier: MIT
//! Unicode 17 default line breaking. ICU supplies scalar properties. A sliding
//! window keeps the two resolved characters on either side of each boundary.
//! https://www.unicode.org/reports/tr14/tr14-55.html#Algorithm

use super::{BOUNDARY_GLUE, BOUNDARY_GRAPHEME, BOUNDARY_LINE, BOUNDARY_MANDATORY};
use icu_properties::{
    CodePointMapData, CodePointSetData,
    props::{
        EastAsianWidth as Width, ExtendedPictographic, GeneralCategory as Category,
        LineBreak as Class,
    },
};

#[derive(Clone, Copy)]
struct Unit {
    index: usize,
    ch: char,
    class: Class,
    join: bool,
}
fn category(ch: char) -> Category {
    CodePointMapData::<Category>::new().get(ch)
}
fn hard(c: Class) -> bool {
    matches!(
        c,
        Class::MandatoryBreak | Class::CarriageReturn | Class::LineFeed | Class::NextLine
    )
}
fn alphabetic(c: Class) -> bool {
    matches!(c, Class::Alphabetic | Class::HebrewLetter)
}
fn affix(c: Class) -> bool {
    matches!(c, Class::PrefixNumeric | Class::PostfixNumeric)
}
fn hangul(c: Class) -> bool {
    matches!(c, Class::JL | Class::JV | Class::JT | Class::H2 | Class::H3)
}
fn east(u: Unit) -> bool {
    matches!(
        CodePointMapData::<Width>::new().get(u.ch),
        Width::Wide | Width::Fullwidth | Width::Halfwidth
    )
}
fn syllable(u: Unit) -> bool {
    matches!(u.class, Class::Aksara | Class::AksaraStart) || u.ch == '◌'
}
fn combining(c: Class) -> bool {
    matches!(c, Class::CombiningMark | Class::ZWJ)
}
fn class(ch: char) -> Class {
    match CodePointMapData::<Class>::new().get(ch) {
        Class::Ambiguous | Class::Surrogate | Class::Unknown => Class::Alphabetic,
        Class::ConditionalJapaneseStarter => Class::Nonstarter,
        Class::ComplexContext => {
            if matches!(
                category(ch),
                Category::NonspacingMark | Category::SpacingMark
            ) {
                Class::CombiningMark
            } else {
                Class::Alphabetic
            }
        }
        other => other,
    }
}

// LB1, LB9 and LB10. Keep the final ZWJ for LB8a even after absorbing marks.
fn units(text: &str) -> impl Iterator<Item = Unit> + '_ {
    let mut input = text
        .char_indices()
        .map(|(index, ch)| (index, ch, class(ch)))
        .peekable();
    std::iter::from_fn(move || {
        let (index, ch, raw) = input.next()?;
        let mut join = raw == Class::ZWJ;
        if !hard(raw) && !matches!(raw, Class::Space | Class::ZWSpace) {
            while let Some((_, _, mark)) = input.next_if(|&(_, _, c)| combining(c)) {
                join = mark == Class::ZWJ;
            }
        }
        Some(Unit {
            index,
            ch,
            class: if combining(raw) {
                Class::Alphabetic
            } else {
                raw
            },
            join,
        })
    })
}

#[derive(Default)]
struct History {
    previous: Option<Unit>,
    non_space: Option<Unit>,
    opening_quote: bool,
    number: bool,
    closed_number: bool,
    odd_regional: bool,
}
impl History {
    fn push(&mut self, left: Unit) {
        let c = left.class;
        if c != Class::Space {
            self.non_space = Some(left);
            self.opening_quote = c == Class::Quotation
                && category(left.ch) == Category::InitialPunctuation
                && self.previous.is_none_or(|u| {
                    hard(u.class)
                        || matches!(
                            u.class,
                            Class::OpenPunctuation
                                | Class::Quotation
                                | Class::Glue
                                | Class::Space
                                | Class::ZWSpace
                        )
                });
        }
        self.closed_number =
            self.number && matches!(c, Class::CloseParenthesis | Class::ClosePunctuation);
        self.number = c == Class::Numeric
            || self.number && matches!(c, Class::BreakSymbols | Class::InfixNumeric);
        self.odd_regional = c == Class::RegionalIndicator && !self.odd_regional;
        self.previous = Some(left);
    }

    // LB4–LB31, in precedence order. The numeric and regional-indicator
    // suffixes above avoid rescanning long runs of punctuation and flags.
    fn boundary(
        &self,
        prior: Option<Unit>,
        left: Unit,
        right: Unit,
        next: Option<Unit>,
        following: Option<Unit>,
    ) -> u8 {
        let (a, b) = (left.class, right.class);
        let after = next.map(|u| u.class);
        let before = prior.map(|u| u.class);
        let last = self.non_space.map(|u| u.class);
        if hard(a) {
            return if a == Class::CarriageReturn && b == Class::LineFeed {
                BOUNDARY_GLUE
            } else {
                BOUNDARY_LINE | BOUNDARY_MANDATORY
            };
        }
        if hard(b) || matches!(b, Class::Space | Class::ZWSpace) {
            return BOUNDARY_GLUE;
        }
        if last == Some(Class::ZWSpace) {
            return BOUNDARY_LINE;
        }
        if left.join || a == Class::WordJoiner || b == Class::WordJoiner || a == Class::Glue {
            return BOUNDARY_GLUE;
        }
        if b == Class::Glue
            && !matches!(
                a,
                Class::Space | Class::BreakAfter | Class::Hyphen | Class::UnambiguousHyphen
            )
        {
            return BOUNDARY_GLUE;
        }
        if matches!(
            b,
            Class::ClosePunctuation
                | Class::CloseParenthesis
                | Class::Exclamation
                | Class::BreakSymbols
        ) || last == Some(Class::OpenPunctuation)
            || self.opening_quote
        {
            return BOUNDARY_GLUE;
        }
        if b == Class::Quotation
            && category(right.ch) == Category::FinalPunctuation
            && after.is_none_or(|c| {
                hard(c)
                    || matches!(
                        c,
                        Class::Space
                            | Class::Glue
                            | Class::WordJoiner
                            | Class::ClosePunctuation
                            | Class::Quotation
                            | Class::CloseParenthesis
                            | Class::Exclamation
                            | Class::InfixNumeric
                            | Class::BreakSymbols
                            | Class::ZWSpace
                    )
            })
        {
            return BOUNDARY_GLUE;
        }
        if b == Class::InfixNumeric {
            return if a == Class::Space && after == Some(Class::Numeric) {
                BOUNDARY_LINE
            } else {
                BOUNDARY_GLUE
            };
        }
        if b == Class::Nonstarter
            && matches!(
                last,
                Some(Class::ClosePunctuation | Class::CloseParenthesis)
            )
            || b == Class::BreakBoth && last == Some(Class::BreakBoth)
        {
            return BOUNDARY_GLUE;
        }
        if a == Class::Space {
            return BOUNDARY_LINE;
        }

        // LB19 and LB19a allow initial and final quotes in an East Asian context.
        if b == Class::Quotation
            && (category(right.ch) != Category::InitialPunctuation
                || !east(left)
                || !next.is_some_and(east))
            || a == Class::Quotation
                && (category(left.ch) != Category::FinalPunctuation
                    || !east(right)
                    || !prior.is_some_and(east))
        {
            return BOUNDARY_GLUE;
        }
        if a == Class::ContingentBreak || b == Class::ContingentBreak {
            return BOUNDARY_LINE;
        }
        if matches!(a, Class::Hyphen | Class::UnambiguousHyphen)
            && (alphabetic(b)
                && before.is_none_or(|c| {
                    hard(c)
                        || matches!(
                            c,
                            Class::Space | Class::ZWSpace | Class::ContingentBreak | Class::Glue
                        )
                })
                || before == Some(Class::HebrewLetter) && b != Class::HebrewLetter)
        {
            return 0;
        }
        if matches!(
            b,
            Class::BreakAfter
                | Class::UnambiguousHyphen
                | Class::Hyphen
                | Class::Nonstarter
                | Class::Inseparable
        ) || a == Class::BreakBefore
        {
            return BOUNDARY_GLUE;
        }
        if a == Class::BreakSymbols && b == Class::HebrewLetter {
            return 0;
        }

        // Letters, affixes and numeric expressions, including parenthesized numbers.
        if alphabetic(a) && (b == Class::Numeric || affix(b) || alphabetic(b))
            || alphabetic(b) && (a == Class::Numeric || affix(a) || a == Class::InfixNumeric)
            || a == Class::PrefixNumeric
                && matches!(b, Class::Ideographic | Class::EBase | Class::EModifier)
            || b == Class::PostfixNumeric
                && matches!(a, Class::Ideographic | Class::EBase | Class::EModifier)
        {
            return 0;
        }
        if (self.number || self.closed_number) && affix(b)
            || affix(a)
                && b == Class::OpenPunctuation
                && (after == Some(Class::Numeric)
                    || after == Some(Class::InfixNumeric)
                        && following.is_some_and(|u| u.class == Class::Numeric))
            || b == Class::Numeric
                && (self.number || affix(a) || matches!(a, Class::Hyphen | Class::InfixNumeric))
        {
            return 0;
        }
        if a == Class::JL && matches!(b, Class::JL | Class::JV | Class::H2 | Class::H3)
            || matches!(a, Class::JV | Class::H2) && matches!(b, Class::JV | Class::JT)
            || matches!(a, Class::JT | Class::H3) && b == Class::JT
        {
            return BOUNDARY_GLUE;
        }
        if hangul(a) && b == Class::PostfixNumeric || a == Class::PrefixNumeric && hangul(b) {
            return 0;
        }
        if a == Class::AksaraPrebase && syllable(right)
            || syllable(left)
                && (matches!(b, Class::ViramaFinal | Class::Virama)
                    || syllable(right) && after == Some(Class::ViramaFinal))
            || a == Class::Virama
                && prior.is_some_and(syllable)
                && (b == Class::Aksara || right.ch == '◌')
        {
            return BOUNDARY_GLUE;
        }
        if b == Class::OpenPunctuation && !east(right) && (alphabetic(a) || a == Class::Numeric)
            || a == Class::CloseParenthesis && !east(left) && (alphabetic(b) || b == Class::Numeric)
        {
            return 0;
        }
        if self.odd_regional && b == Class::RegionalIndicator {
            return BOUNDARY_GLUE;
        }
        if b == Class::EModifier
            && (a == Class::EBase
                || category(left.ch) == Category::Unassigned
                    && CodePointSetData::new::<ExtendedPictographic>().contains(left.ch))
        {
            return BOUNDARY_GLUE;
        }
        BOUNDARY_LINE
    }
}

pub(super) fn mark(text: &str, map: &mut [u8]) {
    // LB9 keeps a mark on its base, also where graphemes are separate.
    let mut base = false;
    for (index, ch) in text.char_indices() {
        let class = class(ch);
        if base && combining(class) {
            if map[index] & BOUNDARY_GRAPHEME != 0 {
                map[index] |= BOUNDARY_GLUE;
            }
        } else {
            base = !hard(class) && !matches!(class, Class::Space | Class::ZWSpace);
        }
    }
    let mut chars = units(text);
    let Some(mut left) = chars.next() else {
        return;
    };
    let mut right = chars.next();
    let mut next = chars.next();
    let mut history = History::default();
    while let Some(current) = right {
        let following = chars.next();
        let prior = history.previous;
        history.push(left);
        let slot = &mut map[current.index];
        if *slot & BOUNDARY_GRAPHEME != 0 {
            // A zero result forbids an ordinary break but permits
            // emergency wrapping. Structural glue forbids both.
            *slot |= history.boundary(prior, left, current, next, following);
        }
        left = current;
        right = next;
        next = following;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_default_line_breaks_before_grapheme_intersection() {
        let data = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../tests/fixtures/unicode/LineBreakTest.txt"),
        )
        .unwrap();
        let mut count = 0;
        for record in data
            .lines()
            .map(|l| l.split('#').next().unwrap_or_default().trim())
            .filter(|s| !s.is_empty())
        {
            count += 1;
            let mut text = String::new();
            let mut expected = Vec::new();
            for token in record.split_whitespace() {
                match token {
                    "×" => {}
                    "÷" => expected.push(text.len()),
                    hex => {
                        text.push(char::from_u32(u32::from_str_radix(hex, 16).unwrap()).unwrap());
                    }
                }
            }
            let mut map = vec![BOUNDARY_GRAPHEME; text.len() + 1];
            map[text.len()] |= BOUNDARY_LINE;
            mark(&text, &mut map);
            let actual = map
                .iter()
                .enumerate()
                .filter_map(|(i, b)| (b & BOUNDARY_LINE != 0).then_some(i))
                .collect::<Vec<_>>();
            assert_eq!(actual, expected, "{record}");
        }
        assert!(count > 10_000);
    }
}
