// SPDX-License-Identifier: MIT
//! PDF pages through the public C entry points: rendering against the checked-in
//! oracles, and streaming the same pages into host draw sinks.
use exreader_abi::{raw::*, *};
use std::{
    ffi::{CStr, CString, c_void},
    mem::offset_of,
    path::PathBuf,
    ptr::{null, null_mut},
};

const WHITE: u32 = 0xffff_ffff;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures")
        .join(name)
}
fn oracle(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap()
}

struct Doc(*mut exr_fixed_document);
impl Drop for Doc {
    fn drop(&mut self) {
        // SAFETY: the handle is owned here and released once.
        unsafe { exr_fixed_free(self.0) }
    }
}
struct Pixels(exr_bitmap);
impl Drop for Pixels {
    fn drop(&mut self) {
        // SAFETY: the SDK allocated this bitmap, or it is empty.
        unsafe { exr_bitmap_free(&mut self.0) }
    }
}
impl Pixels {
    fn bytes(&self) -> &[u8] {
        // SAFETY: a successful render publishes stride * height bytes.
        unsafe {
            std::slice::from_raw_parts(self.0.pixels, (self.0.stride * self.0.height) as usize)
        }
    }
    fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y * self.0.stride + x * 4) as usize;
        self.bytes()[i..i + 4].try_into().unwrap()
    }
}
#[derive(Debug)]
struct Failure {
    code: exr_status,
    message: String,
}
fn result(code: exr_status, e: &exr_error) -> Result<(), Failure> {
    if code == EXR_OK {
        return Ok(());
    }
    // SAFETY: error records always carry a NUL terminator.
    let message = unsafe { CStr::from_ptr(e.message.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    Err(Failure { code, message })
}

impl Doc {
    fn open(name: &str) -> Self {
        let path = CString::new(fixture(name).to_str().unwrap()).unwrap();
        let (mut d, mut e) = (null_mut(), exr_error::default());
        // SAFETY: the path and output slots live through the call.
        let code = unsafe { exr_fixed_open(path.as_ptr(), null(), &mut d, &mut e) };
        result(code, &e).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        Self(d)
    }
    fn memory(data: &[u8]) -> Self {
        let (mut d, mut e) = (null_mut(), exr_error::default());
        // SAFETY: the SDK copies the borrowed bytes before returning.
        let code = unsafe {
            exr_fixed_open_memory(
                EXR_PDF,
                data.as_ptr().cast(),
                data.len(),
                null(),
                &mut d,
                &mut e,
            )
        };
        result(code, &e).unwrap();
        Self(d)
    }
    fn render_with(
        &self,
        page: usize,
        scale: f64,
        options: exr_fixed_render_options,
    ) -> Result<Pixels, Failure> {
        let (mut b, mut e) = (exr_bitmap::default(), exr_error::default());
        // SAFETY: the options and outputs live through the synchronous call.
        let code = unsafe { exr_fixed_render(self.0, page, scale, &options, &mut b, &mut e) };
        let pixels = Pixels(b);
        assert_eq!(code != EXR_OK, pixels.0.pixels.is_null());
        result(code, &e).map(|()| pixels)
    }
    fn render(&self, background: u32) -> Result<Pixels, Failure> {
        self.render_with(
            0,
            1.,
            exr_fixed_render_options {
                channels: 4,
                background,
                ..Default::default()
            },
        )
    }
    fn draw(&self, matrix: *const f64, sink: &exr_draw_sink_ex) -> Result<(), Failure> {
        self.draw_controlled(matrix, sink, null())
    }
    fn replay(&self, w: u32, h: u32, scale: f64, background: u32) -> Pixels {
        let canvas = Canvas::new(w, h, background);
        let mut view = exr_viewport::default();
        let (mut n, mut e) = (0, exr_error::default());
        // SAFETY: the page list lives as long as the document.
        unsafe {
            let pages = exr_fixed_pages(self.0, &mut n);
            assert!(n > 0 && !pages.is_null());
            let code = exr_viewport_create(&(*pages).geometry, scale, &mut view, &mut e);
            result(code, &e).unwrap();
        }
        let sink = canvas.sink(size_of::<exr_draw_sink_ex>());
        self.draw(view.matrix.as_ptr(), &sink).unwrap();
        canvas.take().unwrap()
    }
    fn draw_controlled(
        &self,
        matrix: *const f64,
        sink: &exr_draw_sink_ex,
        control: *const exr_control,
    ) -> Result<(), Failure> {
        let mut e = exr_error::default();
        // SAFETY: the sink, its context and the matrix live through the call.
        let code = unsafe { exr_fixed_draw_ex(self.0, 0, matrix, sink, control, &mut e) };
        assert_eq!(code, e.code);
        result(code, &e)
    }
    fn draw_base(&self, page: usize, sink: &exr_draw_sink) -> Result<(), Failure> {
        let mut e = exr_error::default();
        // SAFETY: the sink and its context live through the call.
        let code = unsafe { exr_fixed_draw(self.0, page, null(), sink, null(), &mut e) };
        result(code, &e)
    }
}

struct Canvas(*mut exr_canvas);
impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: the handle is owned here and released once.
        unsafe { exr_canvas_free(self.0) }
    }
}
impl Canvas {
    fn new(width: u32, height: u32, background: u32) -> Self {
        let config = exr_canvas_config {
            width,
            height,
            background,
            ..Default::default()
        };
        let (mut c, mut e) = (null_mut(), exr_error::default());
        // SAFETY: the configuration and output slots live through the call.
        result(unsafe { exr_canvas_create(&config, &mut c, &mut e) }, &e).unwrap();
        Self(c)
    }
    /// A sink that only knows the fields up to `size` bytes.
    fn sink(&self, size: usize) -> exr_draw_sink_ex {
        let mut sink = exr_draw_sink_ex {
            struct_size: size,
            ..Default::default()
        };
        let mut e = exr_error::default();
        // SAFETY: the record is large enough for every supported prefix.
        result(
            unsafe { exr_canvas_get_sink_ex(self.0, &mut sink, &mut e) },
            &e,
        )
        .unwrap();
        sink
    }
    fn take(self) -> Result<Pixels, Failure> {
        let (mut b, mut e) = (exr_bitmap::default(), exr_error::default());
        // SAFETY: the canvas is live and the outputs are exclusive.
        let code = unsafe { exr_canvas_take(self.0, &mut b, &mut e) };
        let pixels = Pixels(b);
        result(code, &e).map(|()| pixels)
    }
}

/// Transparent output compares premultiplied, like the fixture generators.
fn premultiplied(p: [u8; 4]) -> [u8; 4] {
    let a = u32::from(p[3]);
    let mul = |v: u8| ((u32::from(v) * a + 127) / 255) as u8;
    [mul(p[0]), mul(p[1]), mul(p[2]), p[3]]
}
#[track_caller]
fn near(got: [u8; 4], want: &[u8], tolerance: u8, what: &str) {
    assert!(
        got.iter()
            .zip(want)
            .all(|(a, b)| a.abs_diff(*b) <= tolerance),
        "{what}: got {got:?}, want {want:?}"
    );
}
/// Transparent and white rendition of one 16x16 scene against its oracle row.
fn scene(name: &str, want: &[u8]) {
    let doc = Doc::open(name);
    let p = doc.render(0).unwrap().at(8, 8);
    near(premultiplied(p), &want[..4], 2, name);
    if want.len() == 8 {
        near(doc.render(WHITE).unwrap().at(8, 8), &want[4..], 2, name);
    }
}

