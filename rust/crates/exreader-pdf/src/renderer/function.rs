// SPDX-License-Identifier: MIT

//! Complete ISO 32000-1 PDF function parser and evaluator (Types 0, 2, 3, and 4)
//! with cycle detection, depth/node/corner/computation budgets, and strict validation.

use std::collections::HashSet;

use exreader_core::error::{Control, Error, Result, check_cancelled};
use hayro_syntax::object::{Array, Dict, MaybeRef, Object, ObjectIdentifier, Stream};

use super::profile::Profiles;

const MAX_FUNC_DEPTH: usize = 16;
const MAX_FUNC_NODES: usize = 512;
const MAX_SAMPLE_CORNERS: usize = 65_536;
const MAX_SAMPLE_COUNT: usize = 262_144;
const MAX_CALC_STACK: usize = 100;
const MAX_CALC_OPS_PER_CALL: usize = 100_000;
const DEFAULT_COLOR_BUDGET: usize = 1_000_000;

/// Shared computation budget and ICC profiles for the colors of a page.
pub(crate) struct EvalBudget<'a> {
    remaining: usize,
    run_work: usize,
    control: Option<&'a Control<'a>>,
    pub(crate) profiles: Profiles,
    pub(super) repeated: super::image::Repeated,
}

impl<'a> EvalBudget<'a> {
    pub(crate) fn new(control: Option<&'a Control<'a>>) -> Self {
        Self {
            remaining: DEFAULT_COLOR_BUDGET,
            run_work: 0,
            control,
            profiles: Profiles::default(),
            repeated: super::image::Repeated::default(),
        }
    }

    /// Compressed image preview work is shared by the page and its masks,
    /// independently of executed color-function instructions.
    pub(super) fn charge_runs(&mut self, amount: usize) -> Result<()> {
        const MAX_WORK: usize = 256 * 1024 * 1024;
        if amount > MAX_WORK - self.run_work {
            return Err(Error::limit("PDF decompression work budget exceeded"));
        }
        let next = self.run_work + amount;
        if next >> 16 != self.run_work >> 16 {
            self.check()?;
        }
        self.run_work = next;
        Ok(())
    }

    pub(crate) fn charge(&mut self, steps: usize) -> Result<()> {
        if steps > self.remaining {
            return Err(Error::limit("PDF colour computation budget exceeded"));
        }
        self.remaining -= steps;
        if self.remaining.is_multiple_of(256) {
            check_cancelled(self.control)?;
        }
        Ok(())
    }

    pub(crate) fn check(&self) -> Result<()> {
        check_cancelled(self.control)
    }
}

struct ParseState<'a> {
    visiting: HashSet<ObjectIdentifier>,
    nodes: usize,
    control: Option<&'a Control<'a>>,
}

impl<'a> ParseState<'a> {
    fn new(control: Option<&'a Control<'a>>) -> Self {
        Self {
            visiting: HashSet::new(),
            nodes: 0,
            control,
        }
    }

    fn visit_node(&mut self, depth: usize) -> Result<()> {
        check_cancelled(self.control)?;
        if depth >= MAX_FUNC_DEPTH {
            return Err(Error::limit("PDF function nesting depth exceeded"));
        }
        self.nodes += 1;
        if self.nodes > MAX_FUNC_NODES {
            return Err(Error::limit("PDF function node budget exceeded"));
        }
        Ok(())
    }
}

/// Parsed and validated PDF function (Types 0, 2, 3, or 4).
#[derive(Clone, Debug)]
pub(crate) struct PdfFunction {
    domain: Vec<(f64, f64)>,
    range: Option<Vec<(f64, f64)>>,
    kind: FunctionKind,
}

#[derive(Clone, Debug)]
enum FunctionKind {
    Sampled(SampledFunc),
    Exponential(ExponentialFunc),
    Stitching(StitchingFunc),
    Calculator(Vec<CalcOp>),
}

#[derive(Clone, Debug)]
struct SampledFunc {
    size: Vec<u32>,
    strides: Vec<usize>,
    bps: u32,
    order: u8,
    encode: Vec<(f64, f64)>,
    decode: Vec<(f64, f64)>,
    samples: Vec<u8>,
    n_out: usize,
}

#[derive(Clone, Debug)]
struct ExponentialFunc {
    c0: Vec<f64>,
    c1: Vec<f64>,
    exponent: f64,
}

#[derive(Clone, Debug)]
struct StitchingFunc {
    functions: Vec<PdfFunction>,
    bounds: Vec<f64>,
    encode: Vec<(f64, f64)>,
}

#[derive(Clone, Debug)]
enum CalcOp {
    Num(f64),
    Bool(bool),
    Proc(Vec<CalcOp>),
    Abs,
    Add,
    Atan,
    Ceiling,
    Cos,
    Cvi,
    Cvr,
    Div,
    Exp,
    Floor,
    Idiv,
    Ln,
    Log,
    Mod,
    Mul,
    Neg,
    Round,
    Sin,
    Sqrt,
    Sub,
    Truncate,
    And,
    Bitshift,
    Eq,
    Ge,
    Gt,
    Le,
    Lt,
    Ne,
    Not,
    Or,
    Xor,
    If,
    IfElse,
    Copy,
    Dup,
    Exch,
    Index,
    Pop,
    Roll,
}

#[derive(Clone, Copy, Debug)]
enum CalcVal {
    Num(f64),
    Bool(bool),
}

