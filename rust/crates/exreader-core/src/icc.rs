// SPDX-License-Identifier: MIT

//! Optional ICC transforms for renderers. Enable the non-default `icc` feature.
//!
//! The MIT-licensed `lcms2` wrapper uses `lcms2-sys/static` to build the
//! bundled LittleCMS CPU implementation. No EXReader C objects are linked.
//! The public-domain Argyll CMYK data comes from `src/profiles` in the
//! repository. Distribute `licenses/default-cmyk-profile.txt` with enabled builds.
//!
//! Only the decompressed fallback profile bytes are cached globally. Cloning
//! an `IccProfile` shares its private context and at most seven transforms.
//! Cancellation is checked outside the context lock, between bounded batches.
//! Profile payload, tag and scratch limits do not meter native allocations
//! inside LittleCMS. Hosts should also bound worker memory for untrusted input.

mod black;

use crate::error::{Control, Error, Result, check_cancelled};
use flate2::read::ZlibDecoder;
use lcms2::{DisallowCache, Flags, PixelFormat, Profile, ThreadContext, Transform};
use std::io::Read;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// Maximum size of decoded ICC profile data.
pub const MAX_PROFILE_BYTES: usize = 4 * 1024 * 1024;
/// Cumulative tag-data budget, counting aliased ranges separately.
pub const MAX_TAG_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_BYTES: usize = 227_488;
const CHUNK: usize = 256;
const BUNDLED: &[u8] = include_bytes!("../../../../src/profiles/default_cmyk.icc.zlib");

/// The four standard ICC rendering intents, with the SDK's numeric ordering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Intent {
    /// Preserve overall visual relationships.
    Perceptual,
    /// Map media white to white and enable black point compensation.
    #[default]
    RelativeColorimetric,
    /// Preserve saturation.
    Saturation,
    /// Preserve the source media white point.
    AbsoluteColorimetric,
}

impl TryFrom<u32> for Intent {
    type Error = Error;

    fn try_from(value: u32) -> Result<Self> {
        match value {
            0 => Ok(Self::Perceptual),
            1 => Ok(Self::RelativeColorimetric),
            2 => Ok(Self::Saturation),
            3 => Ok(Self::AbsoluteColorimetric),
            _ => Err(Error::argument("Invalid rendering intent")),
        }
    }
}

impl Intent {
    fn native(self) -> lcms2::Intent {
        match self {
            Self::Perceptual => lcms2::Intent::Perceptual,
            Self::RelativeColorimetric => lcms2::Intent::RelativeColorimetric,
            Self::Saturation => lcms2::Intent::Saturation,
            Self::AbsoluteColorimetric => lcms2::Intent::AbsoluteColorimetric,
        }
    }

    fn flags(self) -> Flags<DisallowCache> {
        let flags = Flags::NO_CACHE | Flags::NO_OPTIMIZE;
        if self == Self::RelativeColorimetric {
            flags | Flags::BLACKPOINT_COMPENSATION
        } else {
            flags
        }
    }
}

/// Input channel layout. Device samples are normalized to 0..1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSpace {
    /// One gray component.
    Gray,
    /// Red, green, blue.
    Rgb,
    /// Cyan, magenta, yellow, black.
    Cmyk,
    /// CIE L* in 0..100 and a*, b* in -128..127.
    Lab,
}

impl ColorSpace {
    /// Number of packed components per sample, excluding alpha.
    pub const fn channels(self) -> usize {
        match self {
            Self::Gray => 1,
            Self::Rgb | Self::Lab => 3,
            Self::Cmyk => 4,
        }
    }
}

/// Shared immutable fallback data. Decompression is bounded even if the
/// compressed resource has been replaced with a larger stream.
pub fn default_cmyk_bytes() -> Result<&'static [u8]> {
    static DATA: OnceLock<Result<Box<[u8]>>> = OnceLock::new();
    DATA.get_or_init(|| {
        let mut raw = Vec::with_capacity(DEFAULT_BYTES);
        ZlibDecoder::new(BUNDLED)
            .take((DEFAULT_BYTES + 1) as u64)
            .read_to_end(&mut raw)
            .map_err(|_| Error::format("Cannot decompress the default CMYK profile"))?;
        if raw.len() != DEFAULT_BYTES || raw.get(16..20) != Some(b"CMYK") {
            return Err(Error::format("Invalid default CMYK resource"));
        }
        Ok(raw.into_boxed_slice())
    })
    .as_deref()
    .map_err(Clone::clone)
}

fn word(data: &[u8], offset: usize) -> usize {
    u32::from_be_bytes(
        data[offset..offset + 4]
            .try_into()
            .expect("validated ICC field"),
    ) as usize
}