#[test]
fn alpha_as_shape_scenes_and_sink_versions() {
    let data = oracle("pdf-blend/alpha-source-oracle.bin");
    let mut rows = data.as_chunks::<8>().0.iter();
    for isolation in ["noniso", "iso"] {
        for source in ["opacity", "shape"] {
            for kind in [
                "path", "text", "group", "shading", "soft", "explicit", "key", "compound",
            ] {
                for alpha in [64, 128, 192] {
                    scene(
                        &format!("pdf-blend/alpha-source-{isolation}-{source}-{kind}-{alpha}.pdf"),
                        rows.next().unwrap(),
                    );
                }
            }
        }
    }
    for source in ["opacity", "shape"] {
        for state in ["restore", "retain", "null"] {
            scene(
                &format!("pdf-blend/alpha-source-state-{source}-{state}.pdf"),
                &rows.next().unwrap()[..4],
            );
        }
    }
    for source in ["opacity", "shape"] {
        for kind in ["path", "group"] {
            for mode in [
                "Normal",
                "Multiply",
                "Screen",
                "Overlay",
                "Darken",
                "Lighten",
                "ColorDodge",
                "ColorBurn",
                "HardLight",
                "SoftLight",
                "Difference",
                "Exclusion",
                "Hue",
                "Saturation",
                "Color",
                "Luminosity",
            ] {
                scene(
                    &format!("pdf-blend/alpha-source-blend-{source}-{kind}-{mode}.pdf"),
                    rows.next().unwrap(),
                );
            }
        }
    }
    assert!(rows.next().is_none());
    for i in 0..4 {
        let doc = Doc::open(&format!("pdf-blend/alpha-source-bad-{i}.pdf"));
        assert_eq!(doc.render(WHITE).err().unwrap().code, EXR_FORMAT);
    }

    unsafe extern "C" fn cancelled(_: *mut c_void, _: u32, e: *mut exr_error) -> exr_status {
        // SAFETY: the SDK supplies a writable error record.
        unsafe { (*e).code = EXR_CANCELLED };
        EXR_OK
    }
    let doc = Doc::open("pdf-blend/alpha-source-iso-shape-path-128.pdf");
    let canvas = Canvas::new(16, 16, 0);
    let old = canvas.sink(offset_of!(exr_draw_sink_ex, alpha_source));
    assert!(old.alpha_source.is_none());
    assert_eq!(doc.draw(null(), &old).unwrap_err().code, EXR_UNSUPPORTED);
    let canvas = Canvas::new(16, 16, 0);
    let mut sink = canvas.sink(size_of::<exr_draw_sink_ex>());
    sink.alpha_source = Some(cancelled);
    assert_eq!(doc.draw(null(), &sink).unwrap_err().code, EXR_CANCELLED);
}

/// Callback log without any pixels behind it.
#[derive(Default)]
struct Log {
    depth: i32,
    paths: usize,
    blends: usize,
    begins: usize,
    ends: usize,
    modes: [usize; 16],
    flags: u32,
    images: usize,
    first: [f64; 2],
    scale: f64,
    fail_path: bool,
    fail_blend: bool,
}
impl Log {
    fn context(&mut self) -> *mut c_void {
        std::ptr::from_mut(self).cast()
    }
}
/// # Safety
/// `context` is a live [`Log`] that nothing else borrows during the call.
unsafe fn log<'a>(context: *mut c_void) -> &'a mut Log {
    // SAFETY: guaranteed by the caller.
    unsafe { &mut *context.cast::<Log>() }
}
unsafe extern "C" fn log_path(
    c: *mut c_void,
    p: *const exr_path_segment,
    n: usize,
    m: *const f64,
    _: *const exr_draw_style,
    _: *mut exr_error,
) -> exr_status {
    // SAFETY: the SDK passes n readable segments, a matrix and our context.
    unsafe {
        assert!(n > 0);
        let l = log(c);
        if l.paths == 0 {
            l.first = [(*p).points[0].x, (*p).points[0].y];
            l.scale = *m;
        }
        l.paths += 1;
        if l.fail_path { EXR_CANCELLED } else { EXR_OK }
    }
}
unsafe extern "C" fn log_state(c: *mut c_void, s: exr_draw_state, _: *mut exr_error) -> exr_status {
    // SAFETY: the context is the test's live log.
    let l = unsafe { log(c) };
    match s {
        EXR_DRAW_SAVE => l.depth += 1,
        EXR_DRAW_RESTORE => l.depth -= 1,
        _ => {}
    }
    assert!(l.depth >= 0);
    EXR_OK
}
unsafe extern "C" fn log_blend(
    c: *mut c_void,
    mode: exr_blend_mode,
    e: *mut exr_error,
) -> exr_status {
    // SAFETY: the context and error record are live for this call.
    unsafe {
        let l = log(c);
        l.blends += 1;
        l.modes[mode as usize] += 1;
        if l.fail_blend {
            (*e).code = EXR_CANCELLED;
        }
    }
    EXR_OK
}
unsafe extern "C" fn log_layer(
    c: *mut c_void,
    _: f64,
    _: exr_blend_mode,
    _: *mut exr_error,
) -> exr_status {
    // SAFETY: the context is the test's live log.
    unsafe { log(c) }.begins += 1;
    EXR_OK
}
unsafe extern "C" fn log_group(
    c: *mut c_void,
    _: f64,
    _: exr_blend_mode,
    flags: u32,
    _: *mut exr_error,
) -> exr_status {
    // SAFETY: the context is the test's live log.
    let l = unsafe { log(c) };
    l.begins += 1;
    l.flags |= flags;
    EXR_OK
}
unsafe extern "C" fn log_end(c: *mut c_void, _: u32, _: *mut exr_error) -> exr_status {
    // SAFETY: the context is the test's live log.
    unsafe { log(c) }.ends += 1;
    EXR_OK
}
unsafe extern "C" fn log_image(
    c: *mut c_void,
    image: *const exr_image_layer,
    _: *const f64,
    alpha: f64,
    _: *mut exr_error,
) -> exr_status {
    // SAFETY: the layer, its mask and pixels are borrowed for this call.
    unsafe {
        let mask = &*(*image).mask;
        assert_eq!(((*image).bitmap.width, mask.bitmap.width), (2, 1));
        assert_eq!((*mask.bitmap.pixels, alpha), (128, 1.));
        log(c).images += 1;
    }
    EXR_OK
}
unsafe extern "C" fn accept_mask(
    _: *mut c_void,
    _: *const u8,
    _: usize,
    _: usize,
    _: *mut exr_error,
) -> exr_status {
    EXR_OK
}
unsafe extern "C" fn large_extent(
    _: *mut c_void,
    w: *mut u32,
    h: *mut u32,
    _: *mut exr_error,
) -> exr_status {
    // SAFETY: both outputs are writable.
    unsafe { (*w, *h) = (2048, 2048) };
    EXR_OK
}

const BLEND_SCENES: [&str; 21] = [
    "flat",
    "primitives",
    "state",
    "groups",
    "compound",
    "ap-groups",
    "nonisolated",
    "ap-nonisolated",
    "knockout",
    "knockout-nonisolated",
    "knockout-shapes",
    "knockout-elements",
    "knockout-edges",
    "softmask-alpha-grid",
    "softmask-luminosity-grid",
    "softmask-matrix",
    "softmask-bbox",
    "softmask-tr",
    "softmask-qq",
    "softmask-gray",
    "softmask-nested",
];

