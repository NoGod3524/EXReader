// SPDX-License-Identifier: MIT
//! CAD label recovery. Invisible Identity-H text can mark a missing
//! symbol with CID FFFF, and legacy hidden Times-Roman runs can sit over
//! polygonal degree labels or stroked stacked dimensions. Correlate complete
//! Tj runs with adjacent vector drawings before replacing any bytes,
//! preserving region and MCID offsets.
use super::{
    Control, Error, Limits, McidRange, Object, Result, TextRegion, UntypedIter, check_cancelled,
};
use std::collections::HashMap;

pub(super) const MAX_MARKS: usize = 256;
const MAX_RUN: usize = 16;
const MAX_PATH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HiddenTag {
    Byte(u8),
    Scalar(char),
    Replace(&'static str),
}

const fn dimension_value(code: u8) -> Option<&'static str> {
    match code {
        129 => Some("1/2"),
        130 => Some("1/4"),
        131 => Some("3/4"),
        132 => Some("1/8"),
        133 => Some("3/8"),
        134 => Some("5/8"),
        136 => Some("1/16"),
        137 => Some("3/16"),
        138 => Some("5/16"),
        139 => Some("7/16"),
        140 => Some("9/16"),
        142 => Some("13/16"),
        143 => Some("15/16"),
        152 => Some("17/32"),
        _ => None,
    }
}

/// A stacked dimension is one stroked path with a separate slash,
/// numerator and denominator. Match the number of vertices in each
/// subpath. The plotter draws the same glyph at different rotations.
fn dimension(ops: &[u8]) -> Option<u8> {
    const fn three(a: u32, b: u32, c: u32) -> u32 {
        (a << 10) | (b << 5) | c
    }
    const fn four(a: u32, b: u32, c: u32, d: u32) -> u32 {
        (a << 15) | three(b, c, d)
    }
    if ops.len() >= MAX_PATH || ops.len() < 8 || ops[0] != b'm' {
        return None;
    }
    let mut signature = 0_u32;
    let mut points = 0_u32;
    for &op in ops {
        if op == b'm' {
            if signature > 0x7ffff {
                return None;
            }
            signature = (signature << 5) | points;
            points = 1;
        } else if op == b'l' {
            points += 1;
            if points >= 32 {
                return None;
            }
        } else {
            return None;
        }
    }
    if signature == 0 || signature > 0xfffff {
        return None;
    }
    match (signature << 5) | points {
        x if x == three(15, 2, 2) => Some(129),
        x if x == three(2, 2, 6) => Some(130),
        x if x == three(2, 6, 17) => Some(131),
        x if x == three(2, 31, 2) => Some(132),
        x if x == three(2, 31, 17) => Some(133),
        x if x == three(2, 31, 15) => Some(134),
        x if x == four(2, 2, 23, 2) => Some(136),
        x if x == four(2, 23, 2, 17) => Some(137),
        x if x == four(2, 23, 2, 15) => Some(138),
        x if x == four(2, 23, 2, 7) => Some(139),
        x if x == four(2, 23, 2, 24) => Some(140),
        x if x == ((2 << 20) | four(23, 2, 2, 17)) => Some(142),
        x if x == ((2 << 20) | four(23, 2, 2, 15)) => Some(143),
        x if x == ((2 << 20) | four(2, 17, 15, 7)) => Some(152),
        _ => None,
    }
}

#[derive(Default)]
struct Path {
    ops: Vec<u8>,
    coords: [(f64, f64); 8],
}

impl Path {
    fn push(&mut self, op: u8, x: f64, y: f64) {
        if let Some(point) = self.coords.get_mut(self.ops.len()) {
            *point = (x, y);
        }
        if self.ops.len() < MAX_PATH {
            self.ops.push(op);
        }
    }