fn inspect(data: &[u8]) -> Result<Option<ColorSpace>> {
    if data.len() < 132 || &data[36..40] != b"acsp" {
        return Ok(None);
    }
    let size = word(data, 0);
    let count = word(data, 128);
    if size > data.len() || size < 132 || count > (size - 132) / 12 {
        return Ok(None);
    }
    if count > 4096 {
        return Err(Error::limit("Too many ICC tags"));
    }
    let mut budget = MAX_TAG_BYTES;
    for entry in data[132..132 + count * 12].as_chunks::<12>().0 {
        let start = word(entry, 4);
        let len = word(entry, 8);
        if start > size || len > size - start {
            return Ok(None);
        }
        budget = budget
            .checked_sub(len)
            .ok_or_else(|| Error::limit("ICC tag budget exhausted"))?;
        let tag = &data[start..start + len];
        if tag.len() >= 16 && &tag[..4] == b"mpet" && word(tag, 12) > 64 {
            return Err(Error::limit("ICC pipeline exceeds 64 stages"));
        }
    }
    Ok(match &data[16..20] {
        b"GRAY" => Some(ColorSpace::Gray),
        b"RGB " => Some(ColorSpace::Rgb),
        b"CMYK" => Some(ColorSpace::Cmyk),
        b"Lab " => Some(ColorSpace::Lab),
        _ => None,
    })
}

type Rgb = [f64; 3];
type Cmyk = [f64; 4];
type Pipeline<I, O> = Transform<I, O, ThreadContext, DisallowCache>;

enum Forward {
    Gray(Pipeline<f64, Rgb>),
    Three(Pipeline<Rgb, Rgb>),
    Cmyk(Pipeline<Cmyk, Rgb>),
    Compensated(black::Compensated),
}

// Rust drops fields in declaration order. The context must outlive its
// profiles and transforms, even when a partially initialized engine fails.
struct Engine {
    forward: [Option<Forward>; 4],
    reverse: Option<Pipeline<Rgb, Cmyk>>,
    input: Profile<ThreadContext>,
    output: Profile<ThreadContext>,
    context: ThreadContext,
}

impl Engine {
    fn pipeline<I: lcms2::Pod>(
        &self,
        format: PixelFormat,
        intent: Intent,
    ) -> Result<Pipeline<I, Rgb>> {
        Transform::new_flags_context(
            &self.context,
            &self.input,
            format,
            &self.output,
            PixelFormat::RGB_DBL,
            intent.native(),
            intent.flags(),
        )
        .map_err(|_| Error::format("ICC rendering intent is unavailable"))
    }

    fn forward(&mut self, space: ColorSpace, intent: Intent) -> Result<&Forward> {
        let index = intent as usize;
        if self.forward[index].is_none() {
            self.forward[index] = Some(match space {
                ColorSpace::Gray => Forward::Gray(self.pipeline(PixelFormat::GRAY_DBL, intent)?),
                ColorSpace::Rgb => Forward::Three(self.pipeline(PixelFormat::RGB_DBL, intent)?),
                ColorSpace::Cmyk => match black::Compensated::new(self, intent)? {
                    Some(compensated) => Forward::Compensated(compensated),
                    None => Forward::Cmyk(self.pipeline(PixelFormat::CMYK_DBL, intent)?),
                },
                ColorSpace::Lab => Forward::Three(self.pipeline(PixelFormat::Lab_DBL, intent)?),
            });
        }
        Ok(self.forward[index].as_ref().expect("initialized transform"))
    }

    fn reverse(&mut self) -> Result<&Pipeline<Rgb, Cmyk>> {
        if self.reverse.is_none() {
            let intent = Intent::RelativeColorimetric;
            self.reverse = Some(
                Transform::new_flags_context(
                    &self.context,
                    &self.output,
                    PixelFormat::RGB_DBL,
                    &self.input,
                    PixelFormat::CMYK_DBL,
                    intent.native(),
                    intent.flags(),
                )
                .map_err(|_| Error::format("ICC inverse transform is unavailable"))?,
            );
        }
        Ok(self.reverse.as_ref().expect("initialized inverse"))
    }
}

/// An ICC input profile and its lazily constructed, thread-safe transforms.
/// Input bytes and operation callbacks need not outlive construction.
#[derive(Clone)]
pub struct IccProfile {
    space: ColorSpace,
    engine: Arc<Mutex<Engine>>,
}