#[test]
fn blend_references_match_and_replay_through_a_canvas() {
    let mut differences = Vec::new();
    for name in BLEND_SCENES {
        let doc = Doc::open(&format!("pdf-blend/{name}.pdf"));
        let mask = oracle(&format!("pdf-blend/{name}.mask"));
        for (background, label) in [(WHITE, "white"), (0, "alpha")] {
            let page = doc.render(background).unwrap();
            let (w, h) = (page.0.width, page.0.height);
            assert_eq!(mask.len(), (w * h) as usize);
            let infix = if name == "knockout-shapes" {
                "-zero-opacity"
            } else {
                ""
            };
            let want = oracle(&format!("pdf-blend/{name}{infix}-{label}.rgba"));
            for (i, want) in want.as_chunks::<4>().0.iter().enumerate() {
                if mask[i] == 0 {
                    continue;
                }
                let (x, y) = (i as u32 % w, i as u32 / w);
                let p = page.at(x, y);
                let p = if background == 0 { premultiplied(p) } else { p };
                near(p, want, 3, &format!("{name} {label} {x},{y}"));
            }
            let replay = doc.replay(w, h, 1., background);
            assert_eq!(replay.0.stride, page.0.stride);
            let worst = replay
                .bytes()
                .iter()
                .zip(page.bytes())
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            if worst != Some(0) {
                differences.push(format!("{name} {label}: {worst:?}"));
            }
        }
    }
    assert!(differences.is_empty(), "{differences:?}");
}

#[test]
fn compound_preview_replay_preserves_fractional_edges_under_clear_strokes() {
    let doc = Doc::open("pdf-blend/compound.pdf");
    for background in [WHITE, 0] {
        let options = exr_fixed_render_options {
            channels: 4,
            background,
            ..Default::default()
        };
        let page = doc.render_with(0, 0.75, options).unwrap();
        assert_eq!((page.0.width, page.0.height), (192, 36));
        let replay = doc.replay(192, 36, 0.75, background);
        assert_eq!(replay.0.stride, page.0.stride);
        for y in 0..36 {
            for x in 0..192 {
                assert_eq!(replay.at(x, y), page.at(x, y), "{background:#x} ({x},{y})");
            }
        }
    }
}

#[test]
fn inspection_sinks_see_blends_groups_and_refusals() {
    let mut l = Log::default();
    let mut sink = exr_draw_sink_ex {
        struct_size: size_of::<exr_draw_sink_ex>(),
        blend: Some(log_blend),
        begin_layer: Some(log_layer),
        end_layer: Some(log_end),
        ..Default::default()
    };
    sink.base.path = Some(log_path);
    sink.base.context = l.context();
    let flat = Doc::open("pdf-blend/flat.pdf");
    flat.draw(null(), &sink).unwrap();
    assert!(l.paths > 0 && l.blends == l.paths && l.begins == l.ends);
    assert!(l.modes.iter().all(|&n| n > 0));
    assert_eq!(flat.draw_base(0, &sink.base).unwrap_err().code, EXR_FORMAT);
    l = Log {
        fail_blend: true,
        ..Default::default()
    };
    sink.base.context = l.context();
    assert_eq!(flat.draw(null(), &sink).unwrap_err().code, EXR_CANCELLED);
    assert_eq!(l.paths, 0);

    for name in ["nonisolated", "knockout"] {
        l = Log::default();
        sink.base.context = l.context();
        let doc = Doc::open(&format!("pdf-blend/{name}.pdf"));
        assert_eq!(doc.draw(null(), &sink).unwrap_err().code, EXR_UNSUPPORTED);
        assert_eq!(l.begins, l.ends);
    }
    sink.begin_group = Some(log_group);
    sink.begin_layer = None;
    l = Log::default();
    sink.base.context = l.context();
    let doc = Doc::open("pdf-blend/nonisolated.pdf");
    doc.draw(null(), &sink).unwrap();
    assert!(l.paths > 0 && l.begins == l.ends);
    assert_eq!(l.flags & !(EXR_GROUP_ISOLATED | EXR_GROUP_RGB), 0);
    l = Log::default();
    sink.base.context = l.context();
    let doc = Doc::open("pdf-blend/group-malformed.pdf");
    assert_eq!(doc.draw(null(), &sink).unwrap_err().code, EXR_FORMAT);
    assert_eq!((l.begins, l.ends), (2, 2));
}

#[test]
fn malformed_masks_and_groups_are_refused() {
    let want = [
        EXR_FORMAT,
        EXR_FORMAT,
        EXR_FORMAT,
        EXR_FORMAT,
        EXR_FORMAT,
        EXR_UNSUPPORTED,
        EXR_FORMAT,
    ];
    for (i, want) in want.into_iter().enumerate() {
        let doc = Doc::open(&format!("pdf-blend/softmask-bad-{i}.pdf"));
        assert_eq!(doc.render(0).err().unwrap().code, want, "mask {i}");
    }
    for name in [
        "group-malformed",
        "group-bad-3",
        "group-bad-4",
        "bad-0",
        "bad-1",
        "bad-2",
    ] {
        let doc = Doc::open(&format!("pdf-blend/{name}.pdf"));
        assert_eq!(doc.render(WHITE).err().unwrap().code, EXR_FORMAT, "{name}");
    }
    let inherited = Doc::open("pdf-blend/group-bad-0.pdf")
        .render(WHITE)
        .unwrap();
    let explicit = Doc::open("pdf-blend/group-bad-5.pdf")
        .render(WHITE)
        .unwrap();
    assert_eq!(inherited.bytes(), explicit.bytes());
}

#[test]
fn mask_scope_scenes_and_budgets() {
    let data = oracle("pdf-blend/mask-scope-oracle.bin");
    let mut rows = data.as_chunks::<8>().0.iter();
    for kind in [
        "retain",
        "null",
        "clear",
        "restore",
        "ordinary",
        "group",
        "inner-alpha",
        "nested",
    ] {
        for mask in [64, 128, 192] {
            scene(
                &format!("pdf-blend/mask-scope-{kind}-{mask}.pdf"),
                rows.next().unwrap(),
            );
        }
    }
    for kind in ["iso", "noniso", "nested"] {
        scene(
            &format!("pdf-blend/mask-scope-shape-{kind}.pdf"),
            rows.next().unwrap(),
        );
    }
    for name in ["mask", "content"] {
        let doc = Doc::open(&format!("pdf-blend/mask-scope-bad-{name}.pdf"));
        assert_eq!(doc.render(WHITE).err().unwrap().code, EXR_FORMAT);
    }

    let canvas = Canvas::new(16, 16, 0);
    let mut e = exr_error::default();
    // SAFETY: `canvas.0` is a live `exr_canvas` handle owned by `canvas`, and `&mut e` is a valid writable `exr_error`.
    let status = unsafe { exr_canvas_set_layer_budget(canvas.0, 1024, &mut e) };
    assert_eq!(status, EXR_OK);
    let sink = canvas.sink(size_of::<exr_draw_sink_ex>());
    let doc = Doc::open("pdf-blend/mask-scope-group-128.pdf");
    assert_eq!(doc.draw(null(), &sink).unwrap_err().code, EXR_LIMIT);
    assert_eq!(canvas.take().err().unwrap().code, EXR_LIMIT);

    let mut l = Log::default();
    let mut sink = exr_draw_sink_ex {
        struct_size: size_of::<exr_draw_sink_ex>(),
        begin_group: Some(log_group),
        end_layer: Some(log_end),
        soft_mask: Some(accept_mask),
        extent: Some(large_extent),
        ..Default::default()
    };
    sink.base.path = Some(log_path);
    sink.base.context = l.context();
    let e = Doc::open("pdf-blend/mask-scope-budget.pdf")
        .draw(null(), &sink)
        .unwrap_err();
    assert_eq!(e.code, EXR_LIMIT);
    assert!(
        e.message.contains("active soft masks exceed 64 MiB"),
        "{}",
        e.message
    );
    assert_eq!((l.begins, l.ends), (17, 17));
}