impl PdfFunction {
    /// Parse a PDF function from a dictionary/stream object or an indirect ref inside a dict.
    pub(crate) fn from_dict_entry(
        dict: &Dict<'_>,
        key: &[u8],
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let mut state = ParseState::new(control);
        let obj_id = dict.get_raw::<Object<'_>>(key).and_then(|o| match o {
            MaybeRef::Ref(r) => Some(r.into()),
            MaybeRef::NotRef(_) => None,
        });
        let obj = dict
            .get::<Object<'_>>(key)
            .ok_or_else(|| Error::format("Missing PDF function"))?;
        Self::parse_obj(&obj, obj_id, 0, &mut state)
    }

    /// Parse a PDF function from an arbitrary object (for arrays of functions, etc.).
    pub(crate) fn from_object(
        obj: &Object<'_>,
        obj_id: Option<ObjectIdentifier>,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let mut state = ParseState::new(control);
        Self::parse_obj(obj, obj_id, 0, &mut state)
    }

    /// Vector work charged per sample even if a transfer result was cached.
    /// This is independent of the interpreter's executed-operation limit.
    pub(super) fn sample_cost(&self) -> usize {
        fn calculator(ops: &[CalcOp]) -> usize {
            ops.iter()
                .map(|op| match op {
                    CalcOp::Copy | CalcOp::Roll => 100,
                    CalcOp::Atan
                    | CalcOp::Cos
                    | CalcOp::Exp
                    | CalcOp::Ln
                    | CalcOp::Log
                    | CalcOp::Sin
                    | CalcOp::Sqrt => 32,
                    // One conditional jump per braced block, including the
                    // jump past an alternate branch. The terminator is syntax.
                    CalcOp::Proc(inner) => 1 + calculator(inner),
                    CalcOp::If | CalcOp::IfElse => 0,
                    _ => 1,
                })
                .sum()
        }

        let inputs = self.num_inputs();
        let outputs = self.num_outputs();
        match &self.kind {
            FunctionKind::Calculator(ops) => calculator(ops) + 2 * (inputs + outputs),
            FunctionKind::Exponential(_) => 32 + outputs,
            FunctionKind::Stitching(s) => {
                let max = s.functions.iter().map(Self::sample_cost).max().unwrap_or(0);
                max + if s.functions.len() > 64 { 12 } else { 10 }
            }
            FunctionKind::Sampled(s) => {
                let width = if s.order == 3 { 4 } else { 2 };
                let corners = s
                    .size
                    .iter()
                    .fold(1usize, |n, &dim| n.saturating_mul(width.min(dim as usize)));
                (32 * inputs + 4 * outputs)
                    .saturating_add(corners.saturating_mul(4 * inputs + 8 * outputs))
            }
        }
    }

    pub(crate) fn num_inputs(&self) -> usize {
        self.domain.len()
    }

    pub(crate) fn num_outputs(&self) -> usize {
        if let Some(r) = &self.range {
            return r.len();
        }
        match &self.kind {
            FunctionKind::Sampled(s) => s.n_out,
            FunctionKind::Exponential(e) => e.c0.len(),
            FunctionKind::Stitching(s) => s.functions.first().map_or(0, Self::num_outputs),
            FunctionKind::Calculator(_) => 0,
        }
    }

    fn parse_obj(
        obj: &Object<'_>,
        obj_id: Option<ObjectIdentifier>,
        depth: usize,
        state: &mut ParseState<'_>,
    ) -> Result<Self> {
        state.visit_node(depth)?;
        if let Some(id) = obj_id
            && !state.visiting.insert(id)
        {
            return Err(Error::format("Cyclic PDF function reference"));
        }
        let res = match obj {
            Object::Dict(d) => Self::parse_dict(d, None, depth, state),
            Object::Stream(s) => Self::parse_dict(s.dict(), Some(s), depth, state),
            _ => Err(Error::format("Invalid PDF function object")),
        };
        if let Some(id) = obj_id {
            state.visiting.remove(&id);
        }
        res
    }

    fn parse_dict(
        dict: &Dict<'_>,
        stream: Option<&Stream<'_>>,
        depth: usize,
        state: &mut ParseState<'_>,
    ) -> Result<Self> {
        let ftype = dict
            .get::<i32>(b"FunctionType")
            .ok_or_else(|| Error::format("Missing PDF FunctionType"))?;
        let domain = parse_pairs(dict, b"Domain", true)?
            .ok_or_else(|| Error::format("Missing PDF function Domain"))?;
        if domain.is_empty() {
            return Err(Error::format("Empty PDF function Domain"));
        }
        let range = parse_optional_pairs(dict, b"Range", true)?;
        let kind = match ftype {
            0 => {
                let s = stream.ok_or_else(|| Error::format("Sampled function must be a stream"))?;
                let range_ref = range
                    .as_ref()
                    .ok_or_else(|| Error::format("Sampled function requires Range"))?;
                FunctionKind::Sampled(parse_sampled(dict, s, &domain, range_ref, state.control)?)
            }
            2 => FunctionKind::Exponential(parse_exponential(dict, &domain, range.as_deref())?),
            3 => FunctionKind::Stitching(parse_stitching(
                dict,
                &domain,
                range.as_deref(),
                depth,
                state,
            )?),
            4 => {
                let s =
                    stream.ok_or_else(|| Error::format("Calculator function must be a stream"))?;
                let _range_ref = range
                    .as_ref()
                    .ok_or_else(|| Error::format("Calculator function requires Range"))?;
                let data = s
                    .decoded()
                    .map_err(|_| Error::format("Failed to decode calculator function stream"))?;
                FunctionKind::Calculator(parse_calculator(&data)?)
            }
            _ => return Err(Error::format("Unsupported PDF FunctionType")),
        };
        Ok(Self {
            domain,
            range,
            kind,
        })
    }

    /// Evaluate the function for `inputs`, writing outputs into `out`.
    pub(crate) fn eval(
        &self,
        inputs: &[f64],
        out: &mut [f64],
        budget: &mut EvalBudget<'_>,
    ) -> Result<()> {
        budget.charge(1)?;
        if inputs.len() != self.domain.len() || out.len() != self.num_outputs() {
            return Err(Error::format("PDF function arity mismatch"));
        }
        let mut clamped = [0.0f64; 32];
        if inputs.len() > clamped.len() {
            return Err(Error::limit("PDF function input arity exceeds 32"));
        }
        for (i, (&x, &(d0, d1))) in inputs.iter().zip(&self.domain).enumerate() {
            clamped[i] = x.clamp(d0, d1);
        }
        let x = &clamped[..inputs.len()];
        match &self.kind {
            FunctionKind::Sampled(s) => s.eval(x, &self.domain, out, budget)?,
            FunctionKind::Exponential(e) => e.eval(x[0], out)?,
            FunctionKind::Stitching(s) => s.eval(x[0], &self.domain[0], out, budget)?,
            FunctionKind::Calculator(ops) => eval_calculator(ops, x, out, budget)?,
        }
        if let Some(range) = &self.range {
            for (v, &(r0, r1)) in out.iter_mut().zip(range) {
                if !v.is_finite() {
                    return Err(Error::format("Non-finite PDF function output"));
                }
                *v = v.clamp(r0, r1);
            }
        } else {
            for v in out.iter() {
                if !v.is_finite() {
                    return Err(Error::format("Non-finite PDF function output"));
                }
            }
        }
        Ok(())
    }
}