impl IccProfile {
    /// Open embedded profile data. Unusable or mismatched profiles return
    /// `Ok(None)` to allow PDF Alternate fallback. Limits and cancellation
    /// are explicit errors.
    pub fn open(
        data: &[u8],
        channels: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Self>> {
        if data.len() > MAX_PROFILE_BYTES {
            return Err(Error::limit("ICC profile exceeds 4 MiB"));
        }
        check_cancelled(control)?;
        let Some(space) = inspect(data)? else {
            return Ok(None);
        };
        if space.channels() != channels {
            return Ok(None);
        }
        let context = ThreadContext::new();
        let Ok(input) = Profile::new_icc_context(&context, data) else {
            return Ok(None);
        };
        let output = Profile::new_srgb_context(&context);
        let mut engine = Engine {
            forward: [None, None, None, None],
            reverse: None,
            input,
            output,
            context,
        };
        let available = engine.forward(space, Intent::default()).is_ok();
        check_cancelled(control)?;
        Ok(available.then(|| Self {
            space,
            engine: Arc::new(Mutex::new(engine)),
        }))
    }

    /// Open the built-in CMYK display profile. The reverse transform is
    /// initialized on first use by `from_rgb`.
    pub fn default_cmyk(control: Option<&Control<'_>>) -> Result<Self> {
        check_cancelled(control)?;
        Self::open(default_cmyk_bytes()?, 4, control)?
            .ok_or_else(|| Error::format("Default CMYK profile unavailable"))
    }

    /// Input color space.
    pub fn color_space(&self) -> ColorSpace {
        self.space
    }

    fn lock(&self) -> Result<MutexGuard<'_, Engine>> {
        self.engine
            .lock()
            .map_err(|_| Error::format("ICC context unavailable"))
    }

    /// Convert one input sample to normalized sRGB.
    pub fn to_rgb(&self, sample: &[f64], intent: Intent) -> Result<Rgb> {
        let mut output = [[0.0; 3]];
        self.to_rgb_batch(sample, &mut output, intent, None)?;
        Ok(output[0])
    }

    /// Convert normalized sRGB to normalized CMYK using the relative
    /// colorimetric inverse with black point compensation.
    pub fn from_rgb(&self, rgb: Rgb) -> Result<Cmyk> {
        if self.space != ColorSpace::Cmyk {
            return Err(Error::argument("Inverse conversion requires CMYK"));
        }
        check_finite(&rgb)?;
        let mut out = [[0.0; 4]];
        self.lock()?
            .reverse()?
            .transform_pixels(&[rgb.map(unit)], &mut out);
        check_finite(&out[0])?;
        Ok(out[0].map(|v| unit(v / 100.0)))
    }

    /// Convert a batch of normalized sRGB pixels into normalized CMYK.
    /// The inverse transform is created once per profile. A cancelled call
    /// can leave a converted prefix in the output.
    pub fn from_rgb_batch(
        &self,
        rgb: &[Rgb],
        cmyk: &mut [Cmyk],
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        if self.space != ColorSpace::Cmyk || rgb.len() != cmyk.len() {
            return Err(Error::argument("Invalid CMYK inverse batch"));
        }
        check_cancelled(control)?;
        let mut input = [[0.0; 3]; CHUNK];
        for (src, dst) in rgb.chunks(CHUNK).zip(cmyk.chunks_mut(CHUNK)) {
            check_finite(src.as_flattened())?;
            for (sample, slot) in src.iter().zip(&mut input) {
                *slot = sample.map(unit);
            }
            self.lock()?
                .reverse()?
                .transform_pixels(&input[..src.len()], dst);
            check_finite(dst.as_flattened())?;
            for component in dst.as_flattened_mut() {
                *component = unit(*component / 100.0);
            }
            check_cancelled(control)?;
        }
        Ok(())
    }

