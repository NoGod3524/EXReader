// SPDX-License-Identifier: MIT
// Portions of the interpreter and fixed-point math are adapted from
// Fontations, skrifa 0.50.0, src/outline/glyf/hint.
//
// Copyright (c) 2019 Fontations Developers
//
// Permission is hereby granted, free of charge, to any
// person obtaining a copy of this software and associated
// documentation files (the "Software"), to deal in the
// Software without restriction, including without
// limitation the rights to use, copy, modify, merge,
// publish, distribute, sublicense, and/or sell copies of
// the Software, and to permit persons to whom the Software
// is furnished to do so, subject to the following
// conditions:
//
// The above copyright notice and this permission notice
// shall be included in all copies or substantial portions
// of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
// ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
// TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
// PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
// SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
// CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
// OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
// IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
// DEALINGS IN THE SOFTWARE.

//! TrueType bytecode interpreter with FreeType 2.15.0 `moveVector` precision.
//!
//! `skrifa` 0.50 uses pre-FreeType 2.13.3 projection/freedom dot-product
//! scaling (`(px * fx + py * fy) >> 14` with an `|fdotp| < 0x400` clamp and
//! `mul_div(d, fv, fdotp)`). FreeType 2.15.0 rounds `F_dot_P` with `+ 0x2000`,
//! suppresses near-orthogonal moves when `-0x1555 < F_dot_P < 0x1555`, and
//! precomputes `moveVector = fv * 0x10000 / F_dot_P` (or `fv * 4` when
//! `F_dot_P >= 0x3FFE`) applied via `FT_MulFix`.
//!
//! This path handles diagonal vector instructions and variable glyphs
//! that require precise shared-tuple scalars. Drawing and measuring share
//! the same `read-fonts` outline loader.

use skrifa::{
    FontRef, GlyphId,
    raw::{
        TableProvider,
        limits::{MAX_COMPOSITE_EDGES, MAX_RECURSION_DEPTH},
        tables::{
            gasp::GaspRangeBehavior,
            glyf::{
                CompositeGlyphFlags, Glyph, PHANTOM_POINT_COUNT, PointFlags, PointMarker,
                bytecode::{Decoder, HintError, HintErrorKind, Opcode, Program},
                is_hint_reliant,
                outline::{
                    Buffers, GlyphZone, Hinter, OutlinePlan, OutlineRef, OutlineTables, Scale26Dot6,
                },
            },
        },
        types::{F2Dot14, F26Dot6, Fixed, Point, Tag},
    },
};

const ONE_2DOT14: i32 = 0x4000;
const MAX_RUN_INSTRUCTIONS: usize = 1_000_000;
const MAX_CALL_DEPTH: usize = 32;
const MAX_DEFINITIONS: usize = 4096;
const MAX_CVT_ENTRIES: usize = 65_536;

/// Returns true if a bytecode stream contains any diagonal vector opcode.
pub(crate) fn has_diagonal_vector_ops(bytecode: &[u8]) -> bool {
    inspect_program(bytecode).diagonal
}

#[derive(Default)]
pub(super) struct ProgramFeatures {
    pub(super) diagonal: bool,
    pub(super) calls: bool,
}

/// Decode opcodes once. Bytes in a PUSH operand are not instructions.
pub(super) fn inspect_program(bytecode: &[u8]) -> ProgramFeatures {
    let mut features = ProgramFeatures::default();
    let mut decoder = Decoder::new(bytecode, 0);
    for _ in 0..MAX_RUN_INSTRUCTIONS {
        let Some(Ok(ins)) = decoder.decode() else {
            break;
        };
        if matches!(
            ins.opcode,
            Opcode::SPVTL0
                | Opcode::SPVTL1
                | Opcode::SFVTL0
                | Opcode::SFVTL1
                | Opcode::SDPVTL0
                | Opcode::SDPVTL1
                | Opcode::SPVFS
                | Opcode::SFVFS
        ) {
            features.diagonal = true;
            break;
        }
        features.calls |= matches!(ins.opcode, Opcode::CALL | Opcode::LOOPCALL);
    }
    features
}

/// Returns true if a glyph or any of its composite components has bytecode
/// containing diagonal vector opcodes.
fn glyph_has_diagonal_ops(
    tables: &OutlineTables<'_>,
    glyph: GlyphId,
    depth: usize,
    edges: &mut usize,
    budget: &mut WorkBudget,
) -> Option<bool> {
    if depth > MAX_RECURSION_DEPTH {
        return None;
    }
    let Some(data) = tables.loca.get_glyf(glyph, &tables.glyf).ok()? else {
        return Some(false);
    };
    let instructions = match data {
        Glyph::Simple(simple) => simple.instructions(),
        Glyph::Composite(composite) => {
            // Bound all branches together, including empty components. Fetching
            // instructions itself walks the component list, so do it last.
            let mut has_instructions = false;
            for (component, flags) in composite.component_glyphs_and_flags() {
                *edges = edges.checked_sub(1)?;
                has_instructions |= flags.contains(CompositeGlyphFlags::WE_HAVE_INSTRUCTIONS);
                if glyph_has_diagonal_ops(tables, component, depth + 1, edges, budget)? {
                    return Some(true);
                }
            }
            if !has_instructions {
                return Some(false);
            }
            composite.instructions()?
        }
    };
    // Repeated references to a long program also count against this scan.
    budget.charge(instructions.len()).ok()?;
    Some(has_diagonal_vector_ops(instructions))
}

/// Reusable per-page scratch buffers for TrueType bytecode hinting.
#[derive(Default)]
pub(crate) struct TtRunner {
    points: Vec<Point<F26Dot6>>,
    flags: Vec<PointFlags>,
    contours: Vec<u16>,
    unscaled: Vec<Point<i32>>,
    deltas: Vec<Point<Fixed>>,
    iup: Vec<Point<Fixed>>,
    composite_deltas: Vec<Point<Fixed>>,
    scratch: GlyphScratch,
}

impl TtRunner {
    /// Returns true if a glyph or any of its composite components contains a
    /// diagonal vector opcode.
    pub(super) fn glyph_uses_diagonal_vectors(font: &FontRef<'_>, glyph: GlyphId) -> bool {
        let Ok(tables) = OutlineTables::new(font) else {
            return false;
        };
        glyph_has_diagonal_ops(
            &tables,
            glyph,
            0,
            &mut { MAX_COMPOSITE_EDGES },
            &mut WorkBudget::new(),
        ) == Some(true)
    }

    fn grow<T: Default + Clone>(buf: &mut Vec<T>, len: u32) {
        let len = len as usize;
        if buf.len() < len {
            buf.resize(len, T::default());
        }
    }

    /// Hints `glyph` directly into `pen` in 26.6 coordinates, using optional
    /// exact 16.16 `gvar_scalars` for variable faces. Returns `Some(has_overlaps)`.
    pub(super) fn draw_direct(
        &mut self,
        instance: &TtInstance,
        font: &FontRef<'_>,
        coords: &[F2Dot14],
        gvar_scalars: &[Fixed],
        glyph: GlyphId,
        pen: &mut super::coverage::Outline,
    ) -> Option<bool> {
        let (loaded, has_overlaps) = self.load(instance, font, coords, gvar_scalars, glyph)?;
        pen.load_glyf(loaded.points(), loaded.flags(), loaded.contours())
            .then_some(has_overlaps)
    }

    fn load(
        &mut self,
        instance: &TtInstance,
        font: &FontRef<'_>,
        coords: &[F2Dot14],
        gvar_scalars: &[Fixed],
        glyph: GlyphId,
    ) -> Option<(OutlineRef<'_, F26Dot6>, bool)> {
        const MAX_DELTAS: usize =
            MAX_COMPOSITE_EDGES + (MAX_RECURSION_DEPTH + 1) * PHANTOM_POINT_COUNT;
        let tables = OutlineTables::new(font).ok()?;
        let context = tables.at(coords, gvar_scalars);
        let plan = OutlinePlan::new(&context, glyph).ok()?;
        let lengths = plan.buffer_lengths::<Scale26Dot6>();
        // OutlinePlan bounds points and nonempty components. Check the
        // remaining sizes before reserving buffers for malformed outlines.
        if lengths.contours as usize > (lengths.points as usize).checked_sub(PHANTOM_POINT_COUNT)?
            || lengths.composite_deltas as usize > MAX_DELTAS
        {
            return None;
        }
        Self::grow(&mut self.points, lengths.points);
        Self::grow(&mut self.flags, lengths.points);
        Self::grow(&mut self.contours, lengths.contours);
        Self::grow(&mut self.unscaled, lengths.unscaled);
        Self::grow(&mut self.deltas, lengths.deltas);
        Self::grow(&mut self.iup, lengths.iup);
        Self::grow(&mut self.composite_deltas, lengths.composite_deltas);
        let buffers = Buffers {
            points: &mut self.points,
            flags: &mut self.flags,
            contours: &mut self.contours,
            unscaled: &mut self.unscaled,
            deltas: &mut self.deltas,
            iup: &mut self.iup,
            composite_deltas: &mut self.composite_deltas,
        };
        let scale = Scale26Dot6::new(Some(instance.ppem_f32), context.units_per_em);
        let loaded = if instance.is_enabled() {
            let mut hinter = TtGlyphHinter {
                instance,
                fpgm: font.fpgm().unwrap_or_default(),
                prep: font.prep().unwrap_or_default(),
                scratch: &mut self.scratch,
                budget: WorkBudget::new(),
            };
            plan.load(&context, &scale, buffers, Some(&mut hinter))
                .ok()?
        } else {
            plan.load(&context, &scale, buffers, None).ok()?
        };
        Some((loaded, plan.has_overlaps))
    }

