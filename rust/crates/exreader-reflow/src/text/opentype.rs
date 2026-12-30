// SPDX-License-Identifier: MIT

//! OpenType lookups in the logical glyph order of the SDK.
//!
//! The C library applies features one after another to the scalars as they
//! were written. Marks keep their order, controls keep their glyphs, and a
//! missing glyph takes part in no substitution. Attachments are resolved when
//! all advances are final. Indic substitutions run within each syllable.

use exreader_core::error::{Control, Error, Limits, Result, Status, check_cancelled};
use exreader_core::text::Direction;
use icu_properties::{CodePointMapData, props::JoiningType};
use skrifa::charmap::MapVariant;
use skrifa::instance::{LocationRef, NormalizedCoord, Size};
use skrifa::{GlyphId, MetadataProvider as _};
use unicode_normalization::char::{canonical_combining_class, decompose_canonical};

use super::{
    FontSet, GLYPH_BOLD, GLYPH_HIDDEN, GLYPH_MISSING, GLYPH_SHAPED, GLYPH_VERTICAL, ShapeOptions,
    ShapedGlyph, SkrifaFontRef, Tag, bidi_mirror, grapheme_indices, hidden, is_selector, ot_tag,
    pixel_metrics::vertical_units, script,
};

mod anchor;
mod indic;

const MAX_CONTEXT: usize = 256;
const MAX_DEPTH: u32 = 16;
const MAX_WORK: usize = 64_000_000;
const DEFAULT_SCRIPT: u32 = ot_tag(b'D', b'F', b'L', b'T');
const ARABIC: u32 = ot_tag(b'a', b'r', b'a', b'b');
const HEBREW: u32 = ot_tag(b'h', b'e', b'b', b'r');
const KHMER: u32 = u32::from_be_bytes(*b"khmr");
const MYANMAR: u32 = u32::from_be_bytes(*b"mymr");
const VARIATIONS: u32 = ot_tag(b'r', b'v', b'r', b'n');
const KERNING: u32 = ot_tag(b'k', b'e', b'r', b'n');
const COLUMN_KERNING: u32 = ot_tag(b'v', b'k', b'r', b'n');
const COLUMN_FORMS: [u32; 2] = [
    ot_tag(b'v', b'r', b't', b'2'),
    ot_tag(b'v', b'e', b'r', b't'),
];

/// Default features with the joining forms which they apply to.
const SUBSTITUTIONS: [(&[u8; 4], u8); 11] = [
    (b"ccmp", 0),
    (b"locl", 0),
    (b"isol", ISOLATED),
    (b"fina", FINAL),
    (b"medi", MEDIAL),
    (b"init", INITIAL),
    (b"rlig", 0),
    (b"rclt", 0),
    (b"calt", 0),
    (b"liga", 0),
    (b"clig", 0),
];
const POSITIONS: [(&[u8; 4], u8); 8] = [
    (b"curs", 0),
    (b"kern", 0),
    (b"dist", 0),
    (b"abvm", 0),
    (b"blwm", 0),
    (b"mark", 0),
    (b"mkmk", 0),
    (b"vkrn", 0),
];

const ISOLATED: u8 = 1;
const INITIAL: u8 = 2;
const MEDIAL: u8 = 4;
const FINAL: u8 = 8;

const RIGHT_TO_LEFT: usize = 1;
const USE_FILTERING_SET: usize = 16;
const MARK: usize = 3;

/// Whether the lookups of a run are applied here. Zero is common text.
pub(super) fn supports(script: u32) -> bool {
    match &script.to_be_bytes() {
        b"\0\0\0\0" | b"arab" | b"armn" | b"bopo" | b"cyrl" | b"geor" | b"grek" | b"hani"
        | b"hebr" | b"kana" | b"lao " | b"latn" | b"thai" | b"sinh" | b"tibt" | b"khmr"
        | b"mymr" | b"hang" | b"mym2" | b"math" | b"dflt" | b"DFLT" | b"ethi" | b"syrc"
        | b"thaa" | b"nko " | b"phag" | b"ogam" => true,
        _ => indic::Model::for_script(script).is_some(),
    }
}

/// Whether a run is right-to-left unless its direction is given.
fn leftward(script: u32, direction: Direction) -> bool {
    match direction {
        Direction::Rtl => true,
        Direction::Ltr => false,
        Direction::Auto => matches!(script, ARABIC | HEBREW),
    }
}

enum Fault {
    Table,
    Limit,
    Cancelled,
}

impl From<Fault> for Error {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Table => Self::new(Status::Font, "Invalid or unsupported OpenType data"),
            Fault::Limit => Self::limit("OpenType shaping work limit exceeded"),
            Fault::Cancelled => Self::cancelled(),
        }
    }
}

type Read<T> = std::result::Result<T, Fault>;

/// A table from one of its offsets to the end of the data.
#[derive(Clone, Copy)]
struct View<'a>(&'a [u8]);

impl View<'_> {
    fn word(self, at: usize) -> Read<usize> {
        let bytes = self.0.get(at..).and_then(<[u8]>::first_chunk);
        bytes.map_or(Err(Fault::Table), |b| Ok(u16::from_be_bytes(*b).into()))
    }

    fn signed(self, at: usize) -> Read<i32> {
        Ok(i32::from((self.word(at)? as u16).cast_signed()))
    }

    fn glyph(self, at: usize) -> Read<u32> {
        Ok(self.word(at)? as u32)
    }

    fn small(self, at: usize) -> Read<i32> {
        let byte = self.0.get(at).ok_or(Fault::Table)?;
        Ok(i32::from(byte.cast_signed()))
    }

    fn long(self, at: usize) -> Read<u32> {
        let bytes = self.0.get(at..).and_then(<[u8]>::first_chunk);
        bytes.map_or(Err(Fault::Table), |b| Ok(u32::from_be_bytes(*b)))
    }

    fn at(self, offset: usize) -> Read<Self> {
        self.0.get(offset..).map(Self).ok_or(Fault::Table)
    }

    /// Follow the offset in a field, which may be zero.
    fn optional(self, field: usize) -> Read<Option<Self>> {
        match self.word(field)? {
            0 => Ok(None),
            offset => self.at(offset).map(Some),
        }
    }

    fn required(self, field: usize) -> Read<Self> {
        self.optional(field)?.ok_or(Fault::Table)
    }

    fn required_long(self, field: usize) -> Read<Self> {
        match self.long(field)? {
            0 => Err(Fault::Table),
            offset => self.at(offset as usize),
        }
    }

    /// Check that an array lies inside the data.
    fn array(self, at: usize, count: usize, size: usize) -> Read<()> {
        let end = count.checked_mul(size).and_then(|n| n.checked_add(at));
        end.filter(|&end| end <= self.0.len())
            .map_or(Err(Fault::Table), |_| Ok(()))
    }

    /// Read the count in front of an array and move the field behind it.
    /// `inner` of the counted entries are not stored.
    fn counted(self, field: &mut usize, inner: usize) -> Read<(usize, usize)> {
        let count = self.word(*field)?;
        let first = *field + 2;
        let stored = count.checked_sub(inner).ok_or(Fault::Table)?;
        self.array(first, stored, 2)?;
        *field = first + stored * 2;
        Ok((count, first))
    }

    /// Index of a glyph in a coverage table.
    fn covers(self, glyph: u32) -> Read<Option<usize>> {
        let size = match self.word(0)? {
            1 => 2,
            2 => 6,
            _ => return Err(Fault::Table),
        };
        let (mut low, mut high) = (0, self.word(2)?);
        self.array(4, high, size)?;
        while low < high {
            let middle = low.midpoint(high);
            let at = 4 + middle * size;
            let first = self.glyph(at)?;
            let last = if size == 2 {
                first
            } else {
                self.glyph(at + 2)?
            };
            if last < first {
                return Err(Fault::Table);
            }
            if glyph < first {
                high = middle;
            } else if glyph > last {
                low = middle + 1;
            } else if size == 2 {
                return Ok(Some(middle));
            } else {
                return Ok(Some(self.word(at + 4)? + (glyph - first) as usize));
            }
        }
        Ok(None)
    }

    /// Class of a glyph in a class definition.
    fn class(self, glyph: u32) -> Read<usize> {
        match self.word(0)? {
            1 => {
                let (first, count) = (self.glyph(2)?, self.word(4)?);
                self.array(6, count, 2)?;
                match glyph.checked_sub(first).map(|i| i as usize) {
                    Some(i) if i < count => self.word(6 + i * 2),
                    _ => Ok(0),
                }
            }
            2 => {
                let (mut low, mut high) = (0, self.word(2)?);
                self.array(4, high, 6)?;
                while low < high {
                    let middle = low.midpoint(high);
                    let at = 4 + middle * 6;
                    let (first, last) = (self.glyph(at)?, self.glyph(at + 2)?);
                    if first > last {
                        return Err(Fault::Table);
                    }
                    if glyph < first {
                        high = middle;
                    } else if glyph > last {
                        low = middle + 1;
                    } else {
                        return self.word(at + 4);
                    }
                }
                Ok(0)
            }
            _ => Err(Fault::Table),
        }
    }

    /// Find a tag in a counted list of records with 16-bit offsets.
    fn tagged(self, field: usize, tag: u32) -> Read<Option<Self>> {
        let count = self.word(field)?;
        self.array(field + 2, count, 6)?;
        for record in (0..count).map(|i| field + 2 + i * 6) {
            if self.long(record)? == tag {
                return self.required(record + 4).map(Some);
            }
        }
        Ok(None)
    }
}

/// Glyphs which can start a lookup, as three sets of their low bits. Most
/// lookups leave a run alone, and this tells without reading their tables.
#[derive(Clone, Copy, Default)]
struct Digest([u64; 3]);

impl Digest {
    const SHIFTS: [u32; 3] = [0, 4, 9];

    fn add(&mut self, first: u32, last: u32) {
        for (mask, shift) in self.0.iter_mut().zip(Self::SHIFTS) {
            let (first, last) = (first >> shift, last >> shift);
            for bit in first..=last.min(first.saturating_add(63)) {
                *mask |= 1 << (bit & 63);
            }
        }
    }