    /// Convert packed input to sRGB pixels. On cancellation or a late
    /// failure earlier chunks may have been written.
    pub fn to_rgb_batch(
        &self,
        samples: &[f64],
        rgb: &mut [Rgb],
        intent: Intent,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let channels = self.space.channels();
        if rgb.len().checked_mul(channels) != Some(samples.len()) {
            return Err(Error::argument("Invalid ICC sample count"));
        }
        check_cancelled(control)?;
        for (chunk, output) in samples.chunks(CHUNK * channels).zip(rgb.chunks_mut(CHUNK)) {
            check_finite(chunk)?;
            {
                let mut engine = self.lock()?;
                let percent = |s: &[f64]| -> Cmyk { std::array::from_fn(|i| unit(s[i]) * 100.0) };
                match engine.forward(self.space, intent)? {
                    Forward::Gray(t) => {
                        apply(
                            |i, o| t.transform_pixels(i, o),
                            chunk,
                            output,
                            |s| unit(s[0]),
                        );
                    }
                    Forward::Three(t) if self.space == ColorSpace::Lab => {
                        apply(
                            |i, o| t.transform_pixels(i, o),
                            chunk,
                            output,
                            |s| {
                                [
                                    s[0].clamp(0., 100.),
                                    s[1].clamp(-128., 127.),
                                    s[2].clamp(-128., 127.),
                                ]
                            },
                        );
                    }
                    Forward::Three(t) => {
                        apply(
                            |i, o| t.transform_pixels(i, o),
                            chunk,
                            output,
                            |s| [unit(s[0]), unit(s[1]), unit(s[2])],
                        );
                    }
                    Forward::Cmyk(t) => {
                        apply(|i, o| t.transform_pixels(i, o), chunk, output, percent);
                    }
                    Forward::Compensated(t) => {
                        apply(|i, o| t.transform_pixels(i, o), chunk, output, percent);
                    }
                }
            }
            check_finite(output.as_flattened())?;
            for v in output.as_flattened_mut() {
                *v = unit(*v);
            }
            check_cancelled(control)?;
        }
        Ok(())
    }

    /// Convert packed input to nearest-byte sRGB, using the same pipeline as
    /// `to_rgb_batch` without reducing source precision.
    pub fn display_u8(
        &self,
        samples: &[f64],
        rgb: &mut [[u8; 3]],
        intent: Intent,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let channels = self.space.channels();
        if rgb.len().checked_mul(channels) != Some(samples.len()) {
            return Err(Error::argument("Invalid ICC sample count"));
        }
        check_cancelled(control)?;
        let mut scratch = [[0.0; 3]; CHUNK];
        for (chunk, out) in samples.chunks(CHUNK * channels).zip(rgb.chunks_mut(CHUNK)) {
            self.to_rgb_batch(chunk, &mut scratch[..out.len()], intent, control)?;
            for (pixel, value) in out.iter_mut().zip(&scratch) {
                *pixel = value.map(byte);
            }
        }
        Ok(())
    }

    /// Convert packed 8-bit components from this profile to sRGB bytes.
    /// This accepts gray, RGB and CMYK. Lab inputs must first be decoded
    /// to their native ranges and passed to `display_u8`.
    pub fn display_bytes(
        &self,
        samples: &[u8],
        rgb: &mut [[u8; 3]],
        intent: Intent,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let channels = self.space.channels();
        if self.space == ColorSpace::Lab || rgb.len().checked_mul(channels) != Some(samples.len()) {
            return Err(Error::argument("Invalid byte ICC sample layout"));
        }
        check_cancelled(control)?;
        let mut unpacked = [0.0; CHUNK * 4];
        for (input, output) in samples.chunks(CHUNK * channels).zip(rgb.chunks_mut(CHUNK)) {
            for (&byte, slot) in input.iter().zip(&mut unpacked) {
                *slot = f64::from(byte) / 255.;
            }
            self.display_u8(&unpacked[..input.len()], output, intent, control)?;
        }
        Ok(())
    }

    /// Convert a straight (unassociated) sample and preserve alpha.
    /// Fully transparent pixels use transparent black.
    pub fn to_rgba8(&self, sample: &[f64], alpha: u8, intent: Intent) -> Result<[u8; 4]> {
        if sample.len() != self.space.channels() {
            return Err(Error::argument("Invalid ICC sample count"));
        }
        if alpha == 0 {
            return Ok([0; 4]);
        }
        let [red, green, blue] = self.to_rgb(sample, intent)?.map(byte);
        Ok([red, green, blue, alpha])
    }
}

fn apply<T: lcms2::Pod>(
    transform: impl Fn(&[T], &mut [Rgb]),
    samples: &[f64],
    output: &mut [Rgb],
    normalize: impl Fn(&[f64]) -> T,
) {
    let n = output.len();
    if n == 1 {
        transform(&[normalize(samples)], output);
        return;
    }
    let mut packed = [T::zeroed(); CHUNK];
    for (dest, source) in packed
        .iter_mut()
        .zip(samples.chunks_exact(samples.len() / n))
    {
        *dest = normalize(source);
    }
    transform(&packed[..n], output);
}

fn unit(value: f64) -> f64 {
    value.clamp(0., 1.)
}

fn byte(value: f64) -> u8 {
    (value * 255. + 0.5).floor() as u8
}

fn check_finite(values: &[f64]) -> Result<()> {
    if values.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(Error::format("Nonfinite ICC component"))
    }
}