    /// Computes the hinted horizontal advance in pixels for a bytecode-hinted
    /// glyph, matching `skrifa::ScalerFont`'s `h_advance` contract.
    pub(crate) fn hinted_advance(
        &mut self,
        instance: &TtInstance,
        font: &FontRef<'_>,
        coords: &[F2Dot14],
        glyph: GlyphId,
    ) -> Option<f32> {
        // As in ScalerFont's enhanced ClearType mode, look up the size
        // MPPEM reports even when the requested size was fractional.
        if instance.is_enabled()
            && !instance.backward_compatibility()
            && !font.post().is_ok_and(|post| post.is_fixed_pitch() != 0)
            && let Ok(hdmx) = font.hdmx()
            && let Ok(ppem_u8) = u8::try_from(instance.retained.ppem)
            && let Some(rec) = hdmx.record_for_size(ppem_u8)
            && let Some(&w) = rec.widths.get(glyph.to_u32() as usize)
        {
            return Some(f32::from(w));
        }
        let (loaded, _) = self.load(instance, font, coords, &[], glyph)?;
        Some(loaded.adjusted_advance_width().round().to_f32())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CoordAxis {
    #[default]
    Both,
    X,
    Y,
}

impl CoordAxis {
    fn marker(self) -> PointMarker {
        match self {
            Self::Both => PointMarker::TOUCHED,
            Self::X => PointMarker::TOUCHED_X,
            Self::Y => PointMarker::TOUCHED_Y,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ZonePtr {
    Twilight = 0,
    #[default]
    Glyph = 1,
}

impl TryFrom<i32> for ZonePtr {
    type Error = HintErrorKind;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Twilight),
            1 => Ok(Self::Glyph),
            _ => Err(HintErrorKind::InvalidZoneIndex(value)),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RoundMode {
    #[default]
    Grid,
    HalfGrid,
    DoubleGrid,
    DownToGrid,
    UpToGrid,
    Off,
    Super,
    Super45,
}

#[derive(Clone, Copy, Debug)]
struct RoundState {
    mode: RoundMode,
    threshold: i32,
    phase: i32,
    period: i32,
}

impl Default for RoundState {
    fn default() -> Self {
        Self {
            mode: RoundMode::Grid,
            threshold: 0,
            phase: 0,
            period: 64,
        }
    }
}

impl RoundState {
    fn round(self, distance: F26Dot6) -> F26Dot6 {
        let d = distance.to_bits();
        let bias = self.threshold.wrapping_sub(self.phase);
        let neg = d.wrapping_neg();
        let out = match self.mode {
            RoundMode::HalfGrid => {
                if d >= 0 {
                    floor26(d).wrapping_add(32).max(0)
                } else {
                    floor26(neg).wrapping_add(32).wrapping_neg().min(0)
                }
            }
            RoundMode::Grid => {
                if d >= 0 {
                    round26(d).max(0)
                } else {
                    round26(neg).wrapping_neg().min(0)
                }
            }
            RoundMode::DoubleGrid => {
                if d >= 0 {
                    round_pad(d, 32).max(0)
                } else {
                    round_pad(neg, 32).wrapping_neg().min(0)
                }
            }
            RoundMode::DownToGrid => {
                if d >= 0 {
                    floor26(d).max(0)
                } else {
                    floor26(neg).wrapping_neg().min(0)
                }
            }
            RoundMode::UpToGrid => {
                if d >= 0 {
                    ceil26(d).max(0)
                } else {
                    ceil26(neg).wrapping_neg().min(0)
                }
            }
            RoundMode::Super => {
                if d >= 0 {
                    let val = (d.wrapping_add(bias) & self.period.wrapping_neg())
                        .wrapping_add(self.phase);
                    if val < 0 { self.phase } else { val }
                } else {
                    let val = (bias.wrapping_sub(d) & self.period.wrapping_neg())
                        .wrapping_neg()
                        .wrapping_sub(self.phase);
                    if val > 0 {
                        self.phase.wrapping_neg()
                    } else {
                        val
                    }
                }
            }
            RoundMode::Super45 => {
                if self.period == 0 {
                    return distance;
                }
                if d >= 0 {
                    let val = d
                        .wrapping_add(bias)
                        .wrapping_div(self.period)
                        .wrapping_mul(self.period)
                        .wrapping_add(self.phase);
                    if val < 0 { self.phase } else { val }
                } else {
                    let val = bias
                        .wrapping_sub(d)
                        .wrapping_div(self.period)
                        .wrapping_mul(self.period)
                        .wrapping_neg()
                        .wrapping_sub(self.phase);
                    if val > 0 {
                        self.phase.wrapping_neg()
                    } else {
                        val
                    }
                }
            }
            RoundMode::Off => d,
        };
        F26Dot6::from_bits(out)
    }

    fn set_super(&mut self, grid_period: i32, selector: i32, mode: RoundMode) {
        let period = match selector & 0xC0 {
            0 => grid_period / 2,
            0x40 | 0xC0 => grid_period,
            0x80 => grid_period * 2,
            _ => self.period << 8,
        };
        let phase = match selector & 0x30 {
            0 => 0,
            0x10 => period / 4,
            0x20 => period / 2,
            0x30 => period * 3 / 4,
            _ => self.phase << 8,
        };
        let threshold_bits = selector & 0x0F;
        let threshold = if threshold_bits == 0 {
            period - 1
        } else {
            (threshold_bits - 4) * period / 8
        };
        self.period = period >> 8;
        self.phase = phase >> 8;
        self.threshold = threshold >> 8;
        self.mode = mode;
    }
}

#[derive(Clone, Copy, Debug)]
struct RetainedState {
    scale: i32,
    ppem: i32,
    control_value_cutin: F26Dot6,
    single_width_cutin: F26Dot6,
    single_width: F26Dot6,
    delta_base: u16,
    delta_shift: u16,
    min_distance: F26Dot6,
    auto_flip: bool,
    instruct_control: u8,
    scan_control: bool,
    scan_type: i32,
}

impl RetainedState {
    fn new(scale: i32, ppem: i32) -> Self {
        Self {
            scale,
            ppem,
            control_value_cutin: F26Dot6::from_bits(68),
            single_width_cutin: F26Dot6::ZERO,
            single_width: F26Dot6::ZERO,
            delta_base: 9,
            delta_shift: 3,
            min_distance: F26Dot6::from_bits(64),
            auto_flip: true,
            instruct_control: 0,
            scan_control: false,
            scan_type: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Def {
    program: Option<Program>,
    start: usize,
    key: i32,
}

impl Def {
    fn is_active(self) -> bool {
        self.program.is_some()
    }
}

#[derive(Clone, Copy, Debug)]
struct CallFrame {
    caller: Program,
    return_pc: usize,
    callee: Program,
    start_pc: usize,
    count: u32,
}

impl Default for CallFrame {
    fn default() -> Self {
        Self {
            caller: Program::Font,
            return_pc: 0,
            callee: Program::Font,
            start_pc: 0,
            count: 0,
        }
    }
}

enum Defs<'a> {
    Mut(&'a mut [Def]),
    Ref(&'a [Def]),
}

impl Defs<'_> {
    fn slice(&self) -> &[Def] {
        match self {
            Self::Mut(s) => s,
            Self::Ref(s) => s,
        }
    }

    fn get(&self, key: i32, budget: &mut WorkBudget) -> Result<Option<Def>, HintErrorKind> {
        let defs = self.slice();
        if let Some(&def) = defs.get(key as usize)
            && def.is_active()
            && def.key == key
        {
            return Ok(Some(def));
        }
        budget.charge(defs.len())?;
        Ok(defs.iter().copied().find(|d| d.is_active() && d.key == key))
    }
}

/// Immutable post-`fpgm`/post-`prep` TrueType interpreter state for one `(face, size)`.
#[derive(Clone)]
pub(crate) struct TtInstance {
    functions: Vec<Def>,
    instructions: Vec<Def>,
    cvt: Vec<i32>,
    storage: Vec<i32>,
    retained: RetainedState,
    ppem_f32: f32,
    twilight_orig: Vec<Point<F26Dot6>>,
    twilight_cur: Vec<Point<F26Dot6>>,
    twilight_flags: Vec<PointFlags>,
    axis_count: u16,
    max_stack: usize,
    is_hint_reliant: bool,
    symmetric_smoothing: bool,
}

#[derive(Default)]
struct GlyphScratch {
    stack: Vec<i32>,
    cvt: Vec<i32>,
    storage: Vec<i32>,
    orig: Vec<Point<F26Dot6>>,
    twilight_orig: Vec<Point<F26Dot6>>,
    twilight_cur: Vec<Point<F26Dot6>>,
    twilight_flags: Vec<PointFlags>,
}

/// Accumulate into a zeroed CVT. Both native hinting paths apply the same
/// bounds, including indices skipped by sparse variation runs.
pub(crate) fn cvt_deltas(font: &FontRef<'_>, coords: &[F2Dot14], deltas: &mut [i32]) -> Option<()> {
    const MAX_TABLE_BYTES: usize = 64 * 1024;
    const MAX_DELTAS: usize = 65_536;
    if font.table_data(Tag::new(b"cvar"))?.as_bytes().len() > MAX_TABLE_BYTES {
        return None;
    }
    let data = font
        .cvar()
        .ok()?
        .variation_data(font.fvar().ok()?.axis_count())?;
    let mut remaining = MAX_DELTAS;
    for (tuple, scalar) in data.active_tuples_at(coords) {
        let mut next = 0;
        for delta in tuple.deltas() {
            let index = usize::from(delta.position);
            remaining = remaining.checked_sub(index.checked_sub(next)? + 1)?;
            next = index + 1;
            let slot = deltas.get_mut(index)?;
            *slot = slot.checked_add(delta.apply_scalar(scalar).to_bits())?;
        }
    }
    Some(())
}

impl TtInstance {
    pub(crate) fn from_font_ref(font: &FontRef<'_>, coords: &[F2Dot14], ppem: f32) -> Option<Self> {
        let head = font.head().ok()?;
        let units_per_em = head.units_per_em();
        if units_per_em == 0 || !ppem.is_finite() || ppem <= 0.0 {
            return None;
        }
        let maxp = font.maxp().ok()?;
        let max_fdefs = usize::from(maxp.max_function_defs().unwrap_or_default());
        let max_idefs = usize::from(maxp.max_instruction_defs().unwrap_or_default());
        let max_twilight = usize::from(
            maxp.max_twilight_points()
                .unwrap_or_default()
                .saturating_add(4),
        );
        let max_stack = usize::from(
            maxp.max_stack_elements()
                .unwrap_or_default()
                .saturating_add(32),
        );
        let max_storage = usize::from(maxp.max_storage().unwrap_or_default());
        // All maxp counts are u16, including the saturating allowances
        // above. The CVT length comes directly from a 32-bit table length.
        let raw_cvt = font.cvt().unwrap_or_default();
        if max_fdefs > MAX_DEFINITIONS
            || max_idefs > MAX_DEFINITIONS
            || raw_cvt.len() > MAX_CVT_ENTRIES
        {
            return None;
        }
        let ppem = if head.flags().bits() & 8 != 0 {
            F26Dot6::from_f64(f64::from(ppem)).round().to_f32()
        } else {
            ppem
        };
        let scale = Scale26Dot6::new(Some(ppem), units_per_em);
        let scale_bits = scale.to_bits();
        let rounded_ppem = mul_fix(scale_bits, i32::from(units_per_em)).checked_add(32)? >> 6;
        let has_glyph_instructions = maxp.max_size_of_instructions().unwrap_or_default() != 0;
        let ppem_u16 = rounded_ppem.clamp(0, i32::from(u16::MAX)) as u16;
        let mut symmetric_smoothing = !has_glyph_instructions || ppem_u16 > 20;
        if let Ok(gasp) = font.gasp()
            && gasp.version() >= 1
            && let Some(range) = gasp
                .gasp_ranges()
                .iter()
                .find(|r| ppem_u16 <= r.range_max_ppem())
        {
            symmetric_smoothing = range
                .range_gasp_behavior()
                .contains(GaspRangeBehavior::GASP_SYMMETRIC_SMOOTHING);
        }
        let axis_count = font.fvar().map_or(0, |f| f.axis_count());
        // FreeType scales integer CVT entries directly with the full 16.16
        // factor (ttobjs.c:996 / ttpload.c:350 + ttgxvar.c:3822).
        let mut cvt = vec![0i32; raw_cvt.len()];
        if !coords.is_empty() && font.cvar().is_ok() {
            cvt_deltas(font, coords, &mut cvt)?;
            for (slot, base) in cvt.iter_mut().zip(raw_cvt.iter()) {
                let delta = Fixed::from_bits(*slot).to_f26dot6().to_bits();
                let raw = i64::from(base.get()) * 64 + i64::from(delta);
                let units = raw / 64;
                *slot = scale_units(units, i64::from(scale_bits)) as i32;
            }
        } else {
            for (slot, base) in cvt.iter_mut().zip(raw_cvt.iter()) {
                *slot = scale_units(i64::from(base.get()), i64::from(scale_bits)) as i32;
            }
        }
        let fpgm = font.fpgm().unwrap_or_default();
        let prep = font.prep().unwrap_or_default();
        let mut inst = Self {
            functions: vec![Def::default(); max_fdefs],
            instructions: vec![Def::default(); max_idefs],
            cvt,
            storage: vec![0; max_storage],
            retained: RetainedState::new(scale_bits, rounded_ppem),
            ppem_f32: ppem,
            twilight_orig: vec![Point::default(); max_twilight],
            twilight_cur: vec![Point::default(); max_twilight],
            twilight_flags: vec![PointFlags::default(); max_twilight],
            axis_count,
            max_stack,
            is_hint_reliant: is_hint_reliant(font),
            symmetric_smoothing,
        };
        let mut stack = Vec::with_capacity(max_stack);
        let twi_contours = [inst.twilight_cur.len() as u16];
        let mut empty_orig = [];
        let mut empty_cur = [];
        let mut empty_flags = [];
        let cvt_len = raw_cvt.len();
        let mut vm = Vm {
            fpgm,
            prep,
            glyph: &[],
            initial: Program::Font,
            current: Program::Font,
            pc: 0,
            call_stack: [CallFrame::default(); MAX_CALL_DEPTH],
            call_depth: 0,
            functions: Defs::Mut(&mut inst.functions),
            instructions: Defs::Mut(&mut inst.instructions),
            cvt: &mut inst.cvt,
            storage: &mut inst.storage,
            stack: &mut stack,
            max_stack,
            retained: inst.retained,
            round_state: RoundState::default(),
            proj: Point::new(ONE_2DOT14, 0),
            proj_axis: CoordAxis::X,
            dual_proj: Point::new(ONE_2DOT14, 0),
            dual_proj_axis: CoordAxis::X,
            free: Point::new(ONE_2DOT14, 0),
            move_vec: Point::new(0x10000, 0),
            move_axis: CoordAxis::X,
            rp0: 0,
            rp1: 0,
            rp2: 0,
            zp0: ZonePtr::Glyph,
            zp1: ZonePtr::Glyph,
            zp2: ZonePtr::Glyph,
            loop_count: 1,
            zones: [
                Zone {
                    unscaled: &[],
                    orig: &mut inst.twilight_orig,
                    cur: &mut inst.twilight_cur,
                    flags: &mut inst.twilight_flags,
                    contours: &twi_contours,
                },
                Zone {
                    unscaled: &[],
                    orig: &mut empty_orig,
                    cur: &mut empty_cur,
                    flags: &mut empty_flags,
                    contours: &[],
                },
            ],
            is_composite: false,
            backward_compatibility: false,
            did_iup_x: false,
            did_iup_y: false,
            is_hint_reliant: inst.is_hint_reliant,
            symmetric_smoothing: inst.symmetric_smoothing,
            axis_count: inst.axis_count,
            coords,
            loop_limit: 300 + 22 * cvt_len,
            backward_jumps: 0,
            loop_calls: 0,
            budget: &mut WorkBudget::new(),
        };
        vm.run_program(Program::Font).ok()?;
        *vm.budget = WorkBudget::new();
        vm.run_program(Program::ControlValue).ok()?;
        inst.retained = vm.retained;
        Some(inst)
    }

    fn is_enabled(&self) -> bool {
        self.retained.instruct_control & 1 == 0
    }

    fn backward_compatibility(&self) -> bool {
        if self.is_hint_reliant {
            false
        } else {
            (self.retained.instruct_control & 4) == 0
        }
    }
}

struct TtGlyphHinter<'a> {
    instance: &'a TtInstance,
    fpgm: &'a [u8],
    prep: &'a [u8],
    scratch: &'a mut GlyphScratch,
    budget: WorkBudget,
}

impl Hinter<F26Dot6> for TtGlyphHinter<'_> {
    fn backward_compatibility(&self) -> bool {
        self.instance.backward_compatibility()
    }

    fn round_composite_x_offset(&self) -> bool {
        self.instance.is_hint_reliant
    }

    fn hint(&mut self, zone: &mut GlyphZone<'_, F26Dot6>) -> Result<(), HintError> {
        let inst = self.instance;
        let sc = &mut *self.scratch;
        // A composite can invoke this hook many times. Count the restored
        // state as well as the instructions across the entire glyph.
        let restored =
            inst.cvt.len() + inst.storage.len() + inst.twilight_cur.len() + zone.points.len();
        if self.budget.charge(restored).is_err() {
            return Ok(());
        }
        sc.stack.clear();
        if sc.stack.capacity() < inst.max_stack {
            sc.stack.reserve(inst.max_stack - sc.stack.len());
        }
        sc.cvt.clear();
        sc.cvt.extend_from_slice(&inst.cvt);
        sc.storage.clear();
        sc.storage.extend_from_slice(&inst.storage);
        sc.orig.clear();
        sc.orig.extend_from_slice(zone.points);
        if sc.orig.len() >= PHANTOM_POINT_COUNT {
            let start = sc.orig.len() - PHANTOM_POINT_COUNT;
            sc.orig[start..].copy_from_slice(zone.phantom);
        }
        sc.twilight_orig.clear();
        sc.twilight_orig.extend_from_slice(&inst.twilight_orig);
        sc.twilight_cur.clear();
        sc.twilight_cur.extend_from_slice(&inst.twilight_cur);
        sc.twilight_flags.clear();
        sc.twilight_flags.extend_from_slice(&inst.twilight_flags);

        let twi_contours = [sc.twilight_cur.len() as u16];
        let loop_limit = (zone.points.len() * 10).max(50) + (inst.cvt.len() / 10).max(50);

        let mut vm = Vm {
            fpgm: self.fpgm,
            prep: self.prep,
            glyph: zone.bytecode,
            initial: Program::Glyph,
            current: Program::Glyph,
            pc: 0,
            call_stack: [CallFrame::default(); MAX_CALL_DEPTH],
            call_depth: 0,
            functions: Defs::Ref(&inst.functions),
            instructions: Defs::Ref(&inst.instructions),
            cvt: &mut sc.cvt,
            storage: &mut sc.storage,
            stack: &mut sc.stack,
            max_stack: inst.max_stack,
            retained: inst.retained,
            round_state: RoundState::default(),
            proj: Point::new(ONE_2DOT14, 0),
            proj_axis: CoordAxis::X,
            dual_proj: Point::new(ONE_2DOT14, 0),
            dual_proj_axis: CoordAxis::X,
            free: Point::new(ONE_2DOT14, 0),
            move_vec: Point::new(0x10000, 0),
            move_axis: CoordAxis::X,
            rp0: 0,
            rp1: 0,
            rp2: 0,
            zp0: ZonePtr::Glyph,
            zp1: ZonePtr::Glyph,
            zp2: ZonePtr::Glyph,
            loop_count: 1,
            zones: [
                Zone {
                    unscaled: &[],
                    orig: &mut sc.twilight_orig,
                    cur: &mut sc.twilight_cur,
                    flags: &mut sc.twilight_flags,
                    contours: &twi_contours,
                },
                Zone {
                    unscaled: zone.unscaled,
                    orig: &mut sc.orig,
                    cur: zone.points,
                    flags: zone.flags,
                    contours: zone.contours,
                },
            ],
            is_composite: zone.is_composite,
            backward_compatibility: inst.backward_compatibility(),
            did_iup_x: false,
            did_iup_y: false,
            is_hint_reliant: inst.is_hint_reliant,
            symmetric_smoothing: inst.symmetric_smoothing,
            axis_count: inst.axis_count,
            coords: zone.coords,
            loop_limit,
            backward_jumps: 0,
            loop_calls: 0,
            budget: &mut self.budget,
        };
        // Non-pedantic mode matches FreeType: keep whatever points the
        // program modified before any runtime error.
        let _ = vm.run_program(Program::Glyph);
        let back_compat = vm.backward_compatibility;
        if !back_compat && zone.points.len() >= PHANTOM_POINT_COUNT {
            let start = zone.points.len() - PHANTOM_POINT_COUNT;
            zone.phantom.copy_from_slice(&zone.points[start..]);
        }
        Ok(())
    }
}

struct Zone<'a> {
    unscaled: &'a [Point<i32>],
    orig: &'a mut [Point<F26Dot6>],
    cur: &'a mut [Point<F26Dot6>],
    flags: &'a mut [PointFlags],
    contours: &'a [u16],
}

impl Zone<'_> {
    fn pt(&self, i: usize) -> Result<Point<F26Dot6>, HintErrorKind> {
        self.cur
            .get(i)
            .copied()
            .ok_or(HintErrorKind::InvalidPointIndex(i))
    }

    fn pt_mut(&mut self, i: usize) -> Result<&mut Point<F26Dot6>, HintErrorKind> {
        self.cur
            .get_mut(i)
            .ok_or(HintErrorKind::InvalidPointIndex(i))
    }

    fn orig(&self, i: usize) -> Result<Point<F26Dot6>, HintErrorKind> {
        self.orig
            .get(i)
            .copied()
            .ok_or(HintErrorKind::InvalidPointIndex(i))
    }

    fn orig_mut(&mut self, i: usize) -> Result<&mut Point<F26Dot6>, HintErrorKind> {
        self.orig
            .get_mut(i)
            .ok_or(HintErrorKind::InvalidPointIndex(i))
    }

    fn unscaled(&self, i: usize) -> Point<i32> {
        self.unscaled.get(i).copied().unwrap_or_default()
    }

    fn touch(&mut self, i: usize, axis: CoordAxis) -> Result<(), HintErrorKind> {
        self.flags
            .get_mut(i)
            .ok_or(HintErrorKind::InvalidPointIndex(i))?
            .set_marker(axis.marker());
        Ok(())
    }

    fn untouch(&mut self, i: usize, axis: CoordAxis) -> Result<(), HintErrorKind> {
        self.flags
            .get_mut(i)
            .ok_or(HintErrorKind::InvalidPointIndex(i))?
            .clear_marker(axis.marker());
        Ok(())
    }

    fn is_touched(&self, i: usize, axis: CoordAxis) -> Result<bool, HintErrorKind> {
        Ok(self
            .flags
            .get(i)
            .ok_or(HintErrorKind::InvalidPointIndex(i))?
            .has_marker(axis.marker()))
    }

    fn iup(&mut self, axis: CoordAxis) -> Result<(), HintErrorKind> {
        let mut point = 0usize;
        for i in 0..self.contours.len() {
            let mut end = usize::from(self.contours[i]);
            let first = point;
            if end >= self.cur.len() {
                end = self.cur.len().saturating_sub(1);
            }
            while point <= end && !self.is_touched(point, axis)? {
                point += 1;
            }
            if point <= end {
                let first_touched = point;
                let mut cur_touched = point;
                point += 1;
                while point <= end {
                    if self.is_touched(point, axis)? {
                        self.iup_interp(axis, cur_touched + 1, point - 1, cur_touched, point)?;
                        cur_touched = point;
                    }
                    point += 1;
                }
                if cur_touched == first_touched {
                    self.iup_shift(axis, first, end, cur_touched)?;
                } else {
                    self.iup_interp(axis, cur_touched + 1, end, cur_touched, first_touched)?;
                    if first_touched > 0 {
                        self.iup_interp(
                            axis,
                            first,
                            first_touched - 1,
                            cur_touched,
                            first_touched,
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    fn iup_shift(
        &mut self,
        axis: CoordAxis,
        p1: usize,
        p2: usize,
        p: usize,
    ) -> Result<(), HintErrorKind> {
        if p1 > p2 || p1 > p || p > p2 {
            return Ok(());
        }
        if axis == CoordAxis::X {
            let delta = self.pt(p)?.x - self.orig(p)?.x;
            if delta != F26Dot6::ZERO {
                for i in p1..=p2 {
                    if i != p {
                        self.cur[i].x += delta;
                    }
                }
            }
        } else {
            let delta = self.pt(p)?.y - self.orig(p)?.y;
            if delta != F26Dot6::ZERO {
                for i in p1..=p2 {
                    if i != p {
                        self.cur[i].y += delta;
                    }
                }
            }
        }
        Ok(())
    }

    fn iup_interp(
        &mut self,
        axis: CoordAxis,
        p1: usize,
        p2: usize,
        mut ref1: usize,
        mut ref2: usize,
    ) -> Result<(), HintErrorKind> {
        if p1 > p2 || ref1 >= self.cur.len() || ref2 >= self.cur.len() {
            return Ok(());
        }
        let get_u = |z: &Self, idx: usize| {
            if axis == CoordAxis::X {
                z.unscaled(idx).x
            } else {
                z.unscaled(idx).y
            }
        };
        let mut orus1 = get_u(self, ref1);
        let mut orus2 = get_u(self, ref2);
        if orus1 > orus2 {
            std::mem::swap(&mut orus1, &mut orus2);
            std::mem::swap(&mut ref1, &mut ref2);
        }
        let (org1, org2, cur1, cur2) = if axis == CoordAxis::X {
            (
                self.orig(ref1)?.x,
                self.orig(ref2)?.x,
                self.pt(ref1)?.x,
                self.pt(ref2)?.x,
            )
        } else {
            (
                self.orig(ref1)?.y,
                self.orig(ref2)?.y,
                self.pt(ref1)?.y,
                self.pt(ref2)?.y,
            )
        };
        let delta1 = cur1 - org1;
        let delta2 = cur2 - org2;
        if cur1 == cur2 || orus1 == orus2 {
            for i in p1..=p2 {
                let a = if axis == CoordAxis::X {
                    self.orig[i].x
                } else {
                    self.orig[i].y
                };
                let val = if a <= org1 {
                    a + delta1
                } else if a >= org2 {
                    a + delta2
                } else {
                    cur1
                };
                if axis == CoordAxis::X {
                    self.cur[i].x = val;
                } else {
                    self.cur[i].y = val;
                }
            }
        } else {
            let scale = div_fix((cur2 - cur1).to_bits(), orus2.wrapping_sub(orus1));
            for i in p1..=p2 {
                let (a, u) = if axis == CoordAxis::X {
                    (self.orig[i].x, self.unscaled(i).x)
                } else {
                    (self.orig[i].y, self.unscaled(i).y)
                };
                let val = if a <= org1 {
                    a + delta1
                } else if a >= org2 {
                    a + delta2
                } else {
                    cur1 + F26Dot6::from_bits(mul_fix(u.wrapping_sub(orus1), scale))
                };
                if axis == CoordAxis::X {
                    self.cur[i].x = val;
                } else {
                    self.cur[i].y = val;
                }
            }
        }
        Ok(())
    }
}

/// A single instruction can operate on every point in a glyph or skip
/// thousands of instructions. Charge those inner passes before doing them.
struct WorkBudget(usize);

impl WorkBudget {
    fn new() -> Self {
        Self(MAX_RUN_INSTRUCTIONS)
    }

    #[inline]
    fn charge(&mut self, amount: usize) -> Result<(), HintErrorKind> {
        if amount > self.0 {
            self.0 = 0;
            return Err(HintErrorKind::ExceededExecutionBudget);
        }
        self.0 -= amount;
        Ok(())
    }
}

struct Vm<'a> {
    fpgm: &'a [u8],
    prep: &'a [u8],
    glyph: &'a [u8],
    initial: Program,
    current: Program,
    pc: usize,
    call_stack: [CallFrame; MAX_CALL_DEPTH],
    call_depth: usize,
    functions: Defs<'a>,
    instructions: Defs<'a>,
    cvt: &'a mut [i32],
    storage: &'a mut [i32],
    stack: &'a mut Vec<i32>,
    max_stack: usize,
    retained: RetainedState,
    round_state: RoundState,
    proj: Point<i32>,
    proj_axis: CoordAxis,
    dual_proj: Point<i32>,
    dual_proj_axis: CoordAxis,
    free: Point<i32>,
    move_vec: Point<i32>,
    move_axis: CoordAxis,
    rp0: usize,
    rp1: usize,
    rp2: usize,
    zp0: ZonePtr,
    zp1: ZonePtr,
    zp2: ZonePtr,
    loop_count: u32,
    zones: [Zone<'a>; 2],
    is_composite: bool,
    backward_compatibility: bool,
    did_iup_x: bool,
    did_iup_y: bool,
    is_hint_reliant: bool,
    symmetric_smoothing: bool,
    axis_count: u16,
    coords: &'a [F2Dot14],
    loop_limit: usize,
    backward_jumps: usize,
    loop_calls: usize,
    budget: &'a mut WorkBudget,
}

/// FreeType 2.15.0 `Compute_Funcs` projection/freedom movement vector.
fn compute_move_vector(proj: Point<i32>, free: Point<i32>) -> (Point<i32>, CoordAxis) {
    let f_dot_p =
        ((i64::from(proj.x) * i64::from(free.x) + i64::from(proj.y) * i64::from(free.y) + 0x2000)
            >> 14) as i32;
    let move_vec = if f_dot_p >= 0x3FFE {
        Point::new(free.x.wrapping_mul(4), free.y.wrapping_mul(4))
    } else if -0x1555 < f_dot_p && f_dot_p < 0x1555 {
        Point::new(0, 0)
    } else {
        Point::new(
            ((i64::from(free.x) * 0x10000) / i64::from(f_dot_p)) as i32,
            ((i64::from(free.y) * 0x10000) / i64::from(f_dot_p)) as i32,
        )
    };
    let move_axis = if f_dot_p >= 0x3FFE && free.x == ONE_2DOT14 {
        CoordAxis::X
    } else if f_dot_p >= 0x3FFE && free.y == ONE_2DOT14 {
        CoordAxis::Y
    } else {
        CoordAxis::Both
    };
    (move_vec, move_axis)
}

impl<'a> Vm<'a> {
    fn code(&self, program: Program) -> &'a [u8] {
        match program {
            Program::Font => self.fpgm,
            Program::ControlValue => self.prep,
            Program::Glyph => self.glyph,
        }
    }

    fn update_projection(&mut self) {
        let (move_vec, move_axis) = compute_move_vector(self.proj, self.free);
        self.move_vec = move_vec;
        self.move_axis = move_axis;
        self.proj_axis = if self.proj.x == ONE_2DOT14 {
            CoordAxis::X
        } else if self.proj.y == ONE_2DOT14 {
            CoordAxis::Y
        } else {
            CoordAxis::Both
        };
        self.dual_proj_axis = if self.dual_proj.x == ONE_2DOT14 {
            CoordAxis::X
        } else if self.dual_proj.y == ONE_2DOT14 {
            CoordAxis::Y
        } else {
            CoordAxis::Both
        };
    }

    fn reset_for(&mut self, program: Program) {
        self.initial = program;
        self.current = program;
        self.pc = 0;
        self.call_depth = 0;
        self.round_state = RoundState::default();
        self.proj = Point::new(ONE_2DOT14, 0);
        self.dual_proj = Point::new(ONE_2DOT14, 0);
        self.free = Point::new(ONE_2DOT14, 0);
        self.rp0 = 0;
        self.rp1 = 0;
        self.rp2 = 0;
        self.zp0 = ZonePtr::Glyph;
        self.zp1 = ZonePtr::Glyph;
        self.zp2 = ZonePtr::Glyph;
        self.loop_count = 1;
        self.did_iup_x = false;
        self.did_iup_y = false;
        self.backward_jumps = 0;
        self.loop_calls = 0;
        self.stack.clear();
        match program {
            Program::Font => {
                if let Defs::Mut(defs) = &mut self.functions {
                    defs.fill(Def::default());
                }
                if let Defs::Mut(defs) = &mut self.instructions {
                    defs.fill(Def::default());
                }
            }
            Program::ControlValue => {
                self.backward_compatibility = false;
            }
            Program::Glyph => {
                if self.retained.instruct_control & 2 != 0 {
                    let (scale, ppem, ic) = (
                        self.retained.scale,
                        self.retained.ppem,
                        self.retained.instruct_control,
                    );
                    self.retained = RetainedState::new(scale, ppem);
                    self.retained.instruct_control = ic;
                }
                self.backward_compatibility = if self.is_hint_reliant {
                    false
                } else {
                    (self.retained.instruct_control & 4) == 0
                };
            }
        }
        self.update_projection();
    }

    fn run_program(&mut self, program: Program) -> Result<(), HintErrorKind> {
        self.reset_for(program);
        while let Some(raw) = self.next_byte() {
            self.budget.charge(1)?;
            self.dispatch(raw)?;
        }
        Ok(())
    }

    #[inline]
    fn next_byte(&mut self) -> Option<u8> {
        let code = self.code(self.current);
        let b = *code.get(self.pc)?;
        self.pc += 1;
        Some(b)
    }

    fn skip_next_instruction(&mut self) -> Result<Opcode, HintErrorKind> {
        self.budget.charge(1)?;
        let mut decoder = Decoder::new(self.code(self.current), self.pc);
        let instruction = decoder
            .decode()
            .ok_or(HintErrorKind::UnexpectedEndOfBytecode)??;
        self.pc = decoder.pc;
        Ok(instruction.opcode)
    }

    fn push_bytes(&mut self, count: usize) -> Result<(), HintErrorKind> {
        self.budget.charge(count)?;
        let code = self.code(self.current);
        let end = self.pc + count;
        let slice = code
            .get(self.pc..end)
            .ok_or(HintErrorKind::UnexpectedEndOfBytecode)?;
        if self.stack.len() + count > self.max_stack {
            return Err(HintErrorKind::ValueStackOverflow);
        }
        self.stack.extend(slice.iter().map(|&b| i32::from(b)));
        self.pc = end;
        Ok(())
    }

    fn push_words(&mut self, count: usize) -> Result<(), HintErrorKind> {
        self.budget.charge(count)?;
        let code = self.code(self.current);
        let end = self.pc + count * 2;
        let slice = code
            .get(self.pc..end)
            .ok_or(HintErrorKind::UnexpectedEndOfBytecode)?;
        if self.stack.len() + count > self.max_stack {
            return Err(HintErrorKind::ValueStackOverflow);
        }
        for &pair in slice.as_chunks::<2>().0 {
            self.stack.push(i32::from(i16::from_be_bytes(pair)));
        }
        self.pc = end;
        Ok(())
    }

    // In non-pedantic mode, an empty stack supplies zero.
    fn pop(&mut self) -> i32 {
        self.stack.pop().unwrap_or(0)
    }

    fn pop_usize(&mut self) -> usize {
        self.pop() as usize
    }

    fn pop_count(&mut self) -> usize {
        self.pop().max(0) as usize
    }

    fn take_loop_count(&mut self) -> Result<usize, HintErrorKind> {
        let count = std::mem::replace(&mut self.loop_count, 1) as usize;
        self.budget.charge(count)?;
        Ok(count)
    }

    fn push(&mut self, val: i32) -> Result<(), HintErrorKind> {
        if self.stack.len() >= self.max_stack {
            return Err(HintErrorKind::ValueStackOverflow);
        }
        self.stack.push(val);
        Ok(())
    }

    fn native_cleartype_x(&self) -> bool {
        !self.is_hint_reliant
            && self.initial == Program::Glyph
            && !self.backward_compatibility
            && self.proj.y == 0
            && self.free.y == 0
    }

    fn zone(&self, zp: ZonePtr) -> &Zone<'a> {
        &self.zones[zp as usize]
    }

    fn zone_mut(&mut self, zp: ZonePtr) -> &mut Zone<'a> {
        &mut self.zones[zp as usize]
    }

    fn in_bounds(&self, zp: ZonePtr, index: usize) -> bool {
        index < self.zone(zp).cur.len()
    }

    fn project(&self, v1: Point<F26Dot6>, v2: Point<F26Dot6>) -> F26Dot6 {
        match self.proj_axis {
            CoordAxis::X => v1.x - v2.x,
            CoordAxis::Y => v1.y - v2.y,
            CoordAxis::Both => F26Dot6::from_bits(dot14(
                (v1.x - v2.x).to_bits(),
                (v1.y - v2.y).to_bits(),
                self.proj.x,
                self.proj.y,
            )),
        }
    }

    fn dual_project(&self, v1: Point<F26Dot6>, v2: Point<F26Dot6>) -> F26Dot6 {
        match self.dual_proj_axis {
            CoordAxis::X => v1.x - v2.x,
            CoordAxis::Y => v1.y - v2.y,
            CoordAxis::Both => F26Dot6::from_bits(dot14(
                (v1.x - v2.x).to_bits(),
                (v1.y - v2.y).to_bits(),
                self.dual_proj.x,
                self.dual_proj.y,
            )),
        }
    }

    fn dual_project_unscaled(&self, v1: Point<i32>, v2: Point<i32>) -> i32 {
        let dx = v1.x.wrapping_sub(v2.x);
        let dy = v1.y.wrapping_sub(v2.y);
        match self.dual_proj_axis {
            CoordAxis::X => dx,
            CoordAxis::Y => dy,
            CoordAxis::Both => dot14(dx, dy, self.dual_proj.x, self.dual_proj.y),
        }
    }

    fn unscaled_to_pixels(&self) -> i32 {
        if self.is_composite {
            1 << 16
        } else {
            self.retained.scale
        }
    }

    /// FreeType 2.15.0 `Direct_Move_Orig` using `moveVector`.
    fn move_orig(
        &mut self,
        zp: ZonePtr,
        idx: usize,
        distance: F26Dot6,
    ) -> Result<(), HintErrorKind> {
        let move_axis = self.move_axis;
        let mv = self.move_vec;
        let p = self.zone_mut(zp).orig_mut(idx)?;
        match move_axis {
            CoordAxis::X => p.x += distance,
            CoordAxis::Y => p.y += distance,
            CoordAxis::Both => {
                let d = distance.to_bits();
                if mv.x != 0 {
                    p.x += F26Dot6::from_bits(mul_fix(d, mv.x));
                }
                if mv.y != 0 {
                    p.y += F26Dot6::from_bits(mul_fix(d, mv.y));
                }
            }
        }
        Ok(())
    }

    /// FreeType 2.15.0 `Direct_Move` / `Direct_Move_X` / `Direct_Move_Y`.
    fn move_point(
        &mut self,
        zp: ZonePtr,
        idx: usize,
        distance: F26Dot6,
    ) -> Result<(), HintErrorKind> {
        let back_compat = self.backward_compatibility;
        let back_iup = back_compat && self.did_iup_x && self.did_iup_y;
        let move_axis = self.move_axis;
        let mv = self.move_vec;
        let horiz_proj = self.proj.y == 0;
        let z = self.zone_mut(zp);
        match move_axis {
            CoordAxis::X => {
                if !back_compat {
                    z.pt_mut(idx)?.x += distance;
                }
                z.touch(idx, CoordAxis::X)?;
            }
            CoordAxis::Y => {
                if !back_iup {
                    z.pt_mut(idx)?.y += distance;
                }
                z.touch(idx, CoordAxis::Y)?;
            }
            CoordAxis::Both => {
                let d = distance.to_bits();
                if mv.x != 0 {
                    if !back_compat || horiz_proj {
                        z.pt_mut(idx)?.x += F26Dot6::from_bits(mul_fix(d, mv.x));
                    }
                    z.touch(idx, CoordAxis::X)?;
                }
                if mv.y != 0 {
                    if !back_iup || horiz_proj {
                        z.pt_mut(idx)?.y += F26Dot6::from_bits(mul_fix(d, mv.y));
                    }
                    z.touch(idx, CoordAxis::Y)?;
                }
            }
        }
        Ok(())
    }

    /// FreeType 2.15.0 `Move_Zp2_Point`.
    fn move_zp2(
        &mut self,
        idx: usize,
        dx: F26Dot6,
        dy: F26Dot6,
        touch: bool,
    ) -> Result<(), HintErrorKind> {
        let back_compat = self.backward_compatibility;
        let back_iup = back_compat && self.did_iup_x && self.did_iup_y;
        let fv = self.free;
        let zp2 = self.zp2;
        let z = self.zone_mut(zp2);
        if fv.x != 0 {
            if !back_compat {
                z.pt_mut(idx)?.x += dx;
            }
            if touch {
                z.touch(idx, CoordAxis::X)?;
            }
        }
        if fv.y != 0 {
            if !back_iup {
                z.pt_mut(idx)?.y += dy;
            }
            if touch {
                z.touch(idx, CoordAxis::Y)?;
            }
        }
        Ok(())
    }

    /// FreeType 2.15.0 `Compute_Point_Displacement` using `moveVector`.
    fn point_displacement(&self, opcode: u8) -> Option<(ZonePtr, usize, F26Dot6, F26Dot6)> {
        let (zp, idx) = if (opcode & 1) != 0 {
            (self.zp0, self.rp1)
        } else {
            (self.zp1, self.rp2)
        };
        if !self.in_bounds(zp, idx) {
            return None;
        }
        let z = self.zone(zp);
        let d = self.project(z.pt(idx).ok()?, z.orig(idx).ok()?).to_bits();
        let dx = F26Dot6::from_bits(mul_fix(d, self.move_vec.x));
        let dy = F26Dot6::from_bits(mul_fix(d, self.move_vec.y));
        Some((zp, idx, dx, dy))
    }

    fn dispatch(&mut self, raw: u8) -> Result<(), HintErrorKind> {
        let opcode = Opcode::from_byte(raw);
        match opcode {
            Opcode::SVTCA0
            | Opcode::SVTCA1
            | Opcode::SPVTCA0
            | Opcode::SPVTCA1
            | Opcode::SFVTCA0
            | Opcode::SFVTCA1 => {
                let op = i32::from(raw);
                let x = (op & 1) << 14;
                let y = x ^ ONE_2DOT14;
                if op < 4 {
                    self.proj = Point::new(x, y);
                    self.dual_proj = Point::new(x, y);
                }
                if op & 2 == 0 {
                    self.free = Point::new(x, y);
                }
                self.update_projection();
            }
            Opcode::SPVTL0 | Opcode::SPVTL1 | Opcode::SFVTL0 | Opcode::SFVTL1 => {
                let idx1 = self.pop_usize();
                let idx2 = self.pop_usize();
                if !self.in_bounds(self.zp1, idx2) || !self.in_bounds(self.zp2, idx1) {
                    return Ok(());
                }
                let p1 = self.zone(self.zp1).pt(idx2)?;
                let p2 = self.zone(self.zp2).pt(idx1)?;
                let vec = line_vector(p1, p2, raw & 1 == 0);
                if raw < 8 {
                    self.proj = vec;
                    self.dual_proj = vec;
                } else {
                    self.free = vec;
                }
                self.update_projection();
            }
            Opcode::SDPVTL0 | Opcode::SDPVTL1 => {
                let idx1 = self.pop_usize();
                let idx2 = self.pop_usize();
                if !self.in_bounds(self.zp1, idx2) || !self.in_bounds(self.zp2, idx1) {
                    return Ok(());
                }
                let parallel = raw & 1 == 0;
                let op1 = self.zone(self.zp1).orig(idx2)?;
                let op2 = self.zone(self.zp2).orig(idx1)?;
                self.dual_proj = line_vector(op1, op2, parallel);
                let cp1 = self.zone(self.zp1).pt(idx2)?;
                let cp2 = self.zone(self.zp2).pt(idx1)?;
                self.proj = line_vector(cp1, cp2, parallel);
                self.update_projection();
            }
            Opcode::SPVFS => {
                let y = i32::from(self.pop() as i16);
                let x = i32::from(self.pop() as i16);
                let vec = if (x, y) == (0, 0) {
                    self.proj
                } else {
                    normalize14(x, y)
                };
                self.proj = vec;
                self.dual_proj = vec;
                self.update_projection();
            }
            Opcode::SFVFS => {
                let y = i32::from(self.pop() as i16);
                let x = i32::from(self.pop() as i16);
                let vec = if (x, y) == (0, 0) {
                    self.free
                } else {
                    normalize14(x, y)
                };
                self.free = vec;
                self.update_projection();
            }
            Opcode::GPV => {
                let v = self.proj;
                self.push(v.x)?;
                self.push(v.y)?;
            }
            Opcode::GFV => {
                let v = self.free;
                self.push(v.x)?;
                self.push(v.y)?;
            }
            Opcode::SFVTPV => {
                self.free = self.proj;
                self.update_projection();
            }
            Opcode::ISECT => self.op_isect()?,
            Opcode::SRP0 => self.rp0 = self.pop_usize(),
            Opcode::SRP1 => self.rp1 = self.pop_usize(),
            Opcode::SRP2 => self.rp2 = self.pop_usize(),
            Opcode::SZP0 => self.zp0 = ZonePtr::try_from(self.pop())?,
            Opcode::SZP1 => self.zp1 = ZonePtr::try_from(self.pop())?,
            Opcode::SZP2 => self.zp2 = ZonePtr::try_from(self.pop())?,
            Opcode::SZPS => {
                let zp = ZonePtr::try_from(self.pop())?;
                self.zp0 = zp;
                self.zp1 = zp;
                self.zp2 = zp;
            }
            Opcode::SLOOP => {
                let n = self.pop();
                if n < 0 {
                    return Err(HintErrorKind::NegativeLoopCounter);
                }
                self.loop_count = (n as u32).min(0xFFFF);
            }
            Opcode::RTG => self.round_state.mode = RoundMode::Grid,
            Opcode::RTHG => self.round_state.mode = RoundMode::HalfGrid,
            Opcode::RTDG => self.round_state.mode = RoundMode::DoubleGrid,
            Opcode::RDTG => self.round_state.mode = RoundMode::DownToGrid,
            Opcode::RUTG => self.round_state.mode = RoundMode::UpToGrid,
            Opcode::ROFF => self.round_state.mode = RoundMode::Off,
            Opcode::SROUND => {
                let n = self.pop();
                self.round_state.set_super(0x4000, n, RoundMode::Super);
            }
            Opcode::S45ROUND => {
                let n = self.pop();
                self.round_state.set_super(0x2D41, n, RoundMode::Super45);
            }
            Opcode::SMD => self.retained.min_distance = F26Dot6::from_bits(self.pop()),
            Opcode::SCVTCI => self.retained.control_value_cutin = F26Dot6::from_bits(self.pop()),
            Opcode::SSWCI => self.retained.single_width_cutin = F26Dot6::from_bits(self.pop()),
            Opcode::SSW => {
                let n = self.pop();
                self.retained.single_width = F26Dot6::from_bits(mul_fix(n, self.retained.scale));
            }
            Opcode::FLIPON => self.retained.auto_flip = true,
            Opcode::FLIPOFF => self.retained.auto_flip = false,
            Opcode::SANGW | Opcode::AA | Opcode::DEBUG | Opcode::POP => {
                self.pop();
            }
            Opcode::SDB => self.retained.delta_base = self.pop() as u16,
            Opcode::SDS => {
                let n = self.pop();
                if (n as u32) > 6 {
                    return Err(HintErrorKind::InvalidStackValue(n));
                }
                self.retained.delta_shift = n as u16;
            }
            Opcode::SCANCTRL => self.op_scanctrl(),
            Opcode::SCANTYPE => self.retained.scan_type = self.pop() & 0xFFFF,
            Opcode::INSTCTRL => self.op_instctrl(),
            Opcode::DUP => {
                let top = *self.stack.last().unwrap_or(&0);
                self.push(top)?;
            }
            Opcode::CLEAR => self.stack.clear(),
            Opcode::SWAP => {
                let len = self.stack.len();
                if len >= 2 {
                    self.stack.swap(len - 1, len - 2);
                }
            }
            Opcode::DEPTH => {
                let depth = i32::try_from(self.stack.len())
                    .map_err(|_| HintErrorKind::ValueStackOverflow)?;
                self.push(depth)?;
            }
            Opcode::CINDEX => {
                let k = self.pop();
                if k <= 0 || k as usize > self.stack.len() {
                    return Err(HintErrorKind::InvalidStackValue(k));
                }
                let val = self.stack[self.stack.len() - k as usize];
                self.push(val)?;
            }
            Opcode::MINDEX => {
                let k = self.pop();
                if k <= 0 || k as usize > self.stack.len() {
                    return Err(HintErrorKind::InvalidStackValue(k));
                }
                let start = self.stack.len() - k as usize;
                self.budget.charge(k as usize)?;
                self.stack[start..].rotate_left(1);
            }
            Opcode::ROLL => {
                let len = self.stack.len();
                if len >= 3 {
                    self.stack[len - 3..].rotate_left(1);
                }
            }
            Opcode::NPUSHB => {
                let n = usize::from(
                    self.next_byte()
                        .ok_or(HintErrorKind::UnexpectedEndOfBytecode)?,
                );
                self.push_bytes(n)?;
            }
            Opcode::NPUSHW => {
                let n = usize::from(
                    self.next_byte()
                        .ok_or(HintErrorKind::UnexpectedEndOfBytecode)?,
                );
                self.push_words(n)?;
            }
            Opcode::PUSHB000
            | Opcode::PUSHB001
            | Opcode::PUSHB010
            | Opcode::PUSHB011
            | Opcode::PUSHB100
            | Opcode::PUSHB101
            | Opcode::PUSHB110
            | Opcode::PUSHB111 => {
                self.push_bytes(usize::from(raw - 0xB0) + 1)?;
            }
            Opcode::PUSHW000
            | Opcode::PUSHW001
            | Opcode::PUSHW010
            | Opcode::PUSHW011
            | Opcode::PUSHW100
            | Opcode::PUSHW101
            | Opcode::PUSHW110
            | Opcode::PUSHW111 => {
                self.push_words(usize::from(raw - 0xB8) + 1)?;
            }
            Opcode::RS => {
                let idx = self.pop_usize();
                let val = self.storage.get(idx).copied().unwrap_or(0);
                self.push(val)?;
            }
            Opcode::WS => {
                let val = self.pop();
                let idx = self.pop_usize();
                if let Some(slot) = self.storage.get_mut(idx) {
                    *slot = val;
                }
            }
            Opcode::WCVTP => {
                let val = self.pop();
                let idx = self.pop_usize();
                if let Some(slot) = self.cvt.get_mut(idx) {
                    *slot = val;
                }
            }
            Opcode::WCVTF => {
                let val = self.pop();
                let idx = self.pop_usize();
                if let Some(slot) = self.cvt.get_mut(idx) {
                    *slot = mul_fix(val, self.retained.scale);
                }
            }
            Opcode::RCVT => {
                let idx = self.pop_usize();
                let val = self.cvt.get(idx).copied().unwrap_or(0);
                self.push(val)?;
            }
            Opcode::ADD => {
                let b = self.pop();
                let a = self.pop();
                self.push(a.wrapping_add(b))?;
            }
            Opcode::SUB => {
                let b = self.pop();
                let a = self.pop();
                self.push(a.wrapping_sub(b))?;
            }
            Opcode::DIV => {
                let b = self.pop();
                let a = self.pop();
                if b == 0 {
                    return Err(HintErrorKind::DivideByZero);
                }
                // DIV truncates toward zero. Widen before shifting to 26.6.
                self.push(((i64::from(a) * 64) / i64::from(b)) as i32)?;
            }
            Opcode::MUL => {
                let b = self.pop();
                let a = self.pop();
                self.push(mul_div(a, b, 64))?;
            }
            Opcode::ABS => {
                let a = self.pop();
                self.push(a.wrapping_abs())?;
            }
            Opcode::NEG => {
                let a = self.pop();
                self.push(a.wrapping_neg())?;
            }
            Opcode::FLOOR => {
                let a = self.pop();
                self.push(floor26(a))?;
            }
            Opcode::CEILING => {
                let a = self.pop();
                self.push(ceil26(a))?;
            }
            Opcode::MAX => {
                let b = self.pop();
                let a = self.pop();
                self.push(a.max(b))?;
            }
            Opcode::MIN => {
                let b = self.pop();
                let a = self.pop();
                self.push(a.min(b))?;
            }
            Opcode::LT => {
                let b = self.pop();
                let a = self.pop();
                self.push(i32::from(a < b))?;
            }
            Opcode::LTEQ => {
                let b = self.pop();
                let a = self.pop();
                self.push(i32::from(a <= b))?;
            }
            Opcode::GT => {
                let b = self.pop();
                let a = self.pop();
                self.push(i32::from(a > b))?;
            }
            Opcode::GTEQ => {
                let b = self.pop();
                let a = self.pop();
                self.push(i32::from(a >= b))?;
            }
            Opcode::EQ => {
                let b = self.pop();
                let a = self.pop();
                self.push(i32::from(a == b))?;
            }
            Opcode::NEQ => {
                let b = self.pop();
                let a = self.pop();
                self.push(i32::from(a != b))?;
            }
            Opcode::ODD => {
                let a = self.pop();
                let r = self.round_state.round(F26Dot6::from_bits(a)).to_bits();
                self.push(i32::from((r >> 6) & 1 != 0))?;
            }
            Opcode::EVEN => {
                let a = self.pop();
                let r = self.round_state.round(F26Dot6::from_bits(a)).to_bits();
                self.push(i32::from((r >> 6) & 1 == 0))?;
            }
            Opcode::AND => {
                let b = self.pop();
                let a = self.pop();
                self.push(i32::from(a != 0 && b != 0))?;
            }
            Opcode::OR => {
                let b = self.pop();
                let a = self.pop();
                self.push(i32::from(a != 0 || b != 0))?;
            }
            Opcode::NOT => {
                let a = self.pop();
                self.push(i32::from(a == 0))?;
            }
            Opcode::ROUND00 | Opcode::ROUND01 | Opcode::ROUND10 | Opcode::ROUND11 => {
                let native_x = self.native_cleartype_x();
                let a = F26Dot6::from_bits(self.pop());
                let out = if native_x {
                    a
                } else {
                    self.round_state.round(a)
                };
                self.push(out.to_bits())?;
            }
            Opcode::NROUND00 | Opcode::NROUND01 | Opcode::NROUND10 | Opcode::NROUND11 => {
                let a = self.pop();
                self.push(a)?;
            }
            Opcode::IF => {
                if self.pop() == 0 {
                    let mut depth = 1u32;
                    while depth > 0 {
                        let op = self.skip_next_instruction()?;
                        match op {
                            Opcode::IF => depth += 1,
                            Opcode::ELSE if depth == 1 => break,
                            Opcode::EIF => depth -= 1,
                            _ => {}
                        }
                    }
                }
            }
            Opcode::ELSE => {
                let mut depth = 1u32;
                while depth > 0 {
                    let op = self.skip_next_instruction()?;
                    match op {
                        Opcode::IF => depth += 1,
                        Opcode::EIF => depth -= 1,
                        _ => {}
                    }
                }
            }
            Opcode::EIF => {}
            Opcode::JMPR => self.do_jump(true)?,
            Opcode::JROT => {
                let cond = self.pop();
                self.do_jump(cond != 0)?;
            }
            Opcode::JROF => {
                let cond = self.pop();
                self.do_jump(cond == 0)?;
            }
            Opcode::FDEF => {
                let key = self.pop();
                self.do_def(true, key)?;
            }
            Opcode::IDEF => {
                let key = self.pop();
                self.do_def(false, key)?;
            }
            Opcode::ENDF => self.leave_call()?,
            Opcode::CALL => {
                let key = self.pop();
                self.enter_call(true, key, 1)?;
            }
            Opcode::LOOPCALL => {
                let key = self.pop();
                let count = self.pop();
                if count > 0 {
                    self.loop_calls = self.loop_calls.saturating_add(count as usize);
                    if self.loop_calls > self.loop_limit {
                        return Err(HintErrorKind::ExceededExecutionBudget);
                    }
                    self.enter_call(true, key, count as u32)?;
                }
            }
            Opcode::GC0 | Opcode::GC1 => {
                let p = self.pop_usize();
                if self.in_bounds(self.zp2, p) {
                    let val = if raw & 1 != 0 {
                        self.dual_project(self.zone(self.zp2).orig(p)?, Point::default())
                    } else {
                        self.project(self.zone(self.zp2).pt(p)?, Point::default())
                    };
                    self.push(val.to_bits())?;
                } else {
                    self.push(0)?;
                }
            }
            Opcode::SCFS => {
                let value = F26Dot6::from_bits(self.pop());
                let p = self.pop_usize();
                if !self.in_bounds(self.zp2, p) {
                    return Ok(());
                }
                let proj = self.project(self.zone(self.zp2).pt(p)?, Point::default());
                let zp2 = self.zp2;
                self.move_point(zp2, p, value.wrapping_sub(proj))?;
                if zp2 == ZonePtr::Twilight {
                    let cur = self.zone(ZonePtr::Twilight).pt(p)?;
                    *self.zone_mut(ZonePtr::Twilight).orig_mut(p)? = cur;
                }
            }
            Opcode::MD0 | Opcode::MD1 => {
                let p1 = self.pop_usize();
                let p2 = self.pop_usize();
                if !self.in_bounds(self.zp0, p2) || !self.in_bounds(self.zp1, p1) {
                    self.push(0)?;
                } else {
                    let dist = if raw & 1 != 0 {
                        self.project(self.zone(self.zp0).pt(p2)?, self.zone(self.zp1).pt(p1)?)
                            .to_bits()
                    } else if self.zp0 == ZonePtr::Twilight || self.zp1 == ZonePtr::Twilight {
                        self.dual_project(
                            self.zone(self.zp0).orig(p2)?,
                            self.zone(self.zp1).orig(p1)?,
                        )
                        .to_bits()
                    } else {
                        mul_fix(
                            self.dual_project_unscaled(
                                self.zone(self.zp0).unscaled(p2),
                                self.zone(self.zp1).unscaled(p1),
                            ),
                            self.unscaled_to_pixels(),
                        )
                    };
                    self.push(dist)?;
                }
            }
            Opcode::MPPEM => self.push(self.retained.ppem)?,
            Opcode::MPS => self.push(self.retained.ppem.saturating_mul(64))?,
            Opcode::FLIPPT => {
                let count = self.take_loop_count()?;
                let blocked = self.backward_compatibility && self.did_iup_x && self.did_iup_y;
                for _ in 0..count {
                    let p = self.pop_usize();
                    if !blocked && let Some(flag) = self.zones[1].flags.get_mut(p) {
                        flag.flip_on_curve();
                    }
                }
            }
            Opcode::FLIPRGON | Opcode::FLIPRGOFF => {
                let high = self.pop_usize();
                let low = self.pop_usize();
                if !(self.backward_compatibility && self.did_iup_x && self.did_iup_y)
                    && low <= high
                    && high < self.zones[1].flags.len()
                {
                    let on = opcode == Opcode::FLIPRGON;
                    self.budget.charge(high - low + 1)?;
                    for flag in &mut self.zones[1].flags[low..=high] {
                        if on {
                            flag.set_on_curve();
                        } else {
                            flag.clear_on_curve();
                        }
                    }
                }
            }
            Opcode::SHP0 | Opcode::SHP1 => {
                let count = self.take_loop_count()?;
                let disp = self.point_displacement(raw);
                for _ in 0..count {
                    let p = self.pop_usize();
                    if let Some((_, _, dx, dy)) = disp
                        && self.in_bounds(self.zp2, p)
                    {
                        self.move_zp2(p, dx, dy, true)?;
                    }
                }
            }
            Opcode::SHC0 | Opcode::SHC1 => {
                let contour = self.pop_usize();
                let bounds = if self.zp2 == ZonePtr::Twilight {
                    1
                } else {
                    self.zone(self.zp2).contours.len()
                };
                if contour >= bounds {
                    return Ok(());
                }
                let Some((dzp, refp, dx, dy)) = self.point_displacement(raw) else {
                    return Ok(());
                };
                let start = if contour == 0 {
                    0
                } else {
                    usize::from(self.zone(self.zp2).contours[contour - 1]) + 1
                };
                let end = if self.zp2 == ZonePtr::Twilight {
                    self.zone(self.zp2).cur.len()
                } else {
                    usize::from(self.zone(self.zp2).contours[contour]) + 1
                }
                .min(self.zone(self.zp2).cur.len());
                self.budget.charge(end.saturating_sub(start))?;
                for i in start..end {
                    if dzp != self.zp2 || refp != i {
                        self.move_zp2(i, dx, dy, true)?;
                    }
                }
            }
            Opcode::SHZ0 | Opcode::SHZ1 => {
                let _e = ZonePtr::try_from(self.pop())?;
                let Some((dzp, refp, dx, dy)) = self.point_displacement(raw) else {
                    return Ok(());
                };
                let end = if self.zp2 == ZonePtr::Twilight {
                    self.zone(self.zp2).cur.len()
                } else if let Some(&last) = self.zone(self.zp2).contours.last() {
                    (usize::from(last) + 1).min(self.zone(self.zp2).cur.len())
                } else {
                    0
                };
                self.budget.charge(end)?;
                for i in 0..end {
                    if dzp != self.zp2 || refp != i {
                        self.move_zp2(i, dx, dy, false)?;
                    }
                }
            }
            Opcode::SHPIX => {
                let in_twilight = self.zp0 == ZonePtr::Twilight
                    || self.zp1 == ZonePtr::Twilight
                    || self.zp2 == ZonePtr::Twilight;
                let amount = self.pop();
                let dx = F26Dot6::from_bits(mul14(amount, self.free.x));
                let dy = F26Dot6::from_bits(mul14(amount, self.free.y));
                let count = self.take_loop_count()?;
                let did_iup = self.did_iup_x && self.did_iup_y;
                for _ in 0..count {
                    let p = self.pop_usize();
                    if !self.in_bounds(self.zp2, p) {
                        continue;
                    }
                    if self.backward_compatibility {
                        let allow = in_twilight
                            || (!did_iup
                                && ((self.is_composite && self.free.y != 0)
                                    || self.zone(self.zp2).is_touched(p, CoordAxis::Y)?));
                        if allow {
                            self.move_zp2(p, dx, dy, true)?;
                        }
                    } else {
                        self.move_zp2(p, dx, dy, true)?;
                    }
                }
            }
            Opcode::MSIRP0 | Opcode::MSIRP1 => {
                let distance = F26Dot6::from_bits(self.pop());
                let p = self.pop_usize();
                if !self.in_bounds(self.zp1, p) || !self.in_bounds(self.zp0, self.rp0) {
                    return Ok(());
                }
                if self.zp1 == ZonePtr::Twilight {
                    let orig = self.zone(self.zp0).orig(self.rp0)?;
                    *self.zone_mut(ZonePtr::Twilight).orig_mut(p)? = orig;
                    self.move_orig(ZonePtr::Twilight, p, distance)?;
                    let moved = self.zone(ZonePtr::Twilight).orig(p)?;
                    *self.zone_mut(ZonePtr::Twilight).pt_mut(p)? = moved;
                }
                let d = self.project(
                    self.zone(self.zp1).pt(p)?,
                    self.zone(self.zp0).pt(self.rp0)?,
                );
                let zp1 = self.zp1;
                self.move_point(zp1, p, distance.wrapping_sub(d))?;
                self.rp1 = self.rp0;
                self.rp2 = p;
                if raw & 1 != 0 {
                    self.rp0 = p;
                }
            }
            Opcode::MDAP0 | Opcode::MDAP1 => {
                let p = self.pop_usize();
                if !self.in_bounds(self.zp0, p) {
                    self.rp0 = p;
                    self.rp1 = p;
                    return Ok(());
                }
                let native_x = self.native_cleartype_x();
                let dist = if raw & 1 != 0 && !native_x {
                    let cur = self.project(self.zone(self.zp0).pt(p)?, Point::default());
                    self.round_state.round(cur) - cur
                } else {
                    F26Dot6::ZERO
                };
                let zp0 = self.zp0;
                self.move_point(zp0, p, dist)?;
                self.rp0 = p;
                self.rp1 = p;
            }
            Opcode::MIAP0 | Opcode::MIAP1 => {
                let cvt_idx = self.pop_usize();
                let p = self.pop_usize();
                if !self.in_bounds(self.zp0, p) {
                    self.rp0 = p;
                    self.rp1 = p;
                    return Ok(());
                }
                let native_x = self.native_cleartype_x();
                let mut dist = F26Dot6::from_bits(self.cvt.get(cvt_idx).copied().unwrap_or(0));
                if self.zp0 == ZonePtr::Twilight {
                    let fv = self.free;
                    let z = self.zone_mut(ZonePtr::Twilight);
                    let orig = z.orig_mut(p)?;
                    orig.x = F26Dot6::from_bits(mul14(dist.to_bits(), fv.x));
                    orig.y = F26Dot6::from_bits(mul14(dist.to_bits(), fv.y));
                    let val = *orig;
                    *z.pt_mut(p)? = val;
                }
                let org_dist = self.project(self.zone(self.zp0).pt(p)?, Point::default());
                if raw & 1 != 0 {
                    let cutin = if native_x {
                        F26Dot6::from_bits(self.retained.control_value_cutin.to_bits() >> 4)
                    } else {
                        self.retained.control_value_cutin
                    };
                    if distance_bits(dist, org_dist) > i64::from(cutin.to_bits()) {
                        dist = org_dist;
                    }
                    if !native_x {
                        dist = self.round_state.round(dist);
                    }
                }
                let zp0 = self.zp0;
                self.move_point(zp0, p, dist.wrapping_sub(org_dist))?;
                self.rp0 = p;
                self.rp1 = p;
            }
            _ if (0xC0..=0xDF).contains(&raw) => self.op_mdrp(raw)?,
            _ if (0xE0..=0xFF).contains(&raw) => self.op_mirp(raw)?,
            Opcode::ALIGNRP => {
                let count = self.take_loop_count()?;
                for _ in 0..count {
                    let p = self.pop_usize();
                    if !self.in_bounds(self.zp1, p) || !self.in_bounds(self.zp0, self.rp0) {
                        continue;
                    }
                    let dist = self.project(
                        self.zone(self.zp1).pt(p)?,
                        self.zone(self.zp0).pt(self.rp0)?,
                    );
                    let zp1 = self.zp1;
                    self.move_point(zp1, p, -dist)?;
                }
            }
            Opcode::ALIGNPTS => {
                let p2 = self.pop_usize();
                let p1 = self.pop_usize();
                if !self.in_bounds(self.zp0, p2) || !self.in_bounds(self.zp1, p1) {
                    return Ok(());
                }
                let dist = F26Dot6::from_bits(
                    self.project(self.zone(self.zp0).pt(p2)?, self.zone(self.zp1).pt(p1)?)
                        .to_bits()
                        / 2,
                );
                let (zp0, zp1) = (self.zp0, self.zp1);
                self.move_point(zp1, p1, dist)?;
                self.move_point(zp0, p2, -dist)?;
            }
            Opcode::IP => self.op_ip()?,
            Opcode::IUP0 | Opcode::IUP1 => {
                let axis = if raw & 1 != 0 {
                    CoordAxis::X
                } else {
                    CoordAxis::Y
                };
                let mut run = true;
                if self.backward_compatibility {
                    if self.did_iup_x && self.did_iup_y {
                        run = false;
                    }
                    if axis == CoordAxis::X {
                        self.did_iup_x = true;
                    } else {
                        self.did_iup_y = true;
                    }
                }
                if run {
                    self.budget.charge(self.zones[1].cur.len())?;
                    self.zones[1].iup(axis)?;
                }
            }
            Opcode::UTP => {
                let p = self.pop_usize();
                if !self.in_bounds(self.zp0, p) {
                    return Ok(());
                }
                let axis = match (self.free.x != 0, self.free.y != 0) {
                    (true, true) => Some(CoordAxis::Both),
                    (true, false) => Some(CoordAxis::X),
                    (false, true) => Some(CoordAxis::Y),
                    (false, false) => None,
                };
                if let Some(axis) = axis {
                    let zp0 = self.zp0;
                    self.zone_mut(zp0).untouch(p, axis)?;
                }
            }
            Opcode::DELTAP1 | Opcode::DELTAP2 | Opcode::DELTAP3 => self.op_deltap(opcode)?,
            Opcode::DELTAC1 | Opcode::DELTAC2 | Opcode::DELTAC3 => self.op_deltac(opcode)?,
            Opcode::GETINFO => self.op_getinfo()?,
            Opcode::GETVARIATION => {
                if self.axis_count != 0 {
                    self.budget.charge(usize::from(self.axis_count))?;
                    for coord in self
                        .coords
                        .iter()
                        .copied()
                        .chain(std::iter::repeat(F2Dot14::ZERO))
                        .take(usize::from(self.axis_count))
                    {
                        self.push(i32::from(coord.to_bits()))?;
                    }
                } else {
                    self.enter_call(false, 0x91, 1)?;
                }
            }
            Opcode::GETDATA => {
                if self.axis_count != 0 {
                    self.push(17)?;
                } else {
                    self.enter_call(false, 0x92, 1)?;
                }
            }
            _ => self.enter_call(false, i32::from(raw), 1)?,
        }
        Ok(())
    }

    fn op_mdrp(&mut self, opcode: u8) -> Result<(), HintErrorKind> {
        let p = self.pop_usize();
        if !self.in_bounds(self.zp1, p) || !self.in_bounds(self.zp0, self.rp0) {
            self.rp1 = self.rp0;
            self.rp2 = p;
            if opcode & 16 != 0 {
                self.rp0 = p;
            }
            return Ok(());
        }
        let native_x = self.native_cleartype_x();
        let mut org_dist = if self.zp0 == ZonePtr::Twilight || self.zp1 == ZonePtr::Twilight {
            self.dual_project(
                self.zone(self.zp1).orig(p)?,
                self.zone(self.zp0).orig(self.rp0)?,
            )
        } else {
            let d = self.dual_project_unscaled(
                self.zone(self.zp1).unscaled(p),
                self.zone(self.zp0).unscaled(self.rp0),
            );
            F26Dot6::from_bits(mul_fix(d, self.unscaled_to_pixels()))
        };
        let cutin = self.retained.single_width_cutin;
        let sw = self.retained.single_width;
        if cutin > F26Dot6::ZERO && org_dist < sw + cutin && org_dist > sw - cutin {
            org_dist = if org_dist >= F26Dot6::ZERO { sw } else { -sw };
        }
        let mut dist = if opcode & 4 != 0 && !native_x {
            self.round_state.round(org_dist)
        } else {
            org_dist
        };
        if opcode & 8 != 0 {
            let min_d = if native_x {
                F26Dot6::from_bits(self.retained.min_distance.to_bits() >> 1)
            } else {
                self.retained.min_distance
            };
            if org_dist >= F26Dot6::ZERO {
                if dist < min_d {
                    dist = min_d;
                }
            } else if dist > -min_d {
                dist = -min_d;
            }
        }
        let cur_dist = self.project(
            self.zone(self.zp1).pt(p)?,
            self.zone(self.zp0).pt(self.rp0)?,
        );
        let zp1 = self.zp1;
        self.move_point(zp1, p, dist.wrapping_sub(cur_dist))?;
        self.rp1 = self.rp0;
        self.rp2 = p;
        if opcode & 16 != 0 {
            self.rp0 = p;
        }
        Ok(())
    }

    fn op_mirp(&mut self, opcode: u8) -> Result<(), HintErrorKind> {
        let n = self.pop().wrapping_add(1) as usize;
        let p = self.pop_usize();
        if !self.in_bounds(self.zp1, p) || !self.in_bounds(self.zp0, self.rp0) || n > self.cvt.len()
        {
            self.rp1 = self.rp0;
            if opcode & 16 != 0 {
                self.rp0 = p;
            }
            self.rp2 = p;
            return Ok(());
        }
        let native_x = self.native_cleartype_x();
        let mut cvt_dist = if n == 0 {
            F26Dot6::ZERO
        } else {
            F26Dot6::from_bits(self.cvt[n - 1])
        };
        let cutin = self.retained.single_width_cutin;
        let sw = self.retained.single_width;
        if distance_bits(cvt_dist, sw) < i64::from(cutin.to_bits()) {
            cvt_dist = if cvt_dist >= F26Dot6::ZERO { sw } else { -sw };
        }
        if self.zp1 == ZonePtr::Twilight {
            let fv = self.free;
            let d = cvt_dist.to_bits();
            let p2 = self.zone(self.zp0).orig(self.rp0)?;
            let z = self.zone_mut(ZonePtr::Twilight);
            let p1 = z.orig_mut(p)?;
            p1.x = p2.x + F26Dot6::from_bits(mul14(d, fv.x));
            p1.y = p2.y + F26Dot6::from_bits(mul14(d, fv.y));
            let val = *p1;
            *z.pt_mut(p)? = val;
        }
        let org_dist = self.dual_project(
            self.zone(self.zp1).orig(p)?,
            self.zone(self.zp0).orig(self.rp0)?,
        );
        let cur_dist = self.project(
            self.zone(self.zp1).pt(p)?,
            self.zone(self.zp0).pt(self.rp0)?,
        );
        if self.retained.auto_flip && (org_dist.to_bits() ^ cvt_dist.to_bits()) < 0 {
            cvt_dist = -cvt_dist;
        }
        let mut dist = if opcode & 4 != 0 {
            if self.zp0 == self.zp1 {
                let cvt_cutin = if native_x {
                    F26Dot6::from_bits(self.retained.control_value_cutin.to_bits() >> 4)
                } else {
                    self.retained.control_value_cutin
                };
                if distance_bits(cvt_dist, org_dist) > i64::from(cvt_cutin.to_bits()) {
                    cvt_dist = org_dist;
                }
            }
            if native_x {
                cvt_dist
            } else {
                self.round_state.round(cvt_dist)
            }
        } else {
            cvt_dist
        };
        if opcode & 8 != 0 {
            let min_d = if native_x {
                F26Dot6::from_bits(self.retained.min_distance.to_bits() >> 1)
            } else {
                self.retained.min_distance
            };
            if org_dist >= F26Dot6::ZERO {
                if dist < min_d {
                    dist = min_d;
                }
            } else if dist > -min_d {
                dist = -min_d;
            }
        }
        let zp1 = self.zp1;
        self.move_point(zp1, p, dist.wrapping_sub(cur_dist))?;
        self.rp1 = self.rp0;
        if opcode & 16 != 0 {
            self.rp0 = p;
        }
        self.rp2 = p;
        Ok(())
    }

    fn op_isect(&mut self) -> Result<(), HintErrorKind> {
        let b1 = self.pop_usize();
        let b0 = self.pop_usize();
        let a1 = self.pop_usize();
        let a0 = self.pop_usize();
        let p = self.pop_usize();
        if !self.in_bounds(self.zp1, a0)
            || !self.in_bounds(self.zp1, a1)
            || !self.in_bounds(self.zp0, b0)
            || !self.in_bounds(self.zp0, b1)
            || !self.in_bounds(self.zp2, p)
        {
            return Ok(());
        }
        let pa0 = self.zone(self.zp1).pt(a0)?.map(F26Dot6::to_bits);
        let pa1 = self.zone(self.zp1).pt(a1)?.map(F26Dot6::to_bits);
        let pb0 = self.zone(self.zp0).pt(b0)?.map(F26Dot6::to_bits);
        let pb1 = self.zone(self.zp0).pt(b1)?.map(F26Dot6::to_bits);
        let dbx = pb1.x.wrapping_sub(pb0.x);
        let dby = pb1.y.wrapping_sub(pb0.y);
        let dax = pa1.x.wrapping_sub(pa0.x);
        let day = pa1.y.wrapping_sub(pa0.y);
        let dx = pb0.x.wrapping_sub(pa0.x);
        let dy = pb0.y.wrapping_sub(pa0.y);
        let disc = mul_div(dax, dby.wrapping_neg(), 0x40).wrapping_add(mul_div(day, dbx, 0x40));
        let dot = mul_div(dax, dbx, 0x40).wrapping_add(mul_div(day, dby, 0x40));
        let zp2 = self.zp2;
        if disc.wrapping_abs().wrapping_mul(19) > dot.wrapping_abs() {
            let v = mul_div(dx, dby.wrapping_neg(), 0x40).wrapping_add(mul_div(dy, dbx, 0x40));
            let x = mul_div(v, dax, disc);
            let y = mul_div(v, day, disc);
            let pt = self.zone_mut(zp2).pt_mut(p)?;
            pt.x = F26Dot6::from_bits(pa0.x.wrapping_add(x));
            pt.y = F26Dot6::from_bits(pa0.y.wrapping_add(y));
        } else {
            let pt = self.zone_mut(zp2).pt_mut(p)?;
            pt.x = F26Dot6::from_bits(
                pa0.x
                    .wrapping_add(pa1.x)
                    .wrapping_add(pb0.x)
                    .wrapping_add(pb1.x)
                    / 4,
            );
            pt.y = F26Dot6::from_bits(
                pa0.y
                    .wrapping_add(pa1.y)
                    .wrapping_add(pb0.y)
                    .wrapping_add(pb1.y)
                    / 4,
            );
        }
        self.zone_mut(zp2).touch(p, CoordAxis::Both)
    }

    fn op_ip(&mut self) -> Result<(), HintErrorKind> {
        let count = self.take_loop_count()?;
        if !self.in_bounds(self.zp0, self.rp1) || !self.in_bounds(self.zp1, self.rp2) {
            for _ in 0..count {
                self.pop();
            }
            return Ok(());
        }
        let in_twilight = self.zp0 == ZonePtr::Twilight
            || self.zp1 == ZonePtr::Twilight
            || self.zp2 == ZonePtr::Twilight;
        let orus_base = if in_twilight {
            self.zone(self.zp0).orig(self.rp1)?
        } else {
            self.zone(self.zp0)
                .unscaled(self.rp1)
                .map(F26Dot6::from_bits)
        };
        let cur_base = self.zone(self.zp0).pt(self.rp1)?;
        let old_range = if in_twilight {
            self.dual_project(self.zone(self.zp1).orig(self.rp2)?, orus_base)
        } else {
            self.dual_project(
                self.zone(self.zp1)
                    .unscaled(self.rp2)
                    .map(F26Dot6::from_bits),
                orus_base,
            )
        };
        let cur_range = self.project(self.zone(self.zp1).pt(self.rp2)?, cur_base);
        for _ in 0..count {
            let p = self.pop_usize();
            if !self.in_bounds(self.zp2, p) {
                continue;
            }
            let org_dist = if in_twilight {
                self.dual_project(self.zone(self.zp2).orig(p)?, orus_base)
            } else {
                self.dual_project(
                    self.zone(self.zp2).unscaled(p).map(F26Dot6::from_bits),
                    orus_base,
                )
            };
            let cur_dist = self.project(self.zone(self.zp2).pt(p)?, cur_base);
            let new_dist = if org_dist == F26Dot6::ZERO || old_range == F26Dot6::ZERO {
                org_dist
            } else {
                F26Dot6::from_bits(mul_div(
                    org_dist.to_bits(),
                    cur_range.to_bits(),
                    old_range.to_bits(),
                ))
            };
            let zp2 = self.zp2;
            self.move_point(zp2, p, new_dist.wrapping_sub(cur_dist))?;
        }
        Ok(())
    }

    fn op_deltap(&mut self, opcode: Opcode) -> Result<(), HintErrorKind> {
        let ppem = self.retained.ppem as u32;
        let pt_count = self.zone(self.zp0).cur.len();
        let n = self.pop_count().min(self.stack.len() / 2);
        self.budget.charge(n)?;
        let bias = match opcode {
            Opcode::DELTAP2 => 16,
            Opcode::DELTAP3 => 32,
            _ => 0,
        } + u32::from(self.retained.delta_base);
        let did_iup = self.did_iup_x && self.did_iup_y;
        for _ in 0..n {
            let idx = self.pop_usize();
            let mut b = self.pop();
            if idx >= pt_count {
                continue;
            }
            let c = ((b as u32 & 0xF0) >> 4) + bias;
            if ppem == c {
                b = (b & 0xF) - 8;
                if b >= 0 {
                    b += 1;
                }
                b *= 1 << (6 - i32::from(self.retained.delta_shift));
                let dist = F26Dot6::from_bits(b);
                let zp0 = self.zp0;
                if self.backward_compatibility {
                    if !did_iup
                        && ((self.is_composite && self.free.y != 0)
                            || self.zone(zp0).is_touched(idx, CoordAxis::Y)?)
                    {
                        self.move_point(zp0, idx, dist)?;
                    }
                } else {
                    self.move_point(zp0, idx, dist)?;
                }
            }
        }
        Ok(())
    }

    fn op_deltac(&mut self, opcode: Opcode) -> Result<(), HintErrorKind> {
        let ppem = self.retained.ppem as u32;
        let n = self.pop_count().min(self.stack.len() / 2);
        self.budget.charge(n)?;
        let bias = match opcode {
            Opcode::DELTAC2 => 16,
            Opcode::DELTAC3 => 32,
            _ => 0,
        } + u32::from(self.retained.delta_base);
        for _ in 0..n {
            let idx = self.pop_usize();
            let mut b = self.pop();
            let c = ((b as u32 & 0xF0) >> 4) + bias;
            if ppem == c {
                b = (b & 0xF) - 8;
                if b >= 0 {
                    b += 1;
                }
                b *= 1 << (6 - i32::from(self.retained.delta_shift));
                if let Some(slot) = self.cvt.get_mut(idx) {
                    *slot = slot.wrapping_add(b);
                }
            }
        }
        Ok(())
    }

    fn op_scanctrl(&mut self) {
        let n = self.pop();
        let threshold = n & 0xFF;
        match threshold {
            0xFF => self.retained.scan_control = true,
            0 => self.retained.scan_control = false,
            _ => {
                if (n & 0x100) != 0 && self.retained.ppem <= threshold {
                    self.retained.scan_control = true;
                }
                if (n & 0x800) != 0 && self.retained.ppem > threshold {
                    self.retained.scan_control = false;
                }
            }
        }
    }

    fn op_instctrl(&mut self) {
        let selector = self.pop() as u32;
        let value = self.pop() as u32;
        if !(1..=3).contains(&selector) {
            return;
        }
        let flag = 1u32 << (selector - 1);
        if value != 0 && value != flag {
            return;
        }
        match (self.initial, selector) {
            (Program::ControlValue, _) => {
                self.retained.instruct_control &= !(flag as u8);
                self.retained.instruct_control |= value as u8;
            }
            (Program::Glyph, 3) => {
                self.backward_compatibility = value != 4;
            }
            _ => {}
        }
    }

    fn op_getinfo(&mut self) -> Result<(), HintErrorKind> {
        let selector = self.pop();
        let mut result = 0;
        if (selector & 1) != 0 {
            result = 40;
        }
        if (selector & (1 << 3)) != 0 && self.axis_count != 0 {
            result |= 1 << 10;
        }
        if (selector & (1 << 6)) != 0 {
            result |= 1 << 13;
        }
        if (selector & (1 << 10)) != 0 {
            result |= 1 << 17;
        }
        if (selector & (1 << 11)) != 0 && self.symmetric_smoothing {
            result |= 1 << 18;
        }
        if (selector & (1 << 12)) != 0 {
            result |= 1 << 19;
        }
        self.push(result)
    }

    fn do_jump(&mut self, take: bool) -> Result<(), HintErrorKind> {
        let offset = self.pop();
        if take {
            if offset == 0 {
                return Err(HintErrorKind::InvalidJump);
            }
            if offset < 0 {
                self.backward_jumps += 1;
                if self.backward_jumps > self.loop_limit {
                    return Err(HintErrorKind::ExceededExecutionBudget);
                }
            }
            // Offsets are relative to the opcode. A jump to the end may
            // finish a program, but must not escape an active call.
            let end = self.code(self.current).len();
            self.pc = (self.pc - 1)
                .checked_add_signed(offset as isize)
                .filter(|&pc| pc < end || (pc == end && self.call_depth == 0))
                .ok_or(HintErrorKind::InvalidJump)?;
        }
        Ok(())
    }

    fn do_def(&mut self, is_func: bool, key: i32) -> Result<(), HintErrorKind> {
        if self.initial == Program::Glyph {
            return Err(HintErrorKind::DefinitionInGlyphProgram);
        }
        let start = self.pc;
        loop {
            match self.skip_next_instruction()? {
                Opcode::FDEF | Opcode::IDEF => return Err(HintErrorKind::NestedDefinition),
                Opcode::ENDF => break,
                _ => {}
            }
        }
        let Defs::Mut(defs) = (if is_func {
            &mut self.functions
        } else {
            &mut self.instructions
        }) else {
            return Err(HintErrorKind::DefinitionInGlyphProgram);
        };
        let slot_ix = if defs
            .get(key as usize)
            .is_some_and(|d| !d.is_active() || d.key == key)
        {
            key as usize
        } else {
            self.budget.charge(defs.len())?;
            defs.iter()
                .position(|d| d.is_active() && d.key == key)
                .or_else(|| defs.iter().rposition(|d| !d.is_active()))
                .ok_or(HintErrorKind::InvalidDefinition(key as usize))?
        };
        defs[slot_ix] = Def {
            program: Some(self.current),
            start,
            key,
        };
        Ok(())
    }

    fn enter_call(&mut self, is_func: bool, key: i32, count: u32) -> Result<(), HintErrorKind> {
        if count == 0 {
            return Ok(());
        }
        let defs = if is_func {
            &self.functions
        } else {
            &self.instructions
        };
        let def = defs.get(key, self.budget)?.ok_or_else(|| {
            if is_func {
                HintErrorKind::InvalidDefinition(key as usize)
            } else {
                HintErrorKind::UnhandledOpcode(Opcode::from_byte(key as u8))
            }
        })?;
        if self.call_depth >= MAX_CALL_DEPTH {
            return Err(HintErrorKind::CallStackOverflow);
        }
        let callee = def
            .program
            .ok_or(HintErrorKind::InvalidDefinition(key as usize))?;
        self.call_stack[self.call_depth] = CallFrame {
            caller: self.current,
            return_pc: self.pc,
            callee,
            start_pc: def.start,
            count,
        };
        self.call_depth += 1;
        self.current = callee;
        self.pc = def.start;
        Ok(())
    }

    fn leave_call(&mut self) -> Result<(), HintErrorKind> {
        if self.call_depth == 0 {
            return Err(HintErrorKind::CallStackUnderflow);
        }
        let top = &mut self.call_stack[self.call_depth - 1];
        if top.count > 1 {
            top.count -= 1;
            self.current = top.callee;
            self.pc = top.start_pc;
        } else {
            let frame = *top;
            self.call_depth -= 1;
            self.current = frame.caller;
            self.pc = frame.return_pc;
        }
        Ok(())
    }
}

// The distance between two signed 26.6 values needs 32 unsigned bits.
// Widen it for comparisons with signed cut-ins, which may be negative.
fn distance_bits(a: F26Dot6, b: F26Dot6) -> i64 {
    i64::from(a.to_bits().abs_diff(b.to_bits()))
}

fn floor26(x: i32) -> i32 {
    x & !63
}

fn round26(x: i32) -> i32 {
    floor26(x.wrapping_add(32))
}

fn ceil26(x: i32) -> i32 {
    floor26(x.wrapping_add(63))
}

fn round_pad(x: i32, n: i32) -> i32 {
    x.wrapping_add(n / 2) & !(n - 1)
}

fn mul_fix(a: i32, b: i32) -> i32 {
    (Fixed::from_bits(a) * Fixed::from_bits(b)).to_bits()
}

fn div_fix(a: i32, b: i32) -> i32 {
    (Fixed::from_bits(a) / Fixed::from_bits(b)).to_bits()
}

fn mul_div(a: i32, b: i32, c: i32) -> i32 {
    Fixed::from_bits(a)
        .mul_div(Fixed::from_bits(b), Fixed::from_bits(c))
        .to_bits()
}

fn scale_units(units: i64, factor: i64) -> i64 {
    ((units.abs() * factor + 0x8000) >> 16) * units.signum()
}

fn mul14(a: i32, b: i32) -> i32 {
    let mut v = i64::from(a) * i64::from(b);
    v += 0x2000 + (v >> 63);
    (v >> 14) as i32
}

fn dot14(ax: i32, ay: i32, bx: i32, by: i32) -> i32 {
    let mut v = i64::from(ax) * i64::from(bx) + i64::from(ay) * i64::from(by);
    v += 0x2000 + (v >> 63);
    (v >> 14) as i32
}

fn line_vector(p1: Point<F26Dot6>, p2: Point<F26Dot6>, is_parallel: bool) -> Point<i32> {
    let mut a = (p1.x - p2.x).to_bits();
    let mut b = (p1.y - p2.y).to_bits();
    if a == 0 && b == 0 {
        a = ONE_2DOT14;
    } else if !is_parallel {
        let c = b;
        b = a;
        a = c.wrapping_neg();
    }
    normalize14(a, b)
}

/// Normalizes `(x, y)` to a 2.14 unit vector, matching FreeType's `FT_Vector_NormLen`.
fn normalize14(x: i32, y: i32) -> Point<i32> {
    use std::num::Wrapping;
    const ZERO: Wrapping<u32> = Wrapping(0);
    let (mut sx, mut sy) = (Wrapping(1i32), Wrapping(1i32));
    let mut ux = Wrapping(x as u32);
    let mut uy = Wrapping(y as u32);
    let mut out = Point::default();
    if x < 0 {
        ux = ZERO - ux;
        sx = -sx;
    }
    if y < 0 {
        uy = ZERO - uy;
        sy = -sy;
    }
    if ux == ZERO {
        out.x = x / 4;
        if uy.0 > 0 {
            out.y = (sy * Wrapping(0x10000) / Wrapping(4)).0;
        }
        return out;
    }
    if uy == ZERO {
        out.y = y / 4;
        if ux.0 > 0 {
            out.x = (sx * Wrapping(0x10000) / Wrapping(4)).0;
        }
        return out;
    }
    let mut len = if ux > uy {
        ux + (uy >> 1)
    } else {
        uy + (ux >> 1)
    };
    let mut shift = Wrapping(len.0.leading_zeros().cast_signed());
    shift -= Wrapping(15)
        + if len >= (Wrapping(0xAAAA_AAAAu32) >> (shift.0 as usize)) {
            Wrapping(1)
        } else {
            Wrapping(0)
        };
    if shift.0 > 0 {
        let s = shift.0 as usize;
        ux <<= s;
        uy <<= s;
        len = if ux > uy {
            ux + (uy >> 1)
        } else {
            uy + (ux >> 1)
        };
    } else {
        let s = (-shift.0) as usize;
        ux >>= s;
        uy >>= s;
        len >>= s;
    }
    let mut correction = Wrapping(0x10000) - Wrapping(len.0.cast_signed());
    let x = Wrapping(ux.0.cast_signed());
    let y = Wrapping(uy.0.cast_signed());
    let (mut u, mut v);
    loop {
        u = Wrapping((x + ((x * correction) >> 16)).0 as u32);
        v = Wrapping((y + ((y * correction) >> 16)).0 as u32);
        let mut step = -Wrapping((u * u + v * v).0.cast_signed()) / Wrapping(0x200);
        step = step * ((Wrapping(0x10000) + correction) >> 8) / Wrapping(0x10000);
        correction += step;
        if step <= Wrapping(0) {
            break;
        }
    }
    Point::new(
        (Wrapping(u.0.cast_signed()) * sx / Wrapping(4)).0,
        (Wrapping(v.0.cast_signed()) * sy / Wrapping(4)).0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal TrueType directory with short loca offsets and three glyphs.
    fn font_data(extra: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut head = [0u8; 54];
        head[18..20].copy_from_slice(&1024u16.to_be_bytes());
        let mut maxp = [0u8; 32];
        maxp[1] = 1;
        maxp[5] = 3;
        maxp[19] = 1; // one storage slot
        maxp[21] = 1; // one function
        let mut tables = vec![(b"head", head.as_slice()), (b"maxp", maxp.as_slice())];
        tables.extend_from_slice(extra);
        tables.sort_unstable_by_key(|&(tag, _)| tag);
        let mut data = vec![0; 12 + 16 * tables.len()];
        data[1] = 1;
        data[4..6].copy_from_slice(&(tables.len() as u16).to_be_bytes());
        for (i, (tag, table)) in tables.into_iter().enumerate() {
            let offset = data.len() as u32;
            let row = &mut data[12 + 16 * i..];
            row[..4].copy_from_slice(tag);
            row[8..12].copy_from_slice(&offset.to_be_bytes());
            row[12..16].copy_from_slice(&(table.len() as u32).to_be_bytes());
            data.extend_from_slice(table);
            data.resize(data.len().next_multiple_of(4), 0);
        }
        data
    }

    #[test]
    fn composite_scan_shares_limits_across_siblings_and_terminates_cycles() {
        // Glyph 0 points to an empty glyph and a simple instructed glyph.
        let mut glyf = [
            0xff,
            0xff,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0x22,
            0,
            1,
            0,
            0,
            0,
            2,
            0,
            2,
            0,
            0,
            0,
            1,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            1,
            Opcode::SPVTL0 as u8,
            0x31,
        ];
        let loca = [0, 0, 0, 11, 0, 11, 0, 19];
        let bytes = font_data(&[(b"glyf", &glyf), (b"loca", &loca)]);
        let font = FontRef::new(&bytes).unwrap();
        let tables = OutlineTables::new(&font).unwrap();
        let root = GlyphId::new(0);
        assert!(TtRunner::glyph_uses_diagonal_vectors(&font, root));
        assert_eq!(
            glyph_has_diagonal_ops(&tables, root, 0, &mut 1, &mut WorkBudget::new()),
            None
        );
        assert_eq!(
            glyph_has_diagonal_ops(&tables, root, 0, &mut 2, &mut WorkBudget(0)),
            None
        );

        glyf[13] = 0;
        let bytes = font_data(&[(b"glyf", &glyf), (b"loca", &loca)]);
        assert!(!TtRunner::glyph_uses_diagonal_vectors(
            &FontRef::new(&bytes).unwrap(),
            root
        ));
    }

    #[test]
    fn diagonal_program_moves_and_marks_only_permitted_axes() {
        // Project onto X and move point 0 along the supplied direction.
        // The near-orthogonal case must leave both touch markers clear.
        for (x, expected) in [(3, Point::new(192, 256)), (1, Point::new(0, 0))] {
            let glyf = [
                0,
                1,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                8,
                Opcode::PUSHB001 as u8,
                x,
                4,
                Opcode::SFVFS as u8,
                Opcode::PUSHB001 as u8,
                0,
                192,
                Opcode::SCFS as u8,
                0x31,
                0,
            ];
            let bytes = font_data(&[(b"glyf", &glyf), (b"loca", &[0, 0, 0, 12, 0, 12, 0, 12])]);
            let font = FontRef::new(&bytes).unwrap();
            let instance = TtInstance::from_font_ref(&font, &[], 16.).unwrap();
            let mut runner = TtRunner::default();
            let (outline, _) = runner
                .load(&instance, &font, &[], &[], GlyphId::new(0))
                .unwrap();
            assert_eq!(outline.points()[0].map(F26Dot6::to_bits), expected);
            for marker in [PointMarker::TOUCHED_X, PointMarker::TOUCHED_Y] {
                assert_eq!(outline.flags()[0].has_marker(marker), x == 3);
            }
        }
    }

    #[test]
    fn excessive_point_loop_keeps_earlier_moves_and_exhausts_the_component_budget() {
        use Opcode::{FLIPPT, PUSHB000, PUSHB001, SCFS, SLOOP, SVTCA0};
        let bytes = font_data(&[]);
        let font = FontRef::new(&bytes).unwrap();
        let instance = TtInstance::from_font_ref(&font, &[], 16.).unwrap();
        let mut hinter = TtGlyphHinter {
            instance: &instance,
            fpgm: &[],
            prep: &[],
            scratch: &mut GlyphScratch::default(),
            budget: WorkBudget(32),
        };
        let mut zone = GlyphZone {
            glyph: GlyphId::new(0),
            bytecode: &[
                SVTCA0 as u8,
                PUSHB001 as u8,
                0,
                96,
                SCFS as u8,
                PUSHB000 as u8,
                255,
                SLOOP as u8,
                FLIPPT as u8,
                PUSHB001 as u8,
                0,
                32,
                SCFS as u8,
            ],
            points: &mut [Point::default(); 5],
            unscaled: &mut [Point::default(); 5],
            flags: &mut [PointFlags::default(); 5],
            contours: &[0],
            phantom: &mut [Point::default(); PHANTOM_POINT_COUNT],
            is_composite: false,
            coords: &[],
        };
        hinter.hint(&mut zone).unwrap();
        assert_eq!(zone.points[0].y.to_bits(), 96);
        assert_eq!(hinter.budget.0, 0);
        zone.bytecode = &[SVTCA0 as u8, PUSHB001 as u8, 0, 32, SCFS as u8];
        hinter.hint(&mut zone).unwrap();
        assert_eq!(zone.points[0].y.to_bits(), 96);
    }

    #[test]
    fn prep_calls_font_definition_and_ignores_endf_inside_push() {
        use Opcode::{CALL, ENDF, FDEF, PUSHB000, PUSHB001, WS};
        let fpgm = [
            PUSHB000 as u8,
            0,
            FDEF as u8,
            PUSHB000 as u8,
            ENDF as u8,
            ENDF as u8,
        ];
        let prep = [PUSHB001 as u8, 0, 0, CALL as u8, WS as u8];
        let bytes = font_data(&[(b"fpgm", &fpgm), (b"prep", &prep)]);
        let instance = TtInstance::from_font_ref(&FontRef::new(&bytes).unwrap(), &[], 16.).unwrap();
        assert_eq!(instance.storage, [ENDF as i32]);
    }

    #[test]
    fn fractional_size_uses_rounded_device_width_outside_compatibility_mode() {
        let hdmx = [0, 0, 0, 1, 0, 0, 0, 8, 18, 23, 10, 23, 9, 0, 0, 0];
        let prep = [Opcode::PUSHB001 as u8, 4, 3, Opcode::INSTCTRL as u8];
        let bytes = font_data(&[(b"hdmx", &hdmx), (b"prep", &prep)]);
        let font = FontRef::new(&bytes).unwrap();
        let instance = TtInstance::from_font_ref(&font, &[], 17.5).unwrap();
        let width = TtRunner::default().hinted_advance(&instance, &font, &[], GlyphId::new(1));
        assert_eq!(width, Some(23.0));
    }

    #[test]
    fn malformed_setup_stops_before_running_glyphs() {
        for prep in [
            &[Opcode::NPUSHW as u8, 1, 0][..],
            &[Opcode::PUSHW000 as u8, 0xff, 0xf0, Opcode::JMPR as u8],
            &[Opcode::PUSHB000 as u8, 20, Opcode::JMPR as u8],
            &[
                Opcode::FDEF as u8,
                Opcode::NPUSHB as u8,
                2,
                Opcode::ENDF as u8,
            ],
        ] {
            let bytes = font_data(&[(b"prep", prep)]);
            assert!(TtInstance::from_font_ref(&FontRef::new(&bytes).unwrap(), &[], 16.).is_none());
        }
        let cvt = vec![0; 2 * (MAX_CVT_ENTRIES + 1)];
        let bytes = font_data(&[(b"cvt ", &cvt)]);
        assert!(TtInstance::from_font_ref(&FontRef::new(&bytes).unwrap(), &[], 16.).is_none());
    }

    #[test]
    fn cutin_distances_retain_the_full_coordinate_range() {
        assert_eq!(distance_bits(F26Dot6::MIN, F26Dot6::ZERO), 1i64 << 31);
        assert_eq!(
            distance_bits(F26Dot6::MAX, F26Dot6::MIN),
            i64::from(u32::MAX)
        );
        assert_eq!(distance_bits(F26Dot6::NEG_ONE, F26Dot6::ONE), 128);
    }

    #[test]
    fn move_vector_matches_freetype_thresholds() {
        // Collinear X axis: F_dot_P == 0x4000 >= 0x3FFE -> (0x10000, 0), X.
        let (mv, axis) = compute_move_vector(Point::new(0x4000, 0), Point::new(0x4000, 0));
        assert_eq!(mv, Point::new(0x10000, 0));
        assert_eq!(axis, CoordAxis::X);

        // Near-collinear (F_dot_P == 0x3FFE): free * 4 without division.
        let (mv, axis) = compute_move_vector(Point::new(0x3FFE, 0x0100), Point::new(0x4000, 0));
        assert_eq!(mv, Point::new(0x10000, 0));
        assert_eq!(axis, CoordAxis::X);

        // Near-orthogonal (|F_dot_P| < 0x1555): zeroed moveVector (no move, no touch).
        let (mv, axis) = compute_move_vector(Point::new(0x1554, 0x3C00), Point::new(0x4000, 0));
        assert_eq!(mv, Point::new(0, 0));
        assert_eq!(axis, CoordAxis::Both);

        // At threshold (F_dot_P == 0x1555): active scaled moveVector.
        let (mv, axis) = compute_move_vector(Point::new(0x1555, 0x3C00), Point::new(0x4000, 0));
        assert_eq!(mv, Point::new((0x4000i64 * 0x10000 / 0x1555) as i32, 0));
        assert_eq!(axis, CoordAxis::Both);
    }

    #[test]
    fn scanner_skips_push_payload_bytes() {
        // PUSHB000 with payload 0x86 (same byte value as SDPVTL0) is NOT a diagonal op.
        let only_push = [
            Opcode::PUSHB000 as u8,
            Opcode::SDPVTL0 as u8,
            Opcode::POP as u8,
        ];
        assert!(!has_diagonal_vector_ops(&only_push));

        let operands = [
            Opcode::PUSHB001 as u8,
            Opcode::CALL as u8,
            Opcode::LOOPCALL as u8,
        ];
        assert!(!inspect_program(&operands).calls);
        for call in [Opcode::CALL, Opcode::LOOPCALL] {
            let program = inspect_program(&[call as u8, Opcode::SPVTL0 as u8]);
            assert!(program.calls && program.diagonal);
        }

        let with_diag = [Opcode::PUSHB001 as u8, 1, 2, Opcode::SDPVTL0 as u8];
        assert!(has_diagonal_vector_ops(&with_diag));
    }
}