/// Inks composited by the fixtures and their display bytes from the C library
/// LittleCMS 2.19, not from the Rust transforms. To reproduce, compile
/// `tests/cmyk_reference.h` with `EXR_ENABLE_ICC` and print
/// `cmyk_reference(inks)`: bundled profile to sRGB in doubles, relative
/// colorimetric with black point compensation, no optimization.
const PROFILE_INKS: [([f64; 4], [u8; 3]); 10] = [
    // Sources 0, 1 and 2 of `native_inks_reach_cmyk_groups`, each blended as
    // normal, multiply and screen.
    (
        [0.452941176, 0.435294118, 0.456862745, 0.226470588],
        [117, 107, 104],
    ),
    (
        [0.482352941, 0.541176471, 0.662745098, 0.258823529],
        [111, 89, 73],
    ),
    (
        [0.170588235, 0.294117647, 0.394117647, 0.067647059],
        [192, 157, 134],
    ),
    ([0.1, 0.2, 0.3, 0.442156863], [138, 122, 109]),
    ([0.2, 0.4, 0.6, 0.452941176], [125, 95, 71]),
    ([0.1, 0.2, 0.3, 0.089215686], [206, 177, 155]),
    (
        [0.350980392, 0.450980392, 0.550980392, 0.05],
        [157, 123, 105],
    ),
    ([0.400784314, 0.550588235, 0.700392157, 0.1], [142, 102, 77]),
    (
        [0.150196078, 0.300392157, 0.450588235, 0.05],
        [200, 159, 128],
    ),
    // The fill in `groupcmyk.pdf`.
    ([0., 1., 1., 0.], [231, 0, 17]),
];

/// Expected display color of inks: reference bytes with the default profile,
/// the device formula without it.
fn cmyk(v: [f64; 4]) -> [u8; 4] {
    let rgb = if cfg!(feature = "icc") {
        PROFILE_INKS
            .iter()
            .find(|(inks, _)| inks.iter().zip(v).all(|(a, b)| (a - b).abs() < 1e-8))
            .unwrap_or_else(|| panic!("no reference for {v:?}"))
            .1
    } else {
        [v[0], v[1], v[2]].map(|c| ((1. - (c + v[3]).min(1.)) * 255. + 0.5) as u8)
    };
    [rgb[0], rgb[1], rgb[2], 255]
}

#[test]
fn native_inks_reach_cmyk_groups() {
    const BASE: [f64; 4] = [0.2, 0.4, 0.6, 0.1];
    const SOURCES: [[u8; 4]; 3] = [[180, 120, 80, 90], [0, 0, 0, 200], [128, 128, 128, 0]];
    let draw = |name: &str, size: usize| {
        let canvas = Canvas::new(16, 16, WHITE);
        let sink = canvas.sink(size);
        Doc::open(&format!("pdf-color/{name}"))
            .draw(null(), &sink)
            .unwrap();
        canvas.take().unwrap().at(4, 4)
    };
    let mut legacy = 0;
    for kind in [
        "image", "axial", "radial", "mesh4", "mesh5", "mesh6", "mesh7",
    ] {
        for (i, source) in SOURCES.iter().enumerate() {
            for mode in ["normal", "multiply", "screen"] {
                let name = format!("native-{kind}-{i}-{mode}.pdf");
                let want = std::array::from_fn(|k| {
                    let s = f64::from(source[k]) / 255.;
                    let mixed = match mode {
                        "normal" => s,
                        "multiply" => BASE[k] + s - BASE[k] * s,
                        _ => BASE[k] * s,
                    };
                    f64::midpoint(BASE[k], mixed)
                });
                let got = draw(&name, size_of::<exr_draw_sink_ex>());
                near(got, &cmyk(want), 2, &name);
                if kind == "image" && mode == "normal" {
                    let old = draw(&name, offset_of!(exr_draw_sink_ex, image_cmyk));
                    for k in 0..3 {
                        legacy = legacy.max(got[k].abs_diff(old[k]));
                    }
                }
            }
        }
    }
    // Inks survive only when the sink accepts them.
    assert!(legacy > 3, "{legacy}");
    for (name, want) in [
        ("bad-decode", EXR_FORMAT),
        ("bad-mask", EXR_FORMAT),
        ("bad-intent", EXR_FORMAT),
        ("budget", EXR_LIMIT),
    ] {
        let doc = Doc::open(&format!("pdf-color/native-image-{name}.pdf"));
        assert_eq!(doc.render(WHITE).err().unwrap().code, want, "{name}");
    }
}

#[test]
fn shading_references_and_legacy_sinks() {
    let page = |name: &str| Doc::open(&format!("pdf-color/{name}.pdf")).render(WHITE);
    for (i, want) in oracle("pdf-color/shading-domain-oracle.bin")
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
    {
        let name = format!("shading-domain-{i}");
        near(page(&name).unwrap().at(8, 8), &want[..3], 1, &name);
    }
    for i in 0..11 {
        let e = page(&format!("shading-domain-bad-{i}")).err().unwrap();
        assert_eq!(e.code, EXR_FORMAT, "domain {i}");
    }
    for &[i, x, y, r, g, b, _, tolerance] in oracle("pdf-color/shading-geometry-oracle.bin")
        .as_chunks::<8>()
        .0
    {
        let name = format!("shading-geometry-{i}");
        let got = page(&name).unwrap().at(x.into(), y.into());
        near(got, &[r, g, b], tolerance, &name);
    }
    for &[i, status, r, g, b, _] in oracle("pdf-color/shading-function-oracle.bin")
        .as_chunks::<6>()
        .0
    {
        let name = format!("shading-function-{i}");
        match page(&name) {
            Ok(p) => {
                assert_eq!(status, 0, "{name}");
                near(p.at(8, 8), &[r, g, b], 2, &name);
            }
            Err(e) => assert_eq!(e.code, i32::from(status), "{name}"),
        }
    }
    let extents = oracle("pdf-color/shading-extent-oracle.rgba");
    assert_eq!(extents.len(), 40 * 1024);
    for (i, want) in extents.as_chunks::<1024>().0.iter().enumerate() {
        let name = format!("pdf-color/shading-extent-{i}.pdf");
        let got = Doc::open(&name).render(0).unwrap();
        assert!(
            got.bytes()
                .iter()
                .zip(want)
                .all(|(a, b)| a.abs_diff(*b) <= 2),
            "{name}"
        );
    }

    // The extension of a gradient is only visible to procedural consumers.
    let doc = Doc::open("pdf-color/shading-extent-5.pdf");
    let canvas = Canvas::new(16, 16, 0);
    let legacy = canvas.sink(offset_of!(exr_draw_sink_ex, paint));
    assert!(legacy.paint.is_none());
    doc.draw(null(), &legacy).unwrap();
    let full = Canvas::new(16, 16, 0);
    doc.draw(null(), &full.sink(size_of::<exr_draw_sink_ex>()))
        .unwrap();
    assert_eq!(canvas.take().unwrap().at(8, 8)[3], 0);
    assert_eq!(full.take().unwrap().at(8, 8)[3], 255);

    // A gradient that lies on the page does arrive as a bitmap.
    let doc = Doc::open("pdf-color/shading-axial.pdf");
    let canvas = Canvas::new(16, 16, 0);
    doc.draw(null(), &canvas.sink(offset_of!(exr_draw_sink_ex, paint)))
        .unwrap();
    near(
        canvas.take().unwrap().at(8, 8),
        &[120, 0, 135, 255],
        4,
        "axial bitmap",
    );
    let mut sink = exr_draw_sink_ex {
        struct_size: size_of::<exr_draw_sink_ex>(),
        ..Default::default()
    };
    sink.base.path = Some(log_path);
    assert_eq!(doc.draw(null(), &sink).unwrap_err().code, EXR_UNSUPPORTED);
}

