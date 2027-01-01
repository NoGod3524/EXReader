// SPDX-License-Identifier: MIT
//! Normal grayscale grid fitting. Swash hints for horizontal LCD rendering,
//! which disables stem adjustment and is visible to font programs. Draw
//! hinted outlines for a single-channel surface.
use super::coverage::{Outline, Tags};
use skrifa::{
    DrawMemory, FontRef, GlyphId, HintEngine, ScalerFont,
    raw::{
        TableProvider,
        model::glyph::outline::DrawnMetrics,
        tables::glyf::{
            Glyph,
            outline::{
                Outline as RawOutline, OutlinePlan, OutlineTables, Scale, Scale26Dot6, Unscaled,
            },
        },
        types::{F2Dot14, Fixed, MajorMinor, Point},
    },
};
use std::{
    cell::{OnceCell, RefCell},
    sync::Arc,
};

const MASK_STYLE: u32 = super::GLYPH_BOLD | super::GLYPH_ITALIC | super::GLYPH_SIDEWAYS;

struct PreparedMask {
    key: (usize, u32, u16, u32),
    image: super::Result<super::SwashImage>,
}

struct HintedPath {
    key: (usize, u32, u16),
    // A failed draw takes the usual Swash fallback when its turn comes.
    path: Option<(Outline, bool)>,
}

/// The reference loader uses a 16.16 coordinate after both fvar and avar.
/// The public scaler takes 2.14. Keep the ordinary location for layout
/// and bytecode. Automatic fitting can also use the other end of the
/// 2.14 interval if it gives exactly the same integer design points.
struct Adjustment {
    axis: usize,
    exact: Fixed,
    other: Vec<F2Dot14>,
    scalars: Vec<Fixed>,
    deltas: RefCell<Vec<Point<Fixed>>>,
    scaler: OnceCell<Option<ScalerFont>>,
}

impl Adjustment {
    fn new(font: &crate::text::FontSet, index: usize, base: &ScalerFont) -> Option<Self> {
        let coords = base.font().normalized_coords();
        if coords.is_empty()
            || !base.is_hinted()
            || !matches!(
                base.hint_engine(),
                Some(HintEngine::Auto | HintEngine::TrueType)
            )
        {
            return None;
        }
        let (axis, exact, scalars) = Self::location(font, index, coords, &base.font().tables())?;
        let original = coords[axis];
        let mut other = coords.to_vec();
        let step = if exact < original.to_fixed() { -1 } else { 1 };
        other[axis] = F2Dot14::from_bits(original.to_bits().checked_add(step)?);
        if other[axis] == F2Dot14::ZERO {
            return None;
        }
        Some(Self {
            axis,
            exact,
            other,
            scalars,
            deltas: RefCell::new(Vec::new()),
            scaler: OnceCell::new(),
        })
    }