fn parse_numbers(array: &Array<'_>) -> Result<Vec<f64>> {
    let mut vals = Vec::new();
    for obj in array.iter::<Object<'_>>() {
        match obj {
            Object::Number(n) => {
                let v = n.as_f64();
                if !v.is_finite() {
                    return Err(Error::format("Non-finite number in PDF function array"));
                }
                vals.push(v);
            }
            _ => return Err(Error::format("Non-numeric entry in PDF function array")),
        }
    }
    Ok(vals)
}

fn parse_pairs(dict: &Dict<'_>, key: &[u8], ordered: bool) -> Result<Option<Vec<(f64, f64)>>> {
    match dict.get::<Object<'_>>(key) {
        None => Ok(None),
        Some(Object::Array(arr)) => number_pairs(&arr, ordered).map(Some),
        Some(_) => Err(Error::format("Expected array in PDF function dictionary")),
    }
}

fn number_pairs(arr: &Array<'_>, ordered: bool) -> Result<Vec<(f64, f64)>> {
    let nums = parse_numbers(arr)?;
    if nums.is_empty() || nums.len() % 2 != 0 {
        return Err(Error::format("Invalid pair array length in PDF function"));
    }
    nums.as_chunks::<2>()
        .0
        .iter()
        .map(|&[lo, hi]| {
            if ordered && lo > hi {
                return Err(Error::format("Inverted PDF function domain/range pair"));
            }
            Ok((lo, hi))
        })
        .collect()
}

fn parse_optional_pairs(
    dict: &Dict<'_>,
    key: &[u8],
    ordered: bool,
) -> Result<Option<Vec<(f64, f64)>>> {
    match dict.get::<Object<'_>>(key) {
        None | Some(Object::Null(_)) => Ok(None),
        Some(Object::Array(arr)) => number_pairs(&arr, ordered).map(Some),
        Some(_) => Err(Error::format("Invalid PDF function dictionary entry")),
    }
}

fn parse_sampled(
    dict: &Dict<'_>,
    stream: &Stream<'_>,
    domain: &[(f64, f64)],
    range: &[(f64, f64)],
    control: Option<&Control<'_>>,
) -> Result<SampledFunc> {
    check_cancelled(control)?;
    let m = domain.len();
    let n = range.len();
    let size_arr = dict
        .get::<Array<'_>>(b"Size")
        .ok_or_else(|| Error::format("Sampled function missing Size"))?;
    let mut size = Vec::with_capacity(m);
    for obj in size_arr.iter::<Object<'_>>() {
        let Object::Number(num) = obj else {
            return Err(Error::format("Invalid Size entry in sampled function"));
        };
        let v = num.as_f64();
        if !v.is_finite() || v <= 0.0 || v.fract() != 0.0 {
            return Err(Error::format("Invalid Size value in sampled function"));
        }
        if v > f64::from(u32::MAX) {
            return Err(Error::limit("Sampled function Size exceeds 32-bit limit"));
        }
        size.push(v as u32);
    }
    if size.len() != m {
        return Err(Error::format(
            "Sampled function Size/Domain length mismatch",
        ));
    }
    let bps = match dict.get::<Object<'_>>(b"BitsPerSample") {
        Some(Object::Number(num)) => {
            let v = num.as_f64();
            if v.fract() != 0.0 || v < 1.0 {
                return Err(Error::format("Invalid BitsPerSample"));
            }
            let b = v as u32;
            if !matches!(b, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32) {
                return Err(Error::format("Unsupported BitsPerSample"));
            }
            b
        }
        _ => return Err(Error::format("Missing BitsPerSample")),
    };
    let order = match dict.get::<Object<'_>>(b"Order") {
        None | Some(Object::Null(_)) => 1u8,
        Some(Object::Number(num)) => [1u8, 3]
            .into_iter()
            .find(|&n| (num.as_f64() - f64::from(n)).abs() < f64::EPSILON)
            .ok_or_else(|| Error::format("Invalid sampled function Order"))?,
        Some(_) => return Err(Error::format("Invalid sampled function Order")),
    };
    let encode = match parse_optional_pairs(dict, b"Encode", false)? {
        Some(e) => {
            if e.len() != m {
                return Err(Error::format("Sampled function Encode length mismatch"));
            }
            e
        }
        None => size.iter().map(|&s| (0.0, f64::from(s - 1))).collect(),
    };
    let decode = match parse_optional_pairs(dict, b"Decode", false)? {
        Some(d) => {
            if d.len() != n {
                return Err(Error::format("Sampled function Decode length mismatch"));
            }
            d
        }
        None => range.to_vec(),
    };

    // Check interpolation corner budget BEFORE reading/decoding stream data.
    let mut corners = 1usize;
    for &s in &size {
        let taps = if s == 1 {
            1usize
        } else if order == 3 {
            (s as usize).min(4)
        } else {
            2usize
        };
        corners = corners.saturating_mul(taps);
        if corners > MAX_SAMPLE_CORNERS {
            return Err(Error::limit(
                "Sampled function interpolation exceeds 65536 corners",
            ));
        }
    }

    // Compute total sample points and check limit before decoding payload.
    let mut total_points = 1usize;
    let mut strides = Vec::with_capacity(m);
    for &s in &size {
        strides.push(total_points);
        total_points = total_points
            .checked_mul(s as usize)
            .ok_or_else(|| Error::limit("Sampled function table size overflow"))?;
        if total_points > MAX_SAMPLE_COUNT {
            return Err(Error::limit("Sampled function table exceeds size limit"));
        }
    }

    let total_bits = (total_points as u64)
        .checked_mul(n as u64)
        .and_then(|v| v.checked_mul(u64::from(bps)))
        .ok_or_else(|| Error::limit("Sampled function bit count overflow"))?;
    let required_bytes = total_bits.div_ceil(8) as usize;
    let data = stream
        .decoded()
        .map_err(|_| Error::format("Failed to decode sampled function stream"))?;
    if data.len() < required_bytes {
        return Err(Error::format("Truncated sampled function stream"));
    }
    // Reject extra trailing bytes when single-sample table has non-matching payload.
    if total_points == 1 && data.len() > required_bytes {
        return Err(Error::format("Oversized single-sample function stream"));
    }

    Ok(SampledFunc {
        size,
        strides,
        bps,
        order,
        encode,
        decode,
        samples: data.into_owned(),
        n_out: n,
    })
}