#[test]
fn mesh_vertex_padding_and_packed_patches() {
    let render = |name: &str| Doc::open(&format!("render-audit/{name}.pdf")).render(WHITE);
    for name in ["mesh4-continue", "mesh5"] {
        let pixels = render(name).unwrap();
        near(pixels.at(20, 70), &[127, 52, 76], 4, name);
    }
    let patches = render("mesh6-packed").unwrap();
    assert_eq!(patches.at(20, 70), [255, 0, 0, 255]);
    assert_eq!(patches.at(80, 70), [0, 0, 255, 255]);
    assert_eq!(render("mesh5-incomplete").err().unwrap().code, EXR_FORMAT);
    assert_eq!(render("mask-cycle").err().unwrap().code, EXR_LIMIT);
}

#[test]
fn mesh_preparation_can_be_cancelled() {
    unsafe extern "C" fn accept(
        _: *mut c_void,
        _: *const exr_bitmap,
        _: *const f64,
        _: *mut exr_error,
    ) -> exr_status {
        EXR_OK
    }
    unsafe extern "C" fn stop(context: *mut c_void) -> i32 {
        // SAFETY: the context is the test's live counter.
        unsafe {
            *context.cast::<u32>() += 1;
            i32::from(*context.cast::<u32>() >= 40)
        }
    }
    let mut polls = 0u32;
    let control = exr_control {
        cancelled: Some(stop),
        context: (&raw mut polls).cast(),
        ..Default::default()
    };
    let mut sink = exr_draw_sink_ex {
        struct_size: size_of::<exr_draw_sink_ex>(),
        shading: Some(accept),
        ..Default::default()
    };
    let mut l = Log::default();
    sink.base.path = Some(log_path);
    sink.base.context = l.context();
    let doc = Doc::open("render-audit/mesh6-packed.pdf");
    let e = doc.draw_controlled(null(), &sink, &control).unwrap_err();
    assert_eq!(e.code, EXR_CANCELLED);
    assert!(polls <= 42, "{polls}");
}

#[test]
fn plain_sinks_get_glyph_space_outlines_and_masked_images() {
    let doc = Doc::open("pdf-public.pdf");
    let mut l = Log::default();
    let mut sink = exr_draw_sink {
        path: Some(log_path),
        context: l.context(),
        ..Default::default()
    };
    doc.draw_base(0, &sink).unwrap();
    assert_eq!((l.paths, l.first[0]), (1, 500.));
    assert!((l.scale - 0.01).abs() < 1e-12, "{}", l.scale);
    // Without an image callback the undecodable image is never touched.
    doc.draw_base(2, &sink).unwrap();
    assert_eq!(l.paths, 1);
    sink.image = Some(log_image);
    doc.draw_base(4, &sink).unwrap();
    assert_eq!(l.images, 1);
    let options = exr_fixed_render_options {
        channels: 4,
        background: WHITE,
        ..Default::default()
    };
    assert_eq!(
        doc.render_with(3, 1., options).err().unwrap().code,
        EXR_FORMAT
    );
    let masked = doc.render_with(4, 1., options).unwrap();
    assert_eq!(masked.at(0, 5), [255, 127, 127, 255]);
    assert_eq!(masked.at(0, 10), [127, 127, 255, 255]);
    l = Log {
        fail_path: true,
        ..Default::default()
    };
    sink.context = l.context();
    assert_eq!(doc.draw_base(0, &sink).unwrap_err().code, EXR_CANCELLED);
}

/// Uncompressed file from numbered object bodies, starting with object 1.
fn pdf(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n", i + 1).bytes());
        out.extend(body);
        out.extend(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for at in offsets {
        out.extend(format!("{at:010} 00000 n \n").bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .bytes(),
    );
    out
}
fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut out = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    out.extend(data);
    out.extend(b"\nendstream");
    out
}
/// One page with `extra` as objects 5 and up.
fn page(size: [u32; 2], resources: &str, content: &str, extra: &[Vec<u8>]) -> Doc {
    let [w, h] = size;
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Contents 4 0 R \
             /Resources << {resources} >> >>"
        )
        .into_bytes(),
        stream("", content.as_bytes()),
    ];
    objects.extend_from_slice(extra);
    Doc::memory(&pdf(&objects))
}

const TYPE3: &str = "/Font << /F1 5 0 R /F2 6 0 R >>";
fn type3(program: &str, content: &str, font: &str) -> Doc {
    let first = format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 600 500] /FontMatrix [.001 0 0 .001 0 0] \
         /FirstChar 65 /LastChar 66 /Widths [500 600] /Encoding << /Differences [65 /A /B] >> \
         /CharProcs << /A 7 0 R /B 8 0 R >> {font} >>"
    );
    let second = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
        /FontMatrix [.001 0 0 .001 0 0] /FirstChar 65 /LastChar 65 /Widths [1000] \
        /Encoding << /Differences [65 /C] >> /CharProcs << /C 9 0 R >> >>";
    page(
        [64, 64],
        TYPE3,
        content,
        &[
            first.into_bytes(),
            second.into(),
            stream("", program.as_bytes()),
            stream("", b"600 0 d0 0 0 300 500 re f"),
            stream("", b"1000 0 d0 0 0 1000 1000 re f"),
        ],
    )
}

#[test]
fn type3_programs_paint_and_reject_invalid_headers() {
    const TEXT: &str = "0 0 1 rg BT /F1 24 Tf 1 0 0 1 20 20 Tm (AB) Tj ET";
    const RESOURCES: &str = "/Resources << /Font << /F1 5 0 R /F2 6 0 R >> >>";
    let color = |doc: &Doc, x: u32, y: u32| doc.render(WHITE).unwrap().at(x, 63 - y);
    let doc = type3("500 0 d0 1 0 0 rg 0 0 500 500 re f", TEXT, RESOURCES);
    assert_eq!(color(&doc, 22, 22), [255, 0, 0, 255]);
    assert_eq!(color(&doc, 34, 22), [0, 0, 255, 255]);
    assert_eq!(color(&doc, 47, 22), [255; 4]);
    let doc = type3("500 0 0 0 500 500 d1 0 0 500 500 re f", TEXT, RESOURCES);
    assert_eq!(color(&doc, 22, 22), [0, 0, 255, 255]);
    // Adjustments move along the text matrix, here scaled by two.
    let doc = type3(
        "500 0 d0 0 0 500 500 re f",
        "BT /F1 12 Tf 2 0 0 2 4 20 Tm [(A) -1000 (A)] TJ ET",
        RESOURCES,
    );
    assert_eq!(color(&doc, 14, 22), [0, 0, 0, 255]);
    assert_eq!(color(&doc, 30, 22), [255; 4]);
    assert_eq!(color(&doc, 42, 22), [0, 0, 0, 255]);

    for program in [
        "0 0 1 1 re f",
        "q 500 0 d0 Q",
        "500 0 d0 500 0 d0",
        "500 1 d0",
        "500 0 1 1 0 0 d1",
        "500 0 0 0 500 500 d1 1 0 0 rg",
        "500 0 d0 q",
        "500 0 d0 BT",
        "500 0 d0 0 0 m",
        "500 0 d0 /Fm Do",
        "500 0 d0 BT /F1 500 Tf (A) Tj ET",
    ] {
        let doc = type3(program, TEXT, RESOURCES);
        assert_eq!(
            doc.render(WHITE).err().unwrap().code,
            EXR_FORMAT,
            "{program}"
        );
    }

    let nested = type3("500 0 d0 BT /F2 500 Tf 0 Tr (A) Tj ET", TEXT, RESOURCES);
    for fail_path in [true, false] {
        let mut l = Log {
            fail_path,
            ..Default::default()
        };
        let sink = exr_draw_sink {
            path: Some(log_path),
            state: Some(log_state),
            context: l.context(),
            ..Default::default()
        };
        let drawn = nested.draw_base(0, &sink);
        assert_eq!(l.depth, 0);
        if fail_path {
            assert_eq!(drawn.unwrap_err().code, EXR_CANCELLED);
            assert_eq!(l.paths, 1);
        } else {
            drawn.unwrap();
            assert!(l.paths > 1);
        }
    }
}