    // The direct interpreter and the fallback scaler must agree on the
    // exact location. Neither needs another scaler just to read the tables.
    fn location<'a>(
        font: &crate::text::FontSet,
        index: usize,
        coords: &[F2Dot14],
        tables: &impl TableProvider<'a>,
    ) -> Option<(usize, Fixed, Vec<Fixed>)> {
        let axes = font.axes(index).ok()?;
        let mut varied = axes
            .iter()
            .enumerate()
            .filter(|(_, a)| a.value.to_bits() != a.initial.to_bits());
        let (axis, setting) = varied.next()?;
        if varied.next().is_some()
            || coords.len() != axes.len()
            || coords.len() > 64
            || coords.iter().filter(|c| **c != F2Dot14::ZERO).count() != 1
        {
            return None;
        }
        if tables.varc().is_ok() || tables.gvar_extended().is_ok() {
            return None;
        }
        let record = tables.fvar().ok()?.axes().ok()?.get(axis)?;
        let mut exact = record.normalize(Fixed::from_f64(setting.value));
        if let Ok(avar) = tables.avar() {
            if avar.version() != MajorMinor::VERSION_1_0
                || usize::from(avar.axis_count()) != axes.len()
            {
                return None;
            }
            exact = avar
                .axis_segment_maps()
                .iter()
                .nth(axis)?
                .ok()?
                .apply(exact);
        }
        let original = coords[axis];
        if exact.abs() > Fixed::ONE
            || exact.to_f2dot14() != original
            || exact == original.to_fixed()
            || original == F2Dot14::ZERO
        {
            return None;
        }
        let gvar = tables.gvar().ok()?;
        let count = usize::from(gvar.shared_tuple_count());
        if count == 0 || count > 64 || usize::from(gvar.axis_count()) != axes.len() {
            return None;
        }
        // Only a shared, unit peak on the varying axis has a scalar
        // equal to the absolute normalized coordinate.
        let mut scalars = vec![Fixed::ZERO; count];
        if gvar.compute_scalars(coords, &mut scalars) != count {
            return None;
        }
        for scalar in &mut scalars {
            if *scalar == original.to_fixed().abs() {
                *scalar = exact.abs();
            }
        }
        Some((axis, exact, scalars))
    }

    // A simple glyph's base coordinates, including the four metric
    // points, are integers. read-fonts adds Fixed::to_i32(delta) to
    // each base, so checking the rounded deltas covers every point.
    fn needed(deltas: &[Point<Fixed>], weights: [Fixed; 3], native: bool) -> bool {
        let mut changed = false;
        let points = deltas.len().saturating_sub(4);
        for (i, delta) in deltas.iter().enumerate() {
            for d in [delta.x, delta.y] {
                let positions = weights.map(|weight| d * weight);
                let [normal, exact, adjacent] = positions.map(Fixed::to_i32);
                if (!native && exact != adjacent) || (i >= points && exact != normal) {
                    return false;
                }
                if i < points {
                    changed |= if native {
                        // Equal inputs cannot diverge during scaling. A
                        // difference still needs the full projected check.
                        normal != exact || positions[0].to_f26dot6() != positions[1].to_f26dot6()
                    } else {
                        normal != exact
                    };
                }
            }
        }
        changed
    }

    fn context<'a>(&'a self, base: &'a ScalerFont, glyph: GlyphId) -> Option<OutlineTables<'a>> {
        let coords = base.font().normalized_coords();
        let source = base.font().tables();
        let tables = OutlineTables::new(&source).ok()?;
        let native = base.hint_engine() == Some(HintEngine::TrueType);
        let Glyph::Simple(simple) = tables.loca.get_glyf(glyph, &tables.glyf).ok()?? else {
            if !native {
                return None;
            }
            let plan = OutlinePlan::new(&tables, glyph).ok()?;
            return (plan.num_points <= 4100
                && plan.num_contours <= 4096
                && plan.max_component_delta_stack <= 64)
                .then_some(tables);
        };
        if simple.num_points() > 4096 || simple.end_pts_of_contours().len() > simple.num_points() {
            return None;
        }
        let gvar = tables.gvar.as_ref()?;
        let raw = gvar.data_for_gid(glyph).ok()??;
        let count = usize::from(raw.read_at::<u16>(0).ok()? & 0x0fff);
        if raw.len() > 64 * 1024 || count > 64 {
            return None;
        }
        let data = gvar.glyph_variation_data(glyph).ok()??;
        if data
            .tuples()
            .take_while(|t| t.intermediate_start().is_none())
            .count()
            != count
        {
            return None;
        }
        // A single shared peak with no intermediate range makes
        // the multiplier the only rounded input. Embedded peaks keep
        // their original scalar and therefore fail this test.
        let mut active = data.active_tuples_at_with_scalars(coords, &self.scalars);
        let (tuple, scalar) = active.next()?;
        if active.next().is_some()
            || scalar != self.exact.abs()
            || tuple.peak().values().get(self.axis)?.get().to_fixed().abs() != Fixed::ONE
        {
            return None;
        }
        if !tuple.has_deltas_for_all_points() {
            // Sparse interpolation must be checked by the full loader.
            return native.then_some(tables);
        }
        let mut deltas = self.deltas.borrow_mut();
        deltas.clear();
        deltas.resize(simple.num_points() + 4, Point::<Fixed>::default());
        tuple
            .accumulate_dense_deltas(&mut deltas, Fixed::ONE)
            .ok()?;
        let weights = [
            coords[self.axis].to_fixed(),
            self.exact,
            self.other[self.axis].to_fixed(),
        ]
        .map(Fixed::abs);
        Self::needed(&deltas, weights, native).then_some(tables)
    }

    // Bytecode can respond to either input and move unrelated points.
    // Keep the program's own location and require exact equality with
    // the entire decoded 16.16 glyph before any alternate draw.
    fn matches<S: Scale>(
        expected: &RawOutline<S>,
        context: &OutlineTables<'_>,
        glyph: GlyphId,
        scale: &S,
    ) -> Option<bool> {
        let mut loaded = RawOutline::new();
        loaded.load_with(context, glyph, scale, None).ok()?;
        (loaded.phantom_points() == expected.phantom_points())
            .then(|| loaded.points() == expected.points())
    }

    fn adjusted(
        &self,
        font: &crate::text::FontSet,
        index: usize,
        base: &ScalerFont,
        glyph: GlyphId,
        metrics: DrawnMetrics,
    ) -> Option<Outline> {
        let tables = self.context(base, glyph)?;
        let native = base.hint_engine() == Some(HintEngine::TrueType);
        let coords = base.font().normalized_coords();
        let verify = if native {
            let exact = tables.clone().at(coords, &self.scalars);
            let scale = Scale26Dot6::new(base.hinted_ppem(), tables.units_per_em);
            let mut design = RawOutline::<Unscaled>::new();
            let mut projected = RawOutline::<Scale26Dot6>::new();
            design.load(&exact, glyph).ok()?;
            projected.load_with(&exact, glyph, &scale, None).ok()?;
            let matches = move |context: &OutlineTables<'_>| {
                let units = Self::matches(&design, context, glyph, &Unscaled)?;
                let grid = Self::matches(&projected, context, glyph, &scale)?;
                Some(units && grid)
            };
            // Most variation deltas disappear on the pixel grid. Delay
            // the table and interpreter until one glyph needs them.
            if matches(&tables.at(coords, &[]))? {
                return None;
            }
            Some(matches)
        } else {
            None
        };
        let scaler = self
            .scaler
            .get_or_init(|| {
                if native {
                    return font.precise_native_scaler(index, base, self.axis, self.exact);
                }
                let other = base
                    .font()
                    .instance_builder()
                    .normalized_coords(self.other.iter().copied())
                    .build();
                Some(ScalerFont::hinted(
                    other,
                    base.ppem()?,
                    base.hint_options()?,
                ))
            })
            .as_ref()?;
        if scaler.hint_engine() != base.hint_engine() || !scaler.is_hinted() {
            return None;
        }
        if let Some(matches) = verify {
            let encoded = OutlineTables::new(&scaler.font().tables())
                .ok()?
                .at(coords, &[]);
            if scaler.font().normalized_coords() != coords || !matches(&encoded)? {
                return None;
            }
        }
        let mut pen = Outline::default();
        let adjusted = scaler
            .outline(glyph)?
            .draw(DrawMemory::Scratch, &mut pen)
            .ok()?;
        (adjusted == metrics).then_some(pen)
    }
}

