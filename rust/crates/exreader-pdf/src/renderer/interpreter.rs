// SPDX-License-Identifier: MIT

//! Pure-Rust ISO 32000-1 PDF content stream interpreter driving [`PdfDevice`].
//!
//! Handles graphics state (`q`/`Q`, `cm`, stroke options, `ri`, `gs`), full
//! ISO 32000 transparency groups (`/I`, `/K`, `/CS`), soft masks (`/Alpha`,
//! `/Luminosity`, `/BC`, `/TR`, `/SMask /None`, `/SMask null`), alpha-is-shape
//! (`/AIS`), all color spaces and native DeviceCMYK ink propagation, paths and
//! clipping, Image XObjects, strict inline images, Form XObjects, Shading Types
//! 1-7 (`sh` and Shading Patterns), Tiling Patterns, Type 3 fonts (`d0`/`d1`),
//! and outline fonts (embedded, standard, and host fallback).

#![allow(clippy::many_single_char_names)]

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::rc::Rc;
use std::sync::Arc;

use exreader_core::bitmap::Bitmap;
use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use exreader_core::viewport::apply_matrix;
use hayro_interpret::font::Glyph;
use hayro_interpret::hayro_cmap::WritingMode;
use hayro_interpret::kurbo::{Affine, BezPath, Point, Rect, Shape};
use hayro_interpret::{
    BlendMode as HayroBlendMode, ClipPath as HayroClipPath, Context as HayroContext,
    Device as HayroDevice, DrawMode as HayroDrawMode, DrawProps as HayroDrawProps,
    Image as HayroImage, ImageDrawProps as HayroImageDrawProps, InterpreterCache,
    InterpreterSettings, SoftMask as HayroSoftMask,
};
use hayro_syntax::content::{Operator, TypedIter};
use hayro_syntax::object::{Array, Dict, MaybeRef, Name, Object, ObjectIdentifier, Stream};
use hayro_syntax::page::{Page, Resources};
use hayro_syntax::reader::{Reader, ReaderContext, ReaderExt};
use hayro_syntax::xref::XRef;

use super::color::{ColorSpace, EvaluatedColor, GroupSpace, RenderingIntent, rgb_to_gray_srgb};
use super::function::{EvalBudget, parse_optional_tr};
use super::image::{self, Target as ImageTarget};
use super::inline;
use super::raster;
use super::shading::{GradientCache, PdfShading};
use super::surface::{
    ALPHA_CONSTANT_SHAPE, ALPHA_IMAGE_SHAPE, DRAW_FILL, DRAW_STROKE, GROUP_CMYK, GROUP_GRAY,
    GROUP_ISOLATED, GROUP_KNOCKOUT, GROUP_RGB, IDENTITY, PdfBlendMode, PdfCanvas, PdfCanvasConfig,
    PdfDevice, PdfDrawState, PdfFillRule, PdfLineCap, PdfLineJoin, PdfPaintSample, PdfPaintSource,
    PdfPathStroke, PdfPathStyle, byte, cmyk_to_rgb, convert_space,
};
use crate::text::fonts::Metrics;

#[path = "glyph_metrics.rs"]
mod glyph_metrics;
#[path = "glyph_outlines.rs"]
mod glyph_outlines;
use glyph_outlines::Outlines;

const MAX_FORM_DEPTH: usize = 32;
const MAX_MASK_DEPTH: usize = 16;
const MAX_TYPE3_DEPTH: usize = 16;
const MAX_PATTERN_DEPTH: usize = 8;
const MAX_OPERATORS: usize = Limits::MAX_ITEMS;

/// DeviceCMYK fill and stroke components.
type Inks = ([f64; 4], [f64; 4]);

/// Keep the original page transform alongside the local transform for
/// image samples on a cropped tile. A later product with a decimal CTM
/// can round differently if the integer offset has already been subtracted.
#[derive(Clone, Copy)]
pub(crate) struct ImageGrid {
    pub matrix: [f64; 6],
    pub origin: [u32; 2],
}

impl ImageGrid {
    fn concat(self, m: [f64; 6]) -> Self {
        Self {
            matrix: mul_matrix(self.matrix, m),
            ..self
        }
    }
}

/// Options controlling PDF page interpretation.
pub(crate) struct InterpretOptions<'a> {
    pub native_reader: bool,
    pub tile: Option<ImageGrid>,
    pub settings: &'a InterpreterSettings,
    pub font_checks: Option<&'a crate::render::FontChecks>,
    pub control: Option<&'a Control<'a>>,
}

/// Only a page rasterized by this interpreter has a document-local image
/// cache. Vector clients, offscreen masks and pattern cells continue to
/// receive the original layer through the public drawing interface.
pub(crate) enum PageTarget<'r, 'c> {
    Device(&'r mut dyn PdfDevice),
    Cached(&'r mut PdfCanvas<'c>, &'r crate::render::PageCache),
}

impl<'c> PageTarget<'_, 'c> {
    fn reborrow(&mut self) -> PageTarget<'_, 'c> {
        match self {
            Self::Device(device) => PageTarget::Device(*device),
            Self::Cached(canvas, cache) => PageTarget::Cached(canvas, cache),
        }
    }
}

impl<'r> std::ops::Deref for PageTarget<'r, '_> {
    type Target = dyn PdfDevice + 'r;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Device(device) => *device,
            Self::Cached(canvas, _) => *canvas,
        }
    }
}

impl std::ops::DerefMut for PageTarget<'_, '_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Self::Device(device) => *device,
            Self::Cached(canvas, _) => *canvas,
        }
    }
}

/// Interpret `page` under `matrix` (PDF page coordinates -> device pixels) into `device`.
pub(crate) fn interpret_page(
    page: &Page<'_>,
    matrix: [f64; 6],
    mut device: PageTarget<'_, '_>,
    options: &InterpretOptions<'_>,
) -> Result<()> {
    check_cancelled(options.control)?;
    let page_dict = page.raw();
    let resources = effective_page_resources(page_dict);
    let (content, incomplete) =
        read_page_content(page_dict, options.native_reader, options.control)?;
    let xref = page.xref();
    let hayro_cache = InterpreterCache::new();
    let mut budget = EvalBudget::new(options.control);
    let mut active_mask_bytes = 0usize;
    let mut font_checks = HashMap::new();

    // Check optional page-level transparency group.
    let page_group = parse_transparency_group(
        page_dict.get::<Object<'_>>(b"Group"),
        &resources,
        GroupContext::Page,
        GroupSpace::Rgb,
    )?;

    // Isolate page content even without an explicit /Group. Annotation
    // appearances then blend with the composited page and its background.
    let (initial_group_cs, flags) = match page_group {
        Some(group) => (group.space, group.flags),
        None => (GroupSpace::Rgb, GROUP_ISOLATED),
    };
    device.begin_group(1.0, PdfBlendMode::Normal, flags)?;

    let oc_state = OcState::from_page(page);

    let mut env = SharedEnv {
        xref,
        settings: options.settings,
        native_reader: options.native_reader,
        tile: options.tile,
        hayro_cache: &hayro_cache,
        bound_fonts: None,
        gradients: GradientCache::default(),
        outlines: Outlines::default(),
        oc_state: &oc_state,
        budget: &mut budget,
        active_mask_bytes: &mut active_mask_bytes,
        mask_depth: 0,
        form_depth: 0,
        type3_depth: 0,
        pattern_depth: 0,
        active_tile_bytes: 0,
        op_count: 0,
        control: options.control,
        font_checks: &mut font_checks,
        known_checks: options.font_checks,
        vertical_metrics: HashMap::new(),
        host_hints: None,
        visiting_forms: HashSet::new(),
        visiting_type3: HashSet::new(),
        visiting_patterns: HashSet::new(),
    };

    // Isolate page-level graphics state (such as page clips) from annotations.
    let mut final_res = device.state(PdfDrawState::Save);
    if final_res.is_ok() {
        let mut runner = StreamRunner::new(
            device.reborrow(),
            &mut env,
            matrix,
            matrix,
            initial_group_cs,
            false,
            None,
        );
        runner.state.image_grid = options.tile;
        runner.incomplete_text = incomplete;
        let res = runner.execute(&content, &resources, false);
        let unwind_res = runner.unwind_all(res.is_ok());
        let restore_res = device.state(PdfDrawState::Restore);
        final_res = res.and(unwind_res).and(restore_res);
    }

    let end_res = device.end_layer(final_res.is_ok());
    final_res.and(end_res)?;
    if let Some(annot_arr) = page_dict.get::<Array<'_>>(b"Annots") {
        for annot_obj in annot_arr.iter::<Object<'_>>() {
            if let Object::Dict(annot) = annot_obj {
                render_annotation(
                    &annot,
                    &resources,
                    matrix,
                    GroupSpace::Rgb,
                    &mut *device,
                    &mut env,
                )?;
            }
        }
    }
    check_cancelled(options.control)
}

fn render_annotation<'doc>(
    annot: &Dict<'doc>,
    page_resources: &Dict<'doc>,
    page_matrix: [f64; 6],
    group_cs: GroupSpace,
    device: &mut dyn PdfDevice,
    env: &mut SharedEnv<'_, 'doc>,
) -> Result<()> {
    const ANNOTATION_HIDDEN: u32 = 1 << 1;
    const ANNOTATION_NO_VIEW: u32 = 1 << 5;
    let flags = annot.get::<u32>(b"F").unwrap_or(0);
    if flags & (ANNOTATION_HIDDEN | ANNOTATION_NO_VIEW) != 0 {
        return Ok(());
    }
    let Some(ap_dict) = annot.get::<Dict<'doc>>(b"AP") else {
        return Ok(());
    };
    let ap_stream = match ap_dict.get::<Object<'doc>>(b"N") {
        Some(Object::Stream(s)) => s,
        Some(Object::Dict(states)) => {
            let chosen = annot
                .get::<Name<'_>>(b"AS")
                .and_then(|as_name| states.get::<Stream<'doc>>(as_name.as_ref()))
                .or_else(|| states.get::<Stream<'doc>>(b"Off"));
            let Some(s) = chosen else {
                return Ok(());
            };
            s
        }
        _ => return Ok(()),
    };
    let Ok(rect) = parse_required_rect(annot, b"Rect") else {
        return Ok(());
    };
    let rw = rect[2] - rect[0];
    let rh = rect[3] - rect[1];
    if rw <= 0.0 || rh <= 0.0 {
        return Ok(());
    }
    let ap_dict_inner = ap_stream.dict();
    let bbox = parse_required_rect(ap_dict_inner, b"BBox")?;
    let form_matrix = parse_optional_matrix(ap_dict_inner, b"Matrix")?;
    let corners = [
        (bbox[0], bbox[1]),
        (bbox[2], bbox[1]),
        (bbox[0], bbox[3]),
        (bbox[2], bbox[3]),
    ]
    .map(|(x, y)| apply_matrix(form_matrix, x, y));
    let tx0 = corners.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
    let tx1 = corners
        .iter()
        .map(|p| p.0)
        .fold(f64::NEG_INFINITY, f64::max);
    let ty0 = corners.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let ty1 = corners
        .iter()
        .map(|p| p.1)
        .fold(f64::NEG_INFINITY, f64::max);
    let tw = tx1 - tx0;
    let th = ty1 - ty0;
    if tw <= 0.0 || th <= 0.0 {
        return Ok(());
    }
    let sx = rw / tw;
    let sy = rh / th;
    let fit = [sx, 0.0, 0.0, sy, rect[0] - sx * tx0, rect[1] - sy * ty0];
    let annot_ctm = mul_matrix(page_matrix, fit);
    let mut runner = StreamRunner::new(
        PageTarget::Device(device),
        env,
        annot_ctm,
        page_matrix,
        group_cs,
        false,
        None,
    );
    runner.state.image_grid = runner.env.tile.map(|grid| grid.concat(fit));
    runner.annotation_pen = annot.get::<bool>(b"EXReaderGenerated").unwrap_or(false);
    let res = runner.render_form_xobject(&ap_stream, page_resources, false);
    let unwind = runner.unwind_all(res.is_ok());
    res.and(unwind)
}

// Some producers append a second /XObject dictionary to /Resources.
// If the first one omitted the name, walk only top-level entries, retaining
// the original xref for the stream (including its decryption context).
pub(super) fn xobject_reference<'doc>(
    xref: &'doc XRef,
    resources: &Dict<'doc>,
    name: &[u8],
) -> Option<ObjectIdentifier> {
    if let Some(r) = resources.get::<Dict<'doc>>(b"XObject")?.get_ref(name) {
        return Some(r.into());
    }
    resources
        .keys()
        .filter(|key| key.as_ref() == b"XObject")
        .nth(1)?;
    let mut reader = Reader::new(resources.data().strip_prefix(b"<<")?);
    let ctx = ReaderContext::dummy();
    loop {
        reader.skip_white_spaces_and_comments();
        let key = reader.read_without_context::<Name<'_>>()?;
        reader.skip_white_spaces_and_comments();
        let value = reader.read_with_context::<MaybeRef<Object<'_>>>(&ctx)?;
        if key.as_ref() != b"XObject" {
            continue;
        }
        let dict = match value {
            MaybeRef::NotRef(Object::Dict(d)) => d,
            MaybeRef::Ref(r) => xref.get::<Dict<'doc>>(r.into())?,
            MaybeRef::NotRef(_) => continue,
        };
        if let Some(r) = dict.get_ref(name) {
            return Some(r.into());
        }
    }
}

/// Resolve inherited `/Resources` dictionary walking up the page tree.
pub(crate) fn effective_page_resources<'a>(page_dict: &Dict<'a>) -> Dict<'a> {
    let mut cur = page_dict.clone();
    for _ in 0..Limits::MAX_NAVIGATION_DEPTH {
        if let Some(r) = cur.get::<Dict<'a>>(b"Resources") {
            return r;
        }
        let Some(parent) = cur.get::<Dict<'a>>(b"Parent") else {
            break;
        };
        cur = parent;
    }
    Dict::empty()
}

/// Strictly decode and concatenate a page's `/Contents` stream(s).
pub(crate) fn collect_page_content(
    page_dict: &Dict<'_>,
    allow_truncated: bool,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    read_page_content(page_dict, allow_truncated, control).map(|(content, _)| content)
}

/// Also report a single stream that ended before its zlib end marker.
fn read_page_content(
    page_dict: &Dict<'_>,
    allow_truncated: bool,
    control: Option<&Control<'_>>,
) -> Result<(Vec<u8>, bool)> {
    check_cancelled(control)?;
    let Some(contents) = page_dict.get::<Object<'_>>(b"Contents") else {
        return Ok((Vec::new(), false));
    };
    match contents {
        Object::Null(_) => Ok((Vec::new(), false)),
        Object::Stream(s) => decode_checked_stream(&s, allow_truncated, control),
        Object::Array(a) => {
            let mut out = Vec::new();
            let mut literal_depth = 0usize;
            let mut escaped = false;
            for item in a.iter::<Object<'_>>() {
                check_cancelled(control)?;
                let Object::Stream(s) = item else {
                    return Err(Error::format("Non-stream entry in page Contents array"));
                };
                let part = decode_content_stream(&s, allow_truncated, control)?;
                if !out.is_empty() && literal_depth == 0 {
                    out.push(b'\n');
                }
                if allow_truncated {
                    // A stream boundary inside an escaped or nested PDF literal
                    // string contributes no new character to its byte sequence.
                    let mut comment = false;
                    for &ch in &part {
                        if comment {
                            comment = !matches!(ch, b'\r' | b'\n');
                            continue;
                        }
                        if escaped {
                            escaped = false;
                            continue;
                        }
                        match ch {
                            b'%' if literal_depth == 0 => comment = true,
                            b'\\' if literal_depth != 0 => escaped = true,
                            b'(' => literal_depth += 1,
                            b')' => literal_depth = literal_depth.saturating_sub(1),
                            _ => {}
                        }
                    }
                }
                if part.len() > Limits::MAX_TEXT.saturating_sub(out.len()) {
                    return Err(Error::limit("PDF page content stream exceeds limit"));
                }
                out.extend_from_slice(&part);
            }
            Ok((out, false))
        }
        _ => Err(Error::format("Invalid PDF page Contents")),
    }
}

// Some producers leave the Flate filter on an empty Form XObject.
// The native read path treats it as an empty operator list, not a
// truncated zlib stream. Never extrapolate this to other content streams.
fn empty_flate_form(stream: &Stream<'_>) -> bool {
    let dict = stream.dict();
    if dict.get::<u32>(b"Length") != Some(0)
        || dict.get::<Name<'_>>(b"Subtype").as_deref() != Some(b"Form")
        || dict.contains_key(b"F")
        || dict.contains_key(b"DP")
        // A failed decryption may return an empty owned buffer. Only a
        // borrowed slice proves the encoded stream itself was empty.
        || !matches!(stream.raw_data(), std::borrow::Cow::Borrowed([]))
    {
        return false;
    }
    let absent = |key: &[u8]| {
        !dict.contains_key(key) || matches!(dict.get::<Object<'_>>(key), Some(Object::Null(_)))
    };
    if (!absent(b"FormType") && dict.get::<u32>(b"FormType") != Some(1))
        || (!absent(b"Resources") && dict.get::<Dict<'_>>(b"Resources").is_none())
    {
        return false;
    }
    let single = match dict.get::<Object<'_>>(b"Filter") {
        Some(Object::Name(name)) => &*name == b"FlateDecode",
        Some(Object::Array(names)) => {
            names.raw_iter().take(2).count() == 1
                && names.iter::<Name<'_>>().next().as_deref() == Some(b"FlateDecode")
        }
        _ => false,
    };
    single
        && (absent(b"DecodeParms")
            || matches!(dict.get::<Object<'_>>(b"DecodeParms"), Some(Object::Array(params))
            if params.raw_iter().take(2).count() == 1
            && matches!(params.iter::<Object<'_>>().next(), Some(Object::Null(_)))))
}

/// Strictly decode a content stream (verifying zlib `StreamEnd` for Flate streams).
fn decode_content_stream(
    stream: &Stream<'_>,
    allow_truncated: bool,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    decode_checked_stream(stream, allow_truncated, control).map(|(data, _)| data)
}

/// The decoded bytes, and whether an accepted Flate stream was truncated.
fn decode_checked_stream(
    stream: &Stream<'_>,
    allow_truncated: bool,
    control: Option<&Control<'_>>,
) -> Result<(Vec<u8>, bool)> {
    check_cancelled(control)?;
    let truncated = crate::validate::validate_stream(stream, allow_truncated, control)?;
    let decoded = stream
        .decoded()
        .map_err(|_| Error::format("Failed to decode PDF content stream"))?;
    if decoded.len() > Limits::MAX_TEXT {
        return Err(Error::limit("PDF content stream expansion limit"));
    }
    Ok((decoded.into_owned(), truncated))
}

// ---------------------------------------------------------------------------
// Graphics & text state
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct TextState {
    tc: f64,
    tw: f64,
    th: f64, // stored as ratio (Tz / 100.0)
    tl: f64,
    font_name: Option<Vec<u8>>,
    font_size: f64,
    render_mode: u32,
    rise: f64,
    tm: [f64; 6],
    tlm: [f64; 6],
    in_text: bool,
    clip_union_open: bool,
}

impl Default for TextState {
    fn default() -> Self {
        Self {
            tc: 0.0,
            tw: 0.0,
            th: 1.0,
            tl: 0.0,
            font_name: None,
            font_size: 0.0,
            render_mode: 0,
            rise: 0.0,
            tm: IDENTITY,
            tlm: IDENTITY,
            in_text: false,
            clip_union_open: false,
        }
    }
}

#[derive(Clone)]
struct GState {
    ctm: [f64; 6],
    image_grid: Option<ImageGrid>,
    fill_cs: ColorSpace,
    stroke_cs: ColorSpace,
    fill_color: Vec<f64>,
    stroke_color: Vec<f64>,
    fill_pattern: Option<Vec<u8>>,
    stroke_pattern: Option<Vec<u8>>,
    fill_alpha: f64,
    stroke_alpha: f64,
    blend_mode: PdfBlendMode,
    alpha_is_shape: bool,
    has_soft_mask: bool,
    soft_mask_bytes: usize,
    rendering_intent: RenderingIntent,
    line_width: f64,
    line_cap: PdfLineCap,
    line_join: PdfLineJoin,
    miter_limit: f64,
    dashes: Vec<f64>,
    dash_phase: f64,
    text: TextState,
}

impl GState {
    fn initial(ctm: [f64; 6]) -> Self {
        Self {
            ctm,
            image_grid: None,
            fill_cs: ColorSpace::DeviceGray,
            stroke_cs: ColorSpace::DeviceGray,
            fill_color: vec![0.0],
            stroke_color: vec![0.0],
            fill_pattern: None,
            stroke_pattern: None,
            fill_alpha: 1.0,
            stroke_alpha: 1.0,
            blend_mode: PdfBlendMode::Normal,
            alpha_is_shape: false,
            has_soft_mask: false,
            soft_mask_bytes: 0,
            rendering_intent: RenderingIntent::RelativeColorimetric,
            line_width: 1.0,
            line_cap: PdfLineCap::Butt,
            line_join: PdfLineJoin::Miter,
            miter_limit: 10.0,
            dashes: Vec::new(),
            dash_phase: 0.0,
            text: TextState::default(),
        }
    }
}

// Each text-show operator creates a fresh layout context. Reuse its parsed
// fonts only within this page and for the exact same resolver binding.
// The interpreter keys font dictionaries and programs, but not the supplied
// face. Mixing two bindings would leak a fallback across font changes.
struct BoundFonts<'doc> {
    program: hayro_interpret::font::FontData,
    index: u32,
    cache: InterpreterCache<'doc>,
}

impl BoundFonts<'_> {
    fn matches(&self, face: &(hayro_interpret::font::FontData, u32)) -> bool {
        // The built-in resolver wraps the same static byte slice in a new
        // Arc for every query. Compare the live slice address and length,
        // keeping collection indices distinct even within the same program.
        self.index == face.1
            && std::ptr::eq(self.program.as_ref().as_ref(), face.0.as_ref().as_ref())
    }
}

#[test]
fn bound_fonts_match_the_backing_slice_and_face_index() {
    use hayro_interpret::font::FontData;
    static DATA: &[u8] = b"collection";
    let bound = BoundFonts {
        program: Arc::new(DATA),
        index: 1,
        cache: InterpreterCache::new(),
    };
    let fresh: FontData = Arc::new(DATA);
    assert!(!Arc::ptr_eq(&bound.program, &fresh));
    assert!(bound.matches(&(fresh.clone(), 1)));
    assert!(!bound.matches(&(fresh, 0)));
    assert!(!bound.matches(&(Arc::new(&DATA[..3]), 1)));
    assert!(!bound.matches(&(Arc::new(DATA.to_vec()), 1)));
}

#[test]
fn font_names_belong_to_the_resources_of_their_stream() {
    use exreader_core::fixed::{FixedDocument as _, RenderOptions};
    use std::fmt::Write as _;

    // The page shows its own /F before and after a form with another /F.
    let render = |form_font: &str, resource: &str| {
        let show = |font: &str, y: u32| format!("BT /{font} 20 Tf 10 {y} Td (Wide) Tj ET");
        let page = format!("{} /X Do {}", show("F", 70), show("F", 10));
        let form = show(form_font, 40);
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 100] /Contents 4 0 R \
             /Resources << /Font << /F 6 0 R >> /XObject << /X 5 0 R >> >> >>"
                .to_string(),
            format!("<< /Length {} >>\nstream\n{page}\nendstream", page.len()),
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 120 100] /Resources \
                 << /Font << {resource} >> >> /Length {} >>\nstream\n{form}\nendstream",
                form.len()
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_string(),
        ];
        let mut pdf = String::from("%PDF-1.4\n");
        let mut table = String::from("0000000000 65535 f \n");
        for (i, object) in objects.iter().enumerate() {
            writeln!(table, "{:010} 00000 n ", pdf.len()).unwrap();
            write!(pdf, "{} 0 obj\n{object}\nendobj\n", i + 1).unwrap();
        }
        let start = pdf.len();
        write!(
            pdf,
            "xref\n0 8\n{table}trailer\n<< /Size 8 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
        )
        .unwrap();
        let host = include_bytes!("../../../../../bindings/assets/NotoSans-Regular.ttf");
        let options = crate::PdfOpenOptions::default()
            .with_fallback_fonts(&[crate::PdfFallbackFont::from_bytes(host.to_vec(), 0)])
            .unwrap();
        crate::PdfDocument::open_reader_memory(pdf.as_bytes(), &options, None)
            .unwrap()
            .render(0, 1., &RenderOptions::default(), None)
            .unwrap()
            .pixels
    };
    let separate = render("G", "/G 7 0 R");
    assert_eq!(render("F", "/F 7 0 R"), separate);
    assert_ne!(render("F", "/F 6 0 R"), separate);
}