#[test]
fn scope_callbacks_balance_and_keep_the_first_error() {
    unsafe extern "C" fn state(c: *mut c_void, s: exr_draw_state, e: *mut exr_error) -> exr_status {
        // SAFETY: the context names the failing event, the error is writable.
        unsafe {
            if s == *c.cast::<exr_draw_state>() {
                (*e).code = EXR_IO;
                (&raw mut (*e).message).cast::<[u8; 6]>().write(*b"state\0");
            }
        }
        EXR_OK
    }
    let doc = page([40, 40], "", "q 1 0 0 rg 0 0 10 10 re f Q", &[]);
    for mut event in [EXR_DRAW_SAVE, EXR_DRAW_RESTORE] {
        let sink = exr_draw_sink {
            state: Some(state),
            context: (&raw mut event).cast(),
            ..Default::default()
        };
        let e = doc.draw_base(0, &sink).unwrap_err();
        assert_eq!((e.code, e.message.as_str()), (EXR_IO, "state"));
    }
    // Paths arrive in device space with the transform already applied.
    let mut l = Log::default();
    let mut sink = exr_draw_sink_ex {
        struct_size: size_of::<exr_draw_sink_ex>(),
        ..Default::default()
    };
    sink.base.path = Some(log_path);
    sink.base.state = Some(log_state);
    sink.base.context = l.context();
    let doc = page([40, 40], "", "q 1 0 0 1 10 10 cm 0 0 10 10 re f Q", &[]);
    doc.draw([2., 0., 0., -3., 5., 100.].as_ptr(), &sink)
        .unwrap();
    assert_eq!((l.paths, l.depth, l.first), (1, 0, [25., 70.]));
}

#[test]
fn text_continues_after_measured_widths() {
    // Two-byte codes with explicit widths: the second string has to start
    // 0.3 em after the first, not at the default width of one em.
    let font = b"<< /Type /Font /Subtype /Type0 /BaseFont /EXRPDFTest /Encoding /Identity-H \
        /DescendantFonts [6 0 R] >>";
    let file = oracle("pdf-public.pdf");
    // The embedded font has no cmap. Identity maps CID 1 to a blank
    // glyph and CID 2 to a filled rectangle, so use CID 2 to see both pens.
    let start = find(&file, b"\n13 0 obj\n") + 10;
    let end = start + find(&file[start..], b"\nendobj");
    let descendant = "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /EXRPDFTest \
        /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> \
        /FontDescriptor 7 0 R /DW 1000 /W [1 [300 300]] >>";
    let descriptor = "<< /Type /FontDescriptor /FontName /EXRPDFTest /Flags 4 /FontFile2 8 0 R >>";
    let render = |content: &str| {
        page(
            [64, 64],
            "/Font << /F 5 0 R >>",
            content,
            &[
                font.to_vec(),
                descendant.into(),
                descriptor.into(),
                file[start..end].to_vec(),
            ],
        )
        .render(WHITE)
        .unwrap()
    };
    let split = render("BT /F 20 Tf 4 20 Td <0002> Tj <0002> Tj ET");
    let joined = render("BT /F 20 Tf 4 20 Td <00020002> Tj ET");
    assert!(joined.bytes().contains(&0));
    assert_eq!(split.bytes(), joined.bytes());
    // CID 1 has no outline, but its width must still move the pen.
    let blank_first = render("BT /F 20 Tf 4 20 Td <0001> Tj <0002> Tj ET");
    let shifted = render("BT /F 20 Tf 10 20 Td <0002> Tj ET");
    assert_eq!(blank_first.bytes(), shifted.bytes());
    assert_ne!(joined.bytes(), shifted.bytes());
}
fn find(data: &[u8], needle: &[u8]) -> usize {
    data.windows(needle.len())
        .position(|w| w == needle)
        .unwrap()
}

#[test]
fn inline_image_errors_agree_between_rendering_and_text() {
    for content in [
        "BI ID x EI",
        "1 BI /W 1 /H 1 /BPC 8 /CS /G ID x EI",
        "BI /W 1 /W 2 /H 1 /BPC 8 /CS /G ID x EI",
        "BI /W 0 /H 1 /BPC 8 /CS /G ID x EI",
        "BI /W 1 /H 1 /BPC 3 /CS /G ID x EI",
        "BI /W 1 /H 1 /BPC 8 /CS /G ID xEI",
        "BI /W 1 /H 1 /BPC 8 /CS /G ID x EIfoo",
        "BI /W 1 /H 1 /BPC 8 /CS /G ID x",
        "BI /W 1 /H 1 /BPC 8 /CS /G /F [] ID x EI",
        "BI /W 1 /H 1 /BPC 8 /CS /Cycle ID x EI",
        "BI /W 1 /H 1 /BPC 8 /CS /G /F /AHx ID 00 EI",
        "BI /W 1 /H 1 /BPC 8 /CS /G /F /Fl ID junk EI",
        "BI /W 1 /H 1 /BPC 8 /CS /G /F /DCT ID junk EI",
        "BT BI /W 1 /H 1 /BPC 8 /CS /G ID x EI ET",
        "BI /W 1 /H 1 /BPC 8 /CS /G /Unknown [1 0 R] ID x EI",
    ] {
        let doc = page([32, 32], "/ColorSpace << /Cycle /Cycle >>", content, &[]);
        assert_eq!(
            doc.render(WHITE).err().unwrap().code,
            EXR_FORMAT,
            "{content}"
        );
        let (mut text, mut e) = (null_mut(), exr_error::default());
        // SAFETY: the document is live and both outputs are writable.
        let code = unsafe { exr_fixed_load_text(doc.0, 0, null(), &mut text, &mut e) };
        assert_eq!(code, EXR_FORMAT, "{content}");
        assert!(text.is_null());
    }
}

#[test]
fn device_n_none_and_tiled_images() {
    let doc = page(
        [64, 16],
        "/ColorSpace << /S [/DeviceN [/None /None] /DeviceRGB null] >>",
        "0 1 0 rg 0 0 64 16 re f /S cs 1 1 scn 0 0 8 8 re f",
        &[],
    );
    assert_eq!(doc.render(WHITE).unwrap().at(4, 11), [0, 255, 0, 255]);

    let doc = page(
        [96, 72],
        "/XObject << /I 5 0 R /F 6 0 R >>",
        "q 0 24 -24 0 96 0 cm /I Do Q q 12 0 0 12 12 42 cm /F Do Q",
        &[
            stream(
                "/Type /XObject /Subtype /Image /Width 128 /Height 128 /BitsPerComponent 8 /ColorSpace /DeviceGray",
                &[b'@'; 128 * 128],
            ),
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 3 2] /Group << /S /Transparency /I true >> \
                 /Resources << /XObject << /Im 7 0 R >> >>",
                b"q .25 0 2 2 re W n -3 0 .5 2 3 0 cm /Im Do Q",
            ),
            stream(
                "/Type /XObject /Subtype /Image /Width 2 /Height 2 /BitsPerComponent 8 /ColorSpace /DeviceRGB",
                b"ABCDEFGHIJKL",
            ),
        ],
    );
    let full = doc.render(WHITE).unwrap();
    near(full.at(80, 58), &[64, 64, 64], 1, "image");
    assert!(full.at(21, 17)[0] < 128);
    let tile = |x, y, w, h, work_budget| {
        let options = exr_fixed_render_options {
            channels: 4,
            background: WHITE,
            work_budget,
            ..Default::default()
        };
        let (mut b, mut e) = (exr_bitmap::default(), exr_error::default());
        // SAFETY: the options and outputs live through the synchronous call.
        let code =
            unsafe { exr_fixed_render_tile(doc.0, 0, 1., x, y, w, h, &options, &mut b, &mut e) };
        result(code, &e).map(|()| Pixels(b))
    };
    // A remote image costs nothing, a visible one is charged in full.
    assert_eq!(tile(0, 0, 8, 8, 8192).unwrap().at(2, 2), [255; 4]);
    assert_eq!(tile(76, 52, 8, 8, 8192).err().unwrap().code, EXR_LIMIT);
    for y in (0..72).step_by(24) {
        for x in (0..96).step_by(24) {
            let part = tile(x, y, 24, 24, 0).unwrap();
            for row in 0..24 {
                let at = ((y + row) * full.0.stride + x * 4) as usize;
                let from = (row * part.0.stride) as usize;
                assert_eq!(
                    part.bytes()[from..from + 96],
                    full.bytes()[at..at + 96],
                    "tile {x},{y} row {row}"
                );
            }
        }
    }
}