    // Equal source coordinates, not an approximation of rendered ink.
    #[allow(clippy::float_cmp)]
    fn symbol(&self, state: &Run) -> Option<&'static str> {
        let p = &self.coords;
        let positive = p[1].0 > p[0].0 && p[1].1 == p[0].1 && p[2].0 == p[1].0 && p[2].1 > p[0].1;
        match self.ops.as_slice() {
            b"mllllmlll"
                if positive
                    && p[3].0 == p[0].0
                    && p[2].1 == p[3].1
                    && p[6].0 < p[7].0
                    && p[6].1 == p[7].1 =>
            {
                Some("◪")
            }
            b"mllllclclclllclllcccclmlcc" if positive => Some("℄"),
            b"mcclcclllccccccclccccccclllll" | b"mclclllcccccccclcccccccclllll" => Some("℄"),
            b"mcclllcccccclllccccmlccccccmcccclcc"
                if state.slots.as_slice() == [(2, 3)] && state.fills == 2 =>
            {
                Some("⌀")
            }
            b"mccccclcccccllllllllmllllmlllccccclllmcccccl" => Some("B/L"),
            b"mllllll"
                if p[1].0 < p[0].0
                    && p[1].1 == p[0].1
                    && p[2].1 > p[0].1
                    && p[2].0 > p[1].0
                    && p[5].1 < p[0].1
                    && p[5].0 == p[0].0 =>
            {
                Some("∠")
            }
            shape
                if state.slots.iter().any(|&(index, previous)| {
                    index == state.fills && (36..=61).contains(&previous)
                }) =>
            {
                match shape {
                    b"mlllllllllll" => Some("₁"),
                    b"mccccccclcccccccllll" => Some("₂"),
                    b"mlccccccclccccccclllccccccclccccccc" => Some("₃"),
                    b"mlllllllllllmlll" => Some("₄"),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

#[derive(Default)]
struct Run {
    slots: Vec<(usize, u16)>,
    advance: usize,
    previous: u16,
    fills: usize,
    found: Vec<&'static str>,
    last: Option<&'static str>,
    angle: bool,
    figure: Option<usize>,
    stroke_slot: usize,
    stroke_advance: usize,
    path: Path,
}

impl Run {
    fn add_text(&mut self, bytes: &[u8]) -> bool {
        let (codes, tail) = bytes.as_chunks::<2>();
        if !tail.is_empty() {
            return true;
        }
        for (i, code) in codes.iter().enumerate() {
            let cid = u16::from_be_bytes(*code);
            if cid == u16::MAX {
                if self.slots.len() == MAX_RUN {
                    return false;
                }
                self.slots.push((self.advance, self.previous));
                self.stroke_slot = self.stroke_advance;
                self.angle = i + 1 == codes.len() && self.previous == 3;
            }
            if cid != 3 {
                self.advance += 1;
                self.stroke_advance += 1;
            }
            if cid < 98 && b"ij=!:;\"?%".contains(&(code[1] + 29)) {
                self.advance += 1;
            }
            self.previous = cid;
        }
        true
    }

    fn finish(&mut self, results: &mut Vec<Option<&'static str>>) {
        if self.slots.len() == self.found.len() {
            results.extend(self.found.iter().copied().map(Some));
        } else if self.slots.len() == 1
            && self.found.is_empty()
            && self.angle
            && self.last == Some("∠")
        {
            results.push(self.last);
        } else {
            results.resize(results.len() + self.slots.len(), None);
        }
        self.slots.clear();
        self.found.clear();
        self.figure = None;
    }

    fn reset_text(&mut self) {
        self.advance = 0;
        self.previous = 0;
        self.fills = 0;
        self.found.clear();
        self.last = None;
        self.angle = false;
        self.figure = None;
        self.stroke_advance = 0;
        self.path.ops.clear();
    }

    fn paint(&mut self) -> bool {
        self.last = self.path.symbol(self);
        if let Some(symbol) = self.last
            && symbol != "∠"
            && (self.figure.is_some() || matches!(symbol, "℄" | "⌀"))
        {
            if self.found.len() == MAX_RUN {
                return false;
            }
            self.found.push(symbol);
        }
        self.path.ops.clear();
        self.fills += 1;
        true
    }
}

#[derive(Default)]
struct LegacyState {
    label: [u8; 4],
    bytes: usize,
    paths: usize,
    lines: [u32; 3],
    painted: usize,
    current: [u8; 4],
    labels: Vec<[u8; 4]>,
}

impl LegacyState {
    fn reset_text(&mut self) {
        self.bytes = 0;
        self.paths = 0;
        self.painted = 0;
        self.current = [0; 4];
    }

    fn add_bytes(&mut self, data: &[u8]) {
        if data.len() <= 4 && self.bytes <= 4 - data.len() {
            self.label[self.bytes..self.bytes + data.len()].copy_from_slice(data);
            self.bytes += data.len();
        } else {
            self.bytes = 5;
        }
    }

    fn end_text(&mut self) {
        let valid = self.labels.len() < MAX_MARKS
            && (2..=4).contains(&self.bytes)
            && self.label[1] == 187
            && (self.bytes < 3 || self.label[2] == 191)
            && ((self.label[0] == 0 && self.bytes <= 3)
                || (self.label[0] == 239 && self.bytes == 4));
        if !valid {
            self.bytes = 0;
        }
    }

    fn digit(&mut self) {
        let cp = match (self.paths, self.lines[0], self.lines[1], self.lines[2]) {
            (2, 16, 16, _) => 176_u8,
            (2, 28, 26, _) => b'0',
            (1, 11, _, _) => b'1',
            (1, 44, _, _) => b'2',
            (2, 11, 3, _) => b'4',
            (1, 49, _, _) => b'5',
            (1, 17, _, _) => b'7',
            (3, 48, 16, 18) => b'8',
            (2, 49, 16, _) => b'9',
            _ => 0,
        };
        if self.painted < 4 {
            self.current[self.painted] = cp;
            self.painted += 1;
        }
        if cp == 0 || (cp == 176 && self.painted != self.bytes) {
            self.bytes = 0;
        } else if self.painted == self.bytes {
            if cp == 176 && (self.label[0] == 0 || self.label[3] == self.current[0]) {
                self.labels.push(self.current);
            }
            self.bytes = 0;
        }
        self.paths = 0;
    }
}

struct ScanOutcome {
    results: Vec<Option<&'static str>>,
    labels: Vec<[u8; 4]>,
    fractions: [usize; 24],
}

fn scan(
    content: &[u8],
    marks_limit: usize,
    control: Option<&Control<'_>>,
) -> Result<Option<ScanOutcome>> {
    let mut run = Run::default();
    let mut legacy = LegacyState::default();
    let mut results = Vec::with_capacity(marks_limit);
    let mut plain = 0_usize;
    let mut plain_slots: Vec<(usize, u8)> = Vec::new();
    let mut strokes = 0_usize;
    let mut fractions = [0_usize; 24];
    let mut inside = false;
    let mut depth = 0_usize;
    let mut ops = UntypedIter::new(content);
    let mut steps = 0_usize;
    while let Some(op) = ops.next() {
        if steps.is_multiple_of(256) {
            check_cancelled(control)?;
        }
        steps += 1;
        let mut args = op.operands();
        let name = &**op.operator;
        match name {
            b"BT" => {
                run.finish(&mut results);
                legacy.reset_text();
                plain = 0;
                plain_slots.clear();
                strokes = 0;
                run.reset_text();
                inside = true;
            }
            b"ET" => {
                inside = false;
                legacy.end_text();
            }
            b"Tj" if inside => {
                if let Some(Object::String(data)) = args.next()
                    && args.next().is_none()
                {
                    let bytes = data.as_bytes();
                    legacy.add_bytes(bytes);
                    for &b in bytes {
                        if (129..=152).contains(&b) && plain_slots.len() < MAX_RUN {
                            plain_slots.push((plain, b));
                        }
                        if b != 32 {
                            plain += 1;
                        }
                    }
                    if !run.add_text(bytes) || run.slots.len() + results.len() > MAX_MARKS {
                        return Ok(None);
                    }
                }
            }
            _ if !inside && legacy.bytes > 0 && run.slots.is_empty() => match name {
                b"n" => legacy.paths = 0,
                b"m" => {
                    if legacy.paths < 3 {
                        legacy.lines[legacy.paths] = 0;
                        legacy.paths += 1;
                    }
                }
                b"l" => {
                    if legacy.paths > 0 {
                        legacy.lines[legacy.paths - 1] += 1;
                    }
                }
                b"f*" => legacy.digit(),
                b"cm" | b"q" | b"Q" | b"W*" => {}
                _ => legacy.bytes = 0,
            },
            b"BMC" | b"BDC" => {
                depth += 1;
                if !inside
                    && !run.slots.is_empty()
                    && matches!(args.next(),Some(Object::Name(n)) if matches!(n.as_ref(),b"Span"|b"Figure"))
                    && args.next().is_some()
                    && args.next().is_none()
                {
                    run.figure = Some(depth);
                }
            }
            b"EMC" => {
                if run.figure == Some(depth) {
                    run.finish(&mut results);
                }
                depth = depth.saturating_sub(1);
            }
            _ if inside || (run.slots.is_empty() && plain_slots.is_empty()) => {}
            b"S" => {
                if let Some(code) = dimension(&run.path.ops) {
                    for &(slot, expected) in &plain_slots {
                        if slot == strokes && expected == code {
                            fractions[usize::from(code - 129)] += 1;
                        }
                    }
                    if run.slots.len() == 1
                        && strokes == run.stroke_slot
                        && run.found.is_empty()
                        && let Some(val) = dimension_value(code)
                    {
                        run.found.push(val);
                    }
                }
                run.path.ops.clear();
                strokes += 1;
            }
            b"n" => run.path.ops.clear(),
            b"f*" => {
                if !run.paint() {
                    return Ok(None);
                }
            }
            key @ (b"m" | b"l" | b"c") => {
                let (Some(Object::Number(x)), Some(Object::Number(y))) = (args.next(), args.next())
                else {
                    return Ok(None);
                };
                if args.count() != if key == b"c" { 4 } else { 0 } {
                    return Ok(None);
                }
                run.path.push(key[0], x.as_f64(), y.as_f64());
            }
            _ if !run.path.ops.is_empty() => run.path.ops.resize(MAX_PATH, 0),
            _ => {}
        }
    }
    run.finish(&mut results);
    Ok(Some(ScanOutcome {
        results,
        labels: legacy.labels,
        fractions,
    }))
}

pub(super) struct PlotContext<'a> {
    pub(super) plots: &'a [usize],
    pub(super) hidden: &'a mut HashMap<usize, HiddenTag>,
    pub(super) legacy: usize,
    pub(super) fractions: usize,
    pub(super) text: &'a mut String,
    pub(super) regions: &'a mut Vec<TextRegion>,
    pub(super) mcids: &'a mut [McidRange],
}

pub(super) fn recover(
    content: &[u8],
    ctx: &mut PlotContext<'_>,
    control: Option<&Control<'_>>,
) -> Result<()> {
    if ctx.plots.len() > MAX_MARKS || content.len() > 16 * 1024 * 1024 {
        return Ok(());
    }
    let Some(outcome) = scan(content, ctx.plots.len(), control)? else {
        return Ok(());
    };
    if outcome.results.len() != ctx.plots.len() {
        return Ok(());
    }
    if outcome.labels.len() == ctx.legacy && ctx.legacy > 0 {
        let mut label_index = 0;
        for i in 0..ctx.regions.len() {
            if label_index >= outcome.labels.len() {
                break;
            }
            if !matches!(ctx.hidden.get(&i), Some(HiddenTag::Byte(0 | 239))) {
                continue;
            }
            let digits = outcome.labels[label_index];
            label_index += 1;
            let mut k = 0;
            while k < 4
                && digits[k] != 0
                && i + k < ctx.regions.len()
                && matches!(ctx.hidden.get(&(i + k)), Some(HiddenTag::Byte(_)))
            {
                k += 1;
            }
            if k > 0 && digits[k - 1] == 176 {
                for (q, &ch) in digits[..k].iter().enumerate() {
                    ctx.hidden.insert(i + q, HiddenTag::Scalar(char::from(ch)));
                }
            }
        }
    }
    let mut needed = [0_usize; 24];
    if ctx.fractions > 0 {
        for &tag in ctx.hidden.values() {
            if let HiddenTag::Byte(code @ 129..=152) = tag {
                needed[usize::from(code - 129)] += 1;
            }
        }
    }
    let mut edits: HashMap<usize, &'static str> = HashMap::new();
    let mut dim_edits = 0_usize;
    if ctx.fractions > 0 {
        for i in 0..ctx.regions.len() {
            let Some(&HiddenTag::Byte(code @ 129..=152)) = ctx.hidden.get(&i) else {
                continue;
            };
            let idx = usize::from(code - 129);
            let r = ctx.regions[i];
            if r.end - r.start == 3
                && ctx.text.get(r.start..r.end) == Some("\u{fffd}")
                && ctx.text.as_bytes().get(r.end) == Some(&b'"')
                && needed[idx] > 0
                && outcome.fractions[idx] == needed[idx]
                && dim_edits < MAX_MARKS
                && let Some(val) = dimension_value(code)
            {
                ctx.hidden.insert(i, HiddenTag::Replace(val));
                dim_edits += 1;
            }
        }
    }
    for (&region_idx, symbol) in ctx.plots.iter().zip(outcome.results) {
        if let Some(val) = symbol
            && let Some(r) = ctx.regions.get(region_idx)
            && ctx.text.get(r.start..r.end) == Some("\u{fffd}")
        {
            if val.len() == 3 {
                ctx.text.replace_range(r.start..r.end, val);
            } else if dim_edits < MAX_MARKS {
                edits.insert(region_idx, val);
                dim_edits += 1;
            }
        }
    }
    if !edits.is_empty() {
        apply_edits(&edits, ctx.text, ctx.regions, ctx.mcids)?;
    }
    Ok(())
}

/// Apply multi-byte replacements and compose hidden 3-byte UTF-8 sequences
/// without crossing MCID boundaries, updating region and MCID byte offsets.
pub(super) fn compose_hidden(
    hidden: &HashMap<usize, HiddenTag>,
    text: &mut String,
    regions: &mut Vec<TextRegion>,
    mcids: &mut [McidRange],
) -> Result<()> {
    if hidden.is_empty() {
        return Ok(());
    }
    let mut cuts: Vec<usize> = Vec::with_capacity(mcids.len() * 2);
    for range in mcids.iter() {
        cuts.push(range.start);
        cuts.push(range.end);
    }
    cuts.sort_unstable();
    cuts.dedup();
    let mut cut_map: HashMap<usize, usize> = HashMap::with_capacity(cuts.len());
    let mut cut_idx = 0;

    let old = std::mem::take(text);
    let old_regions = std::mem::take(regions);
    let mut out = String::with_capacity(old.len());
    let mut out_regions = Vec::with_capacity(old_regions.len());
    let mut old_pos = 0_usize;
    let mut i = 0_usize;

    while i < old_regions.len() {
        let r = old_regions[i];
        while cut_idx < cuts.len() && cuts[cut_idx] <= r.start {
            let boundary = cuts[cut_idx];
            if boundary > old_pos {
                out.push_str(&old[old_pos..boundary]);
                old_pos = boundary;
            }
            cut_map.insert(boundary, out.len());
            cut_idx += 1;
        }
        if r.start > old_pos {
            out.push_str(&old[old_pos..r.start]);
        }
        let next_cut = cuts.get(cut_idx).copied().unwrap_or(usize::MAX);
        match hidden.get(&i).copied() {
            Some(HiddenTag::Scalar(ch)) => {
                let mut buf = [0_u8; 4];
                let s = ch.encode_utf8(&mut buf);
                if out.len().saturating_add(s.len()) > Limits::MAX_TEXT {
                    return Err(Error::limit("Extracted PDF text exceeds limit"));
                }
                let start = out.len();
                out.push_str(s);
                let mut region = r;
                region.start = start;
                region.end = out.len();
                out_regions.push(region);
                old_pos = r.end;
                i += 1;
            }
            Some(HiddenTag::Replace(val)) => {
                if out.len().saturating_add(val.len()) > Limits::MAX_TEXT {
                    return Err(Error::limit("Extracted PDF text exceeds limit"));
                }
                let start = out.len();
                out.push_str(val);
                let mut region = r;
                region.start = start;
                region.end = out.len();
                out_regions.push(region);
                old_pos = r.end;
                i += 1;
            }
            Some(HiddenTag::Byte(b @ (239 | 226 | 238)))
                if i + 2 < old_regions.len()
                    && old_regions[i + 1].start == r.end
                    && old_regions[i + 2].start == old_regions[i + 1].end
                    && old_regions[i + 2].end <= next_cut
                    && let (Some(HiddenTag::Byte(x)), Some(HiddenTag::Byte(y))) =
                        (hidden.get(&(i + 1)), hidden.get(&(i + 2)))
                    && let Some(ch) = match (b, x, y) {
                        (239, 187, 191) => Some('\u{feff}'),
                        (226, 136, 133) => Some('\u{2205}'),
                        (238, 128, 128)
                            if out.as_bytes().last().is_some_and(u8::is_ascii_digit) =>
                        {
                            Some('\u{b0}')
                        }
                        _ => None,
                    } =>
            {
                let mut buf = [0_u8; 4];
                let s = ch.encode_utf8(&mut buf);
                if out.len().saturating_add(s.len()) > Limits::MAX_TEXT {
                    return Err(Error::limit("Extracted PDF text exceeds limit"));
                }
                let start = out.len();
                out.push_str(s);
                let mut region = r;
                region.start = start;
                region.end = out.len();
                region.quad[2..6].copy_from_slice(&old_regions[i + 2].quad[2..6]);
                out_regions.push(region);
                old_pos = old_regions[i + 2].end;
                i += 3;
            }
            _ => {
                let slice = &old[r.start..r.end];
                if out.len().saturating_add(slice.len()) > Limits::MAX_TEXT {
                    return Err(Error::limit("Extracted PDF text exceeds limit"));
                }
                let start = out.len();
                out.push_str(slice);
                let mut region = r;
                region.start = start;
                region.end = out.len();
                out_regions.push(region);
                old_pos = r.end;
                i += 1;
            }
        }
    }
    while cut_idx < cuts.len() {
        let boundary = cuts[cut_idx];
        if boundary > old_pos {
            out.push_str(&old[old_pos..boundary]);
            old_pos = boundary;
        }
        cut_map.insert(boundary, out.len());
        cut_idx += 1;
    }
    if old_pos < old.len() {
        out.push_str(&old[old_pos..]);
    }
    for range in mcids.iter_mut() {
        if let Some(&mapped) = cut_map.get(&range.start) {
            range.start = mapped;
        }
        if let Some(&mapped) = cut_map.get(&range.end) {
            range.end = mapped;
        }
    }
    *text = out;
    *regions = out_regions;
    Ok(())
}

fn apply_edits(
    edits: &HashMap<usize, &'static str>,
    text: &mut String,
    regions: &mut Vec<TextRegion>,
    mcids: &mut [McidRange],
) -> Result<()> {
    let hidden: HashMap<usize, HiddenTag> = edits
        .iter()
        .map(|(&idx, &val)| (idx, HiddenTag::Replace(val)))
        .collect();
    compose_hidden(&hidden, text, regions, mcids)
}

#[cfg(test)]
mod tests {
    use super::*;
    const SQUARE: &str =
        "10 10 m 20 10 l 20 20 l 10 20 l 10 10 l 12 12 m 13 12 l 15 12 l 14 15 l f*";

    fn run_recover(input: &[u8], text: &mut String) {
        let pos = text.find('\u{fffd}').unwrap();
        let mut regions = vec![TextRegion {
            start: pos,
            end: pos + 3,
            quad: [0.; 8],
            flags: 0,
        }];
        let mut hidden = HashMap::new();
        let mut ctx = PlotContext {
            plots: &[0],
            hidden: &mut hidden,
            legacy: 0,
            fractions: 0,
            text,
            regions: &mut regions,
            mcids: &mut [],
        };
        recover(input, &mut ctx, None).unwrap();
    }

    #[test]
    fn whole_runs_and_measured_shape_must_agree() {
        let group = format!("/Span << /MCID 2 >> BDC {SQUARE} EMC");
        let mut text = "\u{fffd}".to_owned();
        for (input, expected) in [
            (format!("BT <ffff> Tj ET {group}"), "◪"),
            (format!("BT <ffff> Tj ET {SQUARE}"), "\u{fffd}"),
            (format!("BT <ffffffff> Tj ET {group}"), "\u{fffd}"),
            (
                format!("BT <ffff> Tj ET {}", group.replace("20 20 l", "21 20 l")),
                "\u{fffd}",
            ),
            (
                format!(
                    "BT <ffff> Tj ET {}",
                    group.replace(" EMC", &format!(" {SQUARE} EMC"))
                ),
                "\u{fffd}",
            ),
        ] {
            text.clear();
            text.push('\u{fffd}');
            run_recover(input.as_bytes(), &mut text);
            assert_eq!(text, expected);
        }
    }

    #[test]
    fn center_line_needs_the_complete_path_and_preserves_offsets() {
        let mut input = String::from("BT <ffff> Tj ET ");
        for segment in b"mcclcclllccccccclccccccclllll" {
            input.push_str(match segment {
                b'm' => "0 0 m ",
                b'l' => "1 1 l ",
                _ => "0 0 1 1 2 2 c ",
            });
        }
        let mut text = "A\u{fffd}B".to_owned();
        run_recover(format!("{input}l f*").as_bytes(), &mut text);
        assert_eq!(text, "A\u{fffd}B");
        run_recover(format!("{input}f*").as_bytes(), &mut text);
        assert_eq!(text, "A℄B");
        assert_eq!(text.find('B'), Some(4));
    }

    #[test]
    fn excess_markers_disable_recovery() {
        let mut run = Run::default();
        assert!(run.add_text(&[0xff; MAX_RUN * 2]));
        assert!(!run.add_text(&[0xff; 2]));
    }

    fn poly_glyph(counts: &[usize]) -> String {
        let mut out = String::new();
        for &n in counts {
            out.push_str("0 0 m ");
            for _ in 0..n {
                out.push_str("1 1 l ");
            }
        }
        out.push_str("f* ");
        out
    }

    #[test]
    fn legacy_degree_labels_and_stacked_dimensions_preserve_mcids() {
        // 3-byte legacy placeholder [0x00, 0xBB, 0xBF] over polygonal "90°".
        let content = format!(
            "BT <00BBBF> Tj ET {}{}{}",
            poly_glyph(&[49, 16]),
            poly_glyph(&[28, 26]),
            poly_glyph(&[16, 16]),
        );
        let mut text = "\u{fffd}\u{00bb}\u{00bf}X".to_owned();
        let mut regions = vec![
            TextRegion {
                start: 0,
                end: 3,
                quad: [0.; 8],
                flags: 2,
            },
            TextRegion {
                start: 3,
                end: 5,
                quad: [0.; 8],
                flags: 2,
            },
            TextRegion {
                start: 5,
                end: 7,
                quad: [0.; 8],
                flags: 2,
            },
            TextRegion {
                start: 7,
                end: 8,
                quad: [0.; 8],
                flags: 0,
            },
        ];
        let mut hidden = HashMap::from([
            (0, HiddenTag::Byte(0)),
            (1, HiddenTag::Byte(187)),
            (2, HiddenTag::Byte(191)),
        ]);
        let mut mcids = [McidRange {
            mcid: 1,
            stream: 0,
            start: 0,
            end: 8,
        }];
        let mut ctx = PlotContext {
            plots: &[],
            hidden: &mut hidden,
            legacy: 1,
            fractions: 0,
            text: &mut text,
            regions: &mut regions,
            mcids: &mut mcids,
        };
        recover(content.as_bytes(), &mut ctx, None).unwrap();
        compose_hidden(&hidden, &mut text, &mut regions, &mut mcids).unwrap();
        assert_eq!(text, "90\u{b0}X");
        assert_eq!(regions.len(), 4);
        assert_eq!((mcids[0].start, mcids[0].end), (0, text.len()));

        // 4-byte [0xEF, 0xBB, 0xBF, '2'] requires label[3] == first painted digit.
        let good4 = format!(
            "BT <EFBBBF32> Tj ET {}{}{}{}",
            poly_glyph(&[44]),
            poly_glyph(&[17]),
            poly_glyph(&[28, 26]),
            poly_glyph(&[16, 16]),
        );
        let bad4 = good4.replace("<EFBBBF32>", "<EFBBBF33>");
        for (stream, expected) in [(good4, "270\u{b0}"), (bad4, "\u{feff}3")] {
            let last_char = if expected.ends_with('3') { '3' } else { '2' };
            let mut t = format!("\u{fffd}\u{00bb}\u{00bf}{last_char}");
            let mut regs = vec![
                TextRegion {
                    start: 0,
                    end: 3,
                    quad: [0., 0., 0., 0., 0., 5., 0., 5.],
                    flags: 2,
                },
                TextRegion {
                    start: 3,
                    end: 5,
                    quad: [0., 0., 2., 0., 2., 5., 0., 5.],
                    flags: 2,
                },
                TextRegion {
                    start: 5,
                    end: 7,
                    quad: [2., 0., 4., 0., 4., 5., 2., 5.],
                    flags: 2,
                },
                TextRegion {
                    start: 7,
                    end: 8,
                    quad: [4., 0., 6., 0., 6., 5., 4., 5.],
                    flags: 2,
                },
            ];
            let mut h = HashMap::from([
                (0, HiddenTag::Byte(239)),
                (1, HiddenTag::Byte(187)),
                (2, HiddenTag::Byte(191)),
                (3, HiddenTag::Byte(last_char as u8)),
            ]);
            let mut m = [];
            let mut c = PlotContext {
                plots: &[],
                hidden: &mut h,
                legacy: 1,
                fractions: 0,
                text: &mut t,
                regions: &mut regs,
                mcids: &mut m,
            };
            recover(stream.as_bytes(), &mut c, None).unwrap();
            compose_hidden(&h, &mut t, &mut regs, &mut m).unwrap();
            assert_eq!(t, expected);
        }

        // Stacked dimension stroke 129 ("1/2") needs matching count and trailing '"'.
        let stroke_half = format!(
            "BT <8122> Tj ET 0 0 m {}0 0 m 1 1 l 0 0 m 1 1 l S",
            "1 1 l ".repeat(14),
        );
        for (suffix, expected) in [("\"", "1/2\""), ("x", "\u{fffd}x")] {
            let mut t = format!("\u{fffd}{suffix}");
            let mut regs = vec![
                TextRegion {
                    start: 0,
                    end: 3,
                    quad: [0.; 8],
                    flags: 2,
                },
                TextRegion {
                    start: 3,
                    end: 4,
                    quad: [0.; 8],
                    flags: 2,
                },
            ];
            let mut h = HashMap::from([(0, HiddenTag::Byte(129))]);
            let mut m = [McidRange {
                mcid: 3,
                stream: 0,
                start: 0,
                end: 4,
            }];
            let mut c = PlotContext {
                plots: &[],
                hidden: &mut h,
                legacy: 0,
                fractions: 1,
                text: &mut t,
                regions: &mut regs,
                mcids: &mut m,
            };
            recover(stroke_half.as_bytes(), &mut c, None).unwrap();
            compose_hidden(&h, &mut t, &mut regs, &mut m).unwrap();
            assert_eq!(t, expected);
            assert_eq!((m[0].start, m[0].end), (0, t.len()));
        }
    }

    #[test]
    fn compose_hidden_never_joins_across_mcid_boundaries() {
        let mut text = "\u{fffd}\u{00bb}\u{00bf}".to_owned();
        let mut regions = vec![
            TextRegion {
                start: 0,
                end: 3,
                quad: [0.; 8],
                flags: 2,
            },
            TextRegion {
                start: 3,
                end: 5,
                quad: [0.; 8],
                flags: 2,
            },
            TextRegion {
                start: 5,
                end: 7,
                quad: [0.; 8],
                flags: 2,
            },
        ];
        let hidden = HashMap::from([
            (0, HiddenTag::Byte(239)),
            (1, HiddenTag::Byte(187)),
            (2, HiddenTag::Byte(191)),
        ]);
        let mut split = [McidRange {
            mcid: 1,
            stream: 0,
            start: 0,
            end: 5,
        }];
        compose_hidden(&hidden, &mut text, &mut regions, &mut split).unwrap();
        assert_eq!(text, "\u{fffd}\u{00bb}\u{00bf}");
        assert_eq!(regions.len(), 3);

        let mut unified = [McidRange {
            mcid: 1,
            stream: 0,
            start: 0,
            end: 7,
        }];
        compose_hidden(&hidden, &mut text, &mut regions, &mut unified).unwrap();
        assert_eq!(text, "\u{feff}");
        assert_eq!(regions.len(), 1);
        assert_eq!((unified[0].start, unified[0].end), (0, 3));
    }
}