#[test]
fn stream_fonts_classify_their_programs() {
    let read = |entries: &str| {
        let data = format!("<< {entries} >> probe");
        let mut iter = hayro_syntax::content::UntypedIter::new(data.as_bytes());
        let op = iter.next().unwrap();
        let Some(Object::Dict(dict)) = op.operands().next() else {
            panic!("font dictionary required")
        };
        let font = StreamFont::read(dict.clone(), None);
        let cid = font.true_type.as_ref().map(|p| (p.cid, p.default_width));
        (
            [font.composite, font.embedded, font.descendant_embedded],
            font.type1,
            cid,
        )
    };
    let none = [false; 3];
    assert_eq!(read("/Subtype /Type1"), (none, false, None));
    let program = "/FontDescriptor << /FontFile 1 >>";
    assert_eq!(
        read(&format!("/Subtype /Type1 {program}")),
        ([false, true, false], true, None)
    );
    let program = "/FontDescriptor << /FontFile2 1 >>";
    assert_eq!(
        read(&format!("/Subtype /TrueType {program}")),
        ([false, true, false], false, Some((false, None)))
    );
    for (encoding, direct) in [("Identity-H", true), ("Identity-V", false)] {
        let font = format!(
            "/Subtype /Type0 /Encoding /{encoding} \
             /DescendantFonts [ << /Subtype /CIDFontType2 /DW 500 {program} >> ]"
        );
        let expected = direct.then_some((true, Some(500.)));
        assert_eq!(read(&font), ([true, false, true], false, expected));
    }
}

impl<'doc> SharedEnv<'_, 'doc> {
    fn bound_font_cache(
        &mut self,
        font_id: Option<ObjectIdentifier>,
        face: &(hayro_interpret::font::FontData, u32),
    ) -> InterpreterCache<'doc> {
        // Keep inline dictionaries and exceptionally large resource sets
        // on the original per-invocation path. Never retain a second host.
        if font_id.is_none() || self.font_checks.len() > 128 {
            return InterpreterCache::new();
        }
        if let Some(bound) = &self.bound_fonts
            && bound.matches(face)
        {
            return bound.cache.clone();
        }
        let cache = InterpreterCache::new();
        self.outlines.clear();
        self.bound_fonts = Some(BoundFonts {
            program: face.0.clone(),
            index: face.1,
            cache: cache.clone(),
        });
        cache
    }
}

/// The entries of a font resource that select its drawing path. An indirect
/// object is parsed again on every lookup, so read them only once per stream
/// instead of for each string.
struct StreamFont<'doc> {
    id: Option<ObjectIdentifier>,
    dict: Dict<'doc>,
    type3: bool,
    composite: bool,
    descendants: bool,
    /// The descriptor of this dictionary has a font program.
    embedded: bool,
    /// The descriptor of the first descendant has one.
    descendant_embedded: bool,
    type1: bool,
    type1c: bool,
    true_type: Option<TrueTypeProgram>,
}

/// An embedded TrueType program whose codes select declared widths directly.
struct TrueTypeProgram {
    cid: bool,
    explicit: bool,
    default_width: Option<f64>,
}

impl<'doc> StreamFont<'doc> {
    fn read(dict: Dict<'doc>, id: Option<ObjectIdentifier>) -> Self {
        let has_program = |desc: Option<&Dict<'_>>| {
            desc.is_some_and(|d| {
                [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"]
                    .iter()
                    .any(|key| d.contains_key(key))
            })
        };
        let subtype = dict.get::<Name<'_>>(b"Subtype");
        let kind = subtype.as_deref();
        let desc = dict.get::<Dict<'_>>(b"FontDescriptor");
        let cid = dict
            .get::<Array<'_>>(b"DescendantFonts")
            .and_then(|a| a.iter::<Dict<'_>>().next());
        let cid_desc = cid
            .as_ref()
            .and_then(|d| d.get::<Dict<'_>>(b"FontDescriptor"));
        let type1c = desc
            .as_ref()
            .and_then(|d| d.get::<Stream<'_>>(b"FontFile3"))
            .is_some_and(|program| {
                program.dict().get::<Name<'_>>(b"Subtype").as_deref() == Some(b"Type1C")
            });
        let face = cid.as_ref().unwrap_or(&dict);
        let face_desc = if cid.is_some() { &cid_desc } else { &desc };
        let outlines = matches!(
            face.get::<Name<'_>>(b"Subtype").as_deref(),
            Some(b"TrueType" | b"CIDFontType2")
        ) && face_desc
            .as_ref()
            .is_some_and(|d| d.contains_key(b"FontFile2"));
        let direct =
            cid.is_none() || dict.get::<Name<'_>>(b"Encoding").as_deref() == Some(b"Identity-H");
        let true_type = (outlines && direct).then(|| TrueTypeProgram {
            cid: cid.is_some(),
            explicit: face.contains_key(b"Widths"),
            default_width: cid.as_ref().and_then(|d| d.get::<f64>(b"DW")),
        });
        Self {
            id,
            type3: kind == Some(b"Type3"),
            composite: kind == Some(b"Type0"),
            descendants: dict.contains_key(b"DescendantFonts"),
            embedded: has_program(desc.as_ref()),
            descendant_embedded: has_program(cid_desc.as_ref()),
            type1: kind == Some(b"Type1")
                && desc.as_ref().is_some_and(|d| d.contains_key(b"FontFile")),
            type1c,
            true_type,
            dict,
        }
    }
}

struct SharedEnv<'a, 'doc> {
    native_reader: bool,
    tile: Option<ImageGrid>,
    xref: &'doc XRef,
    settings: &'a InterpreterSettings,
    hayro_cache: &'a InterpreterCache<'doc>,
    bound_fonts: Option<BoundFonts<'doc>>,
    gradients: GradientCache<'doc>,
    outlines: Outlines,
    oc_state: &'a OcState,
    budget: &'a mut EvalBudget<'a>,
    active_mask_bytes: &'a mut usize,
    mask_depth: usize,
    form_depth: usize,
    type3_depth: usize,
    pattern_depth: usize,
    active_tile_bytes: usize,
    op_count: usize,
    control: Option<&'a Control<'a>>,
    // Fonts of this page, then those of the whole document.
    font_checks: &'a mut HashMap<ObjectIdentifier, Result<()>>,
    known_checks: Option<&'a crate::render::FontChecks>,
    vertical_metrics: HashMap<ObjectIdentifier, Arc<Metrics>>,
    host_hints: Option<glyph_metrics::HostHints>,
    visiting_forms: HashSet<ObjectIdentifier>,
    visiting_type3: HashSet<(ObjectIdentifier, Vec<u8>)>,
    visiting_patterns: HashSet<ObjectIdentifier>,
}

/// Optional-content default view state parsed from Catalog `/OCProperties /D`.
struct OcState {
    default_on: bool,
    on: HashSet<ObjectIdentifier>,
    off: HashSet<ObjectIdentifier>,
}

impl OcState {
    fn from_page(page: &Page<'_>) -> Self {
        let mut state = Self {
            default_on: true,
            on: HashSet::new(),
            off: HashSet::new(),
        };
        let Some(root) = page.xref().get::<Dict<'_>>(page.xref().root_id()) else {
            return state;
        };
        let Some(ocp) = root.get::<Dict<'_>>(b"OCProperties") else {
            return state;
        };
        let Some(d) = ocp.get::<Dict<'_>>(b"D") else {
            return state;
        };
        if let Some(base) = d.get::<Name<'_>>(b"BaseState")
            && base.as_ref() == b"OFF"
        {
            state.default_on = false;
        }
        if let Some(arr) = d.get::<Array<'_>>(b"ON") {
            for item in arr.raw_iter() {
                if let MaybeRef::Ref(r) = item {
                    state.on.insert(ObjectIdentifier::from(r));
                }
            }
        }
        if let Some(arr) = d.get::<Array<'_>>(b"OFF") {
            for item in arr.raw_iter() {
                if let MaybeRef::Ref(r) = item {
                    state.off.insert(ObjectIdentifier::from(r));
                }
            }
        }
        state
    }

    fn ocg_visible(&self, id: ObjectIdentifier) -> bool {
        if self.off.contains(&id) {
            false
        } else if self.on.contains(&id) {
            true
        } else {
            self.default_on
        }
    }

    fn entry_visible(&self, obj: &Object<'_>, id: Option<ObjectIdentifier>) -> bool {
        let Object::Dict(d) = obj else {
            return true;
        };
        if d.get::<Name<'_>>(b"Type").as_deref() == Some(b"OCG")
            && let Some(oid) = id
        {
            return self.ocg_visible(oid);
        }
        // OCMD (rewritten by visibility.rs to /OCGs + /P).
        if let Some(ocgs_raw) = d.get_raw::<Object<'_>>(b"OCGs") {
            let mut states = Vec::new();
            match ocgs_raw {
                MaybeRef::Ref(r) => {
                    if let Some(Object::Array(a)) = d.get::<Object<'_>>(b"OCGs") {
                        for item in a.raw_iter() {
                            if let MaybeRef::Ref(ir) = item {
                                states.push(self.ocg_visible(ObjectIdentifier::from(ir)));
                            }
                        }
                    } else {
                        states.push(self.ocg_visible(ObjectIdentifier::from(r)));
                    }
                }
                MaybeRef::NotRef(Object::Array(a)) => {
                    for item in a.raw_iter() {
                        if let MaybeRef::Ref(ir) = item {
                            states.push(self.ocg_visible(ObjectIdentifier::from(ir)));
                        }
                    }
                }
                MaybeRef::NotRef(_) => {}
            }
            if !states.is_empty() {
                let policy = d.get::<Name<'_>>(b"P");
                return match policy.as_deref() {
                    Some(b"AllOn") => states.iter().all(|&v| v),
                    Some(b"AnyOff") => states.iter().any(|&v| !v),
                    Some(b"AllOff") => states.iter().all(|&v| !v),
                    _ => states.iter().any(|&v| v), // AnyOn (default)
                };
            }
        }
        if let Some(oid) = id {
            return self.ocg_visible(oid);
        }
        true
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MetadataRun {
    None,
    Font,
    String,
    End,
}

struct StreamRunner<'r, 'a, 'doc, 'c> {
    device: PageTarget<'r, 'c>,
    env: &'r mut SharedEnv<'a, 'doc>,
    state: GState,
    stack: Vec<GState>,
    initial_ctm: [f64; 6],
    group_cs: GroupSpace,
    uncolored_glyph: bool,
    /// This stream is a Type 3 CharProc, which has to start with `d0` or `d1`.
    glyph_program: bool,
    incomplete_text: bool,
    annotation_pen: bool,
    empty_glyph: bool,
    /// This CharProc declared itself a shape with `d1`.
    shape_only: bool,
    /// Horizontal width reported by `d0`/`d1`.
    type3_width: Option<f64>,
    /// Active Form XObject normalized `/BBox` and entry CTM for cover-clip elision.
    form_bounds: Option<([f64; 4], [f64; 6])>,
    /// State machine for a Form-covering huge `re W n` clip (`1` after `re`, `2` after `W`/`W*`).
    cover_clip: u8,
    /// State machine for off-page invisible `<latexit>` metadata text runs in mode 3.
    metadata: MetadataRun,
    path: BezPath,
    path_in_device_space: bool,
    path_has_point: bool,
    pending_clip: Option<PdfFillRule>,
    oc_stack: Vec<bool>,
    oc_hidden: usize,
    // A direct resource dictionary is parsed by the syntax layer on each
    // lookup. Hold its offsets only for the current stream; forms and
    // Type 3 characters can override a name from the enclosing page.
    graphics_states: std::cell::OnceCell<Option<Dict<'doc>>>,
    // The same applies to its fonts and to the resources of the layout
    // engine, which a text operator would otherwise read several times.
    fonts: HashMap<Vec<u8>, Rc<StreamFont<'doc>>>,
    layout_resources: std::cell::OnceCell<Resources<'doc>>,
}

impl<'r, 'a, 'doc, 'c> StreamRunner<'r, 'a, 'doc, 'c> {
    fn new(
        device: PageTarget<'r, 'c>,
        env: &'r mut SharedEnv<'a, 'doc>,
        ctm: [f64; 6],
        initial_ctm: [f64; 6],
        group_cs: GroupSpace,
        uncolored_glyph: bool,
        inherited: Option<GState>,
    ) -> Self {
        let mut state = inherited.unwrap_or_else(|| GState::initial(ctm));
        state.ctm = ctm;
        Self {
            device,
            env,
            state,
            stack: Vec::new(),
            initial_ctm,
            group_cs,
            uncolored_glyph,
            glyph_program: false,
            incomplete_text: false,
            annotation_pen: false,
            empty_glyph: false,
            shape_only: false,
            type3_width: None,
            form_bounds: None,
            cover_clip: 0,
            metadata: MetadataRun::None,
            path: BezPath::new(),
            path_in_device_space: false,
            path_has_point: false,
            pending_clip: None,
            oc_stack: Vec::new(),
            oc_hidden: 0,
            graphics_states: std::cell::OnceCell::new(),
            fonts: HashMap::new(),
            layout_resources: std::cell::OnceCell::new(),
        }
    }

    fn unwind_all(&mut self, ok: bool) -> Result<()> {
        if self.state.text.clip_union_open {
            self.state.text.clip_union_open = false;
            let _ = self.device.state(PdfDrawState::EndClip);
        }
        if self.state.soft_mask_bytes > 0 {
            *self.env.active_mask_bytes = self
                .env
                .active_mask_bytes
                .saturating_sub(self.state.soft_mask_bytes);
            self.state.soft_mask_bytes = 0;
        }
        while let Some(prev) = self.stack.pop() {
            if prev.soft_mask_bytes > 0 {
                *self.env.active_mask_bytes = self
                    .env
                    .active_mask_bytes
                    .saturating_sub(prev.soft_mask_bytes);
            }
            let r = self.device.state(PdfDrawState::Restore);
            if ok {
                r?;
            }
        }
        Ok(())
    }

    fn execute(
        &mut self,
        content: &[u8],
        resources: &Dict<'doc>,
        strict_balance: bool,
    ) -> Result<()> {
        self.graphics_states.take();
        self.fonts.clear();
        self.layout_resources.take();
        let mut reader = Reader::new(content);
        let mut operands: Vec<Object<'_>> = Vec::new();
        // Preserve the original spelling of up to six coordinates for
        // paths and matrices, including when comments separate operands.
        let mut literals: [&[u8]; 6] = [&[]; 6];
        let mut compat_depth = 0usize;
        let base_stack_len = self.stack.len();

        loop {
            reader.skip_white_spaces_and_comments();
            let Some(first) = reader.peek_byte() else {
                break;
            };
            // Check whether next token is an operand or an operator.
            if matches!(
                first,
                b'.' | b'+' | b'-' | b'0'..=b'9' | b'/' | b'[' | b'<' | b'('
            ) {
                let start = reader.offset();
                // Some exporters expand a negative exponent by inserting
                // zeroes ahead of the minus. Normalize only a short integer
                // mantissa after a zero-valued decimal prefix.
                if first == b'0' && content[start..].starts_with(b"0.") {
                    let tail = &content[start + 2..];
                    let zeros = tail.iter().take(17).take_while(|&&b| b == b'0').count();
                    if (2..=16).contains(&zeros) && tail.get(zeros) == Some(&b'-') {
                        let digits = &tail[zeros + 1..];
                        let count = digits
                            .iter()
                            .take(10)
                            .take_while(|b| b.is_ascii_digit())
                            .count();
                        if !(1..=9).contains(&count)
                            || (zeros < 6 && count < 6)
                            || digits.get(count).is_some_and(|&b| !pdf_delimiter(b))
                        {
                            return Err(Error::format("Invalid PDF decimal mantissa"));
                        }
                        let mut normalized = vec![b'-', b'0', b'.'];
                        normalized.extend_from_slice(&tail[..zeros]);
                        normalized.extend_from_slice(&digits[..count]);
                        let mut number = Reader::new(&normalized);
                        let Some(Object::Number(n)) = number.read_without_context::<Object<'_>>()
                        else {
                            return Err(Error::format("Invalid PDF decimal"));
                        };
                        if operands.len() >= 64 {
                            return Err(Error::limit("PDF operand stack limit exceeded"));
                        }
                        if let Some(raw) = literals.get_mut(operands.len()) {
                            *raw = &[];
                        }
                        operands.push(Object::Number(n));
                        reader.jump(start + 3 + zeros + count);
                        continue;
                    }
                }
                if matches!(first, b'0'..=b'9' | b'.' | b'-' | b'+')
                    && content[start + 1..]
                        .iter()
                        .take_while(|&&b| !pdf_delimiter(b))
                        .any(|b| matches!(b, b'+' | b'-'))
                {
                    return Err(Error::format("Invalid PDF numeric operand"));
                }
                if first == b'(' && !literal_complete(&content[start..]) {
                    if self.incomplete_text && self.state.text.in_text {
                        break;
                    }
                    return Err(Error::format("Unterminated PDF literal string"));
                }
                if let Some(obj) = reader.read_without_context::<Object<'_>>() {
                    if matches!(obj, Object::Number(_))
                        && reader.peek_byte().is_some_and(|b| !pdf_delimiter(b))
                    {
                        return Err(Error::format("Missing PDF numeric delimiter"));
                    }
                    if operands.len() >= 64 {
                        return Err(Error::limit("PDF operand stack limit exceeded"));
                    }
                    if let Some(raw) = literals.get_mut(operands.len()) {
                        *raw = &content[start..reader.offset()];
                    }
                    operands.push(obj);
                    continue;
                }
                reader.jump(start);
                // Fall through to operator/error handling.
            }

            let Some(op) = reader.read_without_context::<Operator<'_>>() else {
                if compat_depth > 0 {
                    let _ = reader.read_byte();
                    continue;
                }
                return Err(Error::format("Malformed token in PDF content stream"));
            };

            let op_bytes: &[u8] = &op;
            // Boolean and null keywords are operands, not operators.
            match op_bytes {
                b"true" => {
                    operands.push(Object::Boolean(true));
                    continue;
                }
                b"false" => {
                    operands.push(Object::Boolean(false));
                    continue;
                }
                b"null" => {
                    operands.push(Object::Null(hayro_syntax::object::Null));
                    continue;
                }
                _ => {}
            }

            self.env.op_count += 1;
            if self.env.op_count.is_multiple_of(128) {
                check_cancelled(self.env.control)?;
            }
            if self.env.op_count > MAX_OPERATORS {
                return Err(Error::limit("PDF page operator limit"));
            }

            if op_bytes == b"BI" {
                if !operands.is_empty() || self.state.text.in_text {
                    return Err(Error::format("Invalid inline image placement"));
                }
                let tail = reader
                    .tail()
                    .ok_or_else(|| Error::format("Truncated inline image"))?;
                let parsed = inline::parse_inline_image(
                    tail,
                    resources,
                    &mut self.env.budget.profiles,
                    self.env.control,
                )?;
                let consumed = parsed.consumed;
                let _ = reader.read_bytes(consumed);
                self.paint_inline_image(&parsed, resources)?;
                continue;
            }

            if op_bytes == b"BX" {
                compat_depth += 1;
                operands.clear();
                continue;
            }
            if op_bytes == b"EX" {
                compat_depth = compat_depth.saturating_sub(1);
                operands.clear();
                continue;
            }