/// Static faces with a substantial set of shared functions benefit from
/// retaining the interpreter's scratch storage between glyphs.
fn shared_functions(face: &FontRef<'_>) -> bool {
    face.fpgm().is_ok_and(|p| p.len() >= 1024)
        && face
            .maxp()
            .ok()
            .and_then(|m| m.max_function_defs())
            .is_some_and(|n| n >= 64)
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
#[derive(Clone, Copy)]
enum HintSource<'a> {
    Scaler(&'a ScalerFont),
    Direct(&'a super::tt_hint::TtInstance, &'a FontRef<'a>, u32),
}

struct Instance {
    key: (usize, u32),
    scaler: Option<Arc<ScalerFont>>,
    adjustment: Option<Box<Adjustment>>,
    interpreter: Option<Arc<super::tt_hint::TtInstance>>,
    tt_scalars: Vec<Fixed>,
    tt_always: bool,
    coords: Vec<F2Dot14>,
}

#[derive(Default)]
pub(super) struct Gray {
    instances: Vec<Instance>,
    pen: Outline,
    tags: Tags,
    pending: Vec<HintedPath>,
    masks: Vec<PreparedMask>,
    tt_runner: super::tt_hint::TtRunner,
}

impl Gray {
    fn instance(&mut self, font: &crate::text::FontSet, index: usize, size: f32) -> usize {
        let key = (index, size.to_bits());
        if let Some(pos) = self
            .instances
            .iter()
            .position(|instance| instance.key == key)
        {
            return pos;
        }
        let coords: Vec<F2Dot14> = font
            .normalized_coords(index)
            .filter(|c| c.iter().any(|&v| v != 0))
            .map(|c| c.iter().copied().map(F2Dot14::from_bits).collect())
            .unwrap_or_default();
        let mut tt_scalars = Vec::new();
        let mut tt_instance = None;
        if let Some(diagonal) = font.bytecode_vectors(index) {
            if !coords.is_empty()
                && let Ok(input) = font.face_input(index)
                && let Ok(face) = FontRef::from_index(&input.data, input.collection_index())
                && let Some((_, _, scalars)) = Adjustment::location(font, index, &coords, &face)
            {
                tt_scalars = scalars;
            }
            let shared = coords.is_empty()
                && font.face_input(index).is_ok_and(|input| {
                    FontRef::from_index(&input.data, input.collection_index())
                        .is_ok_and(|f| shared_functions(&f))
                });
            if diagonal || shared || !tt_scalars.is_empty() {
                tt_instance = font.tt_instance(index, size);
            }
        }
        let tt_always = tt_instance.is_some();
        let scaler = if tt_always {
            None
        } else {
            font.scaler(index, size)
        };
        let adjustment = scaler
            .as_ref()
            .and_then(|base| Adjustment::new(font, index, base))
            .map(Box::new);
        // Reserve one of the four local scaler slots for each possible alternate.
        let slots = |instance: &Instance| 1 + usize::from(instance.adjustment.is_some());
        let instance = Instance {
            key,
            scaler,
            adjustment,
            interpreter: tt_instance,
            tt_scalars,
            tt_always,
            coords,
        };
        while self.instances.iter().map(slots).sum::<usize>() + slots(&instance) > 4 {
            self.instances.remove(0);
        }
        self.instances.push(instance);
        self.instances.len() - 1
    }

    /// On the first page, independent TrueType programs can share the
    /// already configured, immutable interpreter. Only look ahead within a
    /// single run. A uniform style also allows bounded scan conversion.
    /// The painter still owns cache lookups, clipping, work accounting
    /// and the order of any failures.
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    pub(super) fn prepare<'a>(
        &mut self,
        font: &crate::text::FontSet,
        glyphs: impl Iterator<Item = &'a crate::text::Glyph>,
        pixels: usize,
    ) {
        use crate::text::{GLYPH_HIDDEN, GLYPH_STRIKE, GLYPH_UNDERLINE, glyph_matrix};

        // Starting another thread costs more than fitting a short run.
        // Count distinct programs and outline points so small alphabets stay
        // on the main thread while dense CJK pages amortize worker threads.
        const PER_THREAD: usize = 32;
        const CALLERS_PER_THREAD: usize = 12;
        const MIN_PROGRAMS: usize = 2 * CALLERS_PER_THREAD;
        const POINTS_PER_THREAD: usize = 4_096;
        const INITIAL: usize = 128;
        const LOOKAHEAD: usize = 768;
        let mut visible = glyphs.take(LOOKAHEAD).filter(|g| {
            g.flags & GLYPH_HIDDEN == 0 && g.color as u8 != 0 && g.size >= super::MIN_GLYPH_SIZE
        });
        let Some(first) = visible.next() else { return };
        let index = first.font_index;
        if font.is_color_face(index) || font.has_bitmap_strikes(index) || first.size > 4096. {
            return;
        }
        // Coverage rejects dimensions above 16 em. Count this full square
        // even for repeated, clipped or blank glyphs. Stop at decorations,
        // whose extra work depends on the next glyph and the line.
        let size = font.painted_size(index, first.size).max(1.);
        let edge = 16 * size.round() as usize;
        let limit = pixels / edge.saturating_mul(edge);
        if limit < MIN_PROGRAMS {
            return;
        }
        let mut ids = Vec::with_capacity(limit.min(LOOKAHEAD));
        let mut style = Some(first.flags & MASK_STYLE);
        for (n, g) in std::iter::once(first)
            .chain(visible)
            .take(limit)
            .enumerate()
        {
            // A long run with many distinct glyphs can amortize hinting
            // across a whole page. Keep the short window for alphabets
            // whose remaining glyphs mostly hit the painter's cache.
            if n == INITIAL && ids.len() < INITIAL * 3 / 4 {
                break;
            }
            if g.font_index != index
                || g.size.to_bits() != first.size.to_bits()
                || g.flags & (GLYPH_UNDERLINE | GLYPH_STRIKE) != 0
                || glyph_matrix(g).is_err()
            {
                break;
            }
            let Ok(gid) = u16::try_from(g.glyph) else {
                break;
            };
            if style != Some(g.flags & MASK_STYLE) {
                style = None;
            }
            if !ids.contains(&gid) {
                ids.push(gid);
            }
        }
        if ids.len() < MIN_PROGRAMS {
            return;
        }
        let pos = self.instance(font, index, size);
        let entry = &self.instances[pos];
        if entry.adjustment.is_some() {
            return;
        }
        let Ok(input) = font.face_input(index) else {
            return;
        };
        let Ok(face) = FontRef::from_index(&input.data, input.collection_index()) else {
            return;
        };
        let shared_program = shared_functions(&face);
        if entry.tt_always && (!shared_program || !entry.coords.is_empty()) {
            return;
        }
        if !entry.tt_always
            && !entry
                .scaler
                .as_ref()
                .is_some_and(|s| s.hint_engine() == Some(HintEngine::TrueType) && s.is_hinted())
        {
            return;
        }
        // Count components and phantom points on the same original outlines
        // in either interpreter. The hinting setup only replaces CVT / prep.
        let Ok(tables) = OutlineTables::new(&face) else {
            return;
        };
        let outlines = tables.at(&entry.coords, &entry.tt_scalars);
        let mut remaining = 65_536;
        let mut total_points = 0usize;
        let mut callers = 0;
        ids.retain(|&id| {
            let Ok(plan) = OutlinePlan::new(&outlines, GlyphId::from(id)) else {
                return false;
            };
            if !plan.has_hinting || plan.num_points > remaining.min(256) {
                return false;
            }
            if let Some(Glyph::Simple(simple)) = &plan.glyph_data {
                let program = super::tt_hint::inspect_program(simple.instructions());
                if program.diagonal {
                    return false;
                }
                callers += usize::from(shared_program && program.calls);
            }
            // A component may use diagonal vectors even if the parent
            // program does not. Keep it on the same path as serial paint.
            if let Some(Glyph::Composite(_)) = &plan.glyph_data
                && super::tt_hint::TtRunner::glyph_uses_diagonal_vectors(&face, GlyphId::from(id))
            {
                return false;
            }
            remaining -= plan.num_points;
            total_points += plan.num_points as usize;
            true
        });
        let dense = (ids.len() / PER_THREAD).min(total_points / POINTS_PER_THREAD);
        let workers = dense.max(callers / CALLERS_PER_THREAD);
        if workers < 2 {
            return;
        }
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let workers = workers.min(threads).min(4);
        if workers > 1 {
            // Keep at most 16 MiB of masks even for a malicious font whose
            // glyphs cover the full permitted square. Larger and mixed runs
            // still share the outline work without retaining any bitmaps.
            let masks = style.filter(|_| ids.len() <= (16 * 1024 * 1024) / (edge * edge));
            if entry.tt_always {
                if let (Some(instance), Some(flags)) = (entry.interpreter.clone(), masks) {
                    self.prepare_paths(
                        HintSource::Direct(&instance, &face, flags),
                        index,
                        size,
                        &ids,
                        workers,
                        masks,
                    );
                }
            } else if let Some(instance) = entry.scaler.clone() {
                self.prepare_paths(
                    HintSource::Scaler(&instance),
                    index,
                    size,
                    &ids,
                    workers,
                    masks,
                );
            }
        }
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    fn prepare_paths(
        &mut self,
        source: HintSource<'_>,
        index: usize,
        size: f32,
        ids: &[u16],
        workers: usize,
        style: Option<u32>,
    ) {
        // Keep first-use order at the end, where swap_remove is a pop.
        let hint = |group: &[u16]| {
            let mut paths = Vec::new();
            let mut masks = Vec::new();
            let mut pen = Outline::default();
            let mut tags = Tags::default();
            let mut runner = super::tt_hint::TtRunner::default();
            for &gid in group.iter().rev() {
                let id = GlyphId::from(gid);
                let instance = match source {
                    HintSource::Direct(tt, face, flags) => {
                        pen.clear();
                        if let Some(overlap) = runner.draw_direct(tt, face, &[], &[], id, &mut pen)
                        {
                            masks.push(PreparedMask {
                                key: (index, size.to_bits(), gid, flags),
                                image: super::outline_mask(&mut pen, overlap, size, flags),
                            });
                        }
                        // Leave an unsupported program for serial fallback.
                        continue;
                    }
                    HintSource::Scaler(scaler) => scaler,
                };
                let Some(glyph) = instance.outline(id) else {
                    continue;
                };
                if glyph.required_memory_size() > 16 * 1024 {
                    continue;
                }
                pen.clear();
                let metrics = glyph.draw(DrawMemory::Scratch, &mut pen).ok();
                if let (Some(flags), Some(m)) = (style, &metrics) {
                    let styled = flags & (super::GLYPH_BOLD | super::GLYPH_ITALIC) != 0;
                    pen.prepare(instance.font(), id, styled || m.has_overlaps, &mut tags);
                    masks.push(PreparedMask {
                        key: (index, size.to_bits(), gid, flags),
                        image: super::outline_mask(&mut pen, m.has_overlaps, size, flags),
                    });
                } else {
                    paths.push(HintedPath {
                        key: (index, size.to_bits(), gid),
                        path: metrics.map(|m| (std::mem::take(&mut pen), m.has_overlaps)),
                    });
                }
            }
            (paths, masks)
        };
        std::thread::scope(|scope| {
            let mut own = ids;
            // When a worker cannot start, its glyphs stay with the painter.
            let mut handles = Vec::with_capacity(workers - 1);
            for remaining in (2..=workers).rev() {
                let (next, group) = own.split_at(own.len() - own.len() / remaining);
                own = next;
                if let Ok(handle) =
                    std::thread::Builder::new().spawn_scoped(scope, move || hint(group))
                {
                    handles.push(handle);
                }
            }
            let own = hint(own);
            if style.is_some() {
                self.masks.reserve(ids.len());
            } else {
                self.pending.reserve(ids.len());
            }
            for handle in handles {
                if let Ok((paths, masks)) = handle.join() {
                    self.pending.extend(paths);
                    self.masks.extend(masks);
                }
            }
            self.pending.extend(own.0);
            self.masks.extend(own.1);
        });
    }

    pub(super) fn take_mask(
        &mut self,
        index: usize,
        size: f32,
        gid: u16,
        flags: u32,
    ) -> Option<super::Result<super::SwashImage>> {
        let key = (index, size.to_bits(), gid, flags & MASK_STYLE);
        let i = self.masks.iter().rposition(|pending| pending.key == key)?;
        Some(self.masks.swap_remove(i).image)
    }

    pub(super) fn outline(
        &mut self,
        font: &crate::text::FontSet,
        index: usize,
        size: f32,
        gid: u16,
        styled: bool,
    ) -> Option<(&mut Outline, bool)> {
        let scale = size.to_bits();
        let pos = self.instance(font, index, size);
        let glyph = GlyphId::from(gid);
        let entry = &mut self.instances[pos];
        // A prepared path owns the scaler's overlap and contour decisions.
        // Consume it before attempting to interpret the same glyph again.
        let prepared = self
            .pending
            .iter()
            .rposition(|p| p.key == (index, scale, gid));
        if entry.tt_always {
            if prepared.is_none()
                && let Some(tt_inst) = entry.interpreter.as_ref()
                && let Ok(input) = font.face_input(index)
                && let Ok(face) = FontRef::from_index(&input.data, input.collection_index())
                && let Some(overlap) = self.tt_runner.draw_direct(
                    tt_inst,
                    &face,
                    &entry.coords,
                    &entry.tt_scalars,
                    glyph,
                    &mut self.pen,
                )
            {
                return Some((&mut self.pen, overlap));
            }
            // Unsupported programs fall back per glyph. Keep using the
            // direct path for the rest of this face, even after a failure.
            if entry.scaler.is_none() {
                let base = font.scaler(index, size)?;
                entry.adjustment = Adjustment::new(font, index, &base).map(Box::new);
                entry.scaler = Some(base);
            }
        }
        let instance = entry.scaler.as_ref()?;
        let overlap = if let Some(i) = prepared {
            let (path, overlap) = self.pending.swap_remove(i).path?;
            self.pen.use_path(path);
            overlap
        } else {
            if !entry.tt_always
                && entry.adjustment.is_none()
                && instance.hint_engine() == Some(HintEngine::TrueType)
                && instance.is_hinted()
                && let Ok(input) = font.face_input(index)
                && let Ok(face) = FontRef::from_index(&input.data, input.collection_index())
                && super::tt_hint::TtRunner::glyph_uses_diagonal_vectors(&face, glyph)
            {
                if entry.interpreter.is_none() {
                    entry.interpreter = font.tt_instance(index, size);
                }
                if let Some(tt_inst) = entry.interpreter.as_ref()
                    && let Some(overlap) = self.tt_runner.draw_direct(
                        tt_inst,
                        &face,
                        &entry.coords,
                        &[],
                        glyph,
                        &mut self.pen,
                    )
                {
                    return Some((&mut self.pen, overlap));
                }
            }
            self.pen.clear();
            let metrics = if let Some(adjustment) = &entry.adjustment
                && instance.hint_engine() == Some(HintEngine::Auto)
                && adjustment.context(instance, glyph).is_some()
                && let Some(other_scaler) = adjustment
                    .scaler
                    .get_or_init(|| {
                        let other = instance
                            .font()
                            .instance_builder()
                            .normalized_coords(adjustment.other.iter().copied())
                            .build();
                        Some(ScalerFont::hinted(
                            other,
                            instance.ppem()?,
                            instance.hint_options()?,
                        ))
                    })
                    .as_ref()
                && other_scaler.hint_engine() == instance.hint_engine()
                && other_scaler.is_hinted()
            {
                let m = other_scaler
                    .outline(glyph)?
                    .draw(DrawMemory::Scratch, &mut self.pen)
                    .ok()?;
                super::auto_serif::fix_false_serif(font, index, other_scaler, glyph, &mut self.pen);
                m
            } else {
                let metrics = instance
                    .outline(glyph)?
                    .draw(DrawMemory::Scratch, &mut self.pen)
                    .ok()?;
                if let Some(adjustment) = &entry.adjustment
                    && instance.hint_engine() != Some(HintEngine::Auto)
                    && let Some(pen) = adjustment.adjusted(font, index, instance, glyph, metrics)
                {
                    self.pen.use_path(pen);
                } else {
                    super::auto_serif::fix_false_serif(font, index, instance, glyph, &mut self.pen);
                }
                metrics
            };
            metrics.has_overlaps
        };
        self.pen
            .prepare(instance.font(), glyph, styled || overlap, &mut self.tags);
        Some((&mut self.pen, overlap))
    }
}

#[cfg(all(
    test,
    any(target_os = "windows", target_os = "macos", target_os = "linux")
))]
mod tests {
    use super::{Adjustment, Fixed, GlyphId, Gray, Point};
    use crate::{FontCoordinate, FontInput, FontSet, Layout, LayoutConfig, render_page_ex};
    use exreader_core::error::{Control, Format};
    use skrifa::{
        FontRef, MetadataProvider,
        raw::{TableProvider, tables::glyf::Glyph},
    };
    use std::{path::Path, sync::Arc};