    fn may_have(self, glyph: u32) -> bool {
        let mut masks = self.0.iter().zip(Self::SHIFTS);
        masks.all(|(mask, shift)| mask >> ((glyph >> shift) & 63) & 1 != 0)
    }

    fn of(lookup: View<'_>, positioning: bool) -> Read<Self> {
        let extension = if positioning { 9 } else { 7 };
        let mut digest = Self::default();
        for i in 0..lookup.word(4)? {
            let mut kind = lookup.word(0)?;
            let mut sub = lookup.required(6 + i * 2)?;
            if kind == extension {
                kind = sub.word(2)?;
                sub = sub.at(sub.long(4)? as usize)?;
            }
            // Contexts of the third format cover each of their glyphs apart.
            let context = extension - kind.min(extension);
            let field = match (context, sub.word(0)?) {
                (2, 3) => 6,
                (1, 3) => 6 + sub.word(2)? * 2,
                _ => 2,
            };
            let coverage = sub.required(field)?;
            let format = coverage.word(0)?;
            for i in 0..coverage.word(2)? {
                let (first, last) = match format {
                    1 => (4 + i * 2, 4 + i * 2),
                    2 => (4 + i * 6, 6 + i * 6),
                    _ => return Err(Fault::Table),
                };
                digest.add(coverage.glyph(first)?, coverage.glyph(last)?);
            }
        }
        Ok(digest)
    }
}

/// Digests of the lookups for substitution and positioning.
pub(super) struct Digests {
    lookups: [Vec<Digest>; 2],
    /// Marks attach to the components of ligatures.
    pub(super) components: bool,
}

impl Digests {
    pub(super) fn new(font: &SkrifaFontRef<'_>) -> Self {
        let list = |tag| table(font, tag).and_then(|table| table.required(8).ok());
        let lookups = [(*b"GSUB", false), (*b"GPOS", true)].map(|(tag, positioning)| {
            let Some(list) = list(tag) else {
                return Vec::new();
            };
            // Damaged lookups are read again to report them.
            let digest = |i| {
                let lookup = list.required(2 + i * 2)?;
                Digest::of(lookup, positioning)
            };
            (0..list.word(0).unwrap_or(0))
                .map(|i| digest(i).unwrap_or(Digest([u64::MAX; 3])))
                .collect()
        });
        let attaches = |list: View<'_>, i| {
            let lookup = list.required(2 + i * 2)?;
            Ok::<_, Fault>(match lookup.word(0)? {
                9 if lookup.word(4)? != 0 => lookup.required(6)?.word(2)? == 5,
                kind => kind == 5,
            })
        };
        let components = list(*b"GPOS").is_some_and(|list| {
            (0..list.word(0).unwrap_or(0)).any(|i| attaches(list, i).unwrap_or(true))
        });
        Self {
            lookups,
            components,
        }
    }
}

/// Flags of a lookup and its mark filtering set.
#[derive(Clone, Copy)]
struct Filter {
    flags: usize,
    set: usize,
}

/// What a neighbouring glyph must be.
#[derive(Clone, Copy)]
enum Want<'a> {
    Glyph(u32),
    Class(View<'a>, usize),
    Covered(View<'a>),
}

impl Want<'_> {
    fn matches(self, glyph: u32) -> Read<bool> {
        match self {
            Self::Glyph(id) => Ok(glyph == id),
            Self::Class(classes, class) => Ok(classes.class(glyph)? == class),
            Self::Covered(coverage) => Ok(coverage.covers(glyph)?.is_some()),
        }
    }
}

/// How a context names the glyphs of a sequence.
#[derive(Clone, Copy)]
enum Sequence<'a> {
    Glyphs,
    Classes(View<'a>),
    Coverages,
}

impl<'a> Sequence<'a> {
    fn want(self, table: View<'a>, at: usize) -> Read<Want<'a>> {
        Ok(match self {
            Self::Glyphs => Want::Glyph(table.glyph(at)?),
            Self::Classes(classes) => Want::Class(classes, table.word(at)?),
            Self::Coverages => Want::Covered(table.required(at)?),
        })
    }
}

/// Anchors of a glyph which follows another one, in pixels.
#[derive(Clone, Copy)]
struct Link {
    parent: usize,
    delta: [f32; 2],
    horizontal: bool,
}

#[derive(Clone, Copy)]
struct Item {
    start: usize,
    end: usize,
    scalar: char,
    glyph: u32,
    hidden: bool,
    transparent: bool,
    form: u8,
    role: indic::Role,
    ligature: u32,
    component: usize,
    advance: [f32; 2],
    offset: [f32; 2],
    link: Option<Link>,
    /// The nearest visible glyph in front, and the nearest which is no mark.
    before: [Option<usize>; 2],
    /// Where another shaper has drawn the glyph in a horizontal run.
    drawn: Option<[f32; 2]>,
    /// Class of the glyph once it is final.
    class: Option<usize>,
}

impl Item {
    fn new(start: usize, end: usize, scalar: char, glyph: u32) -> Self {
        Self {
            start,
            end,
            scalar,
            glyph,
            hidden: false,
            transparent: false,
            form: 0,
            role: indic::Role::default(),
            ligature: 0,
            component: 0,
            advance: [0.; 2],
            offset: [0.; 2],
            link: None,
            before: [None; 2],
            drawn: None,
            class: None,
        }
    }
}

/// The parts of a face which positioning needs.
#[derive(Clone, Copy)]
struct Scale<'a> {
    pixels: f32,
    ppem: usize,
    coords: &'a [i16],
}

struct Run<'a> {
    items: Vec<Item>,
    glyphs: u32,
    fonts: &'a FontSet,
    font_index: usize,
    size: f32,
    gdef: Option<View<'a>>,
    lookups: View<'a>,
    digests: &'a Digests,
    substitutions: Option<View<'a>>,
    positioning: bool,
    indic: Option<indic::Model>,
    per_syllable: bool,
    probing: bool,
    rtl: bool,
    scale: Scale<'a>,
    ligatures: u32,
    /// Where the next application of the same lookup starts.
    next: usize,
    work: usize,
    poll: usize,
    control: Option<&'a Control<'a>>,
}

impl<'a> Run<'a> {
    fn new(
        fonts: &'a FontSet,
        font_index: usize,
        font: &SkrifaFontRef<'a>,
        script: u32,
        options: &ShapeOptions<'a>,
        items: Vec<Item>,
    ) -> Read<Self> {
        let face = &fonts.faces[font_index];
        let gdef = table(font, *b"GDEF");
        if let Some(gdef) = gdef
            && (gdef.word(0)? != 1 || gdef.word(2)? > 3)
        {
            return Err(Fault::Table);
        }
        Ok(Self {
            items,
            glyphs: table(font, *b"maxp").map_or(Ok(0), |maxp| maxp.glyph(4))?,
            fonts,
            font_index,
            size: options.font_size,
            gdef,
            lookups: View(&[]),
            digests: face.digests.get_or_init(|| Digests::new(font)),
            substitutions: None,
            positioning: false,
            indic: None,
            per_syllable: false,
            probing: false,
            rtl: leftward(script, options.direction),
            scale: Scale {
                pixels: options.font_size / face.metrics.units_per_em.max(1.),
                ppem: options.font_size.round().max(1.) as usize,
                coords: &face.norm_coords,
            },
            ligatures: 0,
            next: 0,
            work: 0,
            poll: 0,
            control: options.control,
        })
    }

    fn charge(&mut self, amount: usize) -> Read<()> {
        self.work = self.work.saturating_add(amount);
        if self.work > MAX_WORK {
            return Err(Fault::Limit);
        }
        if self.work >= self.poll {
            check_cancelled(self.control).map_err(|_| Fault::Cancelled)?;
            self.poll = self.work + 1024;
        }
        Ok(())
    }

    fn class(&self, at: usize) -> Read<usize> {
        let item = &self.items[at];
        if let Some(class) = item.class {
            return Ok(class);
        }
        let classes = self.gdef.map(|gdef| gdef.optional(4)).transpose()?;
        let class = match classes.flatten() {
            Some(classes) => classes.class(item.glyph)?,
            None => 0,
        };
        Ok(if class == 0 && item.transparent {
            MARK
        } else {
            class
        })
    }

    /// Whether the flags of a lookup leave out a glyph.
    fn filtered(&self, at: usize, filter: Filter) -> Read<bool> {
        // RightToLeft alone filters no glyphs.
        if filter.flags & 0xff1e == 0 {
            return Ok(false);
        }
        let class = self.class(at)?;
        if (1..=MARK).contains(&class) && filter.flags & (1 << class) != 0 {
            return Ok(true);
        }
        if class != MARK || filter.flags & 0xff10 == 0 {
            return Ok(false);
        }
        let gdef = self.gdef.ok_or(Fault::Table)?;
        let glyph = self.items[at].glyph;
        if filter.flags & USE_FILTERING_SET != 0 {
            if gdef.word(0)? != 1 || gdef.word(2)? < 2 {
                return Err(Fault::Table);
            }
            let sets = gdef.required(12)?;
            let count = sets.word(2)?;
            if sets.word(0)? != 1 || filter.set >= count {
                return Err(Fault::Table);
            }
            let set = sets.at(sets.long(4 + filter.set * 4)? as usize)?;
            return Ok(set.covers(glyph)?.is_none());
        }
        let class = match gdef.optional(10)? {
            Some(classes) => classes.class(glyph)?,
            None => 0,
        };
        Ok(class != filter.flags >> 8)
    }

    /// A non-joiner separates its neighbours. Indic substitutions also
    /// require a joiner to match explicitly before crossing it.
    fn passes(&self, at: usize) -> bool {
        let item = &self.items[at];
        item.hidden
            && item.scalar != '\u{200c}'
            && !(self.indic.is_some() && !self.positioning && item.scalar == '\u{200d}')
    }

    fn step(&self, at: usize, forward: bool) -> Option<usize> {
        let next = if forward { at + 1 } else { at.checked_sub(1)? };
        let item = self.items.get(next)?;
        (!self.per_syllable || item.role.syllable == self.items[at].role.syllable).then_some(next)
    }