            let immediate_restore = op_bytes == b"gs"
                && self.stack.len() > base_stack_len
                && reader.tail().is_some_and(restore_follows);
            let res = self.dispatch(
                op_bytes,
                &operands,
                &literals,
                resources,
                compat_depth > 0,
                immediate_restore,
            );
            operands.clear();
            res?;
        }

        if self.metadata != MetadataRun::None {
            return Err(Error::limit(
                "PDF content state or coordinate budget exceeded",
            ));
        }
        if self.cover_clip != 0 {
            return Err(Error::format("Unterminated PDF Form/Type3 path object"));
        }
        if strict_balance && (self.stack.len() != base_stack_len || self.state.text.in_text) {
            return Err(Error::format("Unbalanced PDF graphics or text state"));
        }
        if self.glyph_program && !self.path.elements().is_empty() {
            return Err(Error::format("Incomplete Type 3 glyph program"));
        }
        Ok(())
    }

    fn dispatch(
        &mut self,
        op: &[u8],
        args: &[Object<'_>],
        literals: &[&[u8]; 6],
        resources: &Dict<'doc>,
        in_compat: bool,
        immediate_restore: bool,
    ) -> Result<()> {
        // Some equation exporters place source metadata at an unrepresentable
        // coordinate in invisible text (mode 3). Never install that matrix or
        // synthesize a text position; require a complete metadata-only run.
        match self.metadata {
            MetadataRun::None => {}
            MetadataRun::Font => {
                if op != b"Tf" {
                    return Err(Error::limit(
                        "PDF content state or coordinate budget exceeded",
                    ));
                }
                if args.len() != 2 {
                    return Err(Error::format("Invalid Tf arguments"));
                }
                let Object::Name(n) = &args[0] else {
                    return Err(Error::format("Tf font must be a name"));
                };
                if resources
                    .get::<Dict<'doc>>(b"Font")
                    .and_then(|d| d.get::<Dict<'doc>>(n.as_ref()))
                    .is_none()
                {
                    return Err(Error::format("Unknown PDF font resource"));
                }
                self.metadata = MetadataRun::String;
            }
            MetadataRun::String => {
                if op != b"Tj" || args.len() != 1 {
                    return Err(Error::limit(
                        "PDF content state or coordinate budget exceeded",
                    ));
                }
                let Object::String(s) = &args[0] else {
                    return Err(Error::limit(
                        "PDF content state or coordinate budget exceeded",
                    ));
                };
                let bytes = s.as_bytes();
                if bytes.len() < 20
                    || !bytes.starts_with(b"<latexit ")
                    || !bytes.ends_with(b"</latexit>")
                {
                    return Err(Error::limit(
                        "PDF content state or coordinate budget exceeded",
                    ));
                }
                self.metadata = MetadataRun::End;
                return Ok(());
            }
            MetadataRun::End => {
                if op != b"ET" || !args.is_empty() {
                    return Err(Error::limit(
                        "PDF content state or coordinate budget exceeded",
                    ));
                }
                self.metadata = MetadataRun::None;
            }
        }
        if self.cover_clip != 0 {
            if args.is_empty() && self.cover_clip == 1 && matches!(op, b"W" | b"W*") {
                self.cover_clip = 2;
                return Ok(());
            }
            if args.is_empty() && self.cover_clip == 2 && op == b"n" {
                self.cover_clip = 0;
                return Ok(());
            }
            return Err(Error::limit("PDF path coordinate budget exceeded"));
        }
        if self.empty_glyph {
            return Err(Error::format("Painting after inverted Type 3 glyph box"));
        }
        if self.glyph_program {
            if self.type3_width.is_none() && !matches!(op, b"d0" | b"d1") {
                return Err(Error::format("Type 3 glyph must start with d0 or d1"));
            }
            if self.shape_only
                && matches!(
                    op,
                    b"CS"
                        | b"cs"
                        | b"SC"
                        | b"SCN"
                        | b"sc"
                        | b"scn"
                        | b"G"
                        | b"g"
                        | b"RG"
                        | b"rg"
                        | b"K"
                        | b"k"
                        | b"sh"
                )
            {
                return Err(Error::format("Color operator in an uncolored Type 3 glyph"));
            }
        }
        match op {
            // --- Graphics state stack & transforms ---
            b"q" => self.op_save(),
            b"Q" => self.op_restore(),
            b"cm" => {
                let m = coordinates(nums6(args)?, literals);
                let next = mul_matrix(self.state.ctm, m);
                self.preserve_path(next);
                self.state.ctm = next;
                self.state.image_grid = self.state.image_grid.map(|grid| grid.concat(m));
                Ok(())
            }
            b"w" => {
                let w = num1(args)?;
                if w < 0.0 {
                    return Err(Error::format("Negative line width"));
                }
                self.state.line_width = w;
                Ok(())
            }
            b"J" => {
                self.state.line_cap = parse_line_cap(num1(args)?)?;
                Ok(())
            }
            b"j" => {
                self.state.line_join = parse_line_join(num1(args)?)?;
                Ok(())
            }
            b"M" => {
                let m = num1(args)?;
                if m < 1.0 {
                    return Err(Error::format("Invalid miter limit"));
                }
                self.state.miter_limit = m;
                Ok(())
            }
            b"d" => {
                if args.len() != 2 {
                    return Err(Error::format("Invalid dash operator arguments"));
                }
                let Object::Array(a) = &args[0] else {
                    return Err(Error::format("Dash pattern must be an array"));
                };
                let phase = as_finite(&args[1])?;
                let mut dashes = Vec::new();
                for item in a.iter::<Object<'_>>() {
                    let v = as_finite(&item)?;
                    if v < 0.0 {
                        return Err(Error::format("Negative dash length"));
                    }
                    dashes.push(v);
                }
                self.state.dashes = dashes;
                self.state.dash_phase = phase;
                Ok(())
            }
            b"ri" => {
                if args.len() != 1 {
                    return Err(Error::format("Invalid ri arguments"));
                }
                let intent = RenderingIntent::parse_operator(&args[0])?;
                if !self.uncolored_glyph {
                    self.state.rendering_intent = intent;
                }
                Ok(())
            }
            b"i" => {
                let _ = num1(args)?;
                Ok(())
            }
            b"gs" => {
                let name = name1(args)?;
                self.op_gs(name, resources, immediate_restore)
            }

            // --- Color spaces & colors ---
            b"CS" => {
                let name = name1(args)?;
                if !self.uncolored_glyph {
                    let cs = ColorSpace::from_name(
                        name,
                        resources,
                        &mut self.env.budget.profiles,
                        self.env.control,
                    )?;
                    self.state.stroke_color = cs.default_components();
                    self.state.stroke_pattern = None;
                    self.state.stroke_cs = cs;
                }
                Ok(())
            }
            b"cs" => {
                let name = name1(args)?;
                if !self.uncolored_glyph {
                    let cs = ColorSpace::from_name(
                        name,
                        resources,
                        &mut self.env.budget.profiles,
                        self.env.control,
                    )?;
                    self.state.fill_color = cs.default_components();
                    self.state.fill_pattern = None;
                    self.state.fill_cs = cs;
                }
                Ok(())
            }
            b"G" => {
                let g = num1(args)?;
                if !self.uncolored_glyph {
                    self.state.stroke_cs = ColorSpace::device_gray(
                        resources,
                        &mut self.env.budget.profiles,
                        self.env.control,
                    )?;
                    self.state.stroke_color = vec![g];
                    self.state.stroke_pattern = None;
                }
                Ok(())
            }
            b"g" => {
                let g = num1(args)?;
                if !self.uncolored_glyph {
                    self.state.fill_cs = ColorSpace::device_gray(
                        resources,
                        &mut self.env.budget.profiles,
                        self.env.control,
                    )?;
                    self.state.fill_color = vec![g];
                    self.state.fill_pattern = None;
                }
                Ok(())
            }
            b"RG" => {
                let [r, g, b] = nums3(args)?;
                if !self.uncolored_glyph {
                    self.state.stroke_cs = ColorSpace::device_rgb(
                        resources,
                        &mut self.env.budget.profiles,
                        self.env.control,
                    )?;
                    self.state.stroke_color = vec![r, g, b];
                    self.state.stroke_pattern = None;
                }
                Ok(())
            }
            b"rg" => {
                let [r, g, b] = nums3(args)?;
                if !self.uncolored_glyph {
                    self.state.fill_cs = ColorSpace::device_rgb(
                        resources,
                        &mut self.env.budget.profiles,
                        self.env.control,
                    )?;
                    self.state.fill_color = vec![r, g, b];
                    self.state.fill_pattern = None;
                }
                Ok(())
            }
            b"K" => {
                let [c, m, y, k] = nums4(args)?;
                if !self.uncolored_glyph {
                    self.state.stroke_cs = ColorSpace::device_cmyk(
                        resources,
                        &mut self.env.budget.profiles,
                        self.env.control,
                    )?;
                    self.state.stroke_color = vec![c, m, y, k];
                    self.state.stroke_pattern = None;
                }
                Ok(())
            }
            b"k" => {
                let [c, m, y, k] = nums4(args)?;
                if !self.uncolored_glyph {
                    self.state.fill_cs = ColorSpace::device_cmyk(
                        resources,
                        &mut self.env.budget.profiles,
                        self.env.control,
                    )?;
                    self.state.fill_color = vec![c, m, y, k];
                    self.state.fill_pattern = None;
                }
                Ok(())
            }
            b"SC" | b"SCN" => self.op_set_color(args, true, op == b"SCN"),
            b"sc" | b"scn" => self.op_set_color(args, false, op == b"scn"),

            // --- Path construction ---
            b"m" => {
                let [x, y] = path_nums::<2>(args, literals, self.state.ctm)?;
                check_world_point(self.state.ctm, x, y)?;
                let (x, y) = self.path_point(x, y);
                self.path.move_to(Point::new(x, y));
                self.path_has_point = true;
                Ok(())
            }
            b"l" => {
                let [x, y] = path_nums::<2>(args, literals, self.state.ctm)?;
                check_world_point(self.state.ctm, x, y)?;
                let (x, y) = self.path_point(x, y);
                self.start_path(x, y);
                self.path.line_to(Point::new(x, y));
                Ok(())
            }
            b"c" => {
                let [x1, y1, x2, y2, x3, y3] = path_nums::<6>(args, literals, self.state.ctm)?;
                check_world_point(self.state.ctm, x1, y1)?;
                let (x1, y1) = self.path_point(x1, y1);
                check_world_point(self.state.ctm, x2, y2)?;
                let (x2, y2) = self.path_point(x2, y2);
                check_world_point(self.state.ctm, x3, y3)?;
                let (x3, y3) = self.path_point(x3, y3);
                self.start_path(x1, y1);
                // PdfPen elevates quadratic font segments to cubics to store
                // them in the temporary annotation stream. Recover the same
                // control from both ends before testing flatness. An elevated
                // cubic has only 2/3 of the original control's chord distance.
                if self.annotation_pen
                    && !self.path_in_device_space
                    && let Some(start) = self.path.current_position()
                {
                    let a = Point::new((3. * x1 - start.x) * 0.5, (3. * y1 - start.y) * 0.5);
                    let b = Point::new((3. * x2 - x3) * 0.5, (3. * y2 - y3) * 0.5);
                    let control = a.midpoint(b);
                    // Each operand is serialized with six decimal places.
                    if (a.x - b.x).abs().max((a.y - b.y).abs()) <= 2.01e-6
                        && world_point_ok(self.state.ctm, control.x, control.y)
                    {
                        self.path.quad_to(control, (x3, y3).into());
                        return Ok(());
                    }
                }
                self.path.curve_to((x1, y1), (x2, y2), (x3, y3));
                Ok(())
            }
            b"v" => {
                let [x2, y2, x3, y3] = path_nums::<4>(args, literals, self.state.ctm)?;
                check_world_point(self.state.ctm, x2, y2)?;
                let (x2, y2) = self.path_point(x2, y2);
                check_world_point(self.state.ctm, x3, y3)?;
                let (x3, y3) = self.path_point(x3, y3);
                self.start_path(x2, y2);
                let from = self.path.current_position().unwrap_or(Point::new(x2, y2));
                self.path
                    .curve_to(from, Point::new(x2, y2), Point::new(x3, y3));
                Ok(())
            }
            b"y" => {
                let [x1, y1, x3, y3] = path_nums::<4>(args, literals, self.state.ctm)?;
                check_world_point(self.state.ctm, x1, y1)?;
                let (x1, y1) = self.path_point(x1, y1);
                check_world_point(self.state.ctm, x3, y3)?;
                let (x3, y3) = self.path_point(x3, y3);
                self.start_path(x1, y1);
                self.path.curve_to((x1, y1), (x3, y3), (x3, y3));
                Ok(())
            }
            b"h" => {
                if self.path_has_point {
                    self.path.close_path();
                }
                Ok(())
            }
            b"re" => {
                let [x, y, w, h] = path_nums::<4>(args, literals, self.state.ctm)?;
                let corners = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
                if corners
                    .iter()
                    .all(|&(cx, cy)| world_point_ok(self.state.ctm, cx, cy))
                {
                    let [first, second, third, fourth] =
                        corners.map(|(cx, cy)| self.path_point(cx, cy));
                    self.path.move_to(first);
                    self.path.line_to(second);
                    self.path.line_to(third);
                    self.path.line_to(fourth);
                    self.path.close_path();
                    self.path_has_point = true;
                    return Ok(());
                }
                // A producer can use a huge rectangle to mean "no extra clip".
                // The active Form BBox is already clipped in this coordinate
                // system. Discard the rectangle only if W/W* n follows it.
                let covered = self.form_bounds.is_some_and(|(bounds, form_ctm)| {
                    self.path.elements().is_empty()
                        && self.pending_clip.is_none()
                        && ctm_bit_eq(form_ctm, self.state.ctm)
                        && x.min(x + w) <= bounds[0]
                        && x.max(x + w) >= bounds[2]
                        && y.min(y + h) <= bounds[1]
                        && y.max(y + h) >= bounds[3]
                });
                if covered {
                    self.cover_clip = 1;
                    return Ok(());
                }
                Err(Error::limit("PDF path coordinate budget exceeded"))
            }

            // --- Clipping ---
            b"W" => {
                self.pending_clip = Some(PdfFillRule::NonZero);
                Ok(())
            }
            b"W*" => {
                self.pending_clip = Some(PdfFillRule::EvenOdd);
                Ok(())
            }

            // --- Path painting ---
            b"S" => self.op_paint_path(DRAW_STROKE, PdfFillRule::NonZero, false, resources),
            b"s" => self.op_paint_path(DRAW_STROKE, PdfFillRule::NonZero, true, resources),
            b"f" | b"F" => self.op_paint_path(DRAW_FILL, PdfFillRule::NonZero, false, resources),
            b"f*" => self.op_paint_path(DRAW_FILL, PdfFillRule::EvenOdd, false, resources),
            b"B" => self.op_paint_path(
                DRAW_FILL | DRAW_STROKE,
                PdfFillRule::NonZero,
                false,
                resources,
            ),
            b"B*" => self.op_paint_path(
                DRAW_FILL | DRAW_STROKE,
                PdfFillRule::EvenOdd,
                false,
                resources,
            ),
            b"b" => self.op_paint_path(
                DRAW_FILL | DRAW_STROKE,
                PdfFillRule::NonZero,
                true,
                resources,
            ),
            b"b*" => self.op_paint_path(
                DRAW_FILL | DRAW_STROKE,
                PdfFillRule::EvenOdd,
                true,
                resources,
            ),
            b"n" => self.op_paint_path(0, PdfFillRule::NonZero, false, resources),

            // --- Shading & XObjects ---
            b"sh" => {
                let name = name1(args)?;
                self.op_shading(name, resources)
            }
            b"Do" => {
                let name = name1(args)?;
                self.op_do(name, resources)
            }

            // --- Type 3 glyph metrics ---
            b"d0" => {
                let [wx, wy] = nums2(args)?;
                self.set_glyph_width(wx, wy)
            }
            b"d1" => {
                let [wx, wy, llx, lly, urx, ury] = nums6(args)?;
                self.empty_glyph = lly > ury;
                if llx > urx {
                    return Err(Error::format("Inverted Type 3 glyph box"));
                }
                self.set_glyph_width(wx, wy)?;
                self.uncolored_glyph = true;
                self.shape_only = true;
                Ok(())
            }

            // --- Text object & state ---
            b"BT" => {
                self.state.text.in_text = true;
                self.state.text.tm = IDENTITY;
                self.state.text.tlm = IDENTITY;
                Ok(())
            }
            b"ET" => {
                self.state.text.in_text = false;
                if self.state.text.clip_union_open {
                    self.state.text.clip_union_open = false;
                    self.device.state(PdfDrawState::EndClip)?;
                }
                Ok(())
            }
            b"Tc" => {
                self.state.text.tc = num1(args)?;
                Ok(())
            }
            b"Tw" => {
                self.state.text.tw = num1(args)?;
                Ok(())
            }
            b"Tz" => {
                self.state.text.th = num1(args)? / 100.0;
                Ok(())
            }
            b"TL" => {
                self.state.text.tl = num1(args)?;
                Ok(())
            }
            b"Tf" => {
                if args.len() != 2 {
                    return Err(Error::format("Invalid Tf arguments"));
                }
                let Object::Name(n) = &args[0] else {
                    return Err(Error::format("Tf font must be a name"));
                };
                let size = as_finite(&args[1])?;
                self.state.text.font_name = Some(n.as_ref().to_vec());
                self.state.text.font_size = size;
                Ok(())
            }
            b"Tr" => {
                let mode = num1(args)?;
                if mode.fract() != 0.0 || !(0.0..=7.0).contains(&mode) {
                    return Err(Error::format("Invalid text rendering mode"));
                }
                self.state.text.render_mode = mode as u32;
                Ok(())
            }
            b"Ts" => {
                self.state.text.rise = num1(args)?;
                Ok(())
            }
            b"Td" | b"TD" => {
                let delta = displacement(args, self.state.text.tlm)?;
                let [tx, ty] = coordinates(delta, literals);
                if op == b"TD" {
                    self.state.text.tl = -ty;
                }
                let m = checked_text_translate(self.state.text.tlm, tx, ty)?;
                self.state.text.tlm = m;
                self.state.text.tm = m;
                Ok(())
            }
            b"Tm" => {
                let m = nums6(args)?;
                if m[..5].iter().all(|v| v.abs() <= 1e7) {
                    if m[5].abs() <= 1e7 {
                        let m = coordinates(m, literals);
                        self.state.text.tlm = m;
                        self.state.text.tm = m;
                        return Ok(());
                    }
                    if self.state.text.in_text
                        && self.state.text.render_mode == 3
                        && m[0] > 0.0
                        && m[0] <= 1e-5
                        // This metadata marker requires exactly equal scales.
                        && m[3].partial_cmp(&m[0]) == Some(std::cmp::Ordering::Equal)
                        && m[1] == 0.0
                        && m[2] == 0.0
                        && m[4] == 0.0
                        && m[5] >= (1u64 << 63) as f64
                    {
                        self.metadata = MetadataRun::Font;
                        return Ok(());
                    }
                }
                Err(Error::format("Invalid PDF text matrix"))
            }
            b"T*" => {
                let tl = self.state.text.tl;
                let m = checked_text_translate(self.state.text.tlm, 0.0, -tl)?;
                self.state.text.tlm = m;
                self.state.text.tm = m;
                Ok(())
            }
            b"Tj" => {
                if args.len() != 1 {
                    return Err(Error::format("Invalid Tj arguments"));
                }
                let Object::String(s) = &args[0] else {
                    return Err(Error::format("Tj operand must be a string"));
                };
                self.op_show_text(&[TextItem::Bytes(s.as_bytes())], resources)
            }
            b"TJ" => {
                if args.len() != 1 {
                    return Err(Error::format("Invalid TJ arguments"));
                }
                let Object::Array(a) = &args[0] else {
                    return Err(Error::format("TJ operand must be an array"));
                };
                let parts: Vec<Object<'_>> = a.iter().collect();
                let items = parts
                    .iter()
                    .map(|part| match part {
                        Object::String(s) => Ok(TextItem::Bytes(s.as_bytes())),
                        Object::Number(_) => as_finite(part).map(TextItem::Adjust),
                        _ => Err(Error::format("Invalid TJ array entry")),
                    })
                    .collect::<Result<Vec<_>>>()?;
                self.op_show_text(&items, resources)
            }
            b"'" => {
                let tl = self.state.text.tl;
                let m = mul_matrix(self.state.text.tlm, [1.0, 0.0, 0.0, 1.0, 0.0, -tl]);
                self.state.text.tlm = m;
                self.state.text.tm = m;
                if args.len() != 1 {
                    return Err(Error::format("Invalid ' arguments"));
                }
                let Object::String(s) = &args[0] else {
                    return Err(Error::format("' operand must be a string"));
                };
                self.op_show_text(&[TextItem::Bytes(s.as_bytes())], resources)
            }
            b"\"" => {
                if args.len() != 3 {
                    return Err(Error::format("Invalid \" arguments"));
                }
                self.state.text.tw = as_finite(&args[0])?;
                self.state.text.tc = as_finite(&args[1])?;
                let tl = self.state.text.tl;
                let m = mul_matrix(self.state.text.tlm, [1.0, 0.0, 0.0, 1.0, 0.0, -tl]);
                self.state.text.tlm = m;
                self.state.text.tm = m;
                let Object::String(s) = &args[2] else {
                    return Err(Error::format("\" operand must be a string"));
                };
                self.op_show_text(&[TextItem::Bytes(s.as_bytes())], resources)
            }

            // --- Marked content & Optional Content (/OC) ---
            b"BMC" => {
                self.oc_stack.push(false);
                Ok(())
            }
            b"BDC" => {
                let mut hides = false;
                if args.len() >= 2
                    && let Object::Name(tag) = &args[0]
                    && tag.as_ref() == b"OC"
                    && let Object::Name(prop_name) = &args[1]
                    && let Some(props) = resources.get::<Dict<'doc>>(b"Properties")
                    && let Some(obj) = props.get::<Object<'doc>>(prop_name.as_ref())
                {
                    let id =
                        props
                            .get_raw::<Object<'doc>>(prop_name.as_ref())
                            .and_then(|m| match m {
                                MaybeRef::Ref(r) => Some(ObjectIdentifier::from(r)),
                                MaybeRef::NotRef(_) => None,
                            });
                    if !self.env.oc_state.entry_visible(&obj, id) {
                        hides = true;
                        self.oc_hidden += 1;
                    }
                }
                self.oc_stack.push(hides);
                Ok(())
            }
            b"EMC" => {
                if let Some(was_hidden) = self.oc_stack.pop()
                    && was_hidden
                {
                    self.oc_hidden = self.oc_hidden.saturating_sub(1);
                }
                Ok(())
            }
            // Marked points and the obsolete PostScript operator paint nothing.
            b"MP" | b"DP" | b"PS" => Ok(()),

            _ if in_compat => Ok(()),
            _ => Err(Error::format("Invalid PDF content operator")),
        }
    }

    // The pen uses the paint-time matrix, but path vertices keep their
    // construction matrix. Once the pen collapses no inverse can express
    // earlier points in the new coordinates. Bake them only on the first
    // transition, then keep the current path in device coordinates.
    fn preserve_path(&mut self, next: [f64; 6]) {
        if !self.path_in_device_space
            && !self.path.elements().is_empty()
            && (collapsed_pen(self.state.ctm) || collapsed_pen(next))
        {
            self.path = Affine::new(self.state.ctm) * &self.path;
            self.path_in_device_space = true;
        }
    }

    fn path_point(&self, x: f64, y: f64) -> (f64, f64) {
        if self.path_in_device_space {
            apply_matrix(self.state.ctm, x, y)
        } else {
            (x, y)
        }
    }

    fn path_matrix(&self) -> [f64; 6] {
        if self.path_in_device_space {
            IDENTITY
        } else {
            self.state.ctm
        }
    }

    /// Segments without a current point start at their own first coordinate.
    fn start_path(&mut self, x: f64, y: f64) {
        if !self.path_has_point {
            self.path.move_to(Point::new(x, y));
            self.path_has_point = true;
        }
    }

    fn set_glyph_width(&mut self, wx: f64, wy: f64) -> Result<()> {
        if !self.glyph_program || self.type3_width.is_some() || wy != 0.0 {
            return Err(Error::format("Invalid Type 3 glyph metrics"));
        }
        self.type3_width = Some(wx);
        Ok(())
    }

    fn op_save(&mut self) -> Result<()> {
        if self.stack.len() >= 150 {
            return Err(Error::limit("Graphics state stack limit exceeded"));
        }
        self.device.state(PdfDrawState::Save)?;
        // The outer state keeps its mask alive. The new one only accounts for
        // masks it sets itself.
        let saved = self.state.clone();
        self.state.soft_mask_bytes = 0;
        self.stack.push(saved);
        Ok(())
    }

    fn op_restore(&mut self) -> Result<()> {
        let Some(prev) = self.stack.pop() else {
            return Err(Error::format("Unbalanced Q operator"));
        };
        if self.state.soft_mask_bytes > 0 {
            *self.env.active_mask_bytes = self
                .env
                .active_mask_bytes
                .saturating_sub(self.state.soft_mask_bytes);
        }
        self.preserve_path(prev.ctm);
        self.state = prev;
        self.device.state(PdfDrawState::Restore)
    }

    fn op_set_color(
        &mut self,
        args: &[Object<'_>],
        is_stroke: bool,
        allow_name: bool,
    ) -> Result<()> {
        let cs = if is_stroke {
            &self.state.stroke_cs
        } else {
            &self.state.fill_cs
        };
        let (pattern_name, num_args) = if allow_name && let Some(Object::Name(n)) = args.last() {
            if !matches!(cs, ColorSpace::Pattern { .. }) {
                return Err(Error::format(
                    "Pattern name used outside Pattern color space",
                ));
            }
            (Some(n.as_ref().to_vec()), &args[..args.len() - 1])
        } else {
            (None, args)
        };
        let expected = cs.num_components();
        let mut vals = Vec::with_capacity(num_args.len());
        for obj in num_args {
            vals.push(as_finite(obj)?);
        }
        if pattern_name.is_some() {
            if vals.len() != expected {
                return Err(Error::format("Pattern color component count mismatch"));
            }
        } else if vals.len() != expected {
            return Err(Error::format("Color component count mismatch"));
        }
        if !self.uncolored_glyph {
            if pattern_name.is_none() {
                // Evaluate eagerly so invalid tint transforms fail at sc/scn and
                // repeated vector color changes charge the shared EvalBudget.
                let _ = cs.eval(&vals, self.state.rendering_intent, self.env.budget)?;
            }
            if is_stroke {
                self.state.stroke_color = vals;
                self.state.stroke_pattern = pattern_name;
            } else {
                self.state.fill_color = vals;
                self.state.fill_pattern = pattern_name;
            }
        }
        Ok(())
    }

    fn op_gs(
        &mut self,
        name: &[u8],
        resources: &Dict<'doc>,
        immediate_restore: bool,
    ) -> Result<()> {
        let states = self
            .graphics_states
            .get_or_init(|| resources.get::<Dict<'doc>>(b"ExtGState"));
        // Only a missing entry that is immediately discarded by this
        // stream's own restore can be ignored. Resolve present entries
        // normally, even if their value or reference is invalid.
        if immediate_restore
            && !name.is_empty()
            && name.len() <= 127
            && !name.contains(&0)
            && states.as_ref().map_or_else(
                || !resources.contains_key(b"ExtGState"),
                |d| !d.contains_key(name),
            )
        {
            return Ok(());
        }
        let gs_dict = states
            .as_ref()
            .and_then(|d| d.get::<Dict<'doc>>(name))
            .ok_or_else(|| Error::format("Unknown ExtGState resource"))?;

        if let Some(obj) = gs_dict.get::<Object<'_>>(b"LW")
            && !matches!(obj, Object::Null(_))
        {
            let w = as_finite(&obj)?;
            if w < 0.0 {
                return Err(Error::format("Negative ExtGState /LW"));
            }
            self.state.line_width = w;
        }
        if let Some(obj) = gs_dict.get::<Object<'_>>(b"LC")
            && !matches!(obj, Object::Null(_))
        {
            self.state.line_cap = parse_line_cap(as_finite(&obj)?)?;
        }
        if let Some(obj) = gs_dict.get::<Object<'_>>(b"LJ")
            && !matches!(obj, Object::Null(_))
        {
            self.state.line_join = parse_line_join(as_finite(&obj)?)?;
        }
        if let Some(obj) = gs_dict.get::<Object<'_>>(b"ML")
            && !matches!(obj, Object::Null(_))
        {
            let m = as_finite(&obj)?;
            if m < 1.0 {
                return Err(Error::format("Invalid ExtGState /ML"));
            }
            self.state.miter_limit = m;
        }
        if let Some(obj) = gs_dict.get::<Object<'_>>(b"D")
            && !matches!(obj, Object::Null(_))
        {
            let Object::Array(pair) = obj else {
                return Err(Error::format("Invalid ExtGState /D"));
            };
            let items: Vec<Object<'_>> = pair.iter::<Object<'_>>().collect();
            if items.len() != 2 {
                return Err(Error::format("Invalid ExtGState /D length"));
            }
            let Object::Array(da) = &items[0] else {
                return Err(Error::format("Invalid ExtGState /D array"));
            };
            let phase = as_finite(&items[1])?;
            let mut dashes = Vec::new();
            for item in da.iter::<Object<'_>>() {
                let v = as_finite(&item)?;
                if v < 0.0 {
                    return Err(Error::format("Negative ExtGState dash"));
                }
                dashes.push(v);
            }
            self.state.dashes = dashes;
            self.state.dash_phase = phase;
        }
        if let Some(obj) = gs_dict.get::<Object<'_>>(b"RI")
            && !matches!(obj, Object::Null(_))
        {
            let ri = RenderingIntent::parse_strict(&obj)?;
            if !self.uncolored_glyph {
                self.state.rendering_intent = ri;
            }
        }
        if let Some(obj) = gs_dict.get::<Object<'_>>(b"ca")
            && !matches!(obj, Object::Null(_))
        {
            let a = as_finite(&obj)?;
            if !self.uncolored_glyph {
                self.state.fill_alpha = a.clamp(0.0, 1.0);
            }
        }
        if let Some(obj) = gs_dict.get::<Object<'_>>(b"CA")
            && !matches!(obj, Object::Null(_))
        {
            let a = as_finite(&obj)?;
            if !self.uncolored_glyph {
                self.state.stroke_alpha = a.clamp(0.0, 1.0);
            }
        }
        if let Some(obj) = gs_dict.get::<Object<'_>>(b"BM")
            && !matches!(obj, Object::Null(_))
        {
            let mode = parse_blend_mode(&obj)?;
            if !self.uncolored_glyph {
                self.state.blend_mode = mode;
                self.device.blend(mode)?;
            }
        }
        if let Some(obj) = gs_dict.get::<Object<'_>>(b"AIS")
            && !matches!(obj, Object::Null(_))
        {
            let Object::Boolean(ais) = obj else {
                return Err(Error::format("Invalid ExtGState /AIS value"));
            };
            if !self.uncolored_glyph {
                self.state.alpha_is_shape = ais;
                let flags = if ais { ALPHA_CONSTANT_SHAPE } else { 0 };
                self.device.alpha_source(flags)?;
            }
        }
        if let Some(obj) = gs_dict.get::<Object<'doc>>(b"SMask")
            && !matches!(obj, Object::Null(_))
            && !self.uncolored_glyph
        {
            self.apply_soft_mask(&obj, resources)?;
        }
        if let Some(obj) = gs_dict.get::<Object<'_>>(b"Font")
            && !matches!(obj, Object::Null(_))
            && let Object::Array(a) = obj
        {
            let items: Vec<Object<'_>> = a.iter::<Object<'_>>().collect();
            if items.len() == 2
                && let Object::Number(sz) = &items[1]
                && sz.as_f64().is_finite()
            {
                self.state.text.font_size = sz.as_f64();
            }
        }
        Ok(())
    }

    fn apply_soft_mask(&mut self, obj: &Object<'doc>, resources: &Dict<'doc>) -> Result<()> {
        match obj {
            Object::Name(n) if n.as_ref() == b"None" => {
                if self.state.soft_mask_bytes > 0 {
                    *self.env.active_mask_bytes = self
                        .env
                        .active_mask_bytes
                        .saturating_sub(self.state.soft_mask_bytes);
                    self.state.soft_mask_bytes = 0;
                }
                self.state.has_soft_mask = false;
                self.device.soft_mask(None, 0, 0)
            }
            Object::Dict(sm) => {
                let Some(Object::Name(subtype)) = sm.get::<Object<'_>>(b"S") else {
                    return Err(Error::format("Missing or invalid SMask /S"));
                };
                let is_luminosity = match subtype.as_ref() {
                    b"Alpha" => false,
                    b"Luminosity" => true,
                    _ => return Err(Error::format("Unknown SMask /S subtype")),
                };
                // Resolve /G from the page xref with a fresh reference chain.
                // Reusing a mask is valid. Recursive groups are bounded by
                // the explicit nesting and aggregate pixel budgets below.
                let form = sm
                    .get_ref(b"G")
                    .and_then(|id| self.env.xref.get::<Stream<'doc>>(id.into()))
                    .ok_or_else(|| Error::format("SMask /G must be a Form XObject stream"))?;
                let form_dict = form.dict();
                let form_res = form_dict
                    .get::<Dict<'doc>>(b"Resources")
                    .unwrap_or_else(|| resources.clone());
                let Some(group) = parse_transparency_group(
                    form_dict.get::<Object<'doc>>(b"Group"),
                    &form_res,
                    GroupContext::MaskRoot,
                    GroupSpace::Rgb,
                )?
                else {
                    return Err(Error::format("SMask /G Form missing /Group"));
                };
                let effective_cs = group.space;

                // Validate /TR transfer function (optional: /Identity, null, or 1->1 PdfFunction).
                let transfer = parse_optional_tr(sm, b"TR", self.env.control)?;

                // Validate /BC backdrop color only for /Luminosity masks (ISO 32000-1 Table 144:
                // /BC is ignored when /S is /Alpha).
                let (bc_rgb, bc_inks) = if is_luminosity {
                    parse_backdrop(sm, effective_cs)?
                } else {
                    ([0.0; 3], None)
                };

                let Some((w, h)) = self.device.extent()? else {
                    return Err(Error::unsupported(
                        "Soft mask requires a bounded device extent",
                    ));
                };
                if self.env.mask_depth >= MAX_MASK_DEPTH {
                    return Err(Error::limit("Nested PDF mask exceeds budget"));
                }
                let mask_bytes = (w as usize).saturating_mul(h as usize);
                let projected = self
                    .env
                    .active_mask_bytes
                    .saturating_sub(self.state.soft_mask_bytes)
                    .saturating_add(mask_bytes);
                if projected > Limits::DEFAULT_LAYER_BUDGET {
                    return Err(Error::limit("PDF active soft masks exceed 64 MiB"));
                }

                // Render `/G` onto an offscreen PdfCanvas at the current CTM.
                let bg = if is_luminosity {
                    u32::from_be_bytes([byte(bc_rgb[0]), byte(bc_rgb[1]), byte(bc_rgb[2]), 255])
                } else {
                    0
                };
                let mut canvas = PdfCanvas::create(
                    &PdfCanvasConfig {
                        width: w,
                        height: h,
                        channels: 4,
                        background: bg,
                        mask_budget: self.device.mask_budget(),
                        layer_budget: self.device.layer_budget(),
                        work_budget: 0,
                    },
                    self.env.control,
                )?;
                // A soft mask is consumed inside its defining clip. Later
                // clips can only narrow it until the saved state is restored.
                // Restrict procedural sampling, not allocation or coverage:
                // applying the parent alpha here would clip the edges twice.
                let viewport = self.device.mask_viewport();
                canvas.mask_viewport = viewport;
                if let Some(grid) = self.state.image_grid {
                    canvas.image_origin = grid.origin;
                }
                if let Some(inks) = bc_inks {
                    begin_ink_backdrop(&mut canvas, form_dict, self.state.ctm, (w, h), inks)?;
                }
                let prior_bytes = std::mem::replace(self.env.active_mask_bytes, projected);
                self.env.mask_depth += 1;
                let render_res = {
                    let mut child = StreamRunner::new(
                        PageTarget::Device(&mut canvas),
                        self.env,
                        self.state.ctm,
                        self.state.ctm,
                        GroupSpace::Rgb,
                        false,
                        None,
                    );
                    child.state.image_grid = self.state.image_grid;
                    child.render_form_xobject(&form, resources, true)
                };
                self.env.mask_depth -= 1;
                *self.env.active_mask_bytes = prior_bytes;
                render_res?;
                if bc_inks.is_some() {
                    canvas.end_layer(true)?;
                }
                let work_spent = canvas.work_used();
                let bmp = canvas.take()?;
                self.device.charge_work(work_spent)?;

                // A transfer on alpha only sees byte values. Cache just
                // those actually encountered: a function may be undefined
                // on unused inputs. Luminosity uses continuous values.
                let sample_cost = (1usize + 8 * usize::from(is_luminosity)).saturating_add(
                    transfer
                        .as_ref()
                        .map_or(0, super::function::PdfFunction::sample_cost),
                );
                let mut alpha_transfer = [None; 256];
                // Keep the device-sized mask and its allocation accounting.
                // Only the rectangle sampled by the parent can contribute
                // to the page. Outside it, avoid luminosity and transfer
                // evaluations, including functions undefined at zero.
                let [left, top, right, bottom] = viewport.unwrap_or([0, 0, w, h]);
                let right = right.min(w) as usize;
                let left = (left as usize).min(right);
                let bottom = bottom.min(h);
                let top = top.min(bottom);
                let pixels = bmp.pixels.as_chunks::<4>().0;
                let active = (right - left) * (bottom - top) as usize;
                self.device.charge_work(mask_bytes - active)?;
                let mut mask = vec![0; mask_bytes];
                for y in top..bottom {
                    check_cancelled(self.env.control)?;
                    let start = y as usize * w as usize;
                    let range = start + left..start + right;
                    let row = &pixels[range.clone()];
                    self.device
                        .charge_work(row.len().saturating_mul(sample_cost))?;
                    if transfer.is_none() {
                        if y != top {
                            let previous = range.start - w as usize..range.end - w as usize;
                            if row == &pixels[previous.clone()] {
                                mask.copy_within(previous, range.start);
                                continue;
                            }
                        }
                        if !is_luminosity {
                            for (value, px) in mask[range].iter_mut().zip(row) {
                                *value = px[3];
                            }
                            continue;
                        }
                        if let Some(&first) = row.first()
                            && row.iter().all(|&p| p == first)
                        {
                            // The canvas has already composited the backdrop.
                            // Uniform gradients need just one luminance per row.
                            mask[range].fill(byte(mask_luminance(first, bc_rgb)));
                            continue;
                        }
                    }
                    for (value, px) in mask[range].iter_mut().zip(row) {
                        if !is_luminosity {
                            let alpha = px[3];
                            if let Some(tr) = &transfer {
                                let entry = &mut alpha_transfer[usize::from(alpha)];
                                if entry.is_none() {
                                    let mut out = [0.0];
                                    tr.eval(
                                        &[f64::from(alpha) / 255.0],
                                        &mut out,
                                        self.env.budget,
                                    )?;
                                    *entry = Some(byte(out[0].clamp(0.0, 1.0)));
                                }
                                *value = entry.unwrap();
                            } else {
                                *value = alpha;
                            }
                            continue;
                        }
                        let mut val = mask_luminance(*px, bc_rgb);
                        if let Some(tr) = &transfer {
                            let mut out = [0.0];
                            tr.eval(&[val], &mut out, self.env.budget)?;
                            val = out[0].clamp(0.0, 1.0);
                        }
                        *value = byte(val);
                    }
                }

                // Update aggregate active mask byte tracking.
                *self.env.active_mask_bytes = projected;
                self.state.soft_mask_bytes = mask_bytes;
                self.state.has_soft_mask = true;
                match &mut self.device {
                    PageTarget::Cached(canvas, _) => {
                        canvas.install_soft_mask(Some(mask.into()), w, h)
                    }
                    PageTarget::Device(device) => device.soft_mask(Some(&mask), w, h),
                }
            }
            _ => Err(Error::format("Invalid ExtGState /SMask value")),
        }
    }

    fn eval_paint_color(&mut self, is_stroke: bool) -> Result<EvaluatedColor> {
        let (cs, comps) = if is_stroke {
            (&self.state.stroke_cs, &self.state.stroke_color)
        } else {
            (&self.state.fill_cs, &self.state.fill_color)
        };
        if matches!(cs, ColorSpace::Pattern { .. }) {
            return Err(Error::format("Missing PDF pattern selection"));
        }
        let mut c = cs.eval(comps, self.state.rendering_intent, self.env.budget)?;
        if self.group_cs == GroupSpace::Gray && !c.is_none {
            c = EvaluatedColor::from_rgb([rgb_to_gray_srgb(c.rgb); 3]);
        }
        Ok(c)
    }

    fn current_path_style(
        &mut self,
        flags: u32,
        rule: PdfFillRule,
    ) -> Result<Option<(PdfPathStyle, Option<Inks>)>> {
        let mut eff_flags = flags;
        let fill_eval = if eff_flags & DRAW_FILL != 0 {
            let c = self.eval_paint_color(false)?;
            if c.is_none {
                eff_flags &= !DRAW_FILL;
            }
            c
        } else {
            EvaluatedColor::from_rgb([0.0; 3])
        };
        let stroke_eval = if eff_flags & DRAW_STROKE != 0 {
            let c = self.eval_paint_color(true)?;
            if c.is_none {
                eff_flags &= !DRAW_STROKE;
            }
            c
        } else {
            EvaluatedColor::from_rgb([0.0; 3])
        };
        if eff_flags == 0 {
            return Ok(None);
        }
        let style = PdfPathStyle {
            fill: fill_eval.to_rgba_u32(self.state.fill_alpha),
            stroke: stroke_eval.to_rgba_u32(self.state.stroke_alpha),
            flags: eff_flags,
            rule,
            line: PdfPathStroke {
                width: self.state.line_width,
                miter_limit: self.state.miter_limit,
                cap: self.state.line_cap,
                join: self.state.line_join,
            },
            dashes: self.state.dashes.clone(),
            dash_phase: self.state.dash_phase,
            // Paths reach the device already transformed, the pen does not.
            stroke_matrix: (eff_flags & DRAW_STROKE != 0).then_some(self.state.ctm),
        };
        let native = fill_eval.cmyk.is_some() || stroke_eval.cmyk.is_some();
        let inks = (native && self.device.wants_path_inks()).then(|| {
            let ink = |color: &EvaluatedColor| {
                let [r, g, b] = color.rgb;
                color
                    .cmyk
                    .unwrap_or_else(|| convert_space([r, g, b, 0.0], GROUP_RGB, GROUP_CMYK))
            };
            (ink(&fill_eval), ink(&stroke_eval))
        });
        Ok(Some((style, inks)))
    }

    /// Paint a user-space path. Devices receive device coordinates, so the
    /// element does not depend on later changes of the CTM.
    fn paint_path(&mut self, path: &BezPath, flags: u32, rule: PdfFillRule) -> Result<()> {
        if let Some((mut style, inks)) = self.current_path_style(flags, rule)? {
            let [a, b, c, d, ..] = self.state.ctm;
            if flags & DRAW_STROKE != 0 && a * d - b * c == 0. {
                return Err(Error::argument("Singular PDF stroke transform"));
            }
            if self.path_in_device_space {
                fit_stroke_units(path, &mut style)?;
                self.device.path(path, IDENTITY, &style, inks)?;
            } else if self.annotation_pen {
                style.stroke_matrix = None;
                self.device.path(path, self.state.ctm, &style, inks)?;
            } else {
                // Keep thin rules legible on the display bitmap. Only use a device
                // hairline when even the widest direction of the transformed pen is
                // subpixel. Leave text outlines, dash lengths, pattern cells and
                // vector sinks alone.
                if self.device.raster_text()
                    && style.flags & DRAW_STROKE != 0
                    && style.line.width > 0.0
                {
                    let max_scale = f64::midpoint((a + d).hypot(b - c), (a - d).hypot(b + c));
                    if style.line.width * max_scale < 1.0 {
                        style.line.width = 0.0;
                    }
                }
                let path = Affine::new(self.state.ctm) * path;
                fit_stroke_units(&path, &mut style)?;
                self.device.path(&path, IDENTITY, &style, inks)?;
            }
        }
        Ok(())
    }

    fn op_paint_path(
        &mut self,
        flags: u32,
        rule: PdfFillRule,
        close: bool,
        resources: &Dict<'doc>,
    ) -> Result<()> {
        let mut path = std::mem::take(&mut self.path);
        self.path_has_point = false;
        let clip_rule = self.pending_clip.take();

        if close && !path.elements().is_empty() {
            path.close_path();
        }
        // A zero linear part collapses the entire pen to a point.
        // A rank-one matrix is still a singular stroke error. Retain a
        // separate fill and the pending clip in either paint mode.
        let flags = if collapsed_pen(self.state.ctm) {
            flags & !DRAW_STROKE
        } else {
            flags
        };
        let has_fill_pat = flags & DRAW_FILL != 0 && self.state.fill_pattern.is_some();
        let has_stroke_pat = flags & DRAW_STROKE != 0 && self.state.stroke_pattern.is_some();

        if flags != 0 && !path.elements().is_empty() && self.oc_hidden == 0 {
            if has_fill_pat || has_stroke_pat {
                // Paint fill and stroke separately when patterns are active.
                if flags & DRAW_FILL != 0 {
                    if let Some(pat_name) = self.state.fill_pattern.clone() {
                        self.paint_pattern_path(
                            &pat_name,
                            &path,
                            rule,
                            false,
                            self.state.fill_alpha,
                            resources,
                        )?;
                    } else {
                        self.paint_path(&path, DRAW_FILL, rule)?;
                    }
                }
                if flags & DRAW_STROKE != 0 {
                    if let Some(pat_name) = self.state.stroke_pattern.clone() {
                        self.paint_pattern_path(
                            &pat_name,
                            &path,
                            PdfFillRule::NonZero,
                            true,
                            self.state.stroke_alpha,
                            resources,
                        )?;
                    } else {
                        self.paint_path(&path, DRAW_STROKE, PdfFillRule::NonZero)?;
                    }
                }
            } else {
                self.paint_path(&path, flags, rule)?;
            }
        }

        if let Some(crule) = clip_rule {
            let matrix = self.path_matrix();
            self.device.clip(&path, matrix, crule, false)?;
        }
        self.path_in_device_space = false;
        Ok(())
    }

    fn op_shading(&mut self, name: &[u8], resources: &Dict<'doc>) -> Result<()> {
        if self.oc_hidden > 0 {
            return Ok(());
        }
        let sh_obj = resources
            .get::<Dict<'doc>>(b"Shading")
            .and_then(|d| d.get::<Object<'doc>>(name))
            .ok_or_else(|| Error::format("Unknown Shading resource"))?;
        let shading = PdfShading::from_object(
            &sh_obj,
            resources,
            self.state.rendering_intent,
            self.env.budget,
            self.env.control,
        )?;
        let gray = self.group_cs == GroupSpace::Gray;
        let mut sampler = shading.sampler(
            self.state.ctm,
            gray,
            false,
            self.device.image_space(),
            self.env.budget,
        )?;
        if self.env.native_reader {
            sampler.prepare_gradient(
                self.device.image_space(),
                &sh_obj,
                resources,
                &mut self.env.gradients,
            )?;
        }
        self.device
            .paint(&mut sampler, self.state.ctm, self.state.fill_alpha)
    }

    fn paint_pattern_path(
        &mut self,
        pat_name: &[u8],
        path: &BezPath,
        rule: PdfFillRule,
        is_stroke: bool,
        alpha: f64,
        resources: &Dict<'doc>,
    ) -> Result<()> {
        let Some(pat_dict) = resources.get::<Dict<'doc>>(b"Pattern") else {
            return Err(Error::format("Unknown Pattern resource"));
        };
        let pat_id = pat_dict
            .get_raw::<Object<'doc>>(pat_name)
            .and_then(|m| match m {
                MaybeRef::Ref(r) => Some(ObjectIdentifier::from(r)),
                MaybeRef::NotRef(_) => None,
            });
        let Some(pat_obj) = pat_dict.get::<Object<'doc>>(pat_name) else {
            return Err(Error::format("Unknown Pattern resource"));
        };
        if let Some(id) = pat_id
            && !self.env.visiting_patterns.insert(id)
        {
            return Err(Error::format("Cyclic PDF Pattern reference"));
        }
        if self.env.pattern_depth >= MAX_PATTERN_DEPTH {
            if let Some(id) = pat_id {
                self.env.visiting_patterns.remove(&id);
            }
            return Err(Error::limit("PDF Pattern nesting limit exceeded"));
        }
        self.env.pattern_depth += 1;
        let run_res = self.paint_pattern_inner(&pat_obj, path, rule, is_stroke, alpha, resources);
        self.env.pattern_depth -= 1;
        if let Some(id) = pat_id {
            self.env.visiting_patterns.remove(&id);
        }
        run_res
    }

    fn paint_pattern_inner(
        &mut self,
        pat_obj: &Object<'doc>,
        path: &BezPath,
        rule: PdfFillRule,
        is_stroke: bool,
        alpha: f64,
        resources: &Dict<'doc>,
    ) -> Result<()> {
        let (dict, stream) = match pat_obj {
            Object::Dict(d) => (d, None),
            Object::Stream(s) => (s.dict(), Some(s)),
            _ => return Err(Error::format("Invalid Pattern object")),
        };
        let ptype = dict
            .get::<i32>(b"PatternType")
            .ok_or_else(|| Error::format("Missing PatternType"))?;
        let pat_matrix = parse_optional_matrix(dict, b"Matrix")?;
        let pat_ctm = mul_matrix(self.initial_ctm, pat_matrix);

        // Clip to the fill path or stroked outline before painting the pattern.
        let clip_path = if is_stroke {
            let style = PdfPathStyle {
                line: PdfPathStroke {
                    width: self.state.line_width,
                    miter_limit: self.state.miter_limit,
                    cap: self.state.line_cap,
                    join: self.state.line_join,
                },
                dashes: self.state.dashes.clone(),
                dash_phase: self.state.dash_phase,
                stroke_matrix: self.path_in_device_space.then_some(self.state.ctm),
                ..Default::default()
            };
            raster::stroke_outline(path, self.path_matrix(), &style)?
        } else {
            path.clone()
        };
        let clip_mat = if is_stroke {
            IDENTITY
        } else {
            self.path_matrix()
        };
        let clip_rule = if is_stroke {
            PdfFillRule::NonZero
        } else {
            rule
        };

        self.device.state(PdfDrawState::Save)?;
        let res = (|| -> Result<()> {
            self.device.clip(&clip_path, clip_mat, clip_rule, false)?;
            match ptype {
                2 => {
                    // Shading pattern.
                    let sh_obj = dict
                        .get::<Object<'doc>>(b"Shading")
                        .ok_or_else(|| Error::format("Shading pattern missing /Shading"))?;
                    let shading = PdfShading::from_object(
                        &sh_obj,
                        resources,
                        self.state.rendering_intent,
                        self.env.budget,
                        self.env.control,
                    )?;
                    let gray = self.group_cs == GroupSpace::Gray;
                    let mut sampler = shading.sampler(
                        pat_ctm,
                        gray,
                        true,
                        self.device.image_space(),
                        self.env.budget,
                    )?;
                    if self.env.native_reader {
                        sampler.prepare_gradient(
                            self.device.image_space(),
                            &sh_obj,
                            resources,
                            &mut self.env.gradients,
                        )?;
                    }
                    self.device.paint(&mut sampler, pat_ctm, alpha)
                }
                1 => {
                    // Tiling pattern: rasterize one clipped cell in pattern space and
                    // sample repetitions through the device's procedural paint path.
                    let s =
                        stream.ok_or_else(|| Error::format("Tiling pattern must be a stream"))?;
                    if pat_ctm.iter().any(|v| !v.is_finite() || v.abs() > 1e7) {
                        return Err(Error::limit("PDF pattern transform exceeds budget"));
                    }
                    if pat_ctm[0] * pat_ctm[3] - pat_ctm[1] * pat_ctm[2] == 0.0 {
                        return Ok(());
                    }
                    let base_cs = if is_stroke {
                        match &self.state.stroke_cs {
                            ColorSpace::Pattern { base } => base.as_deref(),
                            _ => None,
                        }
                    } else {
                        match &self.state.fill_cs {
                            ColorSpace::Pattern { base } => base.as_deref(),
                            _ => None,
                        }
                    };
                    let paint_type = dict
                        .get::<i32>(b"PaintType")
                        .ok_or_else(|| Error::format("Missing tiling pattern PaintType"))?;
                    let expected_paint_type = if base_cs.is_some() { 2 } else { 1 };
                    if paint_type != expected_paint_type {
                        return Err(Error::format("Invalid tiling pattern PaintType"));
                    }
                    if let Some(tiling_obj) = dict.get::<Object<'_>>(b"TilingType")
                        && !matches!(tiling_obj, Object::Null(_))
                    {
                        let Object::Number(n) = tiling_obj else {
                            return Err(Error::format("Invalid tiling pattern TilingType"));
                        };
                        let v = n.as_f64();
                        if !v.is_finite() || v.fract() != 0.0 || !matches!(v as i64, 1..=3) {
                            return Err(Error::format("Invalid tiling pattern TilingType"));
                        }
                    }
                    let bbox = parse_required_rect(dict, b"BBox")?;
                    let tile_x = bbox[0];
                    let tile_y = bbox[1];
                    let tile_w = bbox[2] - bbox[0];
                    let tile_h = bbox[3] - bbox[1];
                    let xstep = dict
                        .get::<f64>(b"XStep")
                        .filter(|v| v.is_finite() && *v != 0.0)
                        .ok_or_else(|| Error::format("Invalid tiling pattern XStep"))?
                        .abs();
                    let ystep = dict
                        .get::<f64>(b"YStep")
                        .filter(|v| v.is_finite() && *v != 0.0)
                        .ok_or_else(|| Error::format("Invalid tiling pattern YStep"))?
                        .abs();
                    if tile_w == 0.0 || tile_h == 0.0 {
                        return Ok(());
                    }
                    let pat_res = dict
                        .get::<Dict<'doc>>(b"Resources")
                        .unwrap_or_else(|| resources.clone());
                    let tint = if let Some(cs) = base_cs {
                        let comps = if is_stroke {
                            &self.state.stroke_color
                        } else {
                            &self.state.fill_color
                        };
                        let eval = cs.eval(comps, self.state.rendering_intent, self.env.budget)?;
                        if eval.is_none {
                            return Ok(());
                        }
                        Some(eval.rgb)
                    } else {
                        None
                    };
                    let nx_f = (tile_w / xstep).ceil();
                    let ny_f = (tile_h / ystep).ceil();
                    if !nx_f.is_finite() || !ny_f.is_finite() {
                        return Err(Error::limit("PDF tiling pattern overlap exceeds 256 cells"));
                    }
                    let cell_w = (tile_w * pat_ctm[0].hypot(pat_ctm[1]))
                        .ceil()
                        .clamp(1.0, 2048.0) as u32;
                    let cell_h = (tile_h * pat_ctm[2].hypot(pat_ctm[3]))
                        .ceil()
                        .clamp(1.0, 2048.0) as u32;
                    let cell_bytes = (cell_w as usize)
                        .saturating_mul(cell_h as usize)
                        .saturating_mul(4);
                    if cell_bytes.saturating_add(self.env.active_tile_bytes) > 32 * 1024 * 1024 {
                        return Err(Error::limit("PDF tiling pattern cell budget exceeded"));
                    }
                    self.device.charge_work(cell_bytes)?;
                    let data = decode_content_stream(s, false, self.env.control)?;
                    self.device.charge_work(data.len())?;
                    let sx = f64::from(cell_w) / tile_w;
                    let sy = f64::from(cell_h) / tile_h;
                    let local = [sx, 0.0, 0.0, sy, -tile_x * sx, -tile_y * sy];
                    if local.iter().any(|v| !v.is_finite() || v.abs() > 1e7) {
                        return Err(Error::limit("PDF tiling cell transform exceeds budget"));
                    }
                    let mut cell_canvas = PdfCanvas::create(
                        &PdfCanvasConfig {
                            width: cell_w,
                            height: cell_h,
                            channels: 4,
                            background: 0,
                            mask_budget: self.device.mask_budget(),
                            layer_budget: self.device.layer_budget(),
                            work_budget: 0,
                        },
                        self.env.control,
                    )?;
                    cell_canvas.begin_group(1.0, PdfBlendMode::Normal, GROUP_ISOLATED)?;
                    self.env.active_tile_bytes += cell_bytes;
                    let cell_res = {
                        let mut sub = StreamRunner::new(
                            PageTarget::Device(&mut cell_canvas),
                            self.env,
                            local,
                            local,
                            GroupSpace::Rgb,
                            paint_type == 2,
                            None,
                        );
                        let r = sub.execute(&data, &pat_res, false);
                        let u = sub.unwind_all(r.is_ok());
                        r.and(u)
                    };
                    self.env.active_tile_bytes -= cell_bytes;
                    let end_res = cell_canvas.end_layer(cell_res.is_ok());
                    cell_res?;
                    end_res?;
                    let work_spent = cell_canvas.work_used();
                    let cell = cell_canvas.take()?;
                    self.device.charge_work(work_spent)?;

                    let sparse = nx_f * ny_f >= 8.0 && nx_f * ny_f <= 256.0 && cell_bytes <= 65_536;
                    let (nx, ny, live_nx, live_ny) = if nx_f * ny_f > 256.0 || sparse {
                        let mut vis_w = 0u32;
                        let mut vis_h = 0u32;
                        for y in 0..cell.height {
                            let row = &cell.pixels[y as usize * cell.stride as usize..];
                            for x in 0..cell.width {
                                if row[x as usize * 4 + 3] != 0 {
                                    vis_w = vis_w.max(x + 1);
                                    vis_h = y + 1;
                                }
                            }
                        }
                        if sparse {
                            let nx = nx_f as u32;
                            let ny = ny_f as u32;
                            let lnx = contributing_copies(nx, xstep, tile_w, cell.width, vis_w);
                            let lny = contributing_copies(ny, ystep, tile_h, cell.height, vis_h);
                            (nx, ny, lnx, lny)
                        } else {
                            let mut trimmed_nx = nx_f;
                            let mut trimmed_ny = ny_f;
                            if vis_w > 0 && vis_h > 0 {
                                trimmed_nx = trimmed_nx.min(
                                    1.0 + (tile_w * f64::from(vis_w)
                                        / f64::from(cell.width)
                                        / xstep)
                                        .floor(),
                                );
                                trimmed_ny = trimmed_ny.min(
                                    1.0 + (tile_h * f64::from(vis_h)
                                        / f64::from(cell.height)
                                        / ystep)
                                        .floor(),
                                );
                            }
                            if trimmed_nx * trimmed_ny > 256.0 {
                                return Err(Error::limit(
                                    "PDF tiling pattern overlap exceeds 256 cells",
                                ));
                            }
                            let nx = trimmed_nx as u32;
                            let ny = trimmed_ny as u32;
                            (nx, ny, nx, ny)
                        }
                    } else {
                        let nx = nx_f as u32;
                        let ny = ny_f as u32;
                        (nx, ny, nx, ny)
                    };
                    let mut sampler = TilePaintSource {
                        cell,
                        x: tile_x,
                        y: tile_y,
                        width: tile_w,
                        height: tile_h,
                        dx: xstep,
                        dy: ystep,
                        live_nx,
                        live_ny,
                        tint,
                        gray: self.group_cs == GroupSpace::Gray,
                        cell_cost: (nx as usize).saturating_mul(ny as usize),
                        work_units: 0,
                    };
                    self.device.paint(&mut sampler, pat_ctm, alpha)?;
                    self.device.charge_work(sampler.work_units)
                }
                _ => Err(Error::unsupported("Unsupported PDF PatternType")),
            }
        })();
        let restore = self.device.state(PdfDrawState::Restore);
        res?;
        restore
    }

    fn op_do(&mut self, name: &[u8], resources: &Dict<'doc>) -> Result<()> {
        let obj_id = xobject_reference(self.env.xref, resources, name);
        let Some(stream) = obj_id.and_then(|id| self.env.xref.get::<Stream<'doc>>(id)) else {
            return Err(Error::format("Unknown or invalid XObject"));
        };
        if let Some(oc_obj) = stream.dict().get::<Object<'doc>>(b"OC") {
            let oc_id = stream
                .dict()
                .get_raw::<Object<'doc>>(b"OC")
                .and_then(|m| match m {
                    MaybeRef::Ref(r) => Some(ObjectIdentifier::from(r)),
                    MaybeRef::NotRef(_) => None,
                });
            if !self.env.oc_state.entry_visible(&oc_obj, oc_id) {
                return Ok(());
            }
        }
        if self.oc_hidden > 0 {
            return Ok(());
        }
        let subtype = stream
            .dict()
            .get::<Name<'_>>(b"Subtype")
            .ok_or_else(|| Error::format("XObject missing /Subtype"))?;
        match subtype.as_ref() {
            b"Image" => self.paint_image_stream(&stream, false, resources),
            b"Form" => {
                if let Some(id) = obj_id
                    && !self.env.visiting_forms.insert(id)
                {
                    return Err(Error::format("Cyclic Form XObject reference"));
                }
                let res = self.render_form_xobject(&stream, resources, false);
                if let Some(id) = obj_id {
                    self.env.visiting_forms.remove(&id);
                }
                res
            }
            b"PS" => Ok(()),
            _ => Err(Error::format("Unknown XObject /Subtype")),
        }
    }

    fn image_intersects_viewport(&self) -> Result<bool> {
        let Some((w, h)) = self.device.extent()? else {
            return Ok(true);
        };
        let pts = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)]
            .map(|(x, y)| apply_matrix(self.state.ctm, x, y));
        let min_x = pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
        let max_x = pts.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
        let min_y = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
        let max_y = pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
        Ok(max_x > 0.0 && min_x < f64::from(w) && max_y > 0.0 && min_y < f64::from(h))
    }

    fn paint_inline_image(
        &mut self,
        parsed: &inline::ParsedInline,
        resources: &Dict<'doc>,
    ) -> Result<()> {
        let stream = parsed
            .as_stream()
            .ok_or_else(|| Error::format("Malformed parsed inline image stream"))?;
        if self.oc_hidden > 0 {
            return Ok(());
        }
        self.paint_image_stream(&stream, true, resources)
    }

    fn paint_image_stream(
        &mut self,
        stream: &Stream<'_>,
        inline: bool,
        resources: &Dict<'_>,
    ) -> Result<()> {
        if !self.device.wants_images() || (!inline && !self.image_intersects_viewport()?) {
            return Ok(());
        }
        // Charge source image decode work against the device work budget.
        let dict = stream.dict();
        let w = dict
            .get::<u32>(b"Width")
            .or_else(|| inline.then(|| dict.get::<u32>(b"W")).flatten())
            .unwrap_or(0) as usize;
        let h = dict
            .get::<u32>(b"Height")
            .or_else(|| inline.then(|| dict.get::<u32>(b"H")).flatten())
            .unwrap_or(0) as usize;
        if w > 0 && h > 0 {
            self.device.charge_work(w.saturating_mul(h))?;
        }
        let stencil = self.eval_paint_color(false)?;
        let [a, b, c, d, ..] = self.state.ctm;
        // PDF image space starts at the bottom, bitmap rows at the top.
        let transform = self
            .state
            .image_grid
            .map_or(self.state.ctm, |grid| grid.matrix);
        let img_matrix = mul_matrix(transform, [1.0, 0.0, 0.0, -1.0, 0.0, 1.0]);
        let size = [a.hypot(b), c.hypot(d)];
        let inks = self.device.image_space() == GROUP_CMYK;
        let raster = self.device.accepts_reduced_masks();
        let target = ImageTarget {
            matrix: img_matrix,
            inks,
            gray: self.group_cs == GroupSpace::Gray,
            stencil,
            intent: self.state.rendering_intent,
            uncolored: self.uncolored_glyph,
            size,
            tile: self.env.tile.is_some(),
            native_reader: self.env.native_reader,
            display_preview: raster && !inks && size.iter().all(|&edge| edge <= 1024.),
            reduce_masks: !inline && raster,
        };
        let (budget, control) = (&mut *self.env.budget, self.env.control);
        if !inline
            && let PageTarget::Cached(canvas, cache) = &mut self.device
            && let Some(rgb) = image::reusable_rgb(stream, resources, &target, w, h)
            && !(rgb.mask.is_some() && self.state.has_soft_mask)
            && canvas.cached_image(cache, rgb, img_matrix, self.state.fill_alpha, || {
                image::decode_repeated(stream, resources, target, budget, control)
            })?
        {
            return Ok(());
        }
        let decoded = if inline {
            image::decode(stream, true, resources, target, budget, control)?.map(Arc::new)
        } else {
            image::decode_repeated(stream, resources, target, budget, control)?
        };
        let Some(decoded) = decoded else {
            return Ok(());
        };
        let base_flags = if self.state.alpha_is_shape {
            ALPHA_CONSTANT_SHAPE
        } else {
            0
        };
        // ISO 32000-1 Section 11.6.5.3: an image XObject's own /SMask or /Mask
        // replaces any soft mask currently in the graphics state for this image.
        let is_stencil = dict
            .get::<bool>(b"ImageMask")
            .or_else(|| inline.then(|| dict.get::<bool>(b"IM")).flatten())
            .unwrap_or(false);
        let has_own_mask =
            !is_stencil && (dict.contains_key(b"SMask") || dict.contains_key(b"Mask"));
        let overrides_smask = self.state.has_soft_mask && has_own_mask;
        if overrides_smask {
            self.device.state(PdfDrawState::Save)?;
            self.device.soft_mask(None, 0, 0)?;
        }
        if decoded.shaped {
            self.device.alpha_source(base_flags | ALPHA_IMAGE_SHAPE)?;
        }
        let res = self.device.image(
            &decoded.layer,
            decoded.inks.as_ref(),
            decoded.scan_matrix.unwrap_or(img_matrix),
            self.state.fill_alpha,
        );
        if decoded.shaped {
            let _ = self.device.alpha_source(base_flags);
        }
        if overrides_smask {
            let restore = self.device.state(PdfDrawState::Restore);
            res?;
            return restore;
        }
        res
    }

    fn render_form_xobject(
        &mut self,
        stream: &Stream<'doc>,
        parent_resources: &Dict<'doc>,
        is_smask_root: bool,
    ) -> Result<()> {
        if self.env.form_depth >= MAX_FORM_DEPTH {
            return Err(Error::limit("Form XObject nesting limit exceeded"));
        }
        let dict = stream.dict();
        let bbox = parse_required_rect(dict, b"BBox")?;
        let form_matrix = parse_optional_matrix(dict, b"Matrix")?;
        let form_res = dict
            .get::<Dict<'doc>>(b"Resources")
            .unwrap_or_else(|| parent_resources.clone());
        check_cancelled(self.env.control)?;
        let data = if self.env.native_reader && empty_flate_form(stream) {
            Vec::new()
        } else {
            decode_content_stream(stream, false, self.env.control)?
        };

        // Check if Form XObject defines a Transparency Group.
        let group_ctx = if is_smask_root {
            GroupContext::MaskRoot
        } else {
            GroupContext::Form
        };
        let group_info = parse_transparency_group(
            dict.get::<Object<'doc>>(b"Group"),
            &form_res,
            group_ctx,
            self.group_cs,
        )?;

        let new_ctm = mul_matrix(self.state.ctm, form_matrix);
        let mut bbox_path = BezPath::new();
        bbox_path.move_to((bbox[0], bbox[1]));
        bbox_path.line_to((bbox[2], bbox[1]));
        bbox_path.line_to((bbox[2], bbox[3]));
        bbox_path.line_to((bbox[0], bbox[3]));
        bbox_path.close_path();

        self.env.form_depth += 1;
        let result = if let Some(group) = group_info {
            let opacity = if is_smask_root {
                1.0
            } else {
                self.state.fill_alpha
            };
            let mode = if is_smask_root {
                PdfBlendMode::Normal
            } else {
                self.state.blend_mode
            };

            // Save, clip to Form BBox BEFORE begin_group so the group's offscreen
            // buffer region is tightly bounded by BBox (and outer clip)!
            self.device.state(PdfDrawState::Save)?;
            let outer_res = (|| -> Result<()> {
                self.device
                    .clip(&bbox_path, new_ctm, PdfFillRule::NonZero, false)?;
                self.device.begin_group(opacity, mode, group.flags)?;
                let mut child_state = self.state.clone();
                child_state.ctm = new_ctm;
                child_state.image_grid = self.state.image_grid.map(|grid| grid.concat(form_matrix));
                child_state.fill_alpha = 1.0;
                child_state.stroke_alpha = 1.0;
                child_state.blend_mode = PdfBlendMode::Normal;
                child_state.alpha_is_shape = false;
                child_state.has_soft_mask = false;
                child_state.soft_mask_bytes = 0;
                child_state.text = TextState::default();
                let mut sub = StreamRunner::new(
                    self.device.reborrow(),
                    self.env,
                    new_ctm,
                    new_ctm,
                    group.space,
                    self.uncolored_glyph,
                    Some(child_state),
                );
                sub.form_bounds = Some((bbox, new_ctm));
                let exec_res = sub.execute(&data, &form_res, true);
                let unwind_res = sub.unwind_all(exec_res.is_ok());
                let combined = exec_res.and(unwind_res);
                let end_res = self.device.end_layer(combined.is_ok());
                combined?;
                end_res
            })();
            let restore_res = self.device.state(PdfDrawState::Restore);
            outer_res?;
            restore_res
        } else {
            // Ordinary non-group Form XObject inherits graphics state and soft mask.
            self.device.state(PdfDrawState::Save)?;
            let outer_res = (|| -> Result<()> {
                self.device
                    .clip(&bbox_path, new_ctm, PdfFillRule::NonZero, false)?;
                let mut child_state = self.state.clone();
                child_state.ctm = new_ctm;
                child_state.image_grid = self.state.image_grid.map(|grid| grid.concat(form_matrix));
                child_state.soft_mask_bytes = 0;
                child_state.text = TextState::default();
                let mut sub = StreamRunner::new(
                    self.device.reborrow(),
                    self.env,
                    new_ctm,
                    new_ctm,
                    self.group_cs,
                    self.uncolored_glyph,
                    Some(child_state),
                );
                sub.form_bounds = Some((bbox, new_ctm));
                sub.annotation_pen = self.annotation_pen && sub.env.form_depth == 1;
                let exec_res = sub.execute(&data, &form_res, false);
                let unwind_res = sub.unwind_all(exec_res.is_ok());
                exec_res.and(unwind_res)
            })();
            let restore_res = self.device.state(PdfDrawState::Restore);
            outer_res?;
            restore_res
        };
        self.env.form_depth -= 1;
        result
    }

    // -----------------------------------------------------------------------
    // Text rendering (Type 3 native + Outline fonts via hayro-interpret)
    // -----------------------------------------------------------------------

    fn op_show_text(&mut self, items: &[TextItem<'_>], resources: &Dict<'doc>) -> Result<()> {
        let Some(font_name) = self.state.text.font_name.clone() else {
            return Err(Error::format("Text shown without an active font"));
        };
        let font = self.stream_font(&font_name, resources)?;
        if font.type3 {
            return self.show_type3_text(&font.dict, font.id, items, resources);
        }

        // A damaged embedded program is an error, never replaced by a fallback.
        self.validate_outline_font(&font.dict, font.id)?;
        self.show_outline_text(&font_name, &font, items, resources)
    }

    fn stream_font(&mut self, name: &[u8], resources: &Dict<'doc>) -> Result<Rc<StreamFont<'doc>>> {
        if let Some(font) = self.fonts.get(name) {
            return Ok(font.clone());
        }
        let fonts_dict = resources
            .get::<Dict<'doc>>(b"Font")
            .ok_or_else(|| Error::format("Missing Font resources"))?;
        let id = fonts_dict
            .get_raw::<Object<'doc>>(name)
            .and_then(|m| match m {
                MaybeRef::Ref(r) => Some(ObjectIdentifier::from(r)),
                MaybeRef::NotRef(_) => None,
            });
        let dict = fonts_dict
            .get::<Dict<'doc>>(name)
            .ok_or_else(|| Error::format("Unknown PDF font resource"))?;
        let font = Rc::new(StreamFont::read(dict, id));
        self.fonts.insert(name.to_vec(), font.clone());
        Ok(font)
    }

    fn validate_outline_font(
        &mut self,
        font_dict: &Dict<'doc>,
        font_id: Option<ObjectIdentifier>,
    ) -> Result<()> {
        if let Some(id) = font_id
            && let Some(cached) = self.env.font_checks.get(&id)
        {
            return cached.clone();
        }
        let shared = font_id.zip(self.env.known_checks);
        let check = if let Some(known) = shared.and_then(|(id, checks)| checks.get(id)) {
            known
        } else {
            let check = validate_font_dict(font_dict, self.env.native_reader);
            if let Some((id, checks)) = shared {
                checks.insert(id, check.clone());
            }
            check
        };
        if let Some(id) = font_id {
            self.env.font_checks.insert(id, check.clone());
        }
        check
    }

    fn show_type3_text(
        &mut self,
        font_dict: &Dict<'doc>,
        font_id: Option<ObjectIdentifier>,
        items: &[TextItem<'_>],
        parent_resources: &Dict<'doc>,
    ) -> Result<()> {
        if self.env.type3_depth >= MAX_TYPE3_DEPTH {
            return Err(Error::limit("Type 3 font recursion limit exceeded"));
        }
        let font_matrix = parse_optional_matrix(font_dict, b"FontMatrix")
            .unwrap_or([0.001, 0.0, 0.0, 0.001, 0.0, 0.0]);
        if let Some([left, bottom, right, top]) = font_dict.get::<[f64; 4]>(b"FontBBox") {
            let [a, b, c, d, ..] = font_matrix;
            if left > right || bottom > top && !(a > 0. && b == 0. && c == 0. && d < 0.) {
                return Err(Error::format("Invalid Type 3 font bounds"));
            }
        }
        let font_res = font_dict
            .get::<Dict<'doc>>(b"Resources")
            .unwrap_or_else(|| parent_resources.clone());
        let char_procs = font_dict
            .get::<Dict<'doc>>(b"CharProcs")
            .ok_or_else(|| Error::format("Type 3 font missing /CharProcs"))?;
        let encoding = parse_type3_encoding(font_dict);
        let first_char = font_dict.get::<i32>(b"FirstChar").unwrap_or(0);
        let widths: Vec<f64> = font_dict
            .get::<Array<'_>>(b"Widths")
            .map(|a| a.iter::<f64>().collect())
            .unwrap_or_default();

        let tfs = self.state.text.font_size;
        let th = self.state.text.th;
        let tc = self.state.text.tc;
        let tw = self.state.text.tw;
        let rise = self.state.text.rise;
        let invisible = self.state.text.render_mode == 3 || self.state.text.render_mode == 7;

        for item in items {
            match *item {
                TextItem::Adjust(adj) => {
                    let tx = (-adj / 1000.0) * tfs * th;
                    self.state.text.tm =
                        mul_matrix(self.state.text.tm, [1.0, 0.0, 0.0, 1.0, tx, 0.0]);
                }
                TextItem::Bytes(bytes) => {
                    for &code in bytes {
                        check_cancelled(self.env.control)?;
                        let glyph_name = encoding.get(&code).map_or(&b".notdef"[..], Vec::as_slice);
                        let proc_stream = char_procs
                            .get::<Stream<'doc>>(glyph_name)
                            .or_else(|| char_procs.get::<Stream<'doc>>(b".notdef"));
                        let mut glyph_w = {
                            let idx = i32::from(code) - first_char;
                            if idx >= 0 && (idx as usize) < widths.len() {
                                Some(widths[idx as usize])
                            } else {
                                None
                            }
                        };

                        if !invisible && let Some(stream) = proc_stream {
                            let cycle_key = font_id.map(|id| (id, glyph_name.to_vec()));
                            if let Some(k) = &cycle_key
                                && !self.env.visiting_type3.insert(k.clone())
                            {
                                return Err(Error::format("Cyclic Type 3 glyph reference"));
                            }
                            let trm = mul_matrix(
                                mul_matrix(self.state.ctm, self.state.text.tm),
                                [tfs * th, 0.0, 0.0, tfs, 0.0, rise],
                            );
                            let glyph_ctm = mul_matrix(trm, font_matrix);
                            let data = decode_content_stream(&stream, false, self.env.control)?;

                            self.device.state(PdfDrawState::Save)?;
                            self.env.type3_depth += 1;
                            let mut child_state = self.state.clone();
                            child_state.ctm = glyph_ctm;
                            child_state.image_grid = self.state.image_grid.map(|grid| {
                                grid.concat(self.state.text.tm)
                                    .concat([tfs * th, 0.0, 0.0, tfs, 0.0, rise])
                                    .concat(font_matrix)
                            });
                            child_state.soft_mask_bytes = 0;
                            child_state.text = TextState::default();
                            let mut sub = StreamRunner::new(
                                self.device.reborrow(),
                                self.env,
                                glyph_ctm,
                                self.initial_ctm,
                                self.group_cs,
                                self.uncolored_glyph,
                                Some(child_state),
                            );
                            sub.glyph_program = true;
                            let exec_res = sub.execute(&data, &font_res, true);
                            let reported_w = sub.type3_width;
                            let unwind_res = sub.unwind_all(exec_res.is_ok());
                            self.env.type3_depth -= 1;
                            let restore_res = self.device.state(PdfDrawState::Restore);
                            if let Some(k) = &cycle_key {
                                self.env.visiting_type3.remove(k);
                            }
                            exec_res?;
                            unwind_res?;
                            restore_res?;
                            glyph_w = glyph_w.or(reported_w);
                        }
                        let w0 = glyph_w.unwrap_or(0.0) * font_matrix[0];
                        let extra = if code == 32 { tw } else { 0.0 };
                        let tx = (w0 * tfs + tc + extra) * th;
                        self.state.text.tm =
                            mul_matrix(self.state.text.tm, [1.0, 0.0, 0.0, 1.0, tx, 0.0]);
                    }
                }
            }
        }
        Ok(())
    }

    /// Move the text matrix past the shown glyphs, so that the next string in
    /// the same text object continues at the right place.
    fn advance_text(
        &mut self,
        font: &StreamFont<'doc>,
        items: &[TextItem<'_>],
        shown: &mut GlyphOutlineCollector,
    ) -> Result<()> {
        let metrics = if shown.vertical {
            Some(self.vertical_metrics(&font.dict, font.id)?)
        } else {
            None
        };
        let ts = &mut self.state.text;
        if !shown.vertical
            && let Some(tt) = &shown.true_type
            && tt.position(ts, items, &mut shown.glyphs)?
        {
            return Ok(());
        }
        let mut distance = 0.0;
        for item in items {
            if let TextItem::Adjust(adjustment) = *item {
                distance -= adjustment / 1000.0 * ts.font_size;
            }
        }
        for glyph in &shown.glyphs {
            let step = metrics
                .as_ref()
                .map_or(glyph.advance, |m| m.vertical(glyph.code, glyph.advance)[0]);
            distance += step / 1000.0 * ts.font_size + ts.tc;
            // Word spacing applies to the single-byte code 32 only.
            if !font.composite && glyph.code == 32 {
                distance += ts.tw;
            }
        }
        let [x, y] = if shown.vertical {
            [0.0, distance]
        } else {
            [distance * ts.th, 0.0]
        };
        ts.tm = mul_matrix(ts.tm, [1.0, 0.0, 0.0, 1.0, x, y]);
        Ok(())
    }

    fn vertical_metrics(
        &mut self,
        font_dict: &Dict<'doc>,
        font_id: Option<ObjectIdentifier>,
    ) -> Result<Arc<Metrics>> {
        if let Some(known) = font_id.and_then(|id| self.env.vertical_metrics.get(&id)) {
            return Ok(known.clone());
        }
        let metrics = Arc::new(Metrics::read(font_dict)?);
        if let Some(id) = font_id {
            self.env.vertical_metrics.insert(id, metrics.clone());
        }
        Ok(metrics)
    }

    /// Match the ink of a host substitute to the requested face. PDF positioning and
    /// the advances used by semantic extraction remain independent.
    fn fit_substitute(
        &mut self,
        font: &StreamFont<'doc>,
        run: &mut GlyphOutlineCollector,
    ) -> Result<bool> {
        use hayro_interpret::font::{FallbackFontQuery, FontQuery};
        use skrifa::{
            MetadataProvider,
            instance::{LocationRef, Size},
        };
        if run.vertical || font.descendants || font.embedded {
            return Ok(false);
        }
        let dict = &font.dict;
        let Some(name) = dict.get::<Name<'_>>(b"BaseFont") else {
            return Ok(false);
        };
        if matches!(name.as_ref(), b"Symbol" | b"ZapfDingbats") {
            return Ok(false);
        }
        let name = String::from_utf8_lossy(&name);
        let query = FontQuery::Fallback(FallbackFontQuery {
            post_script_name: Some(name.to_string()),
            ..Default::default()
        });
        let Some((bytes, index)) = (self.env.settings.font_resolver)(&query) else {
            return Ok(false);
        };
        let face = skrifa::FontRef::from_index(bytes.as_ref().as_ref(), index)
            .map_err(|_| Error::format("Invalid fallback font program"))?;
        let location = LocationRef::default();
        let metrics = face.glyph_metrics(Size::new(1000.), location);
        let style = name.to_ascii_lowercase();
        let attrs = face.attributes();
        let bold = style.contains("bold") && attrs.weight.value() < 600.;
        let italic = (style.contains("oblique") || style.contains("italic"))
            && matches!(attrs.style, skrifa::attribute::Style::Normal);
        let ts = &self.state.text;
        let factor = ts.font_size * ts.th / 1000.;
        let explicit = dict.contains_key(b"Widths");
        let times = TimesFit::from_host(&face, &name);
        run.fractional = times.is_some();
        let [sx, skew_y, skew_x, sy, ..] = mul_matrix(self.state.ctm, ts.tm);
        let em_x = sx * factor * 1000.;
        let em_y = -sy * ts.font_size;
        let raster = self.device.raster_text()
            && ts.render_mode == 0
            && skew_x == 0.
            && skew_y == 0.
            && (1.0..=96.).contains(&em_x)
            && (1.0..=96.).contains(&em_y);
        // The direct glyph mask accepts only opaque DeviceGray/DeviceRGB.
        // In particular, CMYK text uses its original outline and PDF pen.
        let mask = matches!(
            self.state.fill_cs,
            ColorSpace::DeviceGray | ColorSpace::DeviceRGB
        ) && self.state.fill_alpha.to_bits() == 1.0_f64.to_bits()
            && self.state.blend_mode == PdfBlendMode::Normal
            && self.state.fill_pattern.is_none()
            && !self.state.has_soft_mask;
        let mut hints = if raster && mask {
            glyph_metrics::HostHints::select(&mut self.env.host_hints, &face, &bytes, index, &name)
        } else {
            None
        };
        let outline_only = raster && !mask && glyph_metrics::HostHints::is_sans(&name);
        run.outline_only = outline_only;
        let design_em = if outline_only && bold {
            f64::from(face.metrics(Size::unscaled(), location).units_per_em)
        } else {
            0.
        };
        let mut scratch = Vec::new();
        for (i, glyph) in run.glyphs.iter_mut().enumerate() {
            if i.is_multiple_of(256) {
                check_cancelled(self.env.control)?;
            }
            let natural = metrics
                .advance_width(skrifa::GlyphId::new(glyph.glyph_id))
                .map_or(0., f64::from);
            let fractional = times.as_ref().filter(|_| glyph.glyph_id != 0);
            let hinted =
                hints.is_some() && glyph.glyph_id != 0 && !glyph.outline.elements().is_empty();
            let mut fit = if (explicit || fractional.is_some() || hinted)
                && natural > 0.
                && glyph.advance > 0.
            {
                let ratio = glyph.advance / natural;
                if outline_only {
                    ratio
                } else if hinted {
                    if explicit && (ratio < 0.5 || (natural - glyph.advance) * em_x / 1000. < 0.25)
                    {
                        1.
                    } else {
                        ratio
                    }
                } else if fractional.is_some() && (!explicit || (0.5..=2.).contains(&ratio)) {
                    ratio
                } else if fractional.is_some() {
                    1.
                } else {
                    ratio.min(1.)
                }
            } else {
                1.
            };
            let fit_mask = raster && fractional.is_some() && (1.0..=256.).contains(&(em_x * fit));
            let mut gridded = false;
            if hinted
                && (1.0..=256.).contains(&(em_x * fit))
                && let Some(hints) = hints.as_mut()
            {
                self.device
                    .charge_work(glyph.outline.elements().len().saturating_mul(4))?;
                if let Some(outline) = hints.draw(&face, glyph.glyph_id, em_y) {
                    glyph.outline = outline;
                    if bold {
                        strengthen_stems(
                            &mut glyph.outline,
                            &mut scratch,
                            em_x,
                            em_y,
                            true,
                            self.env.control,
                        )?;
                    }
                    gridded = true;
                }
            }
            if let Some(adjust) = fractional {
                if fit_mask && attrs.weight.value() < 600. {
                    self.device
                        .charge_work(glyph.outline.elements().len().saturating_mul(6))?;
                    strengthen_stems(
                        &mut glyph.outline,
                        &mut scratch,
                        em_x,
                        em_y,
                        bold,
                        self.env.control,
                    )?;
                }
                if adjust.lowercase.contains(&glyph.glyph_id) {
                    adjust.fit_lowercase(&mut glyph.outline, self.env.control)?;
                }
            }
            if gridded
                && !explicit
                && !italic
                && fit < 1.
                && glyph_metrics::fit_cell(
                    &mut glyph.outline,
                    em_x,
                    natural,
                    fit,
                    self.env.control,
                )?
            {
                fit = 1.;
            }
            let mut m = glyph.transform.as_coeffs();
            m[0] = factor * ts.tm[0] * fit;
            m[1] = factor * ts.tm[1] * fit;
            if italic && gridded {
                // Oblique the ink before snapping the upright pen.
                glyph.outline =
                    Affine::new([1., 0., 0.21256 * em_y / em_x, 1., 0., 0.]) * &glyph.outline;
            } else if italic {
                m[2] += m[0] * 0.21256;
                m[3] += m[1] * 0.21256;
            }
            if design_em > 0. {
                // A vector substitute is emboldened in design units before
                // applying the PDF advance fit and any synthetic shear.
                self.device
                    .charge_work(glyph.outline.elements().len().saturating_mul(3))?;
                let strength = (design_em / 24.).floor();
                offset_stems(
                    &mut glyph.outline,
                    &mut scratch,
                    [design_em / 1000.; 2],
                    [strength; 2],
                    true,
                    self.env.control,
                )?;
            } else if bold && !fit_mask && !gridded {
                // A small horizontal expansion approximates synthetic emboldening
                // without changing the text advance or stroking through counters.
                let extra = Affine::translate((1000. / 24., 0.)) * &glyph.outline;
                glyph.outline.extend(extra);
            }
            glyph.transform = Affine::new(m);
        }
        Ok(true)
    }
    fn show_outline_text(
        &mut self,
        font_name: &[u8],
        font: &StreamFont<'doc>,
        items: &[TextItem<'_>],
        resources: &Dict<'doc>,
    ) -> Result<()> {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let (font_dict, font_id) = (&font.dict, font.id);
        let tr = self.state.text.render_mode;
        let fill_flag = matches!(tr, 0 | 2 | 4 | 6);
        let stroke_flag = matches!(tr, 1 | 2 | 5 | 6);
        let clip_flag = matches!(tr, 4..=7);
        let draw_flags =
            (if fill_flag { DRAW_FILL } else { 0 }) | (if stroke_flag { DRAW_STROKE } else { 0 });
        // Hidden text, such as the recognized words of a scan, only moves
        // the text matrix. It needs advances, but no outlines.
        let visible = clip_flag || (draw_flags != 0 && self.oc_hidden == 0);

        // Build a synthetic mini content stream for hayro-interpret to lay out and
        // extract glyph outlines with full TrueType/OpenType/Type1/CFF/CID/CMap/fallback support.
        let mut snippet = Vec::with_capacity(128);
        let _ = write!(
            snippet,
            "BT /{} {} Tf {} Tc {} Tw {} Tz {} Ts {} {} {} {} {} {} Tm [",
            escape_pdf_name(font_name),
            self.state.text.font_size,
            self.state.text.tc,
            self.state.text.tw,
            self.state.text.th * 100.0,
            self.state.text.rise,
            self.state.text.tm[0],
            self.state.text.tm[1],
            self.state.text.tm[2],
            self.state.text.tm[3],
            self.state.text.tm[4],
            self.state.text.tm[5],
        );
        for item in items {
            match *item {
                TextItem::Bytes(bytes) => {
                    snippet.push(b'<');
                    for &b in bytes {
                        snippet.push(HEX[usize::from(b >> 4)]);
                        snippet.push(HEX[usize::from(b & 15)]);
                    }
                    snippet.push(b'>');
                }
                TextItem::Adjust(adj) => {
                    let _ = write!(snippet, " {adj} ");
                }
            }
        }
        snippet.extend_from_slice(b"] TJ ET");

        // Type 1 fallback resolution can reduce a named family to Helvetica.
        // Bind the resolved document-local face before handing off to the
        // layout engine, with a separate program cache per substitution.
        let mut settings = self.env.settings.clone();
        let mut local_cache = None;
        let carrier = (self.env.native_reader && font.composite && !font.descendant_embedded)
            .then(|| crate::text::carrier::host_only(&settings, font_dict))
            .flatten();
        if let Some(face) = carrier.clone() {
            // This resource has a two-byte Japan1 encoding, but the host
            // lacks a matching CJK face. Let the font engine map CIDs to
            // Unicode before selecting ink from the actual host program.
            local_cache = Some(self.env.bound_font_cache(font_id, &face));
            settings.font_resolver = Arc::new(move |_| Some(face.clone()));
        } else if self.env.native_reader
            && let Some(name) = font_dict.get::<Name<'_>>(b"BaseFont")
            && !matches!(name.as_ref(), b"Symbol" | b"ZapfDingbats")
            && !font.descendants
        {
            use hayro_interpret::font::{FallbackFontQuery, FontQuery};
            let query = FontQuery::Fallback(FallbackFontQuery {
                post_script_name: Some(String::from_utf8_lossy(&name).into_owned()),
                ..Default::default()
            });
            if let Some(face) = (settings.font_resolver)(&query) {
                local_cache = Some(self.env.bound_font_cache(font_id, &face));
                settings.font_resolver = Arc::new(move |_| Some(face.clone()));
            }
        }
        let mut ctx = HayroContext::new(
            Affine::IDENTITY,
            Rect::new(-1e6, -1e6, 1e6, 1e6),
            local_cache.as_ref().unwrap_or(self.env.hayro_cache),
            self.env.xref,
            settings,
        );
        let mut outlines = std::mem::take(&mut self.env.outlines);
        outlines.select(
            font_id.filter(|_| self.env.font_checks.len() <= 128),
            local_cache.is_some(),
        );
        let mut collector = GlyphOutlineCollector {
            outlines,
            true_type: self.embedded_true_type(font)?,
            advances_only: !visible,
            ..Default::default()
        };
        hayro_interpret::interpret(
            TypedIter::new(&snippet),
            self.layout_resources
                .get_or_init(|| Resources::new(resources.clone())),
            &mut ctx,
            &mut collector,
        );
        self.env.outlines = std::mem::take(&mut collector.outlines);
        if collector.vertical && !collector.glyphs.is_empty() {
            let metrics = self.vertical_metrics(font_dict, font_id)?;
            glyph_metrics::fit_vertical(font_dict, &metrics, &mut collector, self.env.control)?;
        }
        let substitute = if !visible {
            false
        } else if let Some((bytes, index)) = carrier {
            glyph_metrics::fit_host_cids(
                bytes.as_ref().as_ref(),
                index,
                &mut collector,
                self.env.control,
            )?;
            true
        } else if self.env.native_reader {
            self.fit_substitute(font, &mut collector)?
        } else {
            false
        };
        self.advance_text(font, items, &mut collector)?;

        if clip_flag && !self.state.text.clip_union_open {
            self.device.state(PdfDrawState::BeginClip)?;
            self.state.text.clip_union_open = true;
        }

        if !visible {
            return Ok(());
        }

        if collector.glyphs.is_empty()
            && items
                .iter()
                .any(|item| matches!(item, TextItem::Bytes(bytes) if !bytes.is_empty()))
            && self.env.native_reader
        {
            return Err(Error::format(
                "PDF font requires an embedded or host-provided program",
            ));
        }
        let style_and_inks = if draw_flags != 0 {
            self.current_path_style(draw_flags, PdfFillRule::NonZero)?
        } else {
            None
        };

        // Embedded Type1C programs use display coverage even though the
        // outlines come from the document. Preserve their actual pen for
        // vector consumers and apply raster-only phase fitting in the device.
        let type1 = self.env.native_reader
            && !substitute
            && !clip_flag
            && !collector.vertical
            && font.type1;
        let type1c = self.env.native_reader && !substitute && !clip_flag && font.type1c;

        for glyph in &collector.glyphs {
            let outline = &glyph.outline;
            if outline.elements().is_empty() {
                continue;
            }
            // Outlines stay in glyph space, the pen in the style is user space.
            let mut m = mul_matrix(self.state.ctm, glyph.transform.as_coeffs());
            if substitute
                && !collector.outline_only
                && (!collector.fractional || glyph.glyph_id == 0)
                && m[1] == 0.0
                && m[2] == 0.0
                && m[0] > 0.0
                && m[3] < 0.0
            {
                m[4] = (m[4] * 4.0).round() / 4.0;
                m[5] = m[5].round();
            }
            if let Some((ref style, inks)) = style_and_inks {
                if collector.outline_only
                    || ((type1c || type1)
                        && self.device.raster_text()
                        // Non-device spaces (including Separation) have
                        // already been converted to RGB by eval_paint_color.
                        // Only native process inks still need the PDF pen.
                        && self.state.fill_cs.is_native_cmyk())
                {
                    self.device.glyph_outline(outline, m, style, inks)?;
                } else if substitute {
                    self.device.substitute_glyph(outline, m, style, inks)?;
                } else if self.env.native_reader && !clip_flag {
                    let simple = !font.descendants && glyph.code < 256;
                    if type1c && !collector.vertical {
                        self.device.type1c_glyph(outline, m, style, inks, simple)?;
                    } else if type1 {
                        self.device.type1_glyph(outline, m, style, inks, simple)?;
                    } else if glyph.overlap {
                        self.device
                            .overlapping_glyph(outline, m, style, inks, simple)?;
                    } else {
                        self.device
                            .embedded_glyph(outline, m, style, inks, simple)?;
                    }
                } else {
                    self.device.glyph_outline(outline, m, style, inks)?;
                }
            }
            if clip_flag {
                self.device.clip(outline, m, PdfFillRule::NonZero, true)?;
            }
        }
        Ok(())
    }
}

enum TextItem<'a> {
    Bytes(&'a [u8]),
    Adjust(f64),
}

/// A proportional sans host can have substantially taller lowercase ink
/// than the requested Times family. Fit its body without moving the
/// baseline, the cap line, ascenders or descenders.
struct TimesFit {
    cap: f64,
    x: f64,
    target: f64,
    lowercase: [u32; 26],
}

impl TimesFit {
    fn from_host(face: &skrifa::FontRef<'_>, name: &str) -> Option<Self> {
        use skrifa::{MetadataProvider as _, raw::TableProvider as _};
        let family = name
            .get(6..)
            .and_then(|s| s.strip_prefix('+'))
            .unwrap_or(name);
        if !matches!(
            name,
            "Times-Roman" | "Times-Italic" | "Times-Bold" | "Times-BoldItalic"
        ) && !family.starts_with("TimesNewRoman")
            && !family.starts_with("Times New Roman")
        {
            return None;
        }
        let os = face.os2().ok()?;
        if !(2..u16::MAX).contains(&os.version())
            || face.post().is_ok_and(|post| post.is_fixed_pitch() != 0)
            || (os.s_family_class() >> 8 != 8 && !matches!(os.panose_10(), [2, 11..=255, ..]))
        {
            return None;
        }
        let em = f64::from(face.head().ok()?.units_per_em());
        let cap = f64::from(os.s_cap_height()?) / em;
        let x = f64::from(os.sx_height()?) / em;
        if !(0.55..=0.85).contains(&cap) || x < 0.48 || x + 0.08 > cap {
            return None;
        }
        let target = if family.contains("Bold") {
            461.
        } else if family.contains("Italic") {
            441.
        } else {
            450.
        };
        // The selected glyph, not the ToUnicode string, controls the ink.
        let cmap = face.charmap();
        let lowercase = std::array::from_fn(|i| {
            cmap.map(97 + u32::try_from(i).unwrap())
                .map_or(0, skrifa::GlyphId::to_u32)
        });
        Some(Self {
            cap: cap * 1000.,
            x: x * 1000.,
            target,
            lowercase,
        })
    }

    fn fit_lowercase(&self, path: &mut BezPath, control: Option<&Control<'_>>) -> Result<()> {
        use hayro_interpret::kurbo::PathEl;
        let adjust = |p: &mut Point| {
            if p.y > 0. && p.y < self.cap {
                let weight = if p.y <= self.x {
                    p.y / self.x
                } else {
                    (self.cap - p.y) / (self.cap - self.x)
                };
                p.y += (self.target - self.x) * weight;
            }
        };
        for (i, el) in path.elements_mut().iter_mut().enumerate() {
            if i.is_multiple_of(256) {
                check_cancelled(control)?;
            }
            match el {
                PathEl::MoveTo(a) | PathEl::LineTo(a) => adjust(a),
                PathEl::QuadTo(a, b) => {
                    adjust(a);
                    adjust(b);
                }
                PathEl::CurveTo(a, b, c) => {
                    adjust(a);
                    adjust(b);
                    adjust(c);
                }
                PathEl::ClosePath => {}
            }
        }
        Ok(())
    }
}

/// Offset the design control polygon along its exterior normals. Work in
/// 26.6 pixel units before the PDF width fit. A counter winds opposite to
/// the exterior, so the same offset narrows its hole. Regular stems grow
/// equally to both sides; synthetic bold grows rightward and upward.
fn strengthen_stems(
    path: &mut BezPath,
    points: &mut Vec<Point>,
    em_x: f64,
    em_y: f64,
    bold: bool,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let sx = (em_x * 64.).round() / 1000.;
    let sy = (em_y * 64.).round() / 1000.;
    let strong = em_y.round().min(12.);
    let (dx, dy) = if bold {
        ((sx * 1000. / 24.).round(), (sy * 1000. / 24.).round())
    } else {
        (strong, (strong / 2.).floor())
    };
    offset_stems(path, points, [sx, sy], [dx, dy], bold, control)
}

fn offset_stems(
    path: &mut BezPath,
    points: &mut Vec<Point>,
    [sx, sy]: [f64; 2],
    [dx, dy]: [f64; 2],
    bold: bool,
    control: Option<&Control<'_>>,
) -> Result<()> {
    use hayro_interpret::kurbo::PathEl;
    let rx = (dx / 2.).floor();
    let ry = (dy / 2.).floor();
    let sign = path.area().signum();
    let mut start = 0;
    let elements = path.elements_mut();
    for end in 0..elements.len() {
        if end.is_multiple_of(256) {
            check_cancelled(control)?;
        }
        if !matches!(elements[end], PathEl::ClosePath) {
            continue;
        }
        let contour = &mut elements[start..end];
        start = end + 1;
        points.clear();
        let mut add = |p: Point| points.push(Point::new((p.x * sx).round(), (p.y * sy).round()));
        for &el in contour.iter() {
            match el {
                PathEl::MoveTo(a) | PathEl::LineTo(a) => add(a),
                PathEl::QuadTo(a, b) => {
                    add(a);
                    add(b);
                }
                PathEl::CurveTo(a, b, c) => {
                    add(a);
                    add(b);
                    add(c);
                }
                PathEl::ClosePath => {}
            }
        }
        let mut len = points.len();
        if len > 1 && points[0] == points[len - 1] {
            len -= 1;
        }
        if len < 3 {
            continue;
        }
        let mut i = 0;
        let mut offset = |p: &mut Point| {
            let j = i % len;
            i += 1;
            let cur = points[j];
            let prev = cur - points[(j + len - 1) % len];
            let next = points[(j + 1) % len] - cur;
            let mut x = cur.x;
            let mut y = cur.y;
            if bold {
                x += rx;
                y += ry;
            }
            let a = prev.hypot();
            let b = next.hypot();
            if a > 0. && b > 0. {
                let u = prev / a;
                let v = next / b;
                let join = 1. + u.dot(v);
                // Ignore near reversals where a miter would form a spike.
                if join > 0.125 {
                    let normal = (u + v) * (sign / join);
                    x += (normal.y * rx).round();
                    y -= (normal.x * ry).round();
                }
            }
            p.x = x / sx;
            p.y = y / sy;
        };
        for el in contour {
            match el {
                PathEl::MoveTo(a) | PathEl::LineTo(a) => offset(a),
                PathEl::QuadTo(a, b) => {
                    offset(a);
                    offset(b);
                }
                PathEl::CurveTo(a, b, c) => {
                    offset(a);
                    offset(b);
                    offset(c);
                }
                PathEl::ClosePath => {}
            }
        }
    }
    Ok(())
}

struct ShownGlyph {
    outline: BezPath,
    overlap: bool,
    glyph_id: u32,
    transform: Affine,
    code: u32,
    /// Horizontal advance in thousandths of the font size.
    advance: f64,
}

/// The declared width fits the ink of an embedded TrueType glyph independently
/// of its placement. Horizontal Identity CMaps are the ones for which a
/// character code can be looked up directly in the CID width table.
struct EmbeddedTrueType {
    scale: [f64; 6],
    mask: Option<[f64; 2]>,
    widths: Option<Arc<Metrics>>,
    default_width: Option<f64>,
    simple_widths: Option<Arc<Metrics>>,
}

impl EmbeddedTrueType {
    /// The width of the PDF without the rounding of the layout engine. A fit
    /// just below one keeps a design point off a pixel grid tie.
    #[allow(clippy::float_cmp)] // Require the same rounded advance before restoring precision.
    fn exact_width(&self, code: u32, advance: f64) -> f64 {
        let exact = if let Some(simple) = &self.simple_widths {
            Some(simple.advance_width(code, advance))
        } else {
            (self.widths.as_ref())
                .and_then(|m| m.declared_width(code))
                .or(self.default_width)
        };
        exact
            .filter(|w| *w as f32 == advance as f32)
            .unwrap_or(advance)
    }

    /// Keep the original text matrix and operands in double precision. The
    /// layout engine's single-precision size can cross the 16-pixel mask
    /// boundary, and its accumulated advances can move a quarter-pixel tie.
    fn position(
        &self,
        ts: &mut TextState,
        items: &[TextItem<'_>],
        glyphs: &mut [ShownGlyph],
    ) -> Result<bool> {
        let code_size = if self.widths.is_some() { 2 } else { 1 };
        let mut count = 0;
        for item in items {
            if let TextItem::Bytes(bytes) = item {
                if !bytes.len().is_multiple_of(code_size) {
                    return Ok(false);
                }
                count += bytes.len() / code_size;
            }
        }
        if count != glyphs.len() {
            return Ok(false);
        }
        let mut run = glyphs.iter_mut();
        for item in items {
            match *item {
                TextItem::Adjust(v) => {
                    let distance = -v * ts.font_size / 1000.;
                    ts.tm = checked_text_translate(ts.tm, distance * ts.th, 0.)?;
                }
                TextItem::Bytes(bytes) => {
                    for glyph in run.by_ref().take(bytes.len() / code_size) {
                        glyph.transform = Affine::new(mul_matrix(ts.tm, self.scale));
                        let word = code_size == 1 && glyph.code == 32;
                        let spacing = ts.tc + if word { ts.tw } else { 0. };
                        let advance = glyph.advance * ts.font_size / 1000. + spacing;
                        ts.tm = checked_text_translate(ts.tm, advance * ts.th, 0.)?;
                    }
                }
            }
        }
        Ok(true)
    }
}

impl<'doc> StreamRunner<'_, '_, 'doc, '_> {
    fn embedded_true_type(&mut self, font: &StreamFont<'doc>) -> Result<Option<EmbeddedTrueType>> {
        let Some(program) = &font.true_type else {
            return Ok(None);
        };
        if !self.env.native_reader
            || !self.device.raster_text()
            || self.state.text.render_mode != 0
            || !matches!(
                self.state.fill_cs,
                ColorSpace::DeviceGray | ColorSpace::DeviceRGB
            )
            || self.state.fill_alpha.to_bits() != 1.0_f64.to_bits()
            || self.state.blend_mode != PdfBlendMode::Normal
            || self.state.fill_pattern.is_some()
            || self.state.has_soft_mask
            || self.device.image_space() != GROUP_RGB
        {
            return Ok(None);
        }
        let widths = if program.cid {
            Some(self.vertical_metrics(&font.dict, font.id)?)
        } else {
            None
        };
        let simple_widths = if !program.cid && program.explicit {
            Some(self.vertical_metrics(&font.dict, font.id)?)
        } else {
            None
        };
        let ts = &self.state.text;
        let scale = [
            ts.font_size * ts.th / 1000.,
            0.,
            0.,
            ts.font_size / 1000.,
            0.,
            ts.rise,
        ];
        let [a, b, c, d, ..] = mul_matrix(self.state.ctm, mul_matrix(ts.tm, scale));
        let mask =
            (b == 0. && c == 0. && (0.001..=0.016).contains(&a) && (0.001..=0.016).contains(&-d))
                .then_some([a, -d]);
        Ok(Some(EmbeddedTrueType {
            scale,
            mask,
            widths,
            default_width: program.default_width,
            simple_widths,
        }))
    }
}

/// Captures laid out glyphs instead of painting them.
#[derive(Default)]
struct GlyphOutlineCollector {
    outlines: Outlines,
    true_type: Option<EmbeddedTrueType>,
    glyphs: Vec<ShownGlyph>,
    vertical: bool,
    fractional: bool,
    outline_only: bool,
    advances_only: bool,
}

impl<'a> HayroDevice<'a> for GlyphOutlineCollector {
    fn draw_path(&mut self, _path: &BezPath, _props: HayroDrawProps<'a>, _mode: &HayroDrawMode) {}
    fn draw_glyph_run(
        &mut self,
        glyph_run: &hayro_interpret::font::GlyphRun<'_, 'a>,
        props: HayroDrawProps<'a>,
        _mode: &HayroDrawMode,
    ) {
        self.vertical = matches!(glyph_run.writing_mode(), WritingMode::Vertical);
        for g in glyph_run.glyphs() {
            if let Glyph::Outline(ref og) = **g {
                let transform = props.transform * g.transform();
                let mut advance = og.advance_width().map(f64::from);
                if let (Some(width), Some(tt)) = (&mut advance, &self.true_type) {
                    *width = tt.exact_width(g.char_code(), *width);
                }
                let (outline, overlap) = if self.advances_only {
                    (BezPath::new(), false)
                } else if let Some(tt) = &self.true_type
                    && !self.vertical
                {
                    let width = if tt.simple_widths.is_some() {
                        advance
                    } else {
                        tt.widths
                            .as_ref()
                            .and_then(|m| m.declared_width(g.char_code()))
                            .or(tt.default_width)
                    };
                    self.outlines.embedded(og, width, tt.mask)
                } else {
                    (self.outlines.path(og), false)
                };
                self.glyphs.push(ShownGlyph {
                    outline,
                    overlap,
                    glyph_id: og.glyph_id().to_u32(),
                    transform,
                    code: g.char_code(),
                    advance: advance.unwrap_or(500.0),
                });
            }
        }
    }
    fn push_clip_path(&mut self, _clip_path: &HayroClipPath) {}
    fn pop_clip(&mut self) {}
    fn push_transparency_group(
        &mut self,
        _opacity: f32,
        _mask: Option<HayroSoftMask<'a>>,
        _blend_mode: HayroBlendMode,
        _isolated: bool,
        _knockout: bool,
    ) {
    }
    fn pop_transparency_group(&mut self) {}
    fn draw_image(&mut self, _image: HayroImage<'a, '_>, _props: HayroImageDrawProps<'a>) {}
}

// ---------------------------------------------------------------------------
// Font validation & metrics helpers
// ---------------------------------------------------------------------------

fn validate_font_dict(font_dict: &Dict<'_>, native: bool) -> Result<()> {
    if native
        && font_dict.get::<Name<'_>>(b"Subtype").as_deref() == Some(b"TrueType")
        && font_dict.get::<Name<'_>>(b"Encoding").as_deref() == Some(b"WinAnsiEncoding")
    {
        if let Some(widths) = font_dict.get::<Array<'_>>(b"Widths") {
            let first = font_dict.get::<u32>(b"FirstChar");
            let last = font_dict.get::<u32>(b"LastChar");
            if !matches!((first,last),(Some(a),Some(b)) if a<=b && b<=255 && widths.iter::<f64>().count()==(b-a+1)as usize && widths.raw_iter().count()==(b-a+1)as usize)
            {
                return Err(Error::format("Invalid PDF TrueType width range"));
            }
        } else if !font_dict.contains_key(b"FontDescriptor") {
            let name = font_dict.get::<Name<'_>>(b"BaseFont");
            let family = name.as_ref().map_or("", |n| n.as_str());
            let (base, style) = family.split_once(',').unwrap_or((family, ""));
            let windows = matches!(base, "TimesNewRoman" | "Arial" | "CourierNew")
                && matches!(style, "" | "Bold" | "Italic" | "BoldItalic");
            if !windows
                && !matches!(
                    family,
                    "Times-Roman"
                        | "Times-Bold"
                        | "Times-Italic"
                        | "Times-BoldItalic"
                        | "Helvetica"
                        | "Helvetica-Bold"
                        | "Helvetica-Oblique"
                        | "Helvetica-BoldOblique"
                        | "Courier"
                        | "Courier-Bold"
                        | "Courier-Oblique"
                        | "Courier-BoldOblique"
                        | "Symbol"
                        | "ZapfDingbats"
                )
            {
                return Err(Error::format(
                    "PDF nonstandard TrueType font requires Widths",
                ));
            }
        }
    }
    let descendant = font_dict
        .get::<Array<'_>>(b"DescendantFonts")
        .and_then(|a| a.iter::<Dict<'_>>().next());
    let target = descendant.as_ref().unwrap_or(font_dict);
    if let Some(stream) = font_dict.get::<Stream<'_>>(b"ToUnicode") {
        let data = stream
            .decoded_data()
            .map_err(|_| Error::format("Corrupt PDF ToUnicode"))?;
        let mut iter = hayro_syntax::content::UntypedIter::new(&data);
        while let Some(op) = iter.next() {
            let mut args = op.operands();
            if &**op.operator == b"def"
                && matches!(args.next(),Some(Object::Name(n)) if n.as_ref()==b"CMapType")
                && !matches!(args.next(),Some(Object::Number(v)) if v.as_f64()-2.==0.)
            {
                return Err(Error::format("Invalid PDF ToUnicode CMapType"));
            }
        }
    }
    let desc = target.get::<Dict<'_>>(b"FontDescriptor");

    if let Some(d) = &desc {
        if let Some([x0, y0, x1, y1]) = d.get::<[f64; 4]>(b"FontBBox")
            && (x1 < x0 || y1 < y0)
        {
            return Err(Error::format("Inverted PDF font bounding box"));
        }
        // Validate embedded font stream if present.
        if let Some(s) = d.get::<Stream<'_>>(b"FontFile2") {
            let data = s
                .decoded()
                .map_err(|_| Error::format("Corrupt embedded TrueType font stream"))?;
            let family = target.get::<Name<'_>>(b"BaseFont");
            let face =
                crate::text::alternates::face(&data, family.as_ref().map_or("", |n| n.as_str()))
                    .ok_or_else(|| Error::format("Invalid embedded TrueType font program"))?;
            if descendant.is_some() {
                crate::text::alternates::repair(font_dict, target, &face)?;
            }
            return Ok(());
        }
        if let Some(s) = d.get::<Stream<'_>>(b"FontFile3") {
            let data = s
                .decoded()
                .map_err(|_| Error::format("Corrupt embedded FontFile3 stream"))?;
            if data.is_empty() {
                return Err(Error::format("Empty embedded FontFile3 stream"));
            }
            return Ok(());
        }
        if let Some(s) = d.get::<Stream<'_>>(b"FontFile") {
            let data = s
                .decoded()
                .map_err(|_| Error::format("Corrupt embedded Type 1 font stream"))?;
            if data.is_empty() {
                return Err(Error::format("Empty embedded Type 1 font stream"));
            }
        }
    }
    Ok(())
}

fn parse_type3_encoding(font_dict: &Dict<'_>) -> HashMap<u8, Vec<u8>> {
    let mut map = HashMap::new();
    // Standard ASCII fallback if no encoding differences cover a code.
    if let Some(enc_dict) = font_dict.get::<Dict<'_>>(b"Encoding")
        && let Some(diffs) = enc_dict.get::<Array<'_>>(b"Differences")
    {
        let mut code = 0i32;
        for item in diffs.iter::<Object<'_>>() {
            match item {
                Object::Number(n) => code = n.as_f64() as i32,
                Object::Name(n) => {
                    if (0..=255).contains(&code) {
                        map.insert(code as u8, n.as_ref().to_vec());
                    }
                    code += 1;
                }
                _ => {}
            }
        }
    }
    map
}

fn escape_pdf_name(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+') {
            out.push(char::from(b));
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "#{b:02X}");
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Operand & matrix helpers
// ---------------------------------------------------------------------------

#[inline]
pub(crate) fn mul_matrix(outer: [f64; 6], inner: [f64; 6]) -> [f64; 6] {
    [
        outer[0] * inner[0] + outer[2] * inner[1],
        outer[1] * inner[0] + outer[3] * inner[1],
        outer[0] * inner[2] + outer[2] * inner[3],
        outer[1] * inner[2] + outer[3] * inner[3],
        outer[0] * inner[4] + outer[2] * inner[5] + outer[4],
        outer[1] * inner[4] + outer[3] * inner[5] + outer[5],
    ]
}

/// PDF paths already contain the construction transform at this point. A
/// tiny print unit can make the *inverse* pen translation or a control
/// point exceed the canvas range. Match the native painter's power-of-two
/// change of units without moving the path, dash boundaries or pen origin.
fn fit_stroke_units(path: &BezPath, style: &mut PdfPathStyle) -> Result<()> {
    use hayro_interpret::kurbo::PathEl;
    let Some(matrix) = style.stroke_matrix.as_mut() else {
        return Ok(());
    };
    let [a, b, c, d, x, y] = *matrix;
    let scale = a.abs().max(b.abs()).max(c.abs()).max(d.abs());
    let bound = Limits::MAX_COORD * (a * d - b * c).abs();
    if scale <= 0. || scale >= 1. || scale > bound {
        return Ok(());
    }
    let outside = |u: f64, v: f64| (d * u - c * v).abs() > bound || (a * v - b * u).abs() > bound;
    let check = |p: Point| outside(p.x - x, p.y - y);
    if !outside(x, y)
        && (scale >= 1. / 1024.
            || !path.elements().iter().any(|el| match *el {
                PathEl::MoveTo(p) | PathEl::LineTo(p) => check(p),
                PathEl::QuadTo(a, b) => check(a) || check(b),
                PathEl::CurveTo(a, b, c) => check(a) || check(b) || check(c),
                PathEl::ClosePath => false,
            }))
    {
        return Ok(());
    }
    if style.dashes.len() > 1024 {
        return Err(Error::limit("PDF dash array exceeds 1024 lengths"));
    }
    // The inverse range check above excludes subnormal scales. This is
    // 2^exp for the frexp exponent, including exact powers of two.
    let unit = f64::from_bits(((scale.to_bits() >> 52) + 1) << 52);
    for value in &mut matrix[..4] {
        *value /= unit;
    }
    style.line.width *= unit;
    style.dash_phase *= unit;
    for dash in &mut style.dashes {
        *dash *= unit;
    }
    Ok(())
}

fn as_finite(obj: &Object<'_>) -> Result<f64> {
    let Object::Number(n) = obj else {
        return Err(Error::format("Expected numeric PDF operand"));
    };
    let v = n.as_f64();
    if !v.is_finite() {
        return Err(Error::format("Non-finite PDF numeric operand"));
    }
    Ok(v)
}

fn num1(args: &[Object<'_>]) -> Result<f64> {
    if args.len() != 1 {
        return Err(Error::format("Expected 1 numeric operand"));
    }
    as_finite(&args[0])
}

pub(super) fn literal_complete(bytes: &[u8]) -> bool {
    let mut depth = 0;
    let mut iter = bytes.iter();
    while let Some(&b) = iter.next() {
        match b {
            b'\\' => {
                iter.next();
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}
fn pdf_delimiter(b: u8) -> bool {
    matches!(
        b,
        0 | 9
            | 10
            | 12
            | 13
            | 32
            | b'('
            | b')'
            | b'<'
            | b'>'
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b'/'
            | b'%'
    )
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum GroupContext {
    Page,
    Form,
    MaskRoot,
}

#[derive(Clone, Copy)]
struct ResolvedGroup {
    space: GroupSpace,
    flags: u32,
}

fn parse_transparency_group(
    group_obj: Option<Object<'_>>,
    resources: &Dict<'_>,
    context: GroupContext,
    parent_cs: GroupSpace,
) -> Result<Option<ResolvedGroup>> {
    let g = match group_obj {
        None | Some(Object::Null(_)) => return Ok(None),
        Some(Object::Dict(d)) => d,
        Some(_) => return Err(Error::format("Invalid transparency group dictionary")),
    };
    if g.get::<Name<'_>>(b"S").as_deref() != Some(b"Transparency") {
        return Err(Error::format("Invalid transparency group subtype"));
    }
    let isolated = match g.get::<Object<'_>>(b"I") {
        None | Some(Object::Null(_)) => false,
        Some(Object::Boolean(v)) => v,
        Some(_) => return Err(Error::format("Invalid transparency group /I")),
    };
    let knockout = match g.get::<Object<'_>>(b"K") {
        None | Some(Object::Null(_)) => false,
        Some(Object::Boolean(v)) => v,
        Some(_) => return Err(Error::format("Invalid transparency group /K")),
    };
    let knockout_flag = if knockout { GROUP_KNOCKOUT } else { 0 };
    let cs_obj = match g.get::<Object<'_>>(b"CS") {
        None | Some(Object::Null(_)) => None,
        Some(Object::Name(n))
            if !matches!(
                n.as_ref(),
                b"DeviceGray" | b"G" | b"DeviceRGB" | b"DeviceCMYK" | b"CMYK"
            ) =>
        {
            let resolved = resources
                .get::<Dict<'_>>(b"ColorSpace")
                .and_then(|d| d.get::<Object<'_>>(n.as_ref()))
                .ok_or_else(|| Error::unsupported("Unsupported transparency group ColorSpace"))?;
            Some(resolved)
        }
        Some(other) => Some(other),
    };

    // Match native pdf_content.c group_space(): ICC RGB groups composite in
    // display RGB (inheritable by non-isolated RGB forms), and 4-channel ICC
    // groups use native inks only when isolated in a Form with /Alternate /DeviceCMYK.
    if let Some(Object::Array(ref arr)) = cs_obj {
        let mut iter = arr.iter::<Object<'_>>();
        if matches!(iter.next(), Some(Object::Name(ref n)) if n.as_ref() == b"ICCBased") {
            let inherit_rgb =
                !isolated && context == GroupContext::Form && parent_cs == GroupSpace::Rgb;
            if isolated
                || context == GroupContext::Page
                || context == GroupContext::MaskRoot
                || inherit_rgb
            {
                let Some(Object::Stream(profile)) = iter.next() else {
                    return Err(Error::format("Invalid ICCBased group ColorSpace"));
                };
                if iter.next().is_some() {
                    return Err(Error::format("Invalid ICCBased group ColorSpace"));
                }
                match profile.dict().get::<i32>(b"N") {
                    Some(3) => {
                        let iso = if inherit_rgb { 0 } else { GROUP_ISOLATED };
                        return Ok(Some(ResolvedGroup {
                            space: GroupSpace::Rgb,
                            flags: iso | GROUP_RGB | knockout_flag,
                        }));
                    }
                    Some(4) if isolated && context == GroupContext::Form => {
                        if profile.dict().get::<Name<'_>>(b"Alternate").as_deref()
                            == Some(b"DeviceCMYK")
                        {
                            return Ok(Some(ResolvedGroup {
                                space: GroupSpace::Cmyk,
                                flags: GROUP_ISOLATED | GROUP_CMYK | knockout_flag,
                            }));
                        }
                    }
                    Some(1 | 4) => {}
                    _ => return Err(Error::format("Invalid ICCBased group /N")),
                }
            }
            return Err(Error::unsupported(
                "PDF group blending space must be a device space",
            ));
        }
    }

    let (cs, is_device_cmyk) = match cs_obj {
        None => (GroupSpace::Inherit, false),
        Some(Object::Name(n)) => match n.as_ref() {
            b"DeviceGray" | b"G" => (GroupSpace::Gray, false),
            b"DeviceRGB" => (GroupSpace::Rgb, false),
            b"DeviceCMYK" | b"CMYK" => (GroupSpace::Cmyk, true),
            _ => {
                return Err(Error::unsupported(
                    "PDF group blending space must be a device space",
                ));
            }
        },
        Some(_) => {
            let parsed = GroupSpace::from_dict(&g, resources)?;
            (parsed, parsed == GroupSpace::Cmyk)
        }
    };

    let mut effective_cs = if cs == GroupSpace::Inherit {
        parent_cs
    } else {
        cs
    };
    let mut flag_cs = cs;
    if context == GroupContext::Form && !isolated && cs != GroupSpace::Inherit {
        // Some exported knockout forms retain the print document's CMYK
        // setting. A non-isolated knockout must use its parent's backdrop
        // color space, including when restoring siblings.
        if knockout && is_device_cmyk && parent_cs == GroupSpace::Rgb {
            effective_cs = GroupSpace::Rgb;
            flag_cs = GroupSpace::Rgb;
        } else if effective_cs != parent_cs {
            return Err(Error::format(
                "Non-isolated transparency group changes its parent color space",
            ));
        }
    }

    let mut flags = knockout_flag;
    if context == GroupContext::Page || isolated {
        flags |= GROUP_ISOLATED;
    }
    match flag_cs {
        GroupSpace::Cmyk => flags |= GROUP_CMYK,
        GroupSpace::Gray => flags |= GROUP_GRAY,
        GroupSpace::Rgb => flags |= GROUP_RGB,
        GroupSpace::Inherit => {}
    }
    Ok(Some(ResolvedGroup {
        space: effective_cs,
        flags,
    }))
}

fn ctm_bit_eq(a: [f64; 6], b: [f64; 6]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

// The native reader adds fractional digits in sequence. A single ulp
// matters at half-pixel edges and half-byte ties in image interpolation.
// Repaired mantissas have no original literal and keep the validated value.
fn coordinate(value: f64, raw: &[u8]) -> f64 {
    if value.fract() == 0. {
        value
    } else {
        crate::decimal(raw).unwrap_or(value)
    }
}

fn coordinates<const N: usize>(mut values: [f64; N], literals: &[&[u8]; 6]) -> [f64; N] {
    for (value, raw) in values.iter_mut().zip(literals) {
        *value = coordinate(*value, raw);
    }
    values
}

fn path_nums<const N: usize>(
    args: &[Object<'_>],
    literals: &[&[u8]; 6],
    ctm: [f64; 6],
) -> Result<[f64; N]> {
    if args.len() != N {
        return Err(Error::format("Invalid PDF path operand count"));
    }
    let mut out = [0.0f64; N];
    for (i, (slot, obj)) in out.iter_mut().zip(args).enumerate() {
        let v = as_finite(obj)?;
        if v.abs() <= 1e7 {
            *slot = coordinate(v, literals[i]);
            continue;
        }
        // Office drawings can store paths in integer EMUs. Permit a larger
        // 32-bit integer operand only along a shrinking axis; world_point
        // still validates every transformed coordinate against the device limit.
        let axis = i % 2;
        let scale = ctm[2 * axis].hypot(ctm[2 * axis + 1]);
        if v.fract() == 0.0
            && (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&v)
            && scale < 1.0
        {
            *slot = v;
        } else {
            return Err(Error::format("Invalid PDF path coordinate"));
        }
    }
    Ok(out)
}

fn collapsed_pen(matrix: [f64; 6]) -> bool {
    matrix[..4].iter().all(|&v| v == 0.)
}

fn world_point_ok(ctm: [f64; 6], x: f64, y: f64) -> bool {
    let (wx, wy) = apply_matrix(ctm, x, y);
    wx.is_finite() && wy.is_finite() && wx.abs() <= 1e7 && wy.abs() <= 1e7
}

fn check_world_point(ctm: [f64; 6], x: f64, y: f64) -> Result<()> {
    if world_point_ok(ctm, x, y) {
        Ok(())
    } else {
        Err(Error::limit("PDF path coordinate budget exceeded"))
    }
}

fn checked_text_translate(matrix: [f64; 6], tx: f64, ty: f64) -> Result<[f64; 6]> {
    let m = mul_matrix(matrix, [1.0, 0.0, 0.0, 1.0, tx, ty]);
    if m.iter().any(|v| !v.is_finite() || v.abs() > 1e12) {
        return Err(Error::limit(
            "PDF content state or coordinate budget exceeded",
        ));
    }
    Ok(m)
}

fn displacement(args: &[Object<'_>], matrix: [f64; 6]) -> Result<[f64; 2]> {
    let [x, y] = nums2(args)?;
    let [a, b, c, d, ..] = matrix;
    if x.abs() > 1e12
        || y.abs() > 1e12
        || ((x.abs() > 1e7 || y.abs() > 1e7)
            && ((a * x + c * y).abs() > 1e7 || (b * x + d * y).abs() > 1e7))
    {
        return Err(Error::format("Invalid PDF text translation"));
    }
    Ok([x, y])
}
fn nums2(args: &[Object<'_>]) -> Result<[f64; 2]> {
    if args.len() != 2 {
        return Err(Error::format("Expected 2 numeric operands"));
    }
    Ok([as_finite(&args[0])?, as_finite(&args[1])?])
}

fn nums3(args: &[Object<'_>]) -> Result<[f64; 3]> {
    if args.len() != 3 {
        return Err(Error::format("Expected 3 numeric operands"));
    }
    Ok([
        as_finite(&args[0])?,
        as_finite(&args[1])?,
        as_finite(&args[2])?,
    ])
}

fn nums4(args: &[Object<'_>]) -> Result<[f64; 4]> {
    if args.len() != 4 {
        return Err(Error::format("Expected 4 numeric operands"));
    }
    Ok([
        as_finite(&args[0])?,
        as_finite(&args[1])?,
        as_finite(&args[2])?,
        as_finite(&args[3])?,
    ])
}

fn nums6(args: &[Object<'_>]) -> Result<[f64; 6]> {
    if args.len() != 6 {
        return Err(Error::format("Expected 6 numeric operands"));
    }
    Ok([
        as_finite(&args[0])?,
        as_finite(&args[1])?,
        as_finite(&args[2])?,
        as_finite(&args[3])?,
        as_finite(&args[4])?,
        as_finite(&args[5])?,
    ])
}

// Match the source reader's narrow exception for a dangling gs.
// Do not consume the restore: it must still balance the graphics stack.
fn restore_follows(mut tail: &[u8]) -> bool {
    while let [b' ' | b'\n' | b'\r' | b'\t', rest @ ..] = tail {
        tail = rest;
    }
    matches!(tail, [b'Q'] | [b'Q', b' ' | b'\n' | b'\r', ..])
}

fn name1<'a>(args: &'a [Object<'a>]) -> Result<&'a [u8]> {
    if args.len() != 1 {
        return Err(Error::format("Expected 1 name operand"));
    }
    let Object::Name(n) = &args[0] else {
        return Err(Error::format("Expected PDF name operand"));
    };
    Ok(n.as_ref())
}

/// Pick the entry of an enumerated numeric operand. Fractions are invalid.
fn choice<T: Copy>(v: f64, values: [T; 3], what: &str) -> Result<T> {
    if v.fract() != 0.0 || !(0.0..=2.0).contains(&v) {
        return Err(Error::format(format!("Invalid {what} style")));
    }
    Ok(values[v as usize])
}

fn parse_line_cap(v: f64) -> Result<PdfLineCap> {
    choice(
        v,
        [PdfLineCap::Butt, PdfLineCap::Round, PdfLineCap::Square],
        "line cap",
    )
}

fn parse_line_join(v: f64) -> Result<PdfLineJoin> {
    choice(
        v,
        [PdfLineJoin::Miter, PdfLineJoin::Round, PdfLineJoin::Bevel],
        "line join",
    )
}

fn parse_blend_mode(obj: &Object<'_>) -> Result<PdfBlendMode> {
    let map_name = |name: &[u8]| -> Option<PdfBlendMode> {
        match name {
            b"Normal" | b"Compatible" => Some(PdfBlendMode::Normal),
            b"Multiply" => Some(PdfBlendMode::Multiply),
            b"Screen" => Some(PdfBlendMode::Screen),
            b"Overlay" => Some(PdfBlendMode::Overlay),
            b"Darken" => Some(PdfBlendMode::Darken),
            b"Lighten" => Some(PdfBlendMode::Lighten),
            b"ColorDodge" => Some(PdfBlendMode::ColorDodge),
            b"ColorBurn" => Some(PdfBlendMode::ColorBurn),
            b"HardLight" => Some(PdfBlendMode::HardLight),
            b"SoftLight" => Some(PdfBlendMode::SoftLight),
            b"Difference" => Some(PdfBlendMode::Difference),
            b"Exclusion" => Some(PdfBlendMode::Exclusion),
            b"Hue" => Some(PdfBlendMode::Hue),
            b"Saturation" => Some(PdfBlendMode::Saturation),
            b"Color" => Some(PdfBlendMode::Color),
            b"Luminosity" => Some(PdfBlendMode::Luminosity),
            _ => None,
        }
    };
    match obj {
        Object::Name(n) => Ok(map_name(n.as_ref()).unwrap_or(PdfBlendMode::Normal)),
        Object::Array(a) => {
            let mut found = None;
            for item in a.iter::<Object<'_>>() {
                let Object::Name(n) = item else {
                    return Err(Error::format("Non-name in ExtGState /BM array"));
                };
                if found.is_none() {
                    found = map_name(n.as_ref());
                }
            }
            Ok(found.unwrap_or(PdfBlendMode::Normal))
        }
        _ => Err(Error::format("Invalid ExtGState /BM value")),
    }
}

/// Luminosity mask `/BC` in the group color space, black when absent. The
/// inks accompany a DeviceCMYK backdrop.
fn parse_backdrop(mask: &Dict<'_>, space: GroupSpace) -> Result<([f64; 3], Option<[f64; 4]>)> {
    let components = match mask.get::<Object<'_>>(b"BC") {
        None | Some(Object::Null(_)) if space == GroupSpace::Cmyk => vec![0.0, 0.0, 0.0, 1.0],
        None | Some(Object::Null(_)) => return Ok(([0.0; 3], None)),
        Some(Object::Array(a)) => a
            .iter::<Object<'_>>()
            .map(|item| as_finite(&item).map(|v| v.clamp(0.0, 1.0)))
            .collect::<Result<Vec<_>>>()?,
        Some(_) => return Err(Error::format("Invalid SMask /BC entry")),
    };
    match (space, components.as_slice()) {
        (GroupSpace::Gray, &[g]) => Ok(([g; 3], None)),
        (GroupSpace::Rgb | GroupSpace::Inherit, &[r, g, b]) => Ok(([r, g, b], None)),
        (GroupSpace::Cmyk, &[c, m, y, k]) => {
            let inks = [c, m, y, k];
            Ok((cmyk_to_rgb(inks), Some(inks)))
        }
        _ => Err(Error::format("SMask /BC component count mismatch")),
    }
}

/// ISO 32000-1 luminance over the opaque /BC background.
fn mask_luminance(px: [u8; 4], backdrop: [f64; 3]) -> f64 {
    let [red, green, blue, alpha] = px.map(u32::from);
    if alpha == 255 {
        // The integer numerator preserves neutral white even when /TR
        // has a discontinuity at 1. It also keeps exact half-byte ties.
        return f64::from(30 * red + 59 * green + 11 * blue) / 25_500.;
    }
    let a = f64::from(alpha) / 255.;
    let channel = |i: usize| f64::from(px[i]) / 255. * a + backdrop[i] * (1. - a);
    0.30 * channel(0) + 0.59 * channel(1) + 0.11 * channel(2)
}

#[test]
fn luminosity_preserves_opaque_neutrals_and_half_byte_ties() {
    for value in 0..=255 {
        let pixel = [value, value, value, 255];
        let expected = f64::from(value) / 255.;
        assert_eq!(mask_luminance(pixel, [0.; 3]).to_bits(), expected.to_bits());
    }
    assert_eq!(byte(mask_luminance([0, 21, 1, 255], [0.; 3])), 13);
    assert_eq!(byte(mask_luminance([0, 0, 0, 0], [1., 0., 0.])), 77);
}

/// Start a DeviceCMYK group filled with the backdrop inks of a luminosity
/// mask. The mask group then composites with them before the nonlinear display
/// conversion. The layer only covers whole pixels around the group's box, as
/// the canvas background already has the converted color everywhere else.
fn begin_ink_backdrop(
    canvas: &mut PdfCanvas<'_>,
    form: &Dict<'_>,
    ctm: [f64; 6],
    size: (u32, u32),
    inks: [f64; 4],
) -> Result<()> {
    let [x0, y0, x1, y1] = parse_required_rect(form, b"BBox")?;
    let matrix = mul_matrix(ctm, parse_optional_matrix(form, b"Matrix")?);
    let area = Affine::new(matrix)
        .transform_rect_bbox(Rect::new(x0, y0, x1, y1))
        .inflate(1.0, 1.0)
        .expand()
        .intersect(Rect::new(0.0, 0.0, f64::from(size.0), f64::from(size.1)));
    let path = area.to_path(0.1);
    canvas.clip(&path, IDENTITY, PdfFillRule::NonZero, false)?;
    canvas.begin_group(1.0, PdfBlendMode::Normal, GROUP_ISOLATED | GROUP_CMYK)?;
    canvas.path(
        &path,
        IDENTITY,
        &PdfPathStyle::default(),
        Some((inks, inks)),
    )
}

fn parse_optional_matrix(dict: &Dict<'_>, key: &[u8]) -> Result<[f64; 6]> {
    match dict.get::<Object<'_>>(key) {
        None | Some(Object::Null(_)) => Ok(IDENTITY),
        Some(Object::Array(a)) => {
            let mut vals = Vec::new();
            for item in a.iter::<Object<'_>>() {
                vals.push(as_finite(&item)?);
            }
            if vals.len() != 6 {
                return Err(Error::format("Matrix must have 6 numbers"));
            }
            Ok([vals[0], vals[1], vals[2], vals[3], vals[4], vals[5]])
        }
        Some(_) => Err(Error::format("Invalid PDF Matrix")),
    }
}

fn contributing_copies(count: u32, step: f64, extent: f64, pixels: u32, visible: u32) -> u32 {
    for i in 1..count {
        let p = f64::from(i) * step;
        if p >= extent
            || ((p / extent * f64::from(pixels)).min(f64::from(pixels - 1)) as u32) >= visible
        {
            return i;
        }
    }
    count
}

struct TilePaintSource {
    cell: Bitmap,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    dx: f64,
    dy: f64,
    live_nx: u32,
    live_ny: u32,
    tint: Option<[f64; 3]>,
    gray: bool,
    cell_cost: usize,
    work_units: usize,
}

impl PdfPaintSource for TilePaintSource {
    fn sample(&mut self, x: f64, y: f64, space: u32) -> Result<PdfPaintSample> {
        self.work_units = self.work_units.saturating_add(self.cell_cost);
        let mut u = (x - self.x) % self.dx;
        if u < 0.0 {
            u += self.dx;
        }
        let mut v = (y - self.y) % self.dy;
        if v < 0.0 {
            v += self.dy;
        }
        let mut a = 0.0;
        let mut rgb = [0.0; 3];
        let cw = f64::from(self.cell.width);
        let ch = f64::from(self.cell.height);
        let max_ix = self.cell.width - 1;
        let max_iy = self.cell.height - 1;
        let stride = self.cell.stride as usize;
        for j in 0..self.live_ny {
            let sy = v + f64::from(j) * self.dy;
            if sy >= self.height {
                break;
            }
            let iy = ((sy / self.height * ch) as u32).min(max_iy);
            let row = &self.cell.pixels[iy as usize * stride..];
            for i in 0..self.live_nx {
                let sx = u + f64::from(i) * self.dx;
                if sx >= self.width {
                    break;
                }
                let ix = ((sx / self.width * cw) as u32).min(max_ix);
                let off = ix as usize * 4;
                let alpha = f64::from(row[off + 3]) / 255.0;
                for (dst, &src) in rgb.iter_mut().zip(&row[off..off + 3]) {
                    *dst = *dst * (1.0 - alpha) + (f64::from(src) / 255.0) * alpha;
                }
                a = a * (1.0 - alpha) + alpha;
            }
        }
        if a == 0.0 {
            return Ok(PdfPaintSample {
                components: [0.0; 4],
                shape: 0.0,
                opacity: 1.0,
            });
        }
        let rgb = if let Some(tint) = self.tint {
            tint
        } else {
            rgb.map(|c| (c / a).min(1.0))
        };
        let components = if space == GROUP_CMYK {
            convert_space([rgb[0], rgb[1], rgb[2], 0.0], GROUP_RGB, GROUP_CMYK)
        } else if self.gray || space == GROUP_GRAY {
            let g = rgb_to_gray_srgb(rgb);
            [g, g, g, 0.0]
        } else {
            [rgb[0], rgb[1], rgb[2], 0.0]
        };
        Ok(PdfPaintSample {
            components,
            shape: a.min(1.0),
            opacity: 1.0,
        })
    }
}

fn parse_required_rect(dict: &Dict<'_>, key: &[u8]) -> Result<[f64; 4]> {
    let Some(Object::Array(a)) = dict.get::<Object<'_>>(key) else {
        return Err(Error::format("Missing required PDF rectangle"));
    };
    let mut vals = Vec::new();
    for item in a.iter::<Object<'_>>() {
        vals.push(as_finite(&item)?);
    }
    if vals.len() != 4 {
        return Err(Error::format("PDF rectangle must have 4 numbers"));
    }
    Ok([
        vals[0].min(vals[2]),
        vals[1].min(vals[3]),
        vals[0].max(vals[2]),
        vals[1].max(vals[3]),
    ])
}