impl SampledFunc {
    fn read_sample(&self, point_idx: usize, ch: usize) -> f64 {
        let sample_index = point_idx * self.n_out + ch;
        let bps = self.bps as usize;
        let bit_offset = sample_index * bps;
        let byte_offset = bit_offset / 8;
        let bit_rem = bit_offset % 8;
        let raw: u64 = match self.bps {
            8 => u64::from(self.samples[byte_offset]),
            16 => u64::from(u16::from_be_bytes([
                self.samples[byte_offset],
                self.samples[byte_offset + 1],
            ])),
            24 => {
                (u64::from(self.samples[byte_offset]) << 16)
                    | (u64::from(self.samples[byte_offset + 1]) << 8)
                    | u64::from(self.samples[byte_offset + 2])
            }
            32 => u64::from(u32::from_be_bytes([
                self.samples[byte_offset],
                self.samples[byte_offset + 1],
                self.samples[byte_offset + 2],
                self.samples[byte_offset + 3],
            ])),
            _ => {
                let mut acc = 0u64;
                let mut bits_left = bps;
                let mut bi = byte_offset;
                let mut rem = bit_rem;
                while bits_left > 0 {
                    let avail = 8 - rem;
                    let take = bits_left.min(avail);
                    let shift = avail - take;
                    let mask = ((1u16 << take) - 1) as u8;
                    let part = (self.samples[bi] >> shift) & mask;
                    acc = (acc << take) | u64::from(part);
                    bits_left -= take;
                    rem += take;
                    if rem == 8 {
                        rem = 0;
                        bi += 1;
                    }
                }
                acc
            }
        };
        let max_val = ((1u64 << self.bps) - 1) as f64;
        (raw as f64) / max_val
    }

    fn eval(
        &self,
        x: &[f64],
        domain: &[(f64, f64)],
        out: &mut [f64],
        budget: &mut EvalBudget<'_>,
    ) -> Result<()> {
        let m = self.size.len();
        let mut axis_indices = [[0usize; 4]; 32];
        let mut axis_weights = [[0.0f64; 4]; 32];
        let mut axis_counts = [1usize; 32];

        for i in 0..m {
            let (d0, d1) = domain[i];
            let (e0, e1) = self.encode[i];
            let s_max = f64::from(self.size[i] - 1);
            let e = if (d1 - d0).abs() <= f64::EPSILON {
                e0
            } else {
                e0 + ((x[i] - d0) / (d1 - d0)) * (e1 - e0)
            }
            .clamp(0.0, s_max);

            let sz = self.size[i] as usize;
            if sz == 1 {
                axis_counts[i] = 1;
                axis_indices[i][0] = 0;
                axis_weights[i][0] = 1.0;
            } else if self.order == 3 && sz >= 3 {
                let lo = (e.floor() as usize).min(sz - 2);
                let t = (e - lo as f64).clamp(0.0, 1.0);
                let t2 = t * t;
                let t3 = t2 * t;
                // Catmull-Rom cubic basis weights.
                let w0 = 0.5 * (-t + 2.0 * t2 - t3);
                let w1 = f64::midpoint(2.0 - 5.0 * t2, 3.0 * t3);
                let w2 = 0.5 * (t + 4.0 * t2 - 3.0 * t3);
                let w3 = f64::midpoint(-t2, t3);
                axis_counts[i] = 4;
                axis_indices[i] = [lo.saturating_sub(1), lo, lo + 1, (lo + 2).min(sz - 1)];
                axis_weights[i] = [w0, w1, w2, w3];
            } else {
                let lo = (e.floor() as usize).min(sz - 2);
                let hi = lo + 1;
                let t = (e - lo as f64).clamp(0.0, 1.0);
                if t <= 0.0 {
                    axis_counts[i] = 1;
                    axis_indices[i][0] = lo;
                    axis_weights[i][0] = 1.0;
                } else if t >= 1.0 {
                    axis_counts[i] = 1;
                    axis_indices[i][0] = hi;
                    axis_weights[i][0] = 1.0;
                } else {
                    axis_counts[i] = 2;
                    axis_indices[i][0] = lo;
                    axis_indices[i][1] = hi;
                    axis_weights[i][0] = 1.0 - t;
                    axis_weights[i][1] = t;
                }
            }
        }

        for v in out.iter_mut() {
            *v = 0.0;
        }

        // Iterate over all active tensor corners iteratively (no recursion).
        let mut cursor = [0usize; 32];
        loop {
            let mut idx = 0usize;
            let mut weight = 1.0f64;
            for i in 0..m {
                let k = cursor[i];
                idx += axis_indices[i][k] * self.strides[i];
                weight *= axis_weights[i][k];
            }
            if weight != 0.0 {
                budget.charge(1)?;
                for (ch, slot) in out.iter_mut().enumerate() {
                    *slot += weight * self.read_sample(idx, ch);
                }
            }
            // Advance multi-dimensional odometer.
            let mut axis = 0;
            while axis < m {
                cursor[axis] += 1;
                if cursor[axis] < axis_counts[axis] {
                    break;
                }
                cursor[axis] = 0;
                axis += 1;
            }
            if axis == m {
                break;
            }
        }

        for (v, &(dec0, dec1)) in out.iter_mut().zip(&self.decode) {
            *v = dec0 + *v * (dec1 - dec0);
        }
        Ok(())
    }
}