    fn noto() -> Vec<u8> {
        std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap()
    }

    #[test]
    fn dense_deltas_keep_signed_ties_and_every_phantom_point() {
        let mut deltas = [Point::<Fixed>::default(); 5];
        let weights = [16384, 16385, 16388].map(Fixed::from_bits);
        // -2.5 rounds up to -2. The exact and adjacent values round to
        // -3. At +2.5 all three round to +3.
        deltas[0].x = Fixed::from_i32(10);
        assert!(!Adjustment::needed(&deltas, weights, false));
        deltas[0].x = Fixed::from_i32(-10);
        assert!(Adjustment::needed(&deltas, weights, false));
        assert!(Adjustment::needed(&deltas, weights, true));
        for i in 1..5 {
            deltas[i].y = deltas[0].x;
            assert!(!Adjustment::needed(&deltas, weights, false));
            deltas[i].y = Fixed::ZERO;
        }
        // A tie at -1/128 of a design unit changes a 26.6 input only.
        deltas[0].x = Fixed::NEG_ONE;
        let subpixel = [512, 513, 516].map(Fixed::from_bits);
        assert!(Adjustment::needed(&deltas, subpixel, true));
        assert!(!Adjustment::needed(&deltas, subpixel, false));
    }

    fn variable_with_prep() -> FontSet {
        let mut bytes = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../tests/fixtures/fonts/variable.ttf"),
        )
        .unwrap();
        // The fixture normally uses automatic fitting. Replace its optional
        // post table with eight SVTCA[y] instructions so that the normal
        // production path selects the interpreter without moving any points.
        let record = bytes[12..]
            .as_chunks_mut::<16>()
            .0
            .iter_mut()
            .find(|row| row.starts_with(b"post"))
            .unwrap();
        let offset = u32::from_be_bytes(record[8..12].try_into().unwrap()) as usize;
        record[..4].copy_from_slice(b"prep");
        record[4..8].fill(0);
        record[12..].copy_from_slice(&8_u32.to_be_bytes());
        bytes[offset..offset + 8].fill(0);
        let weight = FontCoordinate {
            font_index: 0,
            tag: u32::from_be_bytes(*b"wght"),
            // Normalize to exactly 5/16. The fixture's avar map gives
            // 24575 / 65536, distinct from the 2.14 location (3/8).
            value: 556.25,
        };
        FontSet::create_variable(&[FontInput::from_vec(bytes, 0)], &[weight]).unwrap()
    }

    #[test]
    fn exact_tuple_weights_do_not_require_a_second_scaler_on_first_paint() {
        let font = variable_with_prep();
        let mut gray = Gray::default();
        let id = font.nominal_glyph(0, u32::from('A')) as u16;
        let paint = |gray: &mut Gray| {
            let (path, overlap) = gray.outline(&font, 0, 24., id, false).unwrap();
            let (mask, pos) = path.coverage(overlap, 24.).unwrap();
            assert!(mask.iter().any(|&v| v != 0));
            (mask, pos.left, pos.top, pos.width, pos.height)
        };
        let first = paint(&mut gray);
        let entry = &gray.instances[0];
        assert!(entry.tt_always);
        assert!(entry.scaler.is_none());
        assert!(entry.tt_scalars.contains(&Fixed::from_bits(24_575)));

        // A missing glyph can fail both loaders. The next valid glyph
        // must still use the same 16.16 location and the same origin.
        let _ = gray.outline(&font, 0, 24., u16::MAX, false);
        assert!(gray.instances[0].scaler.is_some());
        assert_eq!(first, paint(&mut gray));
    }

    #[test]
    fn matching_sparse_points_leave_the_native_scaler_uninitialized() {
        use skrifa::DrawnMetrics;
        let font = variable_with_prep();
        let base = font.scaler(0, 24.).unwrap();
        let id = GlyphId::new(font.nominal_glyph(0, u32::from('A')));
        assert_eq!(base.hint_engine(), Some(skrifa::HintEngine::TrueType));
        assert!(base.is_hinted());
        let adjustment = Adjustment::new(&font, 0, &base).unwrap();
        assert_eq!(adjustment.exact.to_bits(), 24_575);
        assert_eq!(base.font().normalized_coords()[0].to_bits(), 6144);
        // Sparse points bypass the dense filter. The exact and rounded
        // coordinates still agree at both stages of outline loading.
        assert!(adjustment.context(&base, id).is_some());
        assert!(
            adjustment
                .adjusted(&font, 0, &base, id, DrawnMetrics::default())
                .is_none()
        );
        assert!(adjustment.scaler.get().is_none());
    }

    #[test]
    fn a_neighbor_must_match_every_point_after_axis_mapping() {
        let mut bytes = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../tests/fixtures/fonts/variable.ttf"),
        )
        .unwrap();
        let face = FontRef::new(&bytes).unwrap();
        let id = face.charmap().map('A').unwrap();
        let run = face.gvar().unwrap().data_for_gid(id).unwrap().unwrap();
        let offset = run.as_bytes().as_ptr().addr() - bytes.as_ptr().addr();
        assert!(run.len() >= 17);
        // One dense tuple on the positive weight axis. Move two points
        // of the rectangle, leaving the four phantom points alone.
        bytes[offset..offset + 17].copy_from_slice(&[
            0x80, 1, 0, 8, 0, 8, 0, 0, 0, 0x80, 0, 10, 0x40, 0, 10, 0x84, 0x87,
        ]);
        let weight = FontCoordinate {
            font_index: 0,
            tag: u32::from_be_bytes(*b"wght"),
            value: 587.5,
        };
        let width = FontCoordinate {
            font_index: 0,
            tag: u32::from_be_bytes(*b"wdth"),
            value: 125.,
        };
        for delta in [10_i16, 1039] {
            bytes[offset + 13..offset + 15].copy_from_slice(&delta.to_be_bytes());
            let input = FontInput::from_vec(bytes.clone(), 0);
            let font = FontSet::create_variable(std::slice::from_ref(&input), &[weight]).unwrap();
            let base = font.scaler(0, 24.).unwrap();
            let adjustment = Adjustment::new(&font, 0, &base).unwrap();
            // avar takes 0.375 to 29490/65536, rounded to 29492/65536.
            // A delta of 10 needs the lower neighbor. A delta of 1039
            // would then lose a unit, invalidating the entire change.
            assert_eq!(adjustment.exact.to_bits(), 29490);
            assert_eq!(base.font().normalized_coords()[0].to_bits(), 7373);
            assert_eq!(adjustment.other[0].to_bits(), 7372);
            assert_eq!(adjustment.context(&base, id).is_some(), delta == 10);
            let mut gray = Gray::default();
            gray.outline(&font, 0, 24., id.to_u32() as u16, false)
                .unwrap();
            let checked = gray.instances[0].adjustment.as_ref().unwrap();
            assert_eq!(checked.scaler.get().is_some(), delta == 10);
            assert_eq!(font.normalized_coords(0).unwrap(), &[7373, 0]);

            let multi = FontSet::create_variable(&[input], &[weight, width]).unwrap();
            assert!(Adjustment::new(&multi, 0, &multi.scaler(0, 24.).unwrap()).is_none());
        }
    }

    #[test]
    fn prepared_paths_keep_overlap_size_and_variation_instance() {
        // Exercise the overlap path on an otherwise ordinary quadratic.
        let mut bytes = noto();
        let face = FontRef::new(&bytes).unwrap();
        let letter = face.charmap().map('B').unwrap();
        let glyf = face.glyf().unwrap();
        let Some(Glyph::Simple(simple)) = face.loca(None).unwrap().get_glyf(letter, &glyf).unwrap()
        else {
            panic!("expected a simple glyph");
        };
        let flags = simple.glyph_data().as_ptr().addr() - bytes.as_ptr().addr();
        bytes[flags] |= 0x40;
        let variable = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../tests/fixtures/fonts/variable.ttf"),
        )
        .unwrap();
        let fonts = FontSet::create(&[
            FontInput::from_vec(bytes, 0),
            FontInput::from_vec(variable, 1 << 16),
        ])
        .unwrap();
        let mut batch = Gray::default();
        let mut single = Gray::default();
        let ids = ['B', 'g', 'Í', 'é'].map(|ch| fonts.nominal_glyph(0, u32::from(ch)) as u16);
        let scaler = fonts.scaler(0, 17.5).unwrap();
        batch.prepare_paths(super::HintSource::Scaler(&scaler), 0, 17.5, &ids, 2, None);
        assert!(!batch.pending.is_empty());
        // Use a different scale and a named variable instance before
        // consuming the prepared paths out of order.
        for (index, size, gid, styled) in [
            (0, 24., ids[0], false),
            (1, 17.5, fonts.nominal_glyph(1, u32::from('A')) as u16, true),
            (0, 17.5, ids[2], false),
            (0, 17.5, ids[0], true),
            (0, 17.5, ids[3], false),
            (0, 17.5, ids[1], true),
        ] {
            let mask = |context: &mut Gray| {
                let (path, overlap) = context.outline(&fonts, index, size, gid, styled).unwrap();
                if index == 0 && GlyphId::from(gid) == letter {
                    assert!(overlap);
                }
                if styled {
                    path.embolden(size);
                    path.slant();
                }
                let (data, p) = path.coverage(overlap, size).unwrap();
                (data, p.left, p.top, p.width, p.height)
            };
            assert_eq!(mask(&mut batch), mask(&mut single));
        }
        assert!(batch.pending.is_empty());
    }

    #[test]
    fn long_distinct_run_matches_controlled_paint_through_the_last_glyph() {
        let input = FontInput::from_vec(noto(), 0);
        let create = || FontSet::create(std::slice::from_ref(&input)).unwrap();
        let text = ('!'..='~').chain('\u{c0}'..='\u{24f}').collect::<String>();
        let doc = exreader_formats::open_memory(Format::Txt, text.as_bytes()).unwrap();
        let layout = Layout::create_ex(
            &doc,
            Some(Arc::new(create())),
            &LayoutConfig::default(),
            None,
        )
        .unwrap();
        let page = &layout.pages()[0];
        let lines = &layout.lines()[page.line_start..page.line_start + page.line_count];
        assert!(lines.iter().map(|l| l.glyph_count).sum::<usize>() > 128);
        let (batch, single) = (create(), create());
        let a = render_page_ex(&layout, Some(&batch), 0, 4, None).unwrap();
        let b = render_page_ex(&layout, Some(&single), 0, 4, Some(&Control::default())).unwrap();
        assert_eq!(a.pixels, b.pixels);
        assert_eq!(batch.cache_stats(), single.cache_stats());
    }

    #[test]
    fn compact_calling_glyphs_match_the_serial_interpreter() {
        let input = FontInput::from_vec(noto(), 0);
        let make_font = || FontSet::create(std::slice::from_ref(&input)).unwrap();
        let doc = exreader_formats::open_memory(
            Format::Txt,
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghijklmnopqrstuvwxyz 0123456789",
        )
        .unwrap();
        let layout = Layout::create_ex(
            &doc,
            Some(Arc::new(make_font())),
            &LayoutConfig::default(),
            None,
        )
        .unwrap();
        let (batch, serial) = (make_font(), make_font());
        let mut gray = Gray::default();
        gray.prepare(&batch, layout.glyphs().iter(), usize::MAX);
        if std::thread::available_parallelism().is_ok_and(|n| n.get() > 1) {
            assert!(!gray.masks.is_empty());
        }
        let expected =
            render_page_ex(&layout, Some(&serial), 0, 4, Some(&Control::default())).unwrap();
        let actual = render_page_ex(&layout, Some(&batch), 0, 4, None).unwrap();
        assert_eq!(actual.pixels, expected.pixels);
        assert_eq!(batch.cache_stats(), serial.cache_stats());
    }

    #[test]
    fn first_page_matches_controlled_paint_and_cache_statistics() {
        let input = FontInput::from_vec(noto(), 0);
        let create = || FontSet::create(std::slice::from_ref(&input)).unwrap();
        let text = "ABCDéfgHIJKLMÍNOPQRSTUvwxyz 1234567890 ".repeat(3);
        let doc = exreader_formats::open_memory(Format::Txt, text.as_bytes()).unwrap();
        let layout = Layout::create_ex(
            &doc,
            Some(Arc::new(create())),
            &LayoutConfig::default(),
            None,
        )
        .unwrap();
        let (batch, single) = (create(), create());
        let mut gray = Gray::default();
        gray.prepare(&batch, layout.glyphs().iter(), 1);
        assert!(gray.pending.is_empty() && gray.masks.is_empty());
        // Repeating a short alphabet does not justify a worker, even with
        // enough budget and a page full of glyphs.
        let repeated = layout.glyphs().iter().take(16).cycle();
        gray.prepare(&batch, repeated, usize::MAX);
        assert!(gray.pending.is_empty() && gray.masks.is_empty());
        let ctrl = Control::default();
        for channels in [4, 1] {
            let a = render_page_ex(&layout, Some(&batch), 0, channels, None).unwrap();
            let b = render_page_ex(&layout, Some(&single), 0, channels, Some(&ctrl)).unwrap();
            assert_eq!(a.pixels, b.pixels);
            assert_eq!(batch.cache_stats(), single.cache_stats());
            assert!(batch.cache_stats().glyph_hits > 0);
        }
    }
}