#[test]
fn group_color_spaces() {
    let center = |name: &str| {
        Doc::open(&format!("pdf-color/{name}.pdf"))
            .render(WHITE)
            .unwrap()
            .at(8, 8)
    };
    near(center("group-k-true"), &[127, 127, 255, 255], 1, "knockout");
    for name in ["group-k-false", "group-k-default", "group-k-null"] {
        near(center(name), &[127, 0, 128, 255], 1, name);
    }
    near(center("grouprgb"), &[255, 0, 0, 255], 0, "rgb");
    near(center("groupgray"), &[129, 129, 129, 255], 5, "gray");
    near(center("groupcmyk"), &cmyk([0., 1., 1., 0.]), 1, "cmyk");
    for (name, want) in [
        ("group-k-bad", EXR_FORMAT),
        ("mixed-rgb-nonisolated", EXR_FORMAT),
        ("mixed-rgb-bad-space", EXR_UNSUPPORTED),
    ] {
        let doc = Doc::open(&format!("pdf-color/{name}.pdf"));
        assert_eq!(doc.render(WHITE).err().unwrap().code, want, "{name}");
    }
}

#[test]
fn native_font_policy_preserves_embedded_and_host_face_ownership() {
    let pdf = oracle("pdf-public.pdf");
    let options = exr_fixed_render_options {
        channels: 4,
        background: WHITE,
        ..Default::default()
    };
    let bare = Doc::memory(&pdf);
    assert_eq!(
        bare.render_with(1, 1., options).err().unwrap().code,
        EXR_FORMAT
    );
    let embedded = bare.render(WHITE).unwrap();
    let collection = oracle("fonts/collection.ttc");
    let source = exr_font_input {
        data: collection.as_ptr().cast(),
        size: collection.len(),
        face_index: 1,
    };
    let mut e = exr_error::default();
    let mut font = null_mut();
    let mut handle = null_mut();
    // SAFETY: all inputs are live for the synchronous calls. The opened document
    // owns its fallback data independently of the caller's font handle.
    unsafe {
        result(exr_font_create_glyphs(&source, 1, &mut font, &mut e), &e).unwrap();
        let open = exr_fixed_open_options {
            struct_size: size_of::<exr_fixed_open_options>(),
            fallback_font: font,
            ..Default::default()
        };
        let status = exr_fixed_open_memory(
            EXR_PDF,
            pdf.as_ptr().cast(),
            pdf.len(),
            &open,
            &mut handle,
            &mut e,
        );
        exr_font_free(font);
        result(status, &e).unwrap();
    }
    drop(collection);
    let doc = Doc(handle);
    assert_eq!(embedded.bytes(), doc.render(WHITE).unwrap().bytes());
    assert_eq!(
        doc.render_with(1, 1., options).unwrap().at(7, 5),
        [0, 0, 0, 255]
    );
    assert_eq!(
        doc.render_with(3, 1., options).err().unwrap().code,
        EXR_FORMAT
    );
}

#[test]
fn canvas_mask_depth_and_cycle_have_distinct_errors() {
    let mut data = [255_u8; 4];
    let bytes = exr_bitmap {
        width: 1,
        height: 1,
        channels: 4,
        stride: 4,
        pixels: data.as_mut_ptr(),
    };
    let matrix = [1., 0., 0., 1., 0., 0.];
    let mut chain = [exr_image_layer {
        bitmap: bytes,
        mask_mode: EXR_MASK_ALPHA as u32,
        ..Default::default()
    }; 17];
    for i in 0..16 {
        chain[i].mask = &raw mut chain[i + 1];
    }
    let draw = |input: *const exr_image_layer| {
        let c = Canvas::new(1, 1, WHITE);
        let mut e = exr_error::default();
        // SAFETY: each node and its pixel data stay live until the call returns.
        unsafe { exr_canvas_image(c.0, input, matrix.as_ptr(), 1., &mut e) }
    };
    assert_eq!(draw(&chain[1]), EXR_OK);
    assert_eq!(draw(&chain[0]), EXR_LIMIT);
    chain[0].mask = &raw mut chain[0];
    assert_eq!(draw(&chain[0]), EXR_ARGUMENT);
    chain[16].mask = &raw mut chain[16];
    assert_eq!(draw(&chain[1]), EXR_LIMIT);
}

#[test]
fn malformed_coded_image_headers_fail_lazily() {
    for file in [
        "pdf-jpeg-cmyk-bad-dimensions.pdf",
        "pdf-jpeg-cmyk-bad-channels.pdf",
    ] {
        assert_eq!(
            Doc::open(file).render(WHITE).err().unwrap().code,
            EXR_FORMAT
        );
    }
    let data = oracle("pdf-jbig2-mmr.pdf");
    let filter = find(&data, b"/JBIG2Decode");
    let start = filter + find(&data[filter..], b"stream\n") + 7;
    assert!(Doc::memory(&data).render(WHITE).is_ok());
    for (pos, value) in [(7, 255), (34, 0), (41, 255)] {
        let mut copy = data.clone();
        copy[start + pos] = value;
        assert_eq!(
            Doc::memory(&copy).render(WHITE).err().unwrap().code,
            EXR_FORMAT
        );
    }
}

#[test]
fn device_color_defaults_do_not_reenter_the_same_resource() {
    for (name, paint) in [
        ("Gray", ".5 g"),
        ("RGB", ".2 .5 .7 rg"),
        ("CMYK", "0 1 1 0 k"),
    ] {
        let ops = format!("{paint} 0 0 8 8 re f");
        let plain = page([8, 8], "", &ops, &[]).render(WHITE).unwrap();
        for replacement in [
            format!("/Device{name}"),
            format!("[/Device{name}]"),
            format!("/Alias /Alias /Device{name}"),
        ] {
            let resources = format!("/ColorSpace << /Default{name} {replacement} >>");
            let got = page([8, 8], &resources, &ops, &[]).render(WHITE).unwrap();
            assert_eq!(got.bytes(), plain.bytes(), "{resources}");
        }
    }
    for invalid in [
        "/CalGray",
        "[/Indexed /DeviceRGB 0 <FF0000>]",
        "/Loop /Loop /Loop",
    ] {
        let resources = format!("/ColorSpace << /DefaultRGB {invalid} >>");
        let doc = page([8, 8], &resources, ".1 .2 .3 rg 0 0 8 8 re f", &[]);
        assert_eq!(doc.render(WHITE).err().unwrap().code, EXR_FORMAT);
    }
}