fn parse_exponential(
    dict: &Dict<'_>,
    domain: &[(f64, f64)],
    range: Option<&[(f64, f64)]>,
) -> Result<ExponentialFunc> {
    if domain.len() != 1 {
        return Err(Error::format("Exponential function requires 1D Domain"));
    }
    let exponent = match dict.get::<Object<'_>>(b"N") {
        Some(Object::Number(n)) => n.as_f64(),
        _ => return Err(Error::format("Exponential function missing N")),
    };
    if !exponent.is_finite() {
        return Err(Error::format("Non-finite exponential function N"));
    }
    let (d0, d1) = domain[0];
    // ISO 32000-1 7.10.3: if N is not an integer, x must be >= 0; if N < 0, x must not be 0.
    if exponent.fract() != 0.0 && d0 < 0.0 {
        return Err(Error::format(
            "Fractional exponent on negative PDF function domain",
        ));
    }
    if exponent < 0.0 && d0 <= 0.0 && d1 >= 0.0 {
        return Err(Error::format(
            "Negative exponent on PDF function domain containing zero",
        ));
    }
    // Probe endpoints for overflow (e.g. N = 1e7 on [1, 2]).
    for &probe in &[d0, d1] {
        let p = probe.powf(exponent);
        if !p.is_finite() {
            return Err(Error::format("Exponential function overflows domain"));
        }
    }
    let parse_vec = |key: &[u8], default: f64| -> Result<Vec<f64>> {
        match dict.get::<Object<'_>>(key) {
            None | Some(Object::Null(_)) => Ok(vec![default]),
            Some(Object::Array(a)) => {
                let nums = parse_numbers(&a)?;
                if nums.is_empty() {
                    return Err(Error::format("Empty C0/C1 array in exponential function"));
                }
                Ok(nums)
            }
            Some(_) => Err(Error::format("Invalid C0/C1 in exponential function")),
        }
    };
    let c0 = parse_vec(b"C0", 0.0)?;
    let c1 = parse_vec(b"C1", 1.0)?;
    if c0.len() != c1.len() {
        return Err(Error::format("Exponential function C0/C1 length mismatch"));
    }
    if let Some(r) = range
        && r.len() != c0.len()
    {
        return Err(Error::format("Exponential function Range length mismatch"));
    }
    Ok(ExponentialFunc { c0, c1, exponent })
}

impl ExponentialFunc {
    fn eval(&self, x: f64, out: &mut [f64]) -> Result<()> {
        let p = x.powf(self.exponent);
        if !p.is_finite() {
            return Err(Error::format("Non-finite exponential function result"));
        }
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = self.c0[i] + p * (self.c1[i] - self.c0[i]);
        }
        Ok(())
    }
}

fn parse_stitching(
    dict: &Dict<'_>,
    domain: &[(f64, f64)],
    range: Option<&[(f64, f64)]>,
    depth: usize,
    state: &mut ParseState<'_>,
) -> Result<StitchingFunc> {
    if domain.len() != 1 {
        return Err(Error::format("Stitching function requires 1D Domain"));
    }
    let funcs_arr = dict
        .get::<Array<'_>>(b"Functions")
        .ok_or_else(|| Error::format("Stitching function missing Functions"))?;
    let mut functions = Vec::new();
    let mut raw_iter = funcs_arr.raw_iter();
    for obj in funcs_arr.iter::<Object<'_>>() {
        let obj_id = raw_iter.next().and_then(|raw| match raw {
            MaybeRef::Ref(r) => Some(r.into()),
            MaybeRef::NotRef(_) => None,
        });
        let f = PdfFunction::parse_obj(&obj, obj_id, depth + 1, state)?;
        if f.num_inputs() != 1 {
            return Err(Error::format("Stitching child function must have 1 input"));
        }
        functions.push(f);
    }
    if functions.is_empty() {
        return Err(Error::format("Empty Functions array in stitching function"));
    }
    let n_out = functions[0].num_outputs();
    if n_out == 0 || functions.iter().any(|f| f.num_outputs() != n_out) {
        return Err(Error::format(
            "Inconsistent child output arity in stitching function",
        ));
    }
    if let Some(r) = range
        && r.len() != n_out
    {
        return Err(Error::format("Stitching function Range length mismatch"));
    }
    let k = functions.len();
    let bounds_arr = dict
        .get::<Array<'_>>(b"Bounds")
        .ok_or_else(|| Error::format("Stitching function missing Bounds"))?;
    let bounds = parse_numbers(&bounds_arr)?;
    if bounds.len() + 1 != k {
        return Err(Error::format("Stitching function Bounds length mismatch"));
    }
    let (d0, d1) = domain[0];
    let mut prev = d0;
    for &b in &bounds {
        if b < prev || b > d1 {
            return Err(Error::format("Stitching Bounds out of order or Domain"));
        }
        prev = b;
    }
    let encode = parse_pairs(dict, b"Encode", false)?
        .ok_or_else(|| Error::format("Stitching function missing Encode"))?;
    if encode.len() != k {
        return Err(Error::format("Stitching function Encode length mismatch"));
    }
    Ok(StitchingFunc {
        functions,
        bounds,
        encode,
    })
}

impl StitchingFunc {
    fn eval(
        &self,
        x: f64,
        domain: &(f64, f64),
        out: &mut [f64],
        budget: &mut EvalBudget<'_>,
    ) -> Result<()> {
        let k = self.functions.len();
        let mut idx = k - 1;
        for (i, &b) in self.bounds.iter().enumerate() {
            if x < b {
                idx = i;
                break;
            }
        }
        let sub_d0 = if idx == 0 {
            domain.0
        } else {
            self.bounds[idx - 1]
        };
        let sub_d1 = if idx + 1 == k {
            domain.1
        } else {
            self.bounds[idx]
        };
        // Handle degenerate zero-width last subdomain at exact upper endpoint.
        let (e0, e1) = self.encode[idx];
        let mapped = if (sub_d1 - sub_d0).abs() <= f64::EPSILON {
            e0
        } else {
            e0 + ((x - sub_d0) / (sub_d1 - sub_d0)) * (e1 - e0)
        };
        self.functions[idx].eval(&[mapped], out, budget)
    }
}