    /// The glyph behind `at` which a lookup sees.
    fn following(&mut self, mut at: usize, filter: Filter) -> Read<Option<usize>> {
        while let Some(next) = self.step(at, true) {
            self.charge(1)?;
            at = next;
            if !self.passes(at) && !self.filtered(at, filter)? {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }

    /// The next glyph of a sequence. A control can be a component itself, and
    /// is skipped only if it does not match.
    fn matching(
        &mut self,
        mut at: usize,
        forward: bool,
        filter: Filter,
        want: Want<'a>,
    ) -> Read<Option<usize>> {
        while let Some(next) = self.step(at, forward) {
            self.charge(1)?;
            at = next;
            if self.filtered(at, filter)? {
                continue;
            }
            let item = &self.items[at];
            if want.matches(item.glyph)? && (!item.hidden || (!self.positioning && item.glyph != 0))
            {
                return Ok(Some(at));
            }
            if !self.passes(at) {
                return Ok(None);
            }
        }
        Ok(None)
    }

    /// Match the stored part of a sequence behind or in front of `at`.
    fn sequence(
        &mut self,
        mut at: usize,
        forward: bool,
        filter: Filter,
        (table, sequence): (View<'a>, Sequence<'a>),
        (count, first): (usize, usize),
        mut found: impl FnMut(usize),
    ) -> Read<Option<usize>> {
        for i in 0..count {
            let want = sequence.want(table, first + i * 2)?;
            let Some(next) = self.matching(at, forward, filter, want)? else {
                return Ok(None);
            };
            found(next);
            at = next;
        }
        Ok(Some(at))
    }

    fn context(
        &mut self,
        sub: View<'a>,
        chained: bool,
        at: usize,
        filter: Filter,
        value: u32,
        depth: u32,
    ) -> Read<bool> {
        let glyph = self.items[at].glyph;
        let format = sub.word(0)?;
        if format == 3 {
            let mut field = 2;
            let mut arrays = [(0, 0); 3];
            if chained {
                arrays[0] = sub.counted(&mut field, 0)?;
            }
            // Without chaining the number of actions precedes the coverages.
            let actions = if chained { 0 } else { sub.word(4)? };
            let input = if chained {
                sub.counted(&mut field, 0)?
            } else {
                let count = sub.word(2)?;
                sub.array(6, count, 2)?;
                field = 6 + count * 2;
                (count, 6)
            };
            let actions = if chained {
                arrays[2] = sub.counted(&mut field, 0)?;
                field += 2;
                sub.word(field - 2)?
            } else {
                actions
            };
            if input.0 == 0 || input.0 > MAX_CONTEXT {
                return Err(if input.0 == 0 {
                    Fault::Table
                } else {
                    Fault::Limit
                });
            }
            if sub.required(input.1)?.covers(glyph)?.is_none() {
                return Ok(false);
            }
            arrays[1] = (input.0 - 1, input.1 + 2);
            let names = [Sequence::Coverages; 3];
            return match self.rule(sub, names, arrays, at, filter)? {
                Some(positions) => {
                    self.act(sub, field, actions, positions, value, depth)?;
                    Ok(true)
                }
                None => Ok(false),
            };
        }
        if format != 1 && format != 2 {
            return Err(Fault::Table);
        }
        let Some(covered) = sub.required(2)?.covers(glyph)? else {
            return Ok(false);
        };
        let mut names = [Sequence::Glyphs; 3];
        let mut field = 4;
        let mut set = covered;
        if format == 2 {
            if chained {
                for (i, name) in names.iter_mut().enumerate() {
                    *name = Sequence::Classes(sub.required(4 + i * 2)?);
                }
                field = 10;
            } else {
                names[1] = Sequence::Classes(sub.required(4)?);
                field = 6;
            }
            if let Sequence::Classes(classes) = names[1] {
                set = classes.class(glyph)?;
            }
        }
        let count = sub.word(field)?;
        sub.array(field + 2, count, 2)?;
        if set >= count {
            return Ok(false);
        }
        let Some(rules) = sub.optional(field + 2 + set * 2)? else {
            return Ok(false);
        };
        let count = rules.word(0)?;
        rules.array(2, count, 2)?;
        for i in 0..count {
            let rule = rules.required(2 + i * 2)?;
            self.charge(1)?;
            let mut field = 0;
            let mut arrays = [(0, 0); 3];
            let actions;
            if chained {
                arrays[0] = rule.counted(&mut field, 0)?;
                arrays[1] = rule.counted(&mut field, 1)?;
                arrays[2] = rule.counted(&mut field, 0)?;
                actions = rule.word(field)?;
                field += 2;
            } else {
                let count = rule.word(0)?;
                let stored = count.checked_sub(1).ok_or(Fault::Table)?;
                rule.array(4, stored, 2)?;
                arrays[1] = (count, 4);
                actions = rule.word(2)?;
                field = 4 + stored * 2;
            }
            if arrays[1].0 > MAX_CONTEXT {
                return Err(Fault::Limit);
            }
            arrays[1].0 -= 1;
            if let Some(positions) = self.rule(rule, names, arrays, at, filter)? {
                self.act(rule, field, actions, positions, value, depth)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Positions of the input glyphs if all glyphs around them match as well.
    fn rule(
        &mut self,
        table: View<'a>,
        names: [Sequence<'a>; 3],
        [back, input, ahead]: [(usize, usize); 3],
        at: usize,
        filter: Filter,
    ) -> Read<Option<Vec<usize>>> {
        let before = (table, names[0]);
        if (self.sequence(at, false, filter, before, back, |_| ())?).is_none() {
            return Ok(None);
        }
        let mut positions = vec![at];
        let own = (table, names[1]);
        let last = self.sequence(at, true, filter, own, input, |at| positions.push(at))?;
        let Some(last) = last else {
            return Ok(None);
        };
        let after = (table, names[2]);
        let end = self.sequence(last, true, filter, after, ahead, |_| ())?;
        Ok(end.map(|_| positions))
    }

    /// Apply the nested lookups of a context.
    fn act(
        &mut self,
        table: View<'a>,
        first: usize,
        actions: usize,
        mut positions: Vec<usize>,
        value: u32,
        depth: u32,
    ) -> Read<()> {
        table.array(first, actions, 4)?;
        let start = positions[0];
        let mut end = positions[positions.len() - 1] + 1;
        for record in (0..actions).map(|i| first + i * 4) {
            let (index, nested) = (table.word(record)?, table.word(record + 2)?);
            let at = *positions.get(index).ok_or(Fault::Table)?;
            let old = self.items.len();
            if at >= old {
                continue;
            }
            self.lookup(nested, at, 0, value, depth + 1)?;
            let new = self.items.len();
            if new >= old {
                end += new - old;
                for later in &mut positions[index + 1..] {
                    *later += new - old;
                }
            } else {
                let removed = old - new;
                end = if end > removed { end - removed } else { start };
                for later in &mut positions[index + 1..] {
                    *later = later.checked_sub(removed).unwrap_or(*later);
                }
            }
        }
        self.next = end.min(self.items.len());
        Ok(())
    }

    fn replace(&mut self, at: usize, glyph: u32) -> Read<()> {
        if glyph >= self.glyphs {
            return Err(Fault::Table);
        }
        self.items[at].glyph = glyph;
        Ok(())
    }

    fn substitute(
        &mut self,
        sub: View<'a>,
        kind: usize,
        at: usize,
        filter: Filter,
        value: u32,
        depth: u32,
    ) -> Read<bool> {
        if kind == 5 || kind == 6 {
            return self.context(sub, kind == 6, at, filter, value, depth);
        }
        let format = sub.word(0)?;
        if kind == 7 {
            let inner = sub.word(2)?;
            if format != 1 || inner == 0 || inner > 8 || inner == 7 || depth >= MAX_DEPTH {
                return Err(Fault::Table);
            }
            let sub = sub.at(sub.long(4)? as usize)?;
            return self.substitute(sub, inner, at, filter, value, depth + 1);
        }
        let glyph = self.items[at].glyph;
        let Some(covered) = sub.required(2)?.covers(glyph)? else {
            return Ok(false);
        };
        if kind == 1 && format == 1 {
            let replacement = glyph.wrapping_add(sub.signed(4)? as u32) & 0xffff;
            self.replace(at, replacement)?;
            return Ok(true);
        }
        if kind == 8 && format == 1 {
            return self.reverse(sub, covered, at, filter);
        }
        if format != if kind == 1 { 2 } else { 1 } {
            return Err(Fault::Table);
        }
        let count = sub.word(4)?;
        sub.array(6, count, 2)?;
        if covered >= count {
            return Err(Fault::Table);
        }
        let field = 6 + covered * 2;
        match kind {
            1 => {
                self.replace(at, sub.glyph(field)?)?;
                Ok(true)
            }
            2 => {
                let sequence = sub.required(field)?;
                let count = sequence.word(0)?;
                sequence.array(2, count, 2)?;
                // The sequence replaces the current glyph. Only the suffix
                // after that glyph has to move, even for an empty sequence.
                let new_len = self.items.len() - 1 + count;
                self.charge(new_len - at)?;
                if new_len > Limits::MAX_ITEMS || (self.probing && new_len > MAX_CONTEXT) {
                    return Err(Fault::Limit);
                }
                let original = self.items[at];
                self.items
                    .splice(at..=at, std::iter::repeat_n(original, count));
                self.next = at + count;
                for i in 0..count {
                    self.replace(at + i, sequence.glyph(2 + i * 2)?)?;
                    self.items[at + i].role.ligated = false;
                }
                Ok(true)
            }
            3 => {
                let set = sub.required(field)?;
                let count = set.word(0)?;
                set.array(2, count, 2)?;
                if value == 0 || value as usize > count {
                    return Ok(false);
                }
                self.replace(at, set.glyph(value as usize * 2)?)?;
                Ok(true)
            }
            4 => self.ligate(sub.required(field)?, at, filter),
            _ => Err(Fault::Table),
        }
    }

    fn reverse(&mut self, sub: View<'a>, covered: usize, at: usize, filter: Filter) -> Read<bool> {
        let mut field = 4;
        let table = (sub, Sequence::Coverages);
        for forward in [false, true] {
            let array = sub.counted(&mut field, 0)?;
            if (self.sequence(at, forward, filter, table, array, |_| ())?).is_none() {
                return Ok(false);
            }
        }
        let (count, first) = sub.counted(&mut field, 0)?;
        if covered >= count {
            return Err(Fault::Table);
        }
        self.replace(at, sub.glyph(first + covered * 2)?)?;
        Ok(true)
    }

    fn ligate(&mut self, set: View<'a>, at: usize, filter: Filter) -> Read<bool> {
        let count = set.word(0)?;
        set.array(2, count, 2)?;
        for i in 0..count {
            let table = set.required(2 + i * 2)?;
            let components = table.word(2)?;
            if components == 0 || components > MAX_CONTEXT {
                return Err(if components == 0 {
                    Fault::Table
                } else {
                    Fault::Limit
                });
            }
            table.array(4, components - 1, 2)?;
            // Most candidates fail at once and need no list of positions.
            let mut positions = Vec::new();
            let glyphs = (table, Sequence::Glyphs);
            let rest = (components - 1, 4);
            let last = self.sequence(at, true, filter, glyphs, rest, |at| positions.push(at))?;
            let Some(last) = last else {
                continue;
            };
            self.replace(at, table.glyph(0)?)?;
            self.charge(self.items.len() - at)?;
            self.join(at, last, &positions);
            return Ok(true);
        }
        Ok(false)
    }

    /// Remove the later components of a ligature. Marks between and behind
    /// them remember their component and share the source of the ligature.
    fn join(&mut self, at: usize, last: usize, positions: &[usize]) {
        let end = self.items[last].end;
        self.ligatures += 1;
        let ligature = self.ligatures;
        let visible = positions.iter().any(|&at| !self.items[at].hidden);
        let first = &mut self.items[at];
        first.hidden &= !visible;
        first.end = end;
        first.ligature = ligature;
        first.role.ligated = true;
        first.component = positions.len() + 1;
        let start = first.start;
        let mut component = 0;
        let mut write = at + 1;
        for i in at + 1..=last {
            if positions.get(component) == Some(&i) {
                if self.indic.is_some() {
                    let role = self.items[i].role;
                    self.items[at].role.absorb(role);
                }
                component += 1;
                continue;
            }
            self.items[write] = Item {
                start,
                end,
                ligature,
                component,
                ..self.items[i]
            };
            write += 1;
        }
        self.items.drain(write..=last);
        // The last grapheme can go on behind the final component.
        let rest = self.items[write..].iter_mut();
        for item in rest.take_while(|item| item.start < end) {
            (item.start, item.end) = (start, end);
            (item.ligature, item.component) = (ligature, component);
        }
    }

    fn position(
        &mut self,
        sub: View<'a>,
        kind: usize,
        at: usize,
        filter: Filter,
        value: u32,
        depth: u32,
    ) -> Read<bool> {
        if kind == 7 || kind == 8 {
            return self.context(sub, kind == 8, at, filter, value, depth);
        }
        let format = sub.word(0)?;
        if kind == 9 {
            let inner = sub.word(2)?;
            if format != 1 || inner == 0 || inner > 8 || depth >= MAX_DEPTH {
                return Err(Fault::Table);
            }
            let sub = sub.at(sub.long(4)? as usize)?;
            return self.position(sub, inner, at, filter, value, depth + 1);
        }
        let Some(covered) = sub.required(2)?.covers(self.items[at].glyph)? else {
            return Ok(false);
        };
        match (kind, format) {
            (1, 1 | 2) => {
                let values = sub.word(4)?;
                let mut record = 6;
                if format == 2 {
                    let count = sub.word(6)?;
                    sub.array(8, count, value_size(values))?;
                    if covered >= count {
                        return Err(Fault::Table);
                    }
                    record = 8 + covered * value_size(values);
                }
                let (values, _) = self.values(sub, record, values)?;
                self.adjust(at, values);
                Ok(true)
            }
            (2, 1 | 2) => self.pair(sub, format, covered, at, filter),
            (3, 1) => self.connect(sub, covered, at, filter),
            (4..=6, 1) => self.attach(sub, kind, covered, at),
            _ => Err(Fault::Table),
        }
    }

    fn pair(
        &mut self,
        sub: View<'a>,
        format: usize,
        covered: usize,
        at: usize,
        filter: Filter,
    ) -> Read<bool> {
        let formats = [sub.word(4)?, sub.word(6)?];
        let width = value_size(formats[0]) + value_size(formats[1]);
        let Some(other) = self.following(at, filter)? else {
            return Ok(false);
        };
        let glyph = self.items[other].glyph;
        let (origin, record) = if format == 1 {
            let count = sub.word(8)?;
            sub.array(10, count, 2)?;
            if covered >= count {
                return Err(Fault::Table);
            }
            let set = sub.required(10 + covered * 2)?;
            let (mut low, mut high) = (0, set.word(0)?);
            set.array(2, high, width + 2)?;
            let count = high;
            while low < high {
                let middle = low.midpoint(high);
                if set.glyph(2 + middle * (width + 2))? < glyph {
                    low = middle + 1;
                } else {
                    high = middle;
                }
            }
            let record = 2 + low * (width + 2);
            if low == count || set.glyph(record)? != glyph {
                return Ok(false);
            }
            (set, record + 2)
        } else {
            let first = sub.required(8)?.class(self.items[at].glyph)?;
            let second = sub.required(10)?.class(glyph)?;
            let (rows, columns) = (sub.word(12)?, sub.word(14)?);
            if first >= rows || second >= columns {
                return Err(Fault::Table);
            }
            sub.array(16, rows * columns, width)?;
            (sub, 16 + (first * columns + second) * width)
        };
        let (first, record) = self.values(origin, record, formats[0])?;
        let (second, _) = self.values(origin, record, formats[1])?;
        self.adjust(at, first);
        self.adjust(other, second);
        if formats[1] != 0 {
            self.next = other + 1;
        }
        Ok(true)
    }

    /// Connect the exit anchor of a glyph with the entry of its neighbour in
    /// visual order.
    fn connect(&mut self, sub: View<'a>, covered: usize, at: usize, filter: Filter) -> Read<bool> {
        let count = sub.word(4)?;
        sub.array(6, count, 4)?;
        if covered >= count {
            return Err(Fault::Table);
        }
        let Some(other) = self.following(at, filter)? else {
            return Ok(false);
        };
        let Some(next) = sub.required(2)?.covers(self.items[other].glyph)? else {
            return Ok(false);
        };
        if next >= count {
            return Err(Fault::Table);
        }
        let ((left, exit), (right, entry)) = if self.rtl {
            ((other, next), (at, covered))
        } else {
            ((at, covered), (other, next))
        };
        let left_glyph = self.items[left].glyph;
        let right_glyph = self.items[right].glyph;
        let Some(exit) = self.anchor(sub, 8 + exit * 4, left_glyph)? else {
            return Ok(false);
        };
        let Some(entry) = self.anchor(sub, 6 + entry * 4, right_glyph)? else {
            return Ok(false);
        };
        self.items[left].advance[0] = exit[0] + self.items[left].offset[0];
        let item = &mut self.items[right];
        item.advance[0] -= entry[0] + item.offset[0];
        item.offset[0] = -entry[0];
        let (child, parent, y) = if filter.flags & RIGHT_TO_LEFT != 0 {
            (left, right, entry[1] - exit[1])
        } else {
            (right, left, exit[1] - entry[1])
        };
        self.items[child].offset[1] = 0.;
        self.items[child].link = Some(Link {
            parent,
            delta: [0., y],
            horizontal: false,
        });
        Ok(true)
    }

    fn attach(&mut self, sub: View<'a>, kind: usize, covered: usize, at: usize) -> Read<bool> {
        let classes = sub.word(6)?;
        let marks = sub.required(8)?;
        let mut bases = sub.required(10)?;
        if classes == 0 {
            return Err(Fault::Table);
        }
        let [visible, base] = self.items[at].before;
        let Some(parent) = (if kind == 6 { visible } else { base }) else {
            return Ok(false);
        };
        let Some(index) = sub.required(4)?.covers(self.items[parent].glyph)? else {
            return Ok(false);
        };
        let count = marks.word(0)?;
        marks.array(2, count, 4)?;
        if covered >= count {
            return Err(Fault::Table);
        }
        let class = marks.word(2 + covered * 4)?;
        let count = bases.word(0)?;
        if class >= classes || index >= count {
            return Err(Fault::Table);
        }
        let mut row = index;
        if kind == 5 {
            bases.array(2, count, 2)?;
            bases = bases.required(2 + index * 2)?;
            let components = bases.word(0)?;
            let last = components.checked_sub(1).ok_or(Fault::Table)?;
            bases.array(2, components * classes, 2)?;
            let own = self.items[at].ligature != 0
                && self.items[at].ligature == self.items[parent].ligature;
            row = if own {
                self.items[at].component.min(last)
            } else {
                last
            };
        } else {
            bases.array(2, count * classes, 2)?;
        }
        let mark_glyph = self.items[at].glyph;
        let base_glyph = self.items[parent].glyph;
        let Some(mark) = self.anchor(marks, 4 + covered * 4, mark_glyph)? else {
            return Ok(false);
        };
        let mut base = self.anchor(bases, 2 + (row * classes + class) * 2, base_glyph)?;
        if kind == 5
            && let (Some(own), Some(parent)) = (self.items[at].drawn, self.items[parent].drawn)
        {
            // The other shaper has formed the ligature and knows the component.
            let delta = [own[0] - parent[0], own[1] - parent[1]];
            let distance = |base: [f32; 2]| {
                (base[0] - mark[0] - delta[0]).abs() + (base[1] - mark[1] - delta[1]).abs()
            };
            for row in 0..bases.word(0)? {
                let other = self.anchor(bases, 2 + (row * classes + class) * 2, base_glyph)?;
                base = [base, other]
                    .into_iter()
                    .flatten()
                    .min_by(|a, b| distance(*a).total_cmp(&distance(*b)));
            }
        }
        let Some(base) = base else {
            return Ok(false);
        };
        self.items[at].offset = [0., 0.];
        self.items[at].link = Some(Link {
            parent,
            delta: [base[0] - mark[0], base[1] - mark[1]],
            horizontal: true,
        });
        Ok(true)
    }

    /// The anchor behind the offset in a field, in pixels.
    fn anchor(&mut self, table: View<'a>, field: usize, glyph: u32) -> Read<Option<[f32; 2]>> {
        let Some(anchor) = table.optional(field)? else {
            return Ok(None);
        };
        let format = anchor.word(0)?;
        let mut point = [
            anchor.signed(2)? as f32 * self.scale.pixels,
            anchor.signed(4)? as f32 * self.scale.pixels,
        ];
        match format {
            1 => {}
            2 => {
                let index = anchor.word(6)?;
                if let Some(pos) = self.contour_point(glyph, index)? {
                    point = pos;
                }
            }
            3 => {
                for (axis, value) in point.iter_mut().enumerate() {
                    *value += self.device(anchor, 6 + axis * 2)?;
                }
            }
            _ => return Err(Fault::Table),
        }
        Ok(Some(point))
    }

    fn adjust(&mut self, at: usize, values: [f32; 4]) {
        let item = &mut self.items[at];
        item.offset[0] += values[0];
        item.offset[1] += values[1];
        item.advance[0] += values[2];
        item.advance[1] += values[3];
    }

    /// Placement and advance of a value record, and the end of the record.
    fn values(&mut self, table: View<'a>, mut at: usize, format: usize) -> Read<([f32; 4], usize)> {
        if format & 0xff00 != 0 {
            return Err(Fault::Table);
        }
        table.array(at, 1, value_size(format))?;
        let mut values = [0.; 4];
        for (i, value) in values.iter_mut().enumerate() {
            if format & (1 << i) != 0 {
                *value += table.signed(at)? as f32 * self.scale.pixels;
                at += 2;
            }
        }
        for (i, value) in values.iter_mut().enumerate() {
            if format & (16 << i) != 0 {
                *value += self.device(table, at)?;
                at += 2;
            }
        }
        Ok((values, at))
    }

    /// The correction of a device or variation table, in pixels.
    fn device(&mut self, table: View<'a>, field: usize) -> Read<f32> {
        let Some(table) = table.optional(field)? else {
            return Ok(0.);
        };
        let (first, last, format) = (table.word(0)?, table.word(2)?, table.word(4)?);
        if format == 0x8000 {
            return self.variation(first, last);
        }
        if !(1..=3).contains(&format) || last < first {
            return Err(Fault::Table);
        }
        let bits = 1 << format;
        table.array(6, ((last - first + 1) * bits).div_ceil(16), 2)?;
        let ppem = self.scale.ppem;
        if !(first..=last).contains(&ppem) {
            return Ok(0.);
        }
        let at = (ppem - first) * bits;
        let word = table.word(6 + at / 16 * 2)? as u16;
        // Move the field to the top, then extend its sign.
        Ok(f32::from(
            (word << (at % 16)).cast_signed() >> (16 - bits as u32),
        ))
    }

    fn variation(&mut self, outer: usize, inner: usize) -> Read<f32> {
        if outer == 0xffff && inner == 0xffff {
            return Ok(0.);
        }
        let gdef = self.gdef.ok_or(Fault::Table)?;
        if gdef.word(2)? < 3 {
            return Err(Fault::Table);
        }
        let store = gdef.required_long(14)?;
        let count = store.word(6)?;
        store.array(8, count, 4)?;
        if store.word(0)? != 1 || outer >= count {
            return Err(Fault::Table);
        }
        let regions = store.required_long(2)?;
        let data = store.required_long(8 + outer * 4)?;
        let (items, words, count) = (data.word(0)?, data.word(2)?, data.word(4)?);
        // Long words double the size of both kinds of deltas.
        let (long, words) = (1 + (words >> 15), words & 0x7fff);
        if inner >= items || words > count {
            return Err(Fault::Table);
        }
        data.array(6, count, 2)?;
        let width = (words * 2 + (count - words)) * long;
        data.array(6 + count * 2, items, width)?;
        let mut at = 6 + count * 2 + inner * width;
        let mut delta = 0.;
        for i in 0..count {
            self.charge(1)?;
            let size = if i < words { 2 * long } else { long };
            let value = match size {
                4 => f64::from(data.long(at)?.cast_signed()),
                2 => f64::from(data.signed(at)?),
                _ => f64::from(data.small(at)?),
            };
            at += size;
            delta += value * self.region(regions, data.word(6 + i * 2)?)?;
        }
        Ok((delta * f64::from(self.scale.pixels)) as f32)
    }

    fn region(&self, regions: View<'a>, index: usize) -> Read<f64> {
        let (axes, count) = (regions.word(0)?, regions.word(2)?);
        regions.array(4, count, axes * 6)?;
        if axes != self.scale.coords.len() || index >= count {
            return Err(Fault::Table);
        }
        let mut scalar = 1.;
        for (axis, &value) in self.scale.coords.iter().enumerate() {
            let at = 4 + (index * axes + axis) * 6;
            let start = regions.signed(at)?;
            let peak = regions.signed(at + 2)?;
            let end = regions.signed(at + 4)?;
            let limits = -16384..=16384;
            if [start, peak, end].iter().any(|v| !limits.contains(v)) {
                return Err(Fault::Table);
            }
            let value = i32::from(value);
            // Axes without an effect or with malformed limits do not count.
            if peak == 0 || start > peak || peak > end || (start < 0 && end > 0) || value == peak {
                continue;
            }
            scalar *= if value <= start || value >= end {
                0.
            } else if value < peak {
                f64::from(value - start) / f64::from(peak - start)
            } else {
                f64::from(end - value) / f64::from(end - peak)
            };
        }
        Ok(scalar)
    }

    /// Apply a lookup at one glyph.
    fn lookup(&mut self, index: usize, at: usize, mask: u8, value: u32, depth: u32) -> Read<bool> {
        self.charge(1)?;
        if depth >= MAX_DEPTH {
            return Err(Fault::Limit);
        }
        if index >= self.lookups.word(0)? {
            return Err(Fault::Table);
        }
        let Some(item) = self.items.get(at) else {
            return Ok(false);
        };
        if (mask != 0 && item.form & mask == 0)
            || (item.hidden && (self.positioning || item.glyph == 0))
        {
            return Ok(false);
        }
        let digest = self.digests.lookups[usize::from(self.positioning)].get(index);
        self.next = at + 1;
        if digest.is_some_and(|digest| !digest.may_have(item.glyph)) {
            return Ok(false);
        }
        let table = self.lookups.required(2 + index * 2)?;
        let (kind, flags, count) = (table.word(0)?, table.word(2)?, table.word(4)?);
        let kinds = if self.positioning { 1..=9 } else { 1..=8 };
        table.array(6, count, 2)?;
        if !kinds.contains(&kind) || flags & 0xe0 != 0 {
            return Err(Fault::Table);
        }
        let set = if flags & USE_FILTERING_SET != 0 {
            table.word(6 + count * 2)?
        } else {
            0
        };
        let filter = Filter { flags, set };
        if self.filtered(at, filter)? {
            return Ok(false);
        }
        for i in 0..count {
            let sub = table.required(6 + i * 2)?;
            let applied = if self.positioning {
                self.position(sub, kind, at, filter, value, depth)?
            } else {
                self.substitute(sub, kind, at, filter, value, depth)?
            };
            if applied {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Apply the lookups of a feature to the run.
    fn feature(&mut self, features: View<'a>, index: usize, mask: u8, value: u32) -> Read<()> {
        if index >= features.word(0)? {
            return Err(Fault::Table);
        }
        let mut feature = features.required(6 + index * 6)?;
        if let Some(table) = self.substitutions {
            let records = (0..table.word(4)?).map(|i| 6 + i * 6);
            for record in records {
                if table.word(record)? == index {
                    feature = table.required_long(record + 2)?;
                    break;
                }
            }
        }
        let count = feature.word(2)?;
        feature.array(4, count, 2)?;
        for i in 0..count {
            let index = feature.word(4 + i * 2)?;
            if index >= self.lookups.word(0)? {
                return Err(Fault::Table);
            }
            let table = self.lookups.required(2 + index * 2)?;
            let mut kind = table.word(0)?;
            if !self.positioning && kind == 7 && table.word(4)? != 0 {
                kind = table.required(6)?.word(2)?;
            }
            if !self.positioning && kind == 8 {
                for at in (0..self.items.len()).rev() {
                    self.lookup(index, at, mask, value, 0)?;
                }
                continue;
            }
            let mut at = 0;
            while at < self.items.len() {
                self.next = at + 1;
                self.lookup(index, at, mask, value, 0)?;
                at = self.next;
            }
        }
        Ok(())
    }

    /// Apply the default and the requested features of one layout table.
    /// Returns whether the script has a feature for kerning.
    fn apply(
        &mut self,
        table: View<'a>,
        script: u32,
        options: &ShapeOptions<'_>,
        positioning: bool,
        vertical: bool,
    ) -> Read<bool> {
        self.positioning = positioning;
        if table.word(0)? != 1 || table.word(2)? > 1 {
            return Err(Fault::Table);
        }
        let scripts = table.required(4)?;
        let features = table.required(6)?;
        self.lookups = table.required(8)?;
        self.lookups.array(2, self.lookups.word(0)?, 2)?;
        features.array(2, features.word(0)?, 6)?;
        let mut selected = None;
        for tag in script::models(script).into_iter().chain([DEFAULT_SCRIPT]) {
            if selected.is_none() {
                selected = scripts.tagged(0, tag)?;
            }
        }
        let Some(selected) = selected else {
            return Ok(false);
        };
        let mut system = match options.language {
            0 => None,
            language => selected.tagged(2, language)?,
        };
        if system.is_none() {
            system = selected.optional(0)?;
        }
        let Some(system) = system else {
            return Ok(false);
        };
        self.substitutions = self.variations(table)?;
        let count = system.word(4)?;
        system.array(6, count, 2)?;
        // Each feature with its tag, starting with the required one.
        let mut records = Vec::with_capacity(count);
        let required = system.word(2)?;
        for i in 0..count {
            let index = system.word(6 + i * 2)?;
            if index >= features.word(0)? {
                return Err(Fault::Table);
            }
            if index != required {
                records.push((features.long(2 + index * 6)?, index));
            }
        }
        let requested = |tag, default| {
            let last = options.features.iter().rev().find(|f| f.tag == tag);
            last.map_or(default, |f| f.value)
        };
        let all = |run: &mut Self, tag, mask, value| {
            let mut found = false;
            for &(_, index) in records.iter().filter(|(own, _)| *own == tag && value != 0) {
                run.feature(features, index, mask, value)?;
                found = true;
            }
            Ok::<_, Fault>(found)
        };
        // Variations of a required feature precede it in any case.
        let varied = required != 0xffff
            && required < features.word(0)?
            && features.long(2 + required * 6)? == VARIATIONS;
        if !positioning && !varied {
            all(self, VARIATIONS, 0, requested(VARIATIONS, 1))?;
        }
        if required != 0xffff {
            self.feature(features, required, 0, 1)?;
        }
        if !positioning && matches!(script, KHMER | MYANMAR) {
            self.substitute_southeast(script == KHMER, options, all)?;
            return Ok(false);
        }
        if !positioning && let Some(model) = self.indic {
            let legacy = scripts.tagged(0, model.modern())?.is_none();
            self.substitute_indic(model, legacy, options, all)?;
            return Ok(false);
        }
        let defaults: &[_] = if positioning {
            &POSITIONS
        } else {
            &SUBSTITUTIONS
        };
        let tag_of = |tag: &[u8; 4]| u32::from_be_bytes(*tag);
        let mut kerning = false;
        for &(tag, mask) in defaults {
            if mask != 0 && script != ARABIC {
                continue;
            }
            let tag = tag_of(tag);
            let default = match tag {
                KERNING => !vertical,
                COLUMN_KERNING => vertical,
                _ => true,
            };
            let found = all(self, tag, mask, requested(tag, u32::from(default)))?;
            kerning |= found && tag == KERNING;
        }
        if vertical && !positioning {
            // The first of these which the script has replaces the other.
            for tag in COLUMN_FORMS {
                if all(self, tag, 0, requested(tag, 1))? {
                    break;
                }
            }
        }
        for feature in options.features {
            let applied = defaults.iter().any(|(tag, _)| tag_of(tag) == feature.tag)
                || (vertical && COLUMN_FORMS.contains(&feature.tag));
            if !applied && (positioning || feature.tag != VARIATIONS) {
                all(self, feature.tag, 0, feature.value)?;
            }
        }
        Ok(kerning)
    }

    /// The alternate features for the coordinates of a variable font.
    fn variations(&self, table: View<'a>) -> Read<Option<View<'a>>> {
        if table.word(2)? < 1 || table.long(10)? == 0 {
            return Ok(None);
        }
        let table = table.required_long(10)?;
        let count = table.long(4)? as usize;
        if table.word(0)? != 1 || table.word(2)? != 0 {
            return Err(Fault::Table);
        }
        table.array(8, count, 8)?;
        for record in (0..count).map(|i| 8 + i * 8) {
            if table.long(record)? != 0 && !self.conditions(table.required_long(record)?)? {
                continue;
            }
            // The first match counts, even without substitutions.
            if table.long(record + 4)? == 0 {
                return Ok(None);
            }
            let features = table.required_long(record + 4)?;
            if features.word(0)? != 1 || features.word(2)? != 0 {
                return Err(Fault::Table);
            }
            features.array(6, features.word(4)?, 6)?;
            return Ok(Some(features));
        }
        Ok(None)
    }

    fn conditions(&self, table: View<'a>) -> Read<bool> {
        let count = table.word(0)?;
        table.array(2, count, 4)?;
        let mut matched = true;
        for i in 0..count {
            let condition = table.required_long(2 + i * 4)?;
            // An unknown condition is never met.
            if condition.word(0)? != 1 {
                matched = false;
                continue;
            }
            let coord = self.scale.coords.get(condition.word(2)?);
            let limits = condition.signed(4)?..=condition.signed(6)?;
            matched &= limits.contains(&i32::from(*coord.ok_or(Fault::Table)?));
        }
        Ok(matched)
    }

    /// A font without Hebrew substitutions may provide a pointed letter
    /// but no way to attach a dot on its own. Use the presentation form in
    /// that case, including when an intervening vowel has no glyph.
    fn compose_marks(
        &mut self,
        nominal: impl Fn(char) -> u32,
        anchored: impl Fn(u32, u32) -> bool,
    ) -> Read<()> {
        // Decompositions are independent of the face. Keep the original
        // presentation-form order when more than one form could match.
        static FORMS: std::sync::LazyLock<Vec<(char, Vec<char>)>> =
            std::sync::LazyLock::new(|| {
                ('\u{fb1d}'..='\u{fb4e}')
                    .map(|form| {
                        let mut parts = Vec::new();
                        decompose_canonical(form, |part| parts.push(part));
                        (form, parts)
                    })
                    .collect()
            });
        let mut own = Vec::new();
        let mut base = None;
        let mut write = 0;
        for at in 0..self.items.len() {
            self.charge(1)?;
            let item = self.items[at];
            if !item.transparent {
                base = Some(write);
            } else if let Some(base) = base.filter(|_| !item.hidden && item.glyph != 0) {
                own.clear();
                decompose_canonical(self.items[base].scalar, |part| own.push(part));
                own.push(item.scalar);
                own.sort_by_key(|&c| canonical_combining_class(c));
                if let Some(&(form, _)) = FORMS
                    .iter()
                    .find(|(form, parts)| *parts == own && nominal(*form) != 0)
                    && !anchored(self.items[base].glyph, item.glyph)
                {
                    self.items[base].scalar = form;
                    self.items[base].glyph = nominal(form);
                    continue;
                }
            }
            // The base is in the compacted prefix. Preserve intervening
            // marks and source ranges without shifting the unread suffix.
            if write != at {
                self.items[write] = item;
            }
            write += 1;
        }
        self.items.truncate(write);
        Ok(())
    }

    /// Joining forms of the scalars, which marks and joiners do not change.
    fn join_forms(&mut self, before: u32, after: u32) {
        let types = CodePointMapData::<JoiningType>::new();
        let forward = |kind| {
            [
                JoiningType::LeftJoining,
                JoiningType::DualJoining,
                JoiningType::JoinCausing,
            ]
            .contains(&kind)
        };
        let backward = |kind| {
            [
                JoiningType::RightJoining,
                JoiningType::DualJoining,
                JoiningType::JoinCausing,
            ]
            .contains(&kind)
        };
        let mut previous = types.get32(before);
        let mut last: Option<usize> = None;
        for at in 0..self.items.len() {
            if self.items[at].transparent {
                continue;
            }
            let kind = types.get(self.items[at].scalar);
            let joined = forward(previous) && backward(kind);
            if let Some(last) = last.filter(|_| joined) {
                let form = &mut self.items[last].form;
                *form = if *form == FINAL { MEDIAL } else { INITIAL };
            }
            self.items[at].form = if joined { FINAL } else { ISOLATED };
            (previous, last) = (kind, Some(at));
        }
        if let Some(last) = last.filter(|_| forward(previous) && backward(types.get32(after))) {
            let form = &mut self.items[last].form;
            *form = if *form == FINAL { MEDIAL } else { INITIAL };
        }
    }

    /// Link each glyph to those in front of it. Positioning does not change
    /// the class of a glyph. Marks have no width unless they are `spacing`.
    fn index(&mut self, spacing: bool) -> Read<()> {
        let mut before = [None; 2];
        for at in 0..self.items.len() {
            let class = self.class(at)?;
            let mark = class == MARK;
            let item = &mut self.items[at];
            item.class = Some(class);
            if mark && !spacing {
                item.advance = [0.; 2];
            }
            item.before = before;
            if !item.hidden {
                before[0] = Some(at);
                if !mark {
                    before[1] = Some(at);
                }
            }
        }
        Ok(())
    }

    /// Pairs of a `kern` table move the pen between all glyphs but marks.
    fn kern(&mut self, pair: impl Fn([u32; 2]) -> f32) -> Read<()> {
        let mut previous: Option<usize> = None;
        for at in 0..self.items.len() {
            if self.items[at].hidden || self.class(at)? == MARK {
                continue;
            }
            if let Some(left) = previous.replace(at) {
                self.items[left].advance[0] += pair([self.items[left].glyph, self.items[at].glyph]);
            }
        }
        Ok(())
    }

    /// Move attached glyphs to their parents.
    fn resolve(&mut self) -> Read<()> {
        let mut pen = [0.; 2];
        let mut pens = Vec::with_capacity(self.items.len());
        for item in &self.items {
            pens.push(pen);
            pen = [pen[0] + item.advance[0], pen[1] + item.advance[1]];
        }
        let mut chain = Vec::new();
        for first in 0..self.items.len() {
            let mut at = first;
            while let Some(link) = self.items[at].link {
                if chain.len() == self.items.len() {
                    return Err(Fault::Table);
                }
                chain.push((at, link));
                at = link.parent;
            }
            while let Some((at, link)) = chain.pop() {
                let parent = self.items[link.parent].offset;
                let item = &mut self.items[at];
                item.link = None;
                for axis in usize::from(!link.horizontal)..2 {
                    item.offset[axis] +=
                        parent[axis] + link.delta[axis] + pens[link.parent][axis] - pens[at][axis];
                }
            }
        }
        Ok(())
    }
}

fn table<'a>(font: &SkrifaFontRef<'a>, tag: [u8; 4]) -> Option<View<'a>> {
    let data = font.table_data(Tag::new(&tag))?;
    Some(View(data.as_bytes())).filter(|view| !view.0.is_empty())
}

/// Whether a font can attach a mark to a certain letter.
fn has_anchor(font: &SkrifaFontRef<'_>, base: u32, mark: u32) -> Read<bool> {
    let Some(table) = table(font, *b"GPOS") else {
        return Ok(false);
    };
    let lookups = table.required(8)?;
    for i in 0..lookups.word(0)? {
        let lookup = lookups.required(2 + i * 2)?;
        for i in 0..lookup.word(4)? {
            let mut kind = lookup.word(0)?;
            let mut sub = lookup.required(6 + i * 2)?;
            if kind == 9 {
                kind = sub.word(2)?;
                sub = sub.at(sub.long(4)? as usize)?;
            }
            if kind == 4
                && sub.required(2)?.covers(mark)?.is_some()
                && sub.required(4)?.covers(base)?.is_some()
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn value_size(format: usize) -> usize {
    format.count_ones() as usize * 2
}

impl FontSet {
    /// The text of a right-to-left run with mirrored scalars. Shapers do this
    /// themselves unless the run stands in a column.
    pub(crate) fn mirrored(
        text: &str,
        options: &ShapeOptions<'_>,
        vertical: bool,
    ) -> Option<String> {
        let script = script::requested(options.script, text);
        let mirrors = leftward(script, options.direction) && (vertical || supports(script));
        let mirror = |c| char::from_u32(bidi_mirror(u32::from(c))).unwrap_or(c);
        mirrors
            .then(|| text.chars().map(mirror).collect::<String>())
            .filter(|mirrored| mirrored.len() == text.len())
    }

    /// Shape a run in logical order. The text is not mirrored.
    pub(super) fn shape_lookups(
        &self,
        index: usize,
        text: &str,
        options: &ShapeOptions<'_>,
        script: u32,
        vertical: bool,
        fitted: bool,
    ) -> Result<Vec<ShapedGlyph>> {
        let script = if script == 0 { DEFAULT_SCRIPT } else { script };
        let face = &self.faces[index];
        let font = SkrifaFontRef::from_index(&face.input.data, face.input.collection_index())
            .map_err(|e| Error::new(Status::Font, e.to_string()))?;
        let model = indic::Model::for_script(script);
        let items = scalars(&font, text, script, model.is_some(), options.control)?;
        let mut run = Run::new(self, index, &font, script, options, items)?;
        if matches!(script, KHMER | MYANMAR) {
            run.prepare_southeast(script == KHMER)?;
        }
        if let Some(mut model) = model {
            let cmap = font.charmap();
            let nominal = |c| cmap.map(c).map_or(0, GlyphId::to_u32);
            model.halant = nominal(model.virama);
            run.indic = Some(model);
            run.prepare_indic(model, nominal('\u{25cc}'))?;
        }
        // A font with its own Hebrew rules decides how to combine a dot
        // with the base. Precomposition here would skip intervening marks
        // and prevent the font's substitutions and positioning from running.
        let substitutions = table(&font, *b"GSUB");
        if script == HEBREW
            && substitutions
                .map(|gsub| gsub.required(4)?.tagged(0, HEBREW))
                .transpose()?
                .flatten()
                .is_none()
        {
            let cmap = font.charmap();
            run.compose_marks(
                |c| cmap.map(c).map_or(0, GlyphId::to_u32),
                |base, mark| has_anchor(&font, base, mark).unwrap_or(true),
            )?;
        }
        if script == ARABIC {
            run.join_forms(options.context_before, options.context_after);
        }
        if let Some(table) = substitutions {
            run.apply(table, script, options, false, vertical)?;
        }

        self.place(run, &font, index, options, script, vertical, fitted)
    }

    /// Position the glyphs of a shaper which knows the syllables of a script.
    /// The source of a glyph is not known unless it has the nominal one.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_syllables(
        &self,
        index: usize,
        text: &str,
        options: &ShapeOptions<'_>,
        script: u32,
        vertical: bool,
        fitted: bool,
        rtl: bool,
        glyphs: &[ShapedGlyph],
    ) -> Result<Vec<ShapedGlyph>> {
        let face = &self.faces[index];
        let font = SkrifaFontRef::from_index(&face.input.data, face.input.collection_index())
            .map_err(|e| Error::new(Status::Font, e.to_string()))?;
        let cmap = font.charmap();
        let types = CodePointMapData::<JoiningType>::new();
        let syllabic = script::reorders(script);
        let mut items = Vec::with_capacity(glyphs.len());
        for cluster in glyphs.chunk_by(|a, b| a.start == b.start) {
            let source = &text[cluster[0].start..cluster[0].end];
            for glyph in cluster {
                let control = glyph.flags & GLYPH_HIDDEN != 0;
                // Only controls and marks of other scripts need their scalar.
                let own = |&c: &char| {
                    hidden(c) == control && cmap.map(c).map_or(0, GlyphId::to_u32) == glyph.glyph
                };
                let known = control || !syllabic;
                let scalar = known.then(|| source.chars().find(own)).flatten();
                let scalar = scalar.unwrap_or_default();
                items.push(Item {
                    hidden: control,
                    transparent: !syllabic && types.get(scalar) == JoiningType::Transparent,
                    ..Item::new(glyph.start, glyph.end, scalar, glyph.glyph)
                });
            }
        }
        let mut run = Run::new(self, index, &font, script, options, items)?;
        run.rtl = rtl;
        if !vertical {
            // Offsets and advances of the shaper follow the visual order.
            let mut order: Vec<_> = (0..glyphs.len()).collect();
            if rtl {
                order.reverse();
            }
            let mut pen = [0.; 2];
            for at in order {
                let glyph = &glyphs[at];
                let drawn = [pen[0] + glyph.offset_x, pen[1] + glyph.offset_y];
                run.items[at].drawn = Some(drawn.map(|v| v * run.scale.pixels));
                pen = [pen[0] + glyph.advance_x, pen[1] + glyph.advance_y];
            }
        }
        self.place(run, &font, index, options, script, vertical, fitted)
    }

    /// Measure the glyphs of a run and position them.
    #[allow(clippy::too_many_arguments)]
    fn place<'a>(
        &'a self,
        mut run: Run<'a>,
        font: &SkrifaFontRef<'a>,
        index: usize,
        options: &ShapeOptions<'_>,
        script: u32,
        vertical: bool,
        fitted: bool,
    ) -> Result<Vec<ShapedGlyph>> {
        let face = &self.faces[index];
        let coords = face.norm_coords.iter().copied();
        let coords: Vec<_> = coords.map(NormalizedCoord::from_bits).collect();
        let metrics = font.glyph_metrics(Size::unscaled(), LocationRef::new(&coords));
        let bold = options.style_flags & GLYPH_BOLD != 0;
        let mut shaped: Vec<_> = (run.items.iter())
            .map(|item| {
                let glyph = GlyphId::new(item.glyph);
                let mut flags = GLYPH_SHAPED;
                if item.hidden {
                    flags |= GLYPH_HIDDEN;
                } else if item.glyph == 0 {
                    flags |= GLYPH_MISSING;
                }
                let mut advance = [0.; 2];
                if vertical {
                    flags |= GLYPH_VERTICAL;
                }
                if vertical && !item.hidden {
                    let painted = self.painted_height(index, item.glyph, options.font_size, bold);
                    let height = painted.or_else(|| {
                        let units = vertical_units(font, glyph, &coords)?;
                        Some(units * run.scale.pixels)
                    });
                    advance[1] = -height.unwrap_or(options.font_size);
                } else if !item.hidden {
                    let units = metrics.advance_width(glyph);
                    let width = units.map(|units| units.round() * run.scale.pixels);
                    advance[0] = width.unwrap_or(options.font_size);
                }
                ShapedGlyph {
                    start: item.start,
                    end: item.end,
                    glyph: item.glyph,
                    advance_x: advance[0],
                    advance_y: advance[1],
                    offset_x: 0.,
                    offset_y: 0.,
                    flags,
                }
            })
            .collect();
        if fitted {
            self.fit_painted_advances(index, options.font_size, bold, false, &mut shaped)?;
        }
        for (item, glyph) in run.items.iter_mut().zip(&shaped) {
            item.advance = [glyph.advance_x, glyph.advance_y];
        }
        run.index(script::keeps_mark_widths(script))?;
        let positioned = match table(font, *b"GPOS") {
            Some(table) => run.apply(table, script, options, true, vertical)?,
            None => false,
        };
        // Callers with their own scale apply these pairs themselves.
        let kerning = options.features.iter().rev().find(|f| f.tag == KERNING);
        if fitted && !positioned && kerning.map_or(!vertical, |f| f.value != 0) {
            run.kern(|pair| self.pair_kerning(index, options.font_size, pair))?;
        }
        run.resolve()?;
        for (glyph, item) in shaped.iter_mut().zip(&run.items) {
            [glyph.advance_x, glyph.advance_y] = item.advance;
            [glyph.offset_x, glyph.offset_y] = item.offset;
        }
        Ok(shaped)
    }
}

/// The circle of a vowel stands below the tone marks which are typed in front
/// of it.
fn raise_circles(items: &mut [Item]) {
    let above = |it: &Item| {
        matches!(it.scalar,
            '\u{e31}' | '\u{e34}'..='\u{e37}' | '\u{e47}'..='\u{e4e}'
            | '\u{eb1}' | '\u{eb4}'..='\u{eb7}' | '\u{ec8}'..='\u{ece}')
    };
    let circle = |it: &Item| matches!(it.scalar, '\u{e4d}' | '\u{ecd}');
    let mut end = items.len();
    let mut destinations = Vec::new();
    // Each new circle used to rotate the entire preceding group. The
    // last one determines the shared range, leaving later marks alone.
    while let Some(at) = items[..end].iter().rposition(circle) {
        let first = items[..at]
            .iter()
            .rposition(|it| !above(it))
            .map_or(0, |i| i + 1);
        end = first;
        if first == at {
            continue;
        }
        let group = &mut items[first..=at];
        let (mut lo, mut hi, mut count) = (usize::MAX, 0, 0);
        for item in &*group {
            lo = lo.min(item.start);
            hi = hi.max(item.end);
            count += usize::from(circle(item));
        }
        for item in &mut *group {
            (item.start, item.end) = (lo, hi);
        }
        if count == 1 {
            group.rotate_right(1);
        } else if count == group.len() {
            group.reverse();
        } else {
            // Circles in reverse order, then other marks in input order.
            // For mixed groups store one index per item, not a second run.
            let (mut front, mut back) = (count, count);
            destinations.clear();
            for item in &*group {
                if circle(item) {
                    front -= 1;
                    destinations.push(front);
                } else {
                    destinations.push(back);
                    back += 1;
                }
            }
            for i in 0..group.len() {
                while destinations[i] != i {
                    let target = destinations[i];
                    group.swap(i, target);
                    destinations.swap(i, target);
                }
            }
        }
    }
}

/// Nominal glyphs of the scalars, with the ranges of their graphemes.
fn scalars(
    font: &SkrifaFontRef<'_>,
    text: &str,
    script: u32,
    indic: bool,
    control: Option<&Control<'_>>,
) -> Result<Vec<Item>> {
    let cmap = font.charmap();
    let thai = script == u32::from_be_bytes(*b"thai");
    let southeast = matches!(script, KHMER | MYANMAR);
    let types = CodePointMapData::<JoiningType>::new();
    // A byte limit does not bound the memory occupied by expanded items.
    // Grow with actual scalars instead of reserving a whole document up front.
    let capacity = (text.len() / 2).min(8192).min(Limits::MAX_ITEMS);
    let mut items: Vec<Item> = Vec::with_capacity(capacity);
    let nominal = |c| cmap.map(c).map_or(0, GlyphId::to_u32);
    let mut parts = Vec::new();
    let mut previous = None;
    for (start, cluster) in grapheme_indices(text) {
        for (at, scalar) in cluster.chars().enumerate() {
            if at.is_multiple_of(64) {
                check_cancelled(control)?;
            }
            let base = previous.replace(scalar).filter(|&base| !is_selector(base));
            if is_selector(scalar)
                && let Some(item) = items.last_mut().filter(|it| Some(it.scalar) == base)
                && let Some(variant) = cmap.map_variant(item.scalar, scalar)
            {
                // The selector itself has no glyph then.
                if let MapVariant::Variant(glyph) = variant {
                    item.glyph = glyph.to_u32();
                }
                if item.glyph != 0 {
                    continue;
                }
            }
            let mut item = Item::new(start, start + cluster.len(), scalar, nominal(scalar));
            item.hidden = hidden(scalar);
            // A letter without a glyph can still have those of its parts.
            parts.clear();
            if indic && indic::decompose(scalar) {
                decompose_canonical(scalar, |part| parts.push(part));
            } else if !indic
                && !southeast
                && item.glyph == 0
                && !matches!(scalar, '\u{ac00}'..='\u{d7a3}')
            {
                decompose_canonical(scalar, |part| parts.push(part));
                if parts.len() < 2 || parts.iter().any(|&part| nominal(part) == 0) {
                    parts.clear();
                }
            }
            match scalar {
                '\u{17be}'..='\u{17c0}' | '\u{17c4}' | '\u{17c5}' if script == KHMER => {
                    parts.extend(['\u{17c1}', scalar]);
                }
                // The circle of this vowel is a mark of its own.
                '\u{e33}' if thai => parts.extend(['\u{e4d}', '\u{e32}']),
                '\u{eb3}' if thai && nominal('\u{ecd}') != 0 => {
                    parts.extend(['\u{ecd}', '\u{eb2}']);
                }
                _ if parts.is_empty() => parts.push(scalar),
                _ => {}
            }
            for &part in &parts {
                if part != item.scalar {
                    (item.scalar, item.glyph) = (part, nominal(part));
                }
                item.hidden = hidden(part);
                item.transparent =
                    !thai && !indic && !southeast && types.get(part) == JoiningType::Transparent;
                items.push(item);
                if items.len() > Limits::MAX_ITEMS {
                    return Err(Error::limit("Too many scalars in a shaping run"));
                }
            }
        }
    }
    if thai {
        raise_circles(&mut items);
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::{
        Fault, Filter, FontSet, HEBREW, Item, MAX_CONTEXT, Run, ShapeOptions, SkrifaFontRef, View,
        raise_circles,
    };

    fn identity(item: &Item) -> (char, u32, usize, usize, bool, bool) {
        (
            item.scalar,
            item.glyph,
            item.start,
            item.end,
            item.hidden,
            item.transparent,
        )
    }

    #[test]
    fn raised_circles_match_successive_rotations() {
        // Exhaust short groups, including repeated circles, mixed scripts,
        // untouched trailing marks and boundaries between separate groups.
        let alphabet = ['ก', '\u{e48}', '\u{ec9}', '\u{e4d}', '\u{ecd}'];
        for mut code in 0..alphabet.len().pow(6) {
            let mut items: [_; 6] = std::array::from_fn(|i| {
                let scalar = alphabet[code % alphabet.len()];
                code /= alphabet.len();
                let start = i * 5 % 7;
                Item::new(start, start + i + 1, scalar, i as u32)
            });
            let mut expected = items;
            for at in 1..expected.len() {
                if !matches!(expected[at].scalar, '\u{e4d}' | '\u{ecd}') {
                    continue;
                }
                let marks = expected[..at]
                    .iter()
                    .rev()
                    .take_while(|it| it.scalar != 'ก')
                    .count();
                let group = &mut expected[at - marks..=at];
                let lo = group.iter().map(|it| it.start).min().unwrap();
                let hi = group.iter().map(|it| it.end).max().unwrap();
                for it in &mut *group {
                    (it.start, it.end) = (lo, hi);
                }
                group.rotate_right(1);
            }
            raise_circles(&mut items);
            assert!(items.iter().map(identity).eq(expected.iter().map(identity)));
        }
    }

    #[test]
    fn long_mixed_group_keeps_the_order_of_all_tone_marks() {
        let n = 32_768;
        let mut items: Vec<_> = (0..2 * n)
            .map(|i| {
                let scalar = if i % 2 == 0 { '\u{e48}' } else { '\u{e4d}' };
                Item::new(i, i + 1, scalar, i as u32)
            })
            .collect();
        raise_circles(&mut items);
        for i in 0..n {
            assert_eq!(items[i].glyph as usize, 2 * (n - i) - 1);
            assert_eq!(items[n + i].glyph as usize, 2 * i);
        }
        assert!(items.iter().all(|it| (it.start, it.end) == (0, 2 * n)));
    }

    #[test]
    fn hebrew_compaction_preserves_bases_marks_and_ranges() {
        let font = FontSet::open(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../bindings/assets/NotoSans-Regular.ttf"
        ))
        .unwrap();
        let face = SkrifaFontRef::from_index(&font.faces[0].input.data, 0).unwrap();
        let (shin, dot, dagesh, vowel) = ('\u{5e9}', '\u{5c1}', '\u{5bc}', '\u{5b7}');
        let make = |(i, c): (usize, char)| {
            let mut item = Item::new(2 * i, 2 * i + 2, c, u32::from(c));
            item.transparent = c != shin;
            item
        };
        let mut items: Vec<_> = [
            dot, shin, vowel, dot, dagesh, shin, dagesh, dot, shin, dot, shin, dot, shin, dot,
        ]
        .into_iter()
        .enumerate()
        .map(make)
        .collect();
        items[2].glyph = 0;
        items[9].glyph = 0;
        items[11].hidden = true;
        items[12].glyph = 1;
        let anchored = |base, _| base == 1;
        // The old walk removes just the consumed mark. Successive dots
        // can still compose with a base across a missing vowel.
        let mut expected = items.clone();
        let mut base = None;
        let mut at = 0;
        while at < expected.len() {
            let mark = expected[at];
            if !mark.transparent {
                base = Some(at);
            } else if let Some(i) = base.filter(|_| !mark.hidden && mark.glyph != 0)
                && !anchored(expected[i].glyph, mark.glyph)
            {
                let form = match (expected[i].scalar, mark.scalar) {
                    ('\u{5e9}', '\u{5c1}') => '\u{fb2a}',
                    ('\u{5e9}', '\u{5bc}') => '\u{fb49}',
                    ('\u{fb2a}', '\u{5bc}') | ('\u{fb49}', '\u{5c1}') => '\u{fb2c}',
                    _ => panic!("unexpected pair"),
                };
                (expected[i].scalar, expected[i].glyph) = (form, u32::from(form));
                expected.remove(at);
                continue;
            }
            at += 1;
        }
        let mut run = Run::new(&font, 0, &face, HEBREW, &ShapeOptions::default(), items)
            .unwrap_or_else(|_| panic!("valid test face"));
        assert!(run.compose_marks(u32::from, anchored).is_ok());
        assert!(
            run.items
                .iter()
                .map(identity)
                .eq(expected.iter().map(identity))
        );

        let n = 32_768;
        run.items = [shin, dot]
            .into_iter()
            .cycle()
            .take(2 * n)
            .enumerate()
            .map(make)
            .collect();
        run.work = 0;
        assert!(run.compose_marks(u32::from, anchored).is_ok());
        assert_eq!(run.work, 2 * n);
        assert_eq!(run.items.len(), n);
        for (i, it) in run.items.iter().enumerate() {
            assert_eq!(
                (it.scalar, it.start, it.end),
                ('\u{fb2a}', 4 * i, 4 * i + 2)
            );
        }
    }

    #[test]
    fn multiple_substitution_charges_only_the_final_sequence_and_moved_suffix() {
        let font = FontSet::open(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../bindings/assets/NotoSans-Regular.ttf"
        ))
        .unwrap();
        let face = SkrifaFontRef::from_index(&font.faces[0].input.data, 0).unwrap();
        let items = vec![Item::new(0, 1, 'x', 1); MAX_CONTEXT - 1];
        let mut run = Run::new(&font, 0, &face, 0, &ShapeOptions::default(), items)
            .unwrap_or_else(|_| panic!("valid test face"));
        run.probing = true;
        let filter = Filter { flags: 0, set: 0 };
        // Coverage contains glyph 1. Its one input becomes two outputs.
        let bytes = [1u16, 8, 1, 14, 1, 1, 1, 2, 1, 1].map(u16::to_be_bytes);
        let multiple = View(bytes.as_flattened());
        assert!(matches!(
            run.substitute(multiple, 2, 0, filter, 1, 0),
            Ok(true)
        ));
        assert_eq!(run.items.len(), MAX_CONTEXT);
        assert_eq!(run.work, MAX_CONTEXT);
        assert!(matches!(
            run.substitute(multiple, 2, 0, filter, 1, 0),
            Err(Fault::Limit)
        ));
        assert_eq!(run.items.len(), MAX_CONTEXT);
    }
}