#[test]
fn anonymous_type3_requires_matching_geometry_and_preserves_mapped_text() {
    fn read(program: &str, mapped: &str) -> String {
        let face = "/Font << /F << /Type /Font /Subtype /Type3 /FontBBox [0 -1 1 1] /FontMatrix [1 0 0 -1 0 0] /FirstChar 10 /LastChar 10 /Widths [.278] /ToUnicode 5 0 R /Encoding << /Differences [10 /10] >> /CharProcs << /10 6 0 R >> >> >>";
        let cmap = format!(
            "begincmap 1 begincodespacerange <00> <ff> endcodespacerange 1 beginbfchar <0a> <{mapped}> endbfchar endcmap"
        );
        let proc = format!(".278 0 .094 -.76 .184 0 d1 q {program} Q");
        let doc = page(
            [24, 24],
            face,
            "BT 3 Tr /F 12 Tf <0A> Tj ET",
            &[stream("", cmap.as_bytes()), stream("", proc.as_bytes())],
        );
        let (mut text, mut error, mut len) = (null_mut(), exr_error::default(), 0);
        // SAFETY: all handles live until the string has been copied.
        unsafe {
            result(
                exr_fixed_load_text(doc.0, 0, null(), &mut text, &mut error),
                &error,
            )
            .unwrap();
            let data = exr_fixed_text_string(text, &mut len);
            assert!(!data.is_null());
            let bytes = std::slice::from_raw_parts(data.cast::<u8>(), len).to_vec();
            exr_fixed_text_free(text);
            String::from_utf8(bytes).unwrap()
        }
    }
    let contour = ".094 -.760 m .184 -.760 l .184 0 l .094 0 l h f";
    assert_eq!(read(contour, "FFFD"), "l");
    assert_eq!(read(contour, "0054"), "T");
    assert_eq!(read(".094 -.710 .09 .71 re f", "FFFD"), "\u{fffd}");
}

#[test]
fn transformed_rectangles_retain_each_vertex_and_close_after_retry() {
    type Vertex = (exr_path_verb, [f64; 2]);
    #[derive(Default)]
    struct Paths {
        stop: bool,
        seen: Vec<(u32, Vec<Vertex>)>,
    }
    unsafe extern "C" fn trace(
        context: *mut c_void,
        segments: *const exr_path_segment,
        count: usize,
        matrix: *const f64,
        style: *const exr_draw_style,
        _: *mut exr_error,
    ) -> exr_status {
        if segments.is_null() || style.is_null() {
            return EXR_ARGUMENT;
        }
        // SAFETY: this synchronous callback borrows a live Paths instance,
        // count segments, a style and optionally the six affine coefficients.
        unsafe {
            let paths = &mut *context.cast::<Paths>();
            let m = if matrix.is_null() {
                [1., 0., 0., 1., 0., 0.]
            } else {
                *matrix.cast::<[f64; 6]>()
            };
            let vertices = std::slice::from_raw_parts(segments, count)
                .iter()
                .map(|item| {
                    let p = item.points[0];
                    (
                        item.verb,
                        if item.verb == EXR_PATH_CLOSE {
                            [0., 0.]
                        } else {
                            [
                                p.x * m[0] + p.y * m[2] + m[4],
                                p.x * m[1] + p.y * m[3] + m[5],
                            ]
                        },
                    )
                })
                .collect();
            paths.seen.push(((*style).fill, vertices));
            if paths.stop { EXR_IO } else { EXR_OK }
        }
    }
    let mut bytes = oracle("pdf-page-view.pdf");
    let crop = bytes.windows(11).position(|v| v == b"10 10 12 12").unwrap();
    bytes[crop..crop + 11].copy_from_slice(b"00 00 06 06");
    let doc = Doc::memory(&bytes);
    let mut paths = Paths {
        stop: true,
        ..Default::default()
    };
    let sink = exr_draw_sink_ex {
        struct_size: size_of::<exr_draw_sink_ex>(),
        base: exr_draw_sink {
            context: (&raw mut paths).cast(),
            path: Some(trace),
            ..Default::default()
        },
        ..Default::default()
    };
    let m = [2., 1., -1., 3., 11., 17.];
    assert_eq!(doc.draw(m.as_ptr(), &sink).unwrap_err().code, EXR_IO);
    assert_eq!(paths.seen.len(), 1);
    paths.stop = false;
    paths.seen.clear();
    doc.draw(m.as_ptr(), &sink).unwrap();
    let expected = [
        (0x0000_00ff, [0., 0., 8., 6.]),
        (0xff00_00ff, [2., 1., 4., 2.]),
        (0x00ff_00ff, [4., 1., 6., 2.]),
        (0x0000_ffff, [2., 2., 4., 3.]),
        (0xffff_00ff, [4., 2., 6., 3.]),
    ];
    assert_eq!(paths.seen.len(), expected.len());
    for ((fill, vertices), (color, [x, y, r, b])) in paths.seen.into_iter().zip(expected) {
        let point = |x: f64, y: f64| [2. * x - y + 11., x + 3. * y + 17.];
        assert_eq!(fill, color);
        assert_eq!(
            vertices,
            [
                (EXR_PATH_MOVE, point(x, y)),
                (EXR_PATH_LINE, point(r, y)),
                (EXR_PATH_LINE, point(r, b)),
                (EXR_PATH_LINE, point(x, b)),
                (EXR_PATH_CLOSE, [0., 0.]),
            ]
        );
    }
}

#[test]
fn image_sampling_integrates_source_and_alpha_at_the_same_four_taps() {
    let source = [0, 255, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255];
    for masked in [false, true] {
        let mask = if masked { "/SMask 6 0 R" } else { "" };
        let image = stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width 4 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceRGB /Interpolate false {mask}"
            ),
            &source,
        );
        let alpha = stream(
            "/Type /XObject /Subtype /Image /Width 4 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray",
            &[0, 255, 255, 0],
        );
        let doc = page([1, 1], "/XObject << /I 5 0 R >>", "/I Do", &[image, alpha]);
        // The quarter points select red and blue. A centered or prefiltered
        // sample incorrectly brings in green. The mask removes just the blue.
        let expected = if masked {
            [255, 0, 0, 128]
        } else {
            [128, 0, 128, 255]
        };
        assert_eq!(doc.render(0).unwrap().at(0, 0), expected);
    }
}

#[test]
fn fractional_rectangles_and_transformed_clips_replay_exactly() {
    // Closed boxes use the intersection area. Returning to the start with a
    // fifth point retains the four half-open samples of the general clipper.
    for (content, expected) in [
        ("0 0 4 0.6 re f", 102),
        ("0 0 4 0.6 re W n -5 -5 20 20 re f", 102),
        (
            "0 0 m 4 0 l 4 0.6 l 0 0.6 l 0 0 l W n -5 -5 20 20 re f",
            127,
        ),
        ("1 1 -1 1 2 0 cm 0 0 2 2 re W n -4 -4 8 8 re f", 127),
    ] {
        let doc = page([4, 4], "", content, &[]);
        let direct = doc.render(WHITE).unwrap();
        assert_eq!(
            direct.at(1, 3),
            [expected, expected, expected, 255],
            "{content}"
        );
        let canvas = Canvas::new(4, 4, WHITE);
        let sink = canvas.sink(size_of::<exr_draw_sink_ex>());
        doc.draw([1., 0., 0., -1., 0., 4.].as_ptr(), &sink).unwrap();
        let replay = canvas.take().unwrap();
        assert_eq!(replay.bytes(), direct.bytes(), "{content}");
    }
}