fn parse_calculator(data: &[u8]) -> Result<Vec<CalcOp>> {
    let mut pos = 0usize;
    skip_ps_ws(data, &mut pos);
    if data.get(pos) != Some(&b'{') {
        return Err(Error::format("Calculator function must start with '{'"));
    }
    pos += 1;
    let ops = parse_calc_block(data, &mut pos, 0)?;
    skip_ps_ws(data, &mut pos);
    if pos != data.len() {
        return Err(Error::format("Trailing tokens in calculator function"));
    }
    Ok(ops)
}

fn skip_ps_ws(data: &[u8], pos: &mut usize) {
    while *pos < data.len() {
        match data[*pos] {
            b' ' | b'\t' | b'\r' | b'\n' | b'\x0c' | 0 => *pos += 1,
            b'%' => {
                while *pos < data.len() && data[*pos] != b'\n' && data[*pos] != b'\r' {
                    *pos += 1;
                }
            }
            _ => break,
        }
    }
}

fn parse_calc_block(data: &[u8], pos: &mut usize, depth: usize) -> Result<Vec<CalcOp>> {
    if depth > 32 {
        return Err(Error::limit("Calculator function nesting too deep"));
    }
    let mut ops = Vec::new();
    loop {
        skip_ps_ws(data, pos);
        let Some(&b) = data.get(*pos) else {
            return Err(Error::format("Unterminated '{' in calculator function"));
        };
        if b == b'}' {
            *pos += 1;
            return Ok(ops);
        }
        if b == b'{' {
            *pos += 1;
            let inner = parse_calc_block(data, pos, depth + 1)?;
            ops.push(CalcOp::Proc(inner));
            continue;
        }
        let start = *pos;
        while *pos < data.len() {
            let c = data[*pos];
            if matches!(
                c,
                b' ' | b'\t' | b'\r' | b'\n' | b'\x0c' | 0 | b'{' | b'}' | b'%'
            ) {
                break;
            }
            *pos += 1;
        }
        let tok = &data[start..*pos];
        let op = match tok {
            b"abs" => CalcOp::Abs,
            b"add" => CalcOp::Add,
            b"atan" => CalcOp::Atan,
            b"ceiling" => CalcOp::Ceiling,
            b"cos" => CalcOp::Cos,
            b"cvi" => CalcOp::Cvi,
            b"cvr" => CalcOp::Cvr,
            b"div" => CalcOp::Div,
            b"exp" => CalcOp::Exp,
            b"floor" => CalcOp::Floor,
            b"idiv" => CalcOp::Idiv,
            b"ln" => CalcOp::Ln,
            b"log" => CalcOp::Log,
            b"mod" => CalcOp::Mod,
            b"mul" => CalcOp::Mul,
            b"neg" => CalcOp::Neg,
            b"round" => CalcOp::Round,
            b"sin" => CalcOp::Sin,
            b"sqrt" => CalcOp::Sqrt,
            b"sub" => CalcOp::Sub,
            b"truncate" => CalcOp::Truncate,
            b"and" => CalcOp::And,
            b"bitshift" => CalcOp::Bitshift,
            b"eq" => CalcOp::Eq,
            b"false" => CalcOp::Bool(false),
            b"ge" => CalcOp::Ge,
            b"gt" => CalcOp::Gt,
            b"le" => CalcOp::Le,
            b"lt" => CalcOp::Lt,
            b"ne" => CalcOp::Ne,
            b"not" => CalcOp::Not,
            b"or" => CalcOp::Or,
            b"true" => CalcOp::Bool(true),
            b"xor" => CalcOp::Xor,
            b"if" => CalcOp::If,
            b"ifelse" => CalcOp::IfElse,
            b"copy" => CalcOp::Copy,
            b"dup" => CalcOp::Dup,
            b"exch" => CalcOp::Exch,
            b"index" => CalcOp::Index,
            b"pop" => CalcOp::Pop,
            b"roll" => CalcOp::Roll,
            _ => {
                let s = std::str::from_utf8(tok)
                    .map_err(|_| Error::format("Invalid UTF-8 token in calculator function"))?;
                let v: f64 = s
                    .parse()
                    .map_err(|_| Error::format("Unsupported operator in calculator function"))?;
                if !v.is_finite() {
                    return Err(Error::format("Non-finite literal in calculator function"));
                }
                CalcOp::Num(v)
            }
        };
        ops.push(op);
    }
}

fn eval_calculator(
    ops: &[CalcOp],
    inputs: &[f64],
    out: &mut [f64],
    budget: &mut EvalBudget<'_>,
) -> Result<()> {
    let mut stack = Vec::with_capacity(inputs.len().max(16));
    for &x in inputs {
        stack.push(CalcVal::Num(x));
    }
    let mut procs: Vec<&[CalcOp]> = Vec::new();
    let mut call_steps = 0usize;
    exec_calc(ops, &mut stack, &mut procs, &mut call_steps, budget)?;
    if !procs.is_empty() || stack.len() != out.len() {
        return Err(Error::format(
            "Calculator function stack depth does not match Range",
        ));
    }
    for (slot, val) in out.iter_mut().zip(stack) {
        match val {
            CalcVal::Num(v) if v.is_finite() => *slot = v,
            _ => return Err(Error::format("Non-numeric calculator function output")),
        }
    }
    Ok(())
}

fn pop_num(stack: &mut Vec<CalcVal>) -> Result<f64> {
    match stack.pop() {
        Some(CalcVal::Num(v)) => Ok(v),
        _ => Err(Error::format("Calculator stack type/underflow error")),
    }
}

fn pop_int(stack: &mut Vec<CalcVal>) -> Result<i64> {
    let v = pop_num(stack)?;
    if v.fract() != 0.0 || v < f64::from(i32::MIN) || v > f64::from(i32::MAX) {
        return Err(Error::format("Expected integer in calculator function"));
    }
    Ok(v as i64)
}

fn push_num(stack: &mut Vec<CalcVal>, v: f64) -> Result<()> {
    if !v.is_finite() {
        return Err(Error::format(
            "Non-finite arithmetic in calculator function",
        ));
    }
    if stack.len() >= MAX_CALC_STACK {
        return Err(Error::format("Calculator stack overflow"));
    }
    stack.push(CalcVal::Num(v));
    Ok(())
}

fn push_val(stack: &mut Vec<CalcVal>, v: CalcVal) -> Result<()> {
    if stack.len() >= MAX_CALC_STACK {
        return Err(Error::format("Calculator stack overflow"));
    }
    stack.push(v);
    Ok(())
}

fn exec_calc<'a>(
    ops: &'a [CalcOp],
    stack: &mut Vec<CalcVal>,
    procs: &mut Vec<&'a [CalcOp]>,
    call_steps: &mut usize,
    budget: &mut EvalBudget<'_>,
) -> Result<()> {
    for op in ops {
        *call_steps += 1;
        if *call_steps > MAX_CALC_OPS_PER_CALL {
            return Err(Error::limit("PDF colour computation budget exceeded"));
        }
        budget.charge(1)?;
        match op {
            CalcOp::Num(v) => push_num(stack, *v)?,
            CalcOp::Bool(b) => push_val(stack, CalcVal::Bool(*b))?,
            CalcOp::Proc(p) => procs.push(p.as_slice()),
            CalcOp::Abs => {
                let a = pop_num(stack)?;
                push_num(stack, a.abs())?;
            }
            CalcOp::Add => {
                let b = pop_num(stack)?;
                let a = pop_num(stack)?;
                push_num(stack, a + b)?;
            }
            CalcOp::Sub => {
                let b = pop_num(stack)?;
                let a = pop_num(stack)?;
                push_num(stack, a - b)?;
            }
            CalcOp::Mul => {
                let b = pop_num(stack)?;
                let a = pop_num(stack)?;
                push_num(stack, a * b)?;
            }
            CalcOp::Div => {
                let b = pop_num(stack)?;
                let a = pop_num(stack)?;
                if b == 0.0 {
                    return Err(Error::format("Division by zero in calculator function"));
                }
                push_num(stack, a / b)?;
            }
            CalcOp::Idiv => {
                let b = pop_int(stack)?;
                let a = pop_int(stack)?;
                if b == 0 {
                    return Err(Error::format("Integer division by zero in calculator"));
                }
                push_num(stack, (a / b) as f64)?;
            }
            CalcOp::Mod => {
                let b = pop_int(stack)?;
                let a = pop_int(stack)?;
                if b == 0 {
                    return Err(Error::format("Modulo by zero in calculator"));
                }
                push_num(stack, (a % b) as f64)?;
            }
            CalcOp::Neg => {
                let a = pop_num(stack)?;
                push_num(stack, -a)?;
            }
            CalcOp::Ceiling => {
                let a = pop_num(stack)?;
                push_num(stack, a.ceil())?;
            }
            CalcOp::Floor => {
                let a = pop_num(stack)?;
                push_num(stack, a.floor())?;
            }
            CalcOp::Round => {
                let a = pop_num(stack)?;
                push_num(stack, (a + 0.5).floor())?;
            }
            CalcOp::Truncate => {
                let a = pop_num(stack)?;
                push_num(stack, a.trunc())?;
            }
            CalcOp::Cvi => {
                let a = pop_num(stack)?;
                let t = a.trunc();
                if t < f64::from(i32::MIN) || t > f64::from(i32::MAX) {
                    return Err(Error::format("cvi overflow in calculator"));
                }
                push_num(stack, t)?;
            }
            CalcOp::Cvr => {
                let a = pop_num(stack)?;
                push_num(stack, a)?;
            }
            CalcOp::Sin => {
                let a = pop_num(stack)?;
                push_num(stack, a.to_radians().sin())?;
            }
            CalcOp::Cos => {
                let a = pop_num(stack)?;
                push_num(stack, a.to_radians().cos())?;
            }
            CalcOp::Atan => {
                let den = pop_num(stack)?;
                let num = pop_num(stack)?;
                if num == 0.0 && den == 0.0 {
                    return Err(Error::format("atan(0,0) undefined in calculator"));
                }
                let mut deg = num.atan2(den).to_degrees();
                if deg < 0.0 {
                    deg += 360.0;
                }
                push_num(stack, deg)?;
            }
            CalcOp::Sqrt => {
                let a = pop_num(stack)?;
                if a < 0.0 {
                    return Err(Error::format("Negative sqrt in calculator"));
                }
                push_num(stack, a.sqrt())?;
            }
            CalcOp::Exp => {
                let e = pop_num(stack)?;
                let b = pop_num(stack)?;
                push_num(stack, b.powf(e))?;
            }
            CalcOp::Ln => {
                let a = pop_num(stack)?;
                if a <= 0.0 {
                    return Err(Error::format("Non-positive ln in calculator"));
                }
                push_num(stack, a.ln())?;
            }
            CalcOp::Log => {
                let a = pop_num(stack)?;
                if a <= 0.0 {
                    return Err(Error::format("Non-positive log in calculator"));
                }
                push_num(stack, a.log10())?;
            }
            CalcOp::Eq | CalcOp::Ne => {
                let b = stack
                    .pop()
                    .ok_or_else(|| Error::format("Calculator stack underflow"))?;
                let a = stack
                    .pop()
                    .ok_or_else(|| Error::format("Calculator stack underflow"))?;
                let eq = match (a, b) {
                    // PostScript compares numbers exactly.
                    #[allow(clippy::float_cmp)]
                    (CalcVal::Num(x), CalcVal::Num(y)) => x == y,
                    (CalcVal::Bool(x), CalcVal::Bool(y)) => x == y,
                    _ => false,
                };
                push_val(
                    stack,
                    CalcVal::Bool(if matches!(op, CalcOp::Eq) { eq } else { !eq }),
                )?;
            }
            CalcOp::Ge | CalcOp::Gt | CalcOp::Le | CalcOp::Lt => {
                let b = pop_num(stack)?;
                let a = pop_num(stack)?;
                let res = match op {
                    CalcOp::Ge => a >= b,
                    CalcOp::Gt => a > b,
                    CalcOp::Le => a <= b,
                    CalcOp::Lt => a < b,
                    _ => unreachable!(),
                };
                push_val(stack, CalcVal::Bool(res))?;
            }
            CalcOp::And | CalcOp::Or | CalcOp::Xor => {
                let b = stack
                    .pop()
                    .ok_or_else(|| Error::format("Calculator stack underflow"))?;
                let a = stack
                    .pop()
                    .ok_or_else(|| Error::format("Calculator stack underflow"))?;
                match (a, b) {
                    (CalcVal::Bool(a), CalcVal::Bool(b)) => {
                        let result = match op {
                            CalcOp::And => a && b,
                            CalcOp::Or => a || b,
                            CalcOp::Xor => a ^ b,
                            _ => unreachable!(),
                        };
                        push_val(stack, CalcVal::Bool(result))?;
                    }
                    (CalcVal::Num(a), CalcVal::Num(b)) if a.fract() == 0.0 && b.fract() == 0.0 => {
                        let a = a as i64 as i32;
                        let b = b as i64 as i32;
                        let result = match op {
                            CalcOp::And => a & b,
                            CalcOp::Or => a | b,
                            CalcOp::Xor => a ^ b,
                            _ => unreachable!(),
                        };
                        push_num(stack, f64::from(result))?;
                    }
                    _ => return Err(Error::format("Calculator boolean/bitwise type mismatch")),
                }
            }
            CalcOp::Not => match stack.pop() {
                Some(CalcVal::Bool(x)) => push_val(stack, CalcVal::Bool(!x))?,
                Some(CalcVal::Num(x)) if x.fract() == 0.0 => {
                    push_num(stack, f64::from(!(x as i64 as i32)))?;
                }
                _ => return Err(Error::format("Calculator not type error")),
            },
            CalcOp::Bitshift => {
                let shift = pop_int(stack)?;
                let val = pop_int(stack)? as i32 as u32;
                let res = if shift >= 0 {
                    if shift >= 32 { 0 } else { val << shift }
                } else {
                    let s = -shift;
                    if s >= 32 { 0 } else { val >> s }
                };
                push_num(stack, f64::from(res.cast_signed()))?;
            }
            CalcOp::If => {
                let proc_body = procs
                    .pop()
                    .ok_or_else(|| Error::format("Missing proc for calculator if"))?;
                let Some(CalcVal::Bool(cond)) = stack.pop() else {
                    return Err(Error::format("Expected boolean for calculator if"));
                };
                if cond {
                    exec_calc(proc_body, stack, procs, call_steps, budget)?;
                }
            }
            CalcOp::IfElse => {
                let else_body = procs
                    .pop()
                    .ok_or_else(|| Error::format("Missing else proc for calculator ifelse"))?;
                let then_body = procs
                    .pop()
                    .ok_or_else(|| Error::format("Missing then proc for calculator ifelse"))?;
                let Some(CalcVal::Bool(cond)) = stack.pop() else {
                    return Err(Error::format("Expected boolean for calculator ifelse"));
                };
                if cond {
                    exec_calc(then_body, stack, procs, call_steps, budget)?;
                } else {
                    exec_calc(else_body, stack, procs, call_steps, budget)?;
                }
            }
            CalcOp::Dup => {
                let &top = stack
                    .last()
                    .ok_or_else(|| Error::format("Calculator dup underflow"))?;
                push_val(stack, top)?;
            }
            CalcOp::Pop => {
                if stack.pop().is_none() {
                    return Err(Error::format("Calculator pop underflow"));
                }
            }
            CalcOp::Exch => {
                let len = stack.len();
                if len < 2 {
                    return Err(Error::format("Calculator exch underflow"));
                }
                stack.swap(len - 1, len - 2);
            }
            CalcOp::Copy => {
                let n = pop_int(stack)?;
                if n < 0 || (n as usize) > stack.len() {
                    return Err(Error::format("Calculator copy out of range"));
                }
                let n = n as usize;
                if stack.len() + n > MAX_CALC_STACK {
                    return Err(Error::format("Calculator stack overflow"));
                }
                let start = stack.len() - n;
                stack.extend_from_within(start..);
            }
            CalcOp::Index => {
                let n = pop_int(stack)?;
                if n < 0 || (n as usize) >= stack.len() {
                    return Err(Error::format("Calculator index out of range"));
                }
                let val = stack[stack.len() - 1 - (n as usize)];
                push_val(stack, val)?;
            }
            CalcOp::Roll => {
                let j = pop_int(stack)?;
                let n = pop_int(stack)?;
                if n < 0 || (n as usize) > stack.len() {
                    return Err(Error::format("Calculator roll out of range"));
                }
                if n > 0 {
                    let start = stack.len() - n as usize;
                    stack[start..].rotate_right(j.rem_euclid(n) as usize);
                }
            }
        }
    }
    Ok(())
}

/// Parse an optional transfer function (`/TR` in soft mask or `/Function` in shading)
/// that may be `/Identity` or a valid function object.
pub(crate) fn parse_optional_tr(
    dict: &Dict<'_>,
    key: &[u8],
    control: Option<&Control<'_>>,
) -> Result<Option<PdfFunction>> {
    match dict.get::<Object<'_>>(key) {
        None | Some(Object::Null(_)) => Ok(None),
        Some(Object::Name(n)) => {
            if n.as_ref() == b"Identity" {
                Ok(None)
            } else {
                Err(Error::format("Invalid transfer function name"))
            }
        }
        Some(obj) => {
            let function = match &obj {
                Object::Dict(d) => d,
                Object::Stream(s) => s.dict(),
                _ => return Err(Error::format("Invalid soft mask transfer function")),
            };
            if let Some(kind) = function.get::<f64>(b"FunctionType")
                && !matches!(kind, 0.0 | 2.0 | 3.0 | 4.0)
            {
                return Err(Error::unsupported(
                    "Unsupported PDF soft mask function type",
                ));
            }
            let f = PdfFunction::from_dict_entry(dict, key, control)?;
            if f.num_inputs() != 1 || f.num_outputs() != 1 {
                return Err(Error::format(
                    "Soft mask transfer function must be 1-in, 1-out",
                ));
            }
            Ok(Some(f))
        }
    }
}
