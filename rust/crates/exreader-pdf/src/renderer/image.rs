// SPDX-License-Identifier: MIT

//! Image XObjects and inline images: sample decoding, `/Decode`, source color
//! conversion, native DeviceCMYK inks, stencil, explicit, color-key and soft
//! masks, and `/Matte` removal in the source components.

mod dc;
mod flate;
mod jpeg;
mod reduction;
mod runs;
mod scan;
use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use exreader_core::bitmap::{Bitmap, PixelFormat};
use exreader_core::error::{Control, Error, Limits, Result, Status, check_cancelled};
use hayro_syntax::Filter;
use hayro_syntax::object::stream::ImageDecodeParams;
use hayro_syntax::object::{Array, Dict, Number, Object, ObjectIdentifier, Stream};

use super::ccitt::{self, CcittParams};
use super::color::{ColorSpace, EvaluatedColor, IccSource, RenderingIntent, rgb_to_gray_srgb};
use super::function::EvalBudget;
use super::surface::{MASK_ALPHA, MASK_GRAY, PdfImageLayer, byte};

/// Smallest source that a page-size preview averages before sampling.
const PREVIEW_PIXELS: usize = 8 * 1024 * 1024;

/// Bytes and entries of the images which one page keeps for painting again,
/// as in the image cache of the C engine.
const REPEATED_BYTES: usize = 64 * 1024 * 1024;
const REPEATED_IMAGES: usize = 128;

/// An image object, the resources which name its colors, its size on the page
/// and everything else about its painting which decoding reads.
type Painting = (
    hayro_syntax::object::ObjectIdentifier,
    usize,
    [u64; 2],
    ([u32; 2], bool),
    [bool; 7],
    u8,
);

/// Decoded images of a page, the oldest one first in `order`.
#[derive(Default)]
pub(crate) struct Repeated {
    found: HashMap<Painting, Arc<Decoded>>,
    order: VecDeque<Painting>,
    bytes: usize,
}

impl Decoded {
    fn bytes(&self) -> usize {
        self.layer.bitmap.pixels.len()
            + (self.layer.mask.as_ref()).map_or(0, |m| m.bitmap.pixels.len())
            + self.inks.as_ref().map_or(0, |inks| inks.pixels.len())
    }
}

/// The decoder may downsample by the original CTM size even when a
/// shared scan grid supplies a different final placement matrix.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct RgbImage {
    pub(crate) source: ObjectIdentifier,
    pub(crate) mask: Option<ObjectIdentifier>,
    pub(crate) matte: Option<[u64; 3]>,
    pub(crate) interpolate: bool,
    pub(crate) size: [u64; 2],
    pub(crate) intent: u8,
    pub(crate) tile: bool,
    pub(crate) reduce_masks: bool,
}

fn plain_samples(stream: &Stream<'_>, width: usize, height: usize, color: &[u8]) -> bool {
    let dict = stream.dict();
    width.max(height) <= 8192
        && (1..PREVIEW_PIXELS).contains(&(width * height))
        && stream.obj_id().obj_number != 0
        && dict.get::<u32>(b"BitsPerComponent") == Some(8)
        && matches!(dict.get::<Object<'_>>(b"ColorSpace"), Some(Object::Name(name)) if name.as_ref() == color)
        && !dict.contains_key(b"ImageMask")
        && !dict.contains_key(b"Mask")
        && !dict.contains_key(b"Decode")
}

/// A direct, full-resolution RGB XObject has no paint-dependent colors,
/// evaluated color functions, reduced scans or per-page decompression
/// charges. A resource dictionary can still override /DeviceRGB.
pub(super) fn reusable_rgb(
    stream: &Stream<'_>,
    resources: &Dict<'_>,
    target: &Target,
    width: usize,
    height: usize,
) -> Option<RgbImage> {
    let dict = stream.dict();
    if target.inks
        || target.gray
        || target.uncolored
        || !plain_samples(stream, width, height, b"DeviceRGB")
        || !matches!(
            stream.filters().as_slice(),
            [] | [Filter::FlateDecode | Filter::DctDecode]
        )
        || resources
            .get::<Dict<'_>>(b"ColorSpace")
            .is_some_and(|d| d.contains_key(b"DefaultRGB"))
    {
        return None;
    }
    let (mask, matte) = if dict.contains_key(b"SMask") {
        let Object::Stream(soft) = dict.get::<Object<'_>>(b"SMask")? else {
            return None;
        };
        let m = soft.dict();
        let w = m.get::<u32>(b"Width")? as usize;
        let h = m.get::<u32>(b"Height")? as usize;
        if !plain_samples(&soft, w, h, b"DeviceGray")
            || !matches!(soft.filters().as_slice(), [] | [Filter::FlateDecode])
            || m.contains_key(b"SMask")
            || !matches!(
                m.get::<Object<'_>>(b"Interpolate"),
                None | Some(Object::Boolean(false))
            )
        {
            return None;
        }
        // A matte is reversed before resampling. Each mask texel must
        // have a corresponding RGB texel in the original source grid.
        let matte = if m.contains_key(b"Matte") {
            let colors = m.get::<[f64; 3]>(b"Matte")?;
            if (w, h) != (width, height) || colors.iter().any(|v| !(0.0..=1.0).contains(v)) {
                return None;
            }
            Some(colors.map(f64::to_bits))
        } else {
            None
        };
        (Some(soft.obj_id()), matte)
    } else {
        (None, None)
    };
    Some(RgbImage {
        source: stream.obj_id(),
        mask,
        matte,
        interpolate: dict.get::<bool>(b"Interpolate").unwrap_or(false),
        size: target.size.map(f64::to_bits),
        intent: target.intent as u8,
        tile: target.tile,
        reduce_masks: target.reduce_masks,
    })
}

/// A picture is often painted many times on one page. Share the decoded
/// image with the device so cache inserts and hits never copy its planes.
pub(crate) fn decode_repeated(
    stream: &Stream<'_>,
    resources: &Dict<'_>,
    target: Target,
    budget: &mut EvalBudget<'_>,
    control: Option<&Control<'_>>,
) -> Result<Option<Arc<Decoded>>> {
    // A bilevel image or its soft mask may switch to area reduction
    // when a new placement aligns to the pixel grid. Equal CTM lengths
    // alone cannot distinguish a rotation or a rounded endpoint.
    let (grid, placement) = scan::grid(target.matrix);
    let painting = (
        stream.obj_id(),
        resources.data().as_ptr() as usize,
        target.size.map(f64::to_bits),
        (grid, placement.is_some()),
        [
            target.inks,
            target.gray,
            target.uncolored,
            target.tile,
            target.native_reader,
            target.display_preview,
            target.reduce_masks,
        ],
        target.intent as u8,
    );
    if let Some(found) = budget.repeated.found.get(&painting) {
        check_cancelled(control)?;
        return Ok(Some(Arc::clone(found)));
    }
    let decoded = decode(stream, false, resources, target, budget, control)?.map(Arc::new);
    // A placed result depends on the matrix, and a stencil on its fill color.
    if let Some(image) = &decoded
        && image.scan_matrix.is_none()
        && !stream.dict().get::<bool>(b"ImageMask").unwrap_or(false)
    {
        let size = image.bytes();
        let kept = &mut budget.repeated;
        if size <= REPEATED_BYTES {
            while size > REPEATED_BYTES - kept.bytes || kept.found.len() >= REPEATED_IMAGES {
                let Some(oldest) = kept.order.pop_front() else {
                    break;
                };
                kept.bytes -= kept.found.remove(&oldest).map_or(0, |old| old.bytes());
            }
            kept.bytes += size;
            kept.order.push_back(painting);
            kept.found.insert(painting, Arc::clone(image));
        }
    }
    Ok(decoded)
}

/// A decoded image ready for a drawing device.
pub(crate) struct Decoded {
    pub layer: PdfImageLayer,
    /// Device placement for samples already integrated on a page pixel grid.
    pub scan_matrix: Option<[f64; 6]>,
    /// DeviceCMYK samples with the dimensions of `layer.bitmap`.
    pub inks: Option<Bitmap>,
    /// Bitmap alpha describes intrinsic image shape (stencil or color key).
    pub shaped: bool,
}

/// How an image is going to be painted.
#[derive(Clone, Copy)]
pub(crate) struct Target {
    /// Keep native inks for a DeviceCMYK compositing space.
    pub inks: bool,
    /// Convert colors for a DeviceGray group.
    pub gray: bool,
    /// Fill color for a stencil mask.
    pub stencil: EvaluatedColor,
    /// Graphics state intent, used unless the image declares its own.
    pub intent: RenderingIntent,
    /// Inside a `d1` glyph, where only stencil masks are allowed.
    pub uncolored: bool,
    /// Approximate device size used to filter strongly minified images.
    pub size: [f64; 2],
    pub matrix: [f64; 6],
    pub tile: bool,
    /// Match the native reader's image validation and recovery rules.
    pub native_reader: bool,
    /// Small on-screen images, including inline pictures, use the
    /// native display preview's color rules independently of mask reduction.
    pub display_preview: bool,
    pub reduce_masks: bool,
}

struct Source<'s, 'a> {
    stream: &'s Stream<'a>,
    inline: bool,
    control: Option<&'s Control<'s>>,
}

struct Header {
    width: u32,
    height: u32,
    mask: bool,
    bpc: Option<u32>,
    interpolate: bool,
}

/// Only opaque DeviceRGB samples with an identity /Decode can go
/// straight to the canvas format. Other colors keep source components.
#[derive(Clone, Copy)]
enum SampleMode {
    Components,
    Indexed,
    OpaqueRgb,
}

struct Samples<'d> {
    data: Cow<'d, [u8]>,
    width: u32,
    height: u32,
    bpc: u32,
    components: usize,
    stride: usize,
}

impl Samples<'_> {
    /// Expand identity-decoded DeviceRGB without constructing a color hash
    /// table. Keep the generic conversion's cancellation cadence and stride.
    fn opaque_rgb(
        &self,
        matte: Option<(&[f64], &[u8])>,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<u8>> {
        let width = self.width as usize;
        let mut rgba = vec![0; width * self.height as usize * 4];
        for (y, out) in rgba.chunks_exact_mut(width * 4).enumerate() {
            if y % 16 == 0 {
                check_cancelled(control)?;
            }
            let start = y * self.stride;
            let row = self.data[start..start + width * 3].as_chunks::<3>().0;
            let pixels = out.as_chunks_mut::<4>().0;
            if let Some((colors, mask)) = matte {
                // Removing a matte leaves its own color unchanged at
                // every opacity. Verify the exact decoded values before
                // bypassing the divisions for a constant source row.
                let first = row[0];
                if colors
                    .iter()
                    .zip(first)
                    .all(|(&matte, value)| matte.to_bits() == (f64::from(value) / 255.).to_bits())
                    && row.iter().all(|&rgb| rgb == first)
                {
                    pixels.fill([first[0], first[1], first[2], 255]);
                    continue;
                }
                let weights = &mask[y * width..(y + 1) * width];
                if weights.iter().any(|&a| a != 0 && a != 255) {
                    for ((src, dst), &weight) in row.iter().zip(pixels).zip(weights) {
                        *dst = [src[0], src[1], src[2], 255];
                        if weight != 0 && weight != 255 {
                            // Preserve the two original divisions, including
                            // their rounding at half-byte boundaries.
                            let alpha = f64::from(weight) / 255.;
                            for i in 0..3 {
                                let value = f64::from(src[i]) / 255.;
                                dst[i] = byte(colors[i] + (value - colors[i]) / alpha);
                            }
                        }
                    }
                    continue;
                }
            }
            for (src, dst) in row.iter().zip(pixels) {
                *dst = [src[0], src[1], src[2], 255];
            }
        }
        Ok(rgba)
    }

    fn row(&self, y: usize, out: &mut Vec<u16>) {
        let row = &self.data[y * self.stride..(y + 1) * self.stride];
        let n = self.width as usize * self.components;
        out.clear();
        match self.bpc {
            8 => out.extend(row[..n].iter().map(|&v| u16::from(v))),
            16 => out.extend(
                row.as_chunks::<2>().0[..n]
                    .iter()
                    .map(|v| u16::from_be_bytes(*v)),
            ),
            bits => {
                let max = (1u16 << bits) - 1;
                out.extend((0..n).map(|i| {
                    let at = i * bits as usize;
                    u16::from(row[at / 8]) >> (8 - bits as usize - at % 8) & max
                }));
            }
        }
    }
}

fn bad(what: &str) -> Error {
    Error::format(format!("Invalid PDF image {what}"))
}

impl<'s, 'a> Source<'s, 'a> {
    fn get(&self, key: &[u8], short: &[u8]) -> Option<Object<'a>> {
        let dict = self.stream.dict();
        let value = dict.get::<Object<'a>>(key).or_else(|| {
            (self.inline && !short.is_empty())
                .then(|| dict.get::<Object<'a>>(short))
                .flatten()
        });
        value.filter(|v| !matches!(v, Object::Null(_)))
    }

    fn integer(&self, key: &[u8], short: &[u8]) -> Result<Option<u32>> {
        match self.get(key, short) {
            None => Ok(None),
            Some(Object::Number(n)) => {
                let v = n.as_f64();
                if v.fract() != 0.0 || !(0.0..=f64::from(i32::MAX)).contains(&v) {
                    return Err(bad("integer"));
                }
                Ok(Some(v as u32))
            }
            Some(_) => Err(bad("integer")),
        }
    }

    fn boolean(&self, key: &[u8], short: &[u8]) -> Result<bool> {
        match self.get(key, short) {
            None => Ok(false),
            Some(Object::Boolean(v)) => Ok(v),
            Some(_) => Err(bad("flag")),
        }
    }

    fn header(&self, allow_preview: bool, packed_preview: bool) -> Result<Header> {
        let width = self.integer(b"Width", b"W")?.ok_or_else(|| bad("width"))?;
        let height = self
            .integer(b"Height", b"H")?
            .ok_or_else(|| bad("height"))?;
        if width > 16384 || height > 16384 {
            return Err(Error::limit("PDF image exceeds dimension limit"));
        }
        if width == 0 || height == 0 {
            return Err(bad("dimensions"));
        }
        let packed = matches!(
            self.stream.filters().as_slice(),
            [Filter::Jbig2Decode | Filter::CcittFaxDecode]
        );
        let max_pixels = if allow_preview && (!self.boolean(b"ImageMask", b"IM")? || packed) {
            64 * 1024 * 1024
        } else {
            Limits::MAX_BITMAP_BYTES / 4
        };
        if u64::from(width) * u64::from(height) > max_pixels as u64 && !packed_preview {
            return Err(Error::limit("PDF image exceeds pixel budget"));
        }
        Ok(Header {
            width,
            height,
            mask: self.boolean(b"ImageMask", b"IM")?,
            bpc: self.integer(b"BitsPerComponent", b"BPC")?,
            interpolate: self.boolean(b"Interpolate", b"I")?,
        })
    }

    /// `/Decode` pairs, or `None` for the default mapping.
    fn decode(&self, components: usize) -> Result<Option<Vec<(f64, f64)>>> {
        match self.get(b"Decode", b"D") {
            None => Ok(None),
            Some(Object::Array(a)) => {
                let v = numbers(&a, "Decode")?;
                if v.len() != components * 2 {
                    return Err(bad("Decode length"));
                }
                Ok(Some(
                    v.as_chunks::<2>().0.iter().map(|p| (p[0], p[1])).collect(),
                ))
            }
            Some(_) => Err(bad("Decode")),
        }
    }

    /// The last filter's `/DecodeParms` dictionary.
    fn last_params(&self) -> Option<Dict<'a>> {
        match self.get(b"DecodeParms", b"DP")? {
            Object::Dict(d) => Some(d),
            Object::Array(a) => match a.iter::<Object<'a>>().last() {
                Some(Object::Dict(d)) => Some(d),
                _ => None,
            },
            _ => None,
        }
    }

    /// Keep null entries so a predictor is applied to its own filter and
    /// the codec parameters still belong to the final stage.
    fn codec_params(&self, count: usize) -> Result<Vec<Option<Dict<'a>>>> {
        if count > 16 {
            return Err(Error::unsupported("Too many PDF image filters"));
        }
        let unsupported = || Error::unsupported("Invalid PDF image filter parameters");
        match self.get(b"DecodeParms", b"DP") {
            None => Ok(vec![None; count]),
            Some(Object::Dict(d)) if count == 1 => Ok(vec![Some(d)]),
            Some(Object::Array(a)) => {
                let mut params = Vec::with_capacity(count);
                for value in a.iter::<Object<'a>>() {
                    if params.len() == count {
                        return Err(unsupported());
                    }
                    params.push(match value {
                        Object::Null(_) => None,
                        Object::Dict(d) => Some(d),
                        _ => return Err(unsupported()),
                    });
                }
                if params.len() != count {
                    return Err(unsupported());
                }
                Ok(params)
            }
            _ => Err(unsupported()),
        }
    }

    /// Return the sample plane, optional intrinsic alpha and whether
    /// the plane already holds straight RGBA in the output color space.
    fn samples(
        &self,
        header: &Header,
        bpc: Option<u32>,
        components: Option<usize>,
        mode: SampleMode,
    ) -> Result<(Samples<'s>, Option<Vec<u8>>, bool)> {
        check_cancelled(self.control)?;
        let indexed = matches!(mode, SampleMode::Indexed);
        let filters = self.stream.filters();
        let last = filters.last();
        let coded = matches!(
            last,
            Some(Filter::DctDecode | Filter::JpxDecode | Filter::Jbig2Decode)
        );
        let is_jpx = last == Some(&Filter::JpxDecode);
        if filters[..filters.len().saturating_sub(1)].contains(&Filter::DctDecode) {
            return Err(bad("JPEG filter must be last"));
        }
        if last == Some(&Filter::CcittFaxDecode) {
            let mut stages = self.codec_params(filters.len())?;
            let params = CcittParams::from_dict(stages.pop().flatten().as_ref())?;
            if params.columns < header.width {
                return Err(bad("CCITT width"));
            }
            let mut coded = self.stream.raw_data();
            for (&filter, dp) in filters.iter().zip(stages) {
                coded = Cow::Owned(super::inline::decode_wrapper(
                    &coded,
                    filter,
                    dp.as_ref(),
                    self.control,
                )?);
            }
            let data = ccitt::decode(&coded, &params, header.height, self.inline, self.control)?;
            let stride = (params.columns as usize).div_ceil(8);
            if data.len() < stride * header.height as usize || components.is_some_and(|n| n != 1) {
                return Err(bad("CCITT rows"));
            }
            let samples = Samples {
                data: Cow::Owned(data),
                width: header.width,
                height: header.height,
                bpc: 1,
                components: 1,
                stride,
            };
            return Ok((samples, None, false));
        }
        if last == Some(&Filter::DctDecode) {
            let Some(n @ (1 | 3 | 4)) = components else {
                return Err(bad("JPEG components"));
            };
            if indexed
                || header.mask
                || !matches!(
                    self.get(b"BitsPerComponent", b"BPC"),
                    Some(Object::Number(v)) if v == Number::from_i32(8)
                )
            {
                return Err(bad("JPEG requires 8-bit non-indexed samples"));
            }
            let mut stages = self
                .codec_params(filters.len())
                .map_err(|_| bad("JPEG filter parameters"))?;
            let transform = super::inline::jpeg_transform(stages.pop().flatten().as_ref())?;
            // The native limit applies to the JPEG after its lossless
            // wrappers, not to the PDF stream or to its decoded pixels.
            let mut encoded = self.stream.raw_data();
            for (i, (&filter, dp)) in filters.iter().zip(stages).enumerate() {
                if i == 0 && filter == Filter::Crypt {
                    // raw_data has already applied the stream decryption.
                    continue;
                }
                encoded = Cow::Owned(super::inline::decode_wrapper(
                    &encoded,
                    filter,
                    dp.as_ref(),
                    self.control,
                )?);
            }
            jpeg::check_frame(&encoded, header, n, transform)?;
            if n == 4
                && let Some(samples) = jpeg::ycck(self, header, &encoded)?
            {
                return Ok((samples, None, false));
            }
            let rgba = matches!(mode, SampleMode::OpaqueRgb);
            if n == 3
                && let Some(samples) = jpeg::rgb_420(self, header, rgba, &encoded, transform)?
            {
                let packed = samples.components == 4;
                return Ok((samples, None, packed));
            }
        }
        if last == Some(&Filter::Jbig2Decode) && filters.len() == 1 {
            validate_jbig2(&self.stream.raw_data(), header, self.control, false)?;
        }
        if coded {
            let result = self
                .stream
                .decoded_image(&ImageDecodeParams {
                    is_indexed: indexed,
                    bpc: bpc.map(|v| v as u8),
                    num_components: components.map(|n| n as u8),
                    target_dimension: None,
                    width: header.width,
                    height: header.height,
                })
                .map_err(|_| {
                    // A built-in codec that rejects the codestream reports a format error.
                    if is_jpx {
                        Error::format("JPEG 2000 image cannot be decoded")
                    } else {
                        bad("compressed data")
                    }
                })?;
            let (width, height, depth, alpha) = match result.image_data {
                Some(info) => (
                    info.width,
                    info.height,
                    u32::from(info.bits_per_component),
                    info.alpha,
                ),
                None => (header.width, header.height, bpc.unwrap_or(1), None),
            };
            if last == Some(&Filter::DctDecode)
                && (width != header.width
                    || height != header.height
                    || components
                        .is_some_and(|n| result.data.len() != width as usize * height as usize * n))
            {
                return Err(bad("JPEG dimensions or component count"));
            }
            let pixels = width as usize * height as usize;
            if pixels == 0 || pixels > Limits::MAX_BITMAP_BYTES / 4 {
                return Err(Error::limit("PDF image exceeds pixel budget"));
            }
            // The codec output is packed by rows. Infer channels from its size.
            let n = match components {
                Some(n) => n,
                None => (result.data.len() * 8 / (pixels * depth as usize)).clamp(1, 4),
            };
            let stride = (width as usize * n * depth as usize).div_ceil(8);
            if !matches!(depth, 1 | 2 | 4 | 8 | 16) || result.data.len() < stride * height as usize
            {
                return Err(bad("compressed sample layout"));
            }
            let samples = Samples {
                data: Cow::Owned(result.data.into_owned()),
                width,
                height,
                bpc: depth,
                components: n,
                stride,
            };
            return Ok((samples, alpha, false));
        }
        let bpc = bpc.ok_or_else(|| bad("bit depth"))?;
        let n = components.ok_or_else(|| bad("color space"))?;
        if !matches!(bpc, 1 | 2 | 4 | 8 | 16) {
            return Err(bad("bit depth"));
        }
        let stride = (header.width as usize * n * bpc as usize).div_ceil(8);
        let size = stride.saturating_mul(header.height as usize);
        if size as u64 > Limits::MAX_INPUT {
            return Err(Error::limit("PDF image exceeds pixel budget"));
        }
        let data = self.stream.decoded_data().map_err(|_| bad("data"))?;
        let tail = data.get(size..).ok_or_else(|| bad("data length"))?;
        if !tail.is_empty() {
            let flate = filters.as_slice() == [Filter::FlateDecode];
            let newline =
                (header.mask || bpc == 8) && tail == b"\n" && (filters.is_empty() || flate);
            let padding = flate
                && !header.mask
                && !indexed
                && tail.iter().all(|v| *v == 0)
                && ((bpc == 1 && n == 1 && tail.len() <= 16)
                    || (bpc == 8 && n == 3 && tail.len() < 48 && data.len().is_multiple_of(48)));
            if !newline && !padding {
                return Err(bad("data length"));
            }
        }
        let samples = Samples {
            data: Cow::Owned(data.into_owned()),
            width: header.width,
            height: header.height,
            bpc,
            components: n,
            stride,
        };
        Ok((samples, None, false))
    }

    /// Average an image within the ordinary limits while inflating it, so a
    /// small view neither expands nor undersamples the full grid. The choice
    /// depends on the placement and not on the visible part of the page.
    /// `None` keeps every source sample.
    fn preview(
        &self,
        header: &Header,
        components: usize,
        target: &Target,
    ) -> Result<Option<Samples<'static>>> {
        if !target.reduce_masks
            || target.inks
            || !target.size.iter().all(|&v| v <= 1024.)
            || (header.width as usize * header.height as usize) < PREVIEW_PIXELS
            || header.bpc != Some(8)
            || self.stream.filters().as_slice() != [Filter::FlateDecode]
            || self.get(b"DecodeParms", b"DP").is_some()
        {
            return Ok(None);
        }
        match flate::read(self, header, components, target, None) {
            // The row reader is stricter about padding and trailing data.
            // Leave the verdict to the decoder used for every other view.
            Err(error) if error.status == Status::Format => Ok(None),
            samples => samples.map(Some),
        }
    }

    /// One bit per pixel, where `true` marks painted (unmasked) samples.
    fn stencil(&self, header: &Header) -> Result<(u32, u32, Vec<bool>)> {
        if header.bpc.is_some_and(|v| v != 1) || self.get(b"ColorSpace", b"CS").is_some() {
            return Err(bad("mask"));
        }
        let inverted = match self.decode(1)? {
            None => false,
            Some(d) if d[0] == (1.0, 0.0) => true,
            Some(d) if d[0] == (0.0, 1.0) => false,
            Some(_) => return Err(bad("mask Decode")),
        };
        let (samples, ..) = self.samples(header, Some(1), Some(1), SampleMode::Components)?;
        let top = (1u32 << samples.bpc) - 1;
        let mut out = Vec::with_capacity(samples.width as usize * samples.height as usize);
        let mut row = Vec::new();
        for y in 0..samples.height as usize {
            samples.row(y, &mut row);
            out.extend(row.iter().map(|&v| (u32::from(v) * 2 > top) == inverted));
        }
        Ok((samples.width, samples.height, out))
    }

    /// An 8-bit soft mask with its optional matte.
    fn soft(
        &self,
        target: &Target,
        source: &Header,
        grid: &mut Option<[f64; 6]>,
        budget: &mut EvalBudget<'_>,
    ) -> Result<(Bitmap, bool, Option<Vec<f64>>)> {
        let allow_runs = runs::eligible(self, target)? && self.get(b"Matte", b"").is_none();
        let header = self.header(target.reduce_masks, allow_runs)?;
        let pixels = header.width as usize * header.height as usize;
        let oversized =
            pixels > Limits::MAX_BITMAP_BYTES / 4 || header.width.max(header.height) > 8192;
        if header.mask
            || !matches!(self.get(b"ColorSpace", b"CS"), Some(Object::Name(n)) if n.as_ref() == b"DeviceGray")
            || self.get(b"SMask", b"").is_some()
            || self.get(b"Mask", b"").is_some()
        {
            return Err(bad("soft mask"));
        }
        let matte = match self.get(b"Matte", b"") {
            None => None,
            Some(Object::Array(a))
                if header.width == source.width && header.height == source.height =>
            {
                Some(numbers(&a, "Matte")?)
            }
            Some(_) => return Err(bad("Matte")),
        };
        let decode = self.decode(1)?.map_or((0.0, 1.0), |d| d[0]);
        if oversized && header.bpc == Some(1) && target.reduce_masks && matte.is_none() {
            let (size, matrix) = scan::placement(self, &header, target)?;
            let palette = match decode {
                (0., 1.) => [[0; 3], [255; 3]],
                (1., 0.) => [[255; 3], [0; 3]],
                _ => return Err(bad("packed mask Decode")),
            };
            let samples = scan::samples(self, &header)?;
            let reduced = scan::render(&samples, size, palette, self.control)?;
            let gray = reduced
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| p[0])
                .collect();
            *grid = matrix;
            return Ok((
                Bitmap::from_raw(size[0], size[1], size[0], 1, gray)?,
                false,
                None,
            ));
        }
        // A soft mask is a separate image. Apply the same bounded row
        // reducer as the RGB source, without allocating its full sample
        // plane. Matte removal needs original, corresponding texels.
        let samples = if oversized && target.reduce_masks {
            if header.bpc != Some(8)
                || self.stream.filters().as_slice() != [Filter::FlateDecode]
                || matte.is_some()
            {
                return Err(Error::limit("PDF mask exceeds display or source limits"));
            }
            if pixels > 64 * 1024 * 1024 {
                runs::read(self, &header, 1, budget)?
            } else {
                flate::read(self, &header, 1, target, None)?
            }
        } else {
            let preview = if matte.is_none() {
                self.preview(&header, 1, target)?
            } else {
                None
            };
            match preview {
                Some(samples) => samples,
                None => {
                    self.samples(&header, header.bpc, Some(1), SampleMode::Components)?
                        .0
                }
            }
        };
        let len = samples.width as usize * samples.height as usize;
        let pixels = if samples.bpc == 8
            && samples.components == 1
            && samples.stride == samples.width as usize
            && samples.data.len() == len
            && decode == (0., 1.)
        {
            // A tightly packed, identity-decoded soft mask is already Gray8.
            samples.data.into_owned()
        } else {
            let top = f64::from((1u32 << samples.bpc) - 1);
            let map = |v: u16| byte(decode.0 + f64::from(v) / top * (decode.1 - decode.0));
            let lut: Vec<u8> = (0..=255).map(map).collect();
            let mut pixels = Vec::with_capacity(len);
            let mut row = Vec::new();
            for y in 0..samples.height as usize {
                samples.row(y, &mut row);
                pixels.extend(row.iter().map(|&v| {
                    if samples.bpc == 16 {
                        map(v)
                    } else {
                        lut[usize::from(v)]
                    }
                }));
            }
            pixels
        };
        let bitmap = Bitmap::from_raw(samples.width, samples.height, samples.width, 1, pixels)?;
        let bitmap = if matte.is_some() {
            bitmap
        } else {
            reduce(bitmap, target.size)?
        };
        Ok((bitmap, header.interpolate, matte))
    }
}

fn numbers(a: &Array<'_>, what: &str) -> Result<Vec<f64>> {
    a.iter::<Object<'_>>()
        .take(Limits::MAX_ITEMS)
        .map(|v| match v {
            Object::Number(n) if n.as_f64().is_finite() => Ok(n.as_f64()),
            _ => Err(bad(what)),
        })
        .collect()
}

fn reduce(src: Bitmap, size: [f64; 2]) -> Result<Bitmap> {
    let edge = src.width.max(src.height);
    // Ordinary images retain their original sample grid. Affine drawing
    // already integrates four taps per pixel, including at fractional edges.
    if edge <= 8192 && u64::from(src.width) * u64::from(src.height) <= 16 * 1024 * 1024 {
        return Ok(src);
    }
    let blocks = if edge > 8192 && size.into_iter().any(|n| n > 1024.) {
        edge.div_ceil(2048).next_power_of_two()
    } else {
        1
    };
    let factor = |n: u32, target: f64| {
        if target.is_finite() && target >= 1.0 {
            ((f64::from(n) / target).floor() as u32).clamp(1, n)
        } else {
            1
        }
    };
    let (fx, fy) = if blocks > 1 {
        (blocks, blocks)
    } else {
        (factor(src.width, size[0]), factor(src.height, size[1]))
    };
    if fx < 2 && fy < 2 {
        return Ok(src);
    }
    let (w, h) = (src.width.div_ceil(fx), src.height.div_ceil(fy));
    // Uneven tails would shift the image, so cells follow exact boundaries.
    let cell = |i: u32, n: u32, total: u32| {
        let at = |i: u32| {
            if blocks > 1 {
                (i * blocks).min(total) as usize
            } else {
                (u64::from(i) * u64::from(total) / u64::from(n)) as usize
            }
        };
        at(i)..at(i + 1).max(at(i) + 1)
    };
    let channels = src.channels as usize;
    let stride = src.stride as usize;
    let mut out = Vec::with_capacity(w as usize * h as usize * channels);
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0u64; 4];
            let mut count = 0u64;
            for sy in cell(y, h, src.height) {
                for sx in cell(x, w, src.width) {
                    let p = &src.pixels[sy * stride + sx * channels..][..channels];
                    count += 1;
                    if channels == 1 {
                        sum[0] += u64::from(p[0]);
                    } else {
                        let a = u64::from(p[3]);
                        for k in 0..3 {
                            sum[k] += u64::from(p[k]) * a;
                        }
                        sum[3] += a;
                    }
                }
            }
            if channels == 1 {
                out.push(((sum[0] + count / 2) / count) as u8);
            } else {
                let a = sum[3].max(1);
                out.extend((0..3).map(|k| ((sum[k] + a / 2) / a) as u8));
                out.push(((sum[3] + count / 2) / count) as u8);
            }
        }
    }
    Bitmap::from_raw(w, h, w * src.channels, src.channels, out)
}

/// Validate and decode one image. `None` means it leaves no marks.
pub(crate) fn decode(
    stream: &Stream<'_>,
    inline: bool,
    resources: &Dict<'_>,
    target: Target,
    budget: &mut EvalBudget<'_>,
    control: Option<&Control<'_>>,
) -> Result<Option<Decoded>> {
    let src = Source {
        stream,
        inline,
        control,
    };
    // Above the full-sample ceiling only compressed JPEG coefficients
    // and packed 1-bit fax rows may reach their respective reducers.
    let preview = !inline
        && target.reduce_masks
        && !target.tile
        && target.size.iter().all(|&s| s <= 1024.)
        && src.get(b"Mask", b"").is_none()
        && src.get(b"SMask", b"").is_none();
    let allow_dc = preview
        && stream.filters().as_slice() == [Filter::DctDecode]
        && !src.boolean(b"ImageMask", b"IM")?
        && src.integer(b"BitsPerComponent", b"BPC")? == Some(8);
    let allow_fax = preview
        && stream.filters().as_slice() == [Filter::CcittFaxDecode]
        && !src.boolean(b"ImageMask", b"IM")?
        && !src.boolean(b"Interpolate", b"I")?
        && src.integer(b"BitsPerComponent", b"BPC")? == Some(1);
    let allow_runs = runs::eligible(&src, &target)?
        && !matches!(src.get(b"SMask", b""), Some(Object::Stream(ref mask)) if mask.dict().contains_key(b"Matte"));
    let header = src.header(true, allow_dc || allow_fax || allow_runs)?;
    let intent = match src.get(b"Intent", b"") {
        Some(own) => RenderingIntent::parse_strict(&own)?,
        None => target.intent,
    };
    if header.mask {
        return stencil_image(&src, &header, target);
    }
    if target.uncolored {
        return Err(Error::format("Colored image in an uncolored glyph"));
    }
    let jpx = stream.filters().last() == Some(&Filter::JpxDecode);
    let space = match src.get(b"ColorSpace", b"CS") {
        Some(obj) if inline => Some(ColorSpace::from_inline(
            &obj,
            resources,
            &mut budget.profiles,
            control,
        )?),
        Some(obj) => Some(ColorSpace::from_object(
            &obj,
            resources,
            &mut budget.profiles,
            control,
        )?),
        None if jpx => None,
        None => return Err(bad("color space")),
    };
    if matches!(space, Some(ColorSpace::Pattern { .. })) {
        return Err(bad("color space"));
    }
    let cmyk = space.as_ref().is_some_and(ColorSpace::is_native_cmyk);
    let pixels = header.width as usize * header.height as usize;
    if allow_fax && pixels > 64 * 1024 * 1024 && !matches!(space, Some(ColorSpace::DeviceGray)) {
        return Err(Error::limit("Oversized fax requires packed gray preview"));
    }
    let count = space.as_ref().map(ColorSpace::num_components);
    let explicit = count.map(|n| src.decode(n)).transpose()?.flatten();
    // Large continuous sample planes are reduced one band at a time.
    let oversized = header.width.max(header.height) > 8192 || pixels > 16 * 1024 * 1024;
    // A minified, axis-aligned bilevel page needs an area integral even
    // when it fits the normal RGBA budget. Four point samples can otherwise
    // erase or double thin strokes. Other decode ranges and oblique images
    // keep the ordinary affine sampler.
    let filters = stream.filters();
    let ordinary_scan = !oversized
        && !target.inks
        && header.bpc == Some(1)
        && matches!(space, Some(ColorSpace::DeviceGray))
        && !matches!(filters.last(), Some(Filter::DctDecode | Filter::JpxDecode))
        && target.size.iter().all(|&v| v <= 1024.)
        && explicit
            .as_deref()
            .is_none_or(|v| matches!(v, [(0., 1.) | (1., 0.)]))
        && scan::placement(&src, &header, &target).is_ok_and(|(_, m)| m.is_some())
        && (filters.last() != Some(&Filter::CcittFaxDecode)
            || CcittParams::from_dict(src.last_params().as_ref())?.columns == header.width);
    if ordinary_scan
        || (oversized
            && matches!(
                filters.as_slice(),
                [Filter::CcittFaxDecode | Filter::Jbig2Decode]
            ))
    {
        if !matches!(
            space,
            Some(ColorSpace::DeviceGray | ColorSpace::Indexed { .. })
        ) {
            return Err(Error::limit("Unsupported color space for packed preview"));
        }
        if oversized
            && explicit
                .as_deref()
                .is_some_and(|ranges| !matches!(ranges, [(0., 1.) | (1., 0.)]))
        {
            return Err(bad("packed scan Decode"));
        }
        let ([w, h], scan_matrix) = scan::placement(&src, &header, &target)?;
        let samples = if ordinary_scan {
            src.samples(
                &header,
                Some(1),
                Some(1),
                if filters.last() == Some(&Filter::Jbig2Decode) {
                    SampleMode::Indexed
                } else {
                    SampleMode::Components
                },
            )?
            .0
        } else {
            scan::samples(&src, &header)?
        };
        let space = space.as_ref().ok_or_else(|| bad("scan color space"))?;
        let ranges = explicit.unwrap_or_else(|| space.default_image_decode(1));
        let convert = Convert {
            space,
            ranges: &ranges,
            top: 1.,
            gray: target.gray,
            preview_cmyk: false,
            intent,
        };
        let mut palette = [[0; 3]; 2];
        for (i, rgb) in palette.iter_mut().enumerate() {
            let value = convert.value(i as u16, 0);
            let color = convert.color(&[value], budget)?;
            if color.is_none {
                return Ok(None);
            }
            *rgb = color.rgb.map(byte);
        }
        let bitmap = scan::render(&samples, [w, h], palette, control)?;
        return Ok(Some(Decoded {
            layer: PdfImageLayer {
                bitmap,
                mask: None,
                mask_mode: 0,
                interpolate: false,
                matte: None,
            },
            inks: None,
            shaped: false,
            scan_matrix,
        }));
    }
    let compressed = pixels > 64 * 1024 * 1024;
    let dc_only = compressed && !allow_runs;
    if compressed
        && allow_runs
        && !matches!(space, Some(ColorSpace::DeviceRGB | ColorSpace::DeviceGray))
    {
        return Err(Error::limit(
            "Oversized Flate preview requires direct RGB or gray",
        ));
    }
    if dc_only
        && (!allow_dc || !matches!(space, Some(ColorSpace::DeviceRGB | ColorSpace::DeviceGray)))
    {
        return Err(Error::limit("PDF image exceeds compressed preview limits"));
    }
    let reduced_jpeg = oversized
        && !inline
        && target.reduce_masks
        && header.bpc == Some(8)
        && stream.filters().as_slice() == [Filter::DctDecode]
        && matches!(space, Some(ColorSpace::DeviceRGB))
        && src.get(b"Mask", b"").is_none()
        && !matches!(src.get(b"SMask", b""), Some(Object::Stream(ref mask)) if mask.dict().contains_key(b"Matte"));
    let banded = oversized
        && !inline
        && header.bpc == Some(8)
        && stream.filters().as_slice() == [Filter::FlateDecode];
    // A soft mask replaces an explicit or color-key mask.
    let unkeyed = src.get(b"Mask", b"").is_none() || src.get(b"SMask", b"").is_some();
    // Direct samples are averaged first. Decode then applies to the averages.
    // Like the native renderer, reduce one- and three-channel ICC images
    // in input space, then apply the embedded profile to the reduced grid.
    // Never treat an arbitrary Alternate or premultiplied data as raw RGB.
    let continuous = matches!(
        space,
        Some(
            ColorSpace::DeviceGray
                | ColorSpace::DeviceRGB
                | ColorSpace::IccBased {
                    n: 1 | 3,
                    source: IccSource::Profile(_),
                    ..
                }
        )
    );
    let streamed = banded
        && unkeyed
        && continuous
        && !matches!(src.get(b"SMask", b""), Some(Object::Stream(ref mask)) if mask.dict().contains_key(b"Matte"));
    // Palette colors and a color key resolve per index, before averaging. An
    // explicit stencil keeps the full sample grid and the ordinary limit.
    let palette = banded
        && explicit.is_none()
        && matches!(space, Some(ColorSpace::Indexed { .. }))
        && (src.get(b"SMask", b"").is_some()
            || !matches!(src.get(b"Mask", b""), Some(Object::Stream(_))));
    if !streamed
        && !palette
        && !dc_only
        && !reduced_jpeg
        && (pixels * if cmyk { 8 } else { 4 } > Limits::MAX_BITMAP_BYTES
            || oversized && stream.filters().as_slice() == [Filter::DctDecode])
    {
        return Err(Error::limit("PDF image exceeds pixel budget"));
    }
    let mut mask_grid = None;
    let soft = match src.get(b"SMask", b"") {
        None => None,
        Some(Object::Stream(mask)) => Some(
            Source {
                stream: &mask,
                inline: false,
                control,
            }
            .soft(&target, &header, &mut mask_grid, budget)?,
        ),
        Some(_) => return Err(bad("soft mask")),
    };
    if palette {
        let convert = Convert {
            space: space.as_ref().ok_or_else(|| bad("color space"))?,
            ranges: &[(0., 255.)],
            top: 255.,
            gray: target.gray,
            preview_cmyk: false,
            intent,
        };
        let mut result = palette_image(&src, &header, &target, &convert, soft, budget)?;
        if let Some(image) = &mut result {
            image.scan_matrix = mask_grid;
        }
        return Ok(result);
    }
    // Matte removal needs the original, corresponding texels of both layers.
    let preview = if !oversized
        && !inline
        && unkeyed
        && matches!(space, Some(ColorSpace::DeviceRGB))
        && !matches!(soft, Some((_, _, Some(_))))
    {
        src.preview(&header, 3, &target)?
    } else {
        None
    };
    let (samples, own_alpha, packed_rgba) = if dc_only {
        (
            dc::read(
                &src,
                &header,
                count.ok_or_else(|| bad("components"))?,
                target.native_reader,
            )?,
            None,
            false,
        )
    } else if reduced_jpeg {
        (jpeg::read(&src, &header, &target)?, None, false)
    } else if compressed && allow_runs {
        (
            runs::read(
                &src,
                &header,
                count.ok_or_else(|| bad("components"))?,
                budget,
            )?,
            None,
            false,
        )
    } else if streamed {
        (
            flate::read(
                &src,
                &header,
                count.ok_or_else(|| bad("components"))?,
                &target,
                None,
            )?,
            None,
            false,
        )
    } else if let Some(samples) = preview {
        (samples, None, false)
    } else {
        let mode = if matches!(space, Some(ColorSpace::Indexed { .. })) {
            SampleMode::Indexed
        } else if matches!(space, Some(ColorSpace::DeviceRGB))
            && !target.gray
            && soft.is_none()
            && unkeyed
            && explicit.is_none()
            && control.is_none()
        {
            SampleMode::OpaqueRgb
        } else {
            SampleMode::Components
        };
        src.samples(&header, header.bpc, count, mode)?
    };
    let n = samples.components;
    let space = space.unwrap_or(match n {
        1 => ColorSpace::DeviceGray,
        4 => ColorSpace::DeviceCMYK,
        _ => ColorSpace::DeviceRGB,
    });
    let ranges = explicit.unwrap_or_else(|| space.default_image_decode(samples.bpc));
    if ranges.len() != space.num_components() || n < ranges.len() {
        return Err(bad("components"));
    }

    // Explicit and color-key masks are ignored below a soft mask.
    let mut key = None;
    let mut mask = None;
    match src.get(b"Mask", b"") {
        _ if soft.is_some() => {}
        None => {}
        Some(Object::Array(a)) => {
            key = Some(color_key(&a, ranges.len(), samples.bpc)?);
        }
        Some(Object::Stream(m)) => {
            let m = Source {
                stream: &m,
                inline: false,
                control,
            };
            let h = m.header(target.reduce_masks, false)?;
            if !h.mask {
                return Err(bad("explicit mask"));
            }
            let (bitmap, grid) = stencil_bitmap(&m, &h, &target, [0; 3])?;
            mask_grid = grid;
            mask = Some(PdfImageLayer {
                bitmap,
                mask: None,
                interpolate: h.interpolate,
                mask_mode: 0,
                matte: None,
            });
        }
        Some(_) => return Err(bad("mask")),
    }
    let mut matte = None;
    if let Some((bitmap, interpolate, colors)) = soft {
        if let Some(m) = colors {
            if m.len() != ranges.len()
                || (bitmap.width, bitmap.height) != (samples.width, samples.height)
                || m.iter()
                    .zip(space.default_image_decode(samples.bpc))
                    .any(|(v, (lo, hi))| !(lo..=hi).contains(v))
            {
                return Err(bad("Matte"));
            }
            matte = Some(m);
        }
        mask = Some(PdfImageLayer {
            bitmap,
            mask: None,
            interpolate,
            mask_mode: 0,
            matte: None,
        });
    }
    let matte = matte
        .as_deref()
        .zip(mask.as_ref().map(|m| m.bitmap.pixels.as_slice()));
    let soft_mask = mask.is_some() && src.get(b"SMask", b"").is_some();
    let alpha = own_alpha.filter(|a| {
        !soft_mask
            && matches!(src.integer(b"SMaskInData", b""), Ok(Some(1 | 2)))
            && a.len() == samples.width as usize * samples.height as usize
    });

    // For four components an explicit transform of 1 has already been
    // validated against Adobe YCCK. Omitted transforms keep the profile.
    let preview_cmyk = target.display_preview
        && matches!(space, ColorSpace::DeviceCMYK)
        && intent == RenderingIntent::RelativeColorimetric
        && matte.is_none()
        && key.is_none()
        && filters.last() == Some(&Filter::DctDecode)
        && super::inline::jpeg_transform(src.last_params().as_ref())? == Some(1);
    let convert = Convert {
        space: &space,
        ranges: &ranges,
        top: f64::from((1u32 << samples.bpc) - 1),
        gray: target.gray,
        preview_cmyk,
        intent,
    };
    let want_inks = target.inks && space.is_native_cmyk();
    let (w, h) = (samples.width, samples.height);
    let (rgba, inks) = if packed_rgba {
        (samples.data.into_owned(), None)
    } else if key.is_none() && alpha.is_none() && !want_inks && convert.direct_rgb(&samples) {
        (samples.opaque_rgb(matte, control)?, None)
    } else {
        let Some(planes) = convert.run(
            &samples,
            matte,
            key.as_deref(),
            alpha.as_deref(),
            want_inks,
            budget,
            control,
        )?
        else {
            return Ok(None);
        };
        planes
    };
    let mut bitmap = Bitmap::from_raw(w, h, w * 4, 4, rgba)?;
    let inks = inks
        .map(|data| Bitmap::from_raw(w, h, w * 4, 4, data))
        .transpose()?;
    if inks.is_none() {
        bitmap = reduce(bitmap, target.size)?;
    }
    Ok(Some(Decoded {
        layer: PdfImageLayer {
            bitmap,
            mask_mode: match &mask {
                None => 0,
                Some(_) if soft_mask => MASK_GRAY,
                Some(_) => MASK_ALPHA,
            },
            mask: mask.map(Box::new),
            interpolate: header.interpolate,
            matte: None,
        },
        inks,
        shaped: key.is_some(),
        scan_matrix: mask_grid,
    }))
}

/// Inclusive sample ranges, one pair per component.
fn color_key(a: &Array<'_>, components: usize, bpc: u32) -> Result<Vec<f64>> {
    let v = numbers(a, "color key")?;
    let top = f64::from((1u32 << bpc) - 1);
    if v.len() != components * 2
        || v.iter()
            .any(|v| v.fract() != 0.0 || !(0.0..=top).contains(v))
        || v.as_chunks::<2>().0.iter().any(|r| r[0] > r[1])
    {
        return Err(bad("color key"));
    }
    Ok(v)
}

/// An 8-bit Indexed image too large for a full RGBA plane. Rows are looked up
/// and averaged in bands, so only the reduced bitmap is retained.
fn palette_image(
    src: &Source<'_, '_>,
    header: &Header,
    target: &Target,
    convert: &Convert<'_>,
    soft: Option<(Bitmap, bool, Option<Vec<f64>>)>,
    budget: &mut EvalBudget<'_>,
) -> Result<Option<Decoded>> {
    // Matte removal needs the original, corresponding texels of both layers.
    if matches!(soft, Some((_, _, Some(_)))) {
        return Err(Error::limit("PDF image exceeds display or source limits"));
    }
    // A color key is ignored below a soft mask.
    let key = match src.get(b"Mask", b"") {
        _ if soft.is_some() => None,
        None => None,
        Some(Object::Array(a)) => Some(color_key(&a, 1, 8)?),
        Some(_) => return Err(bad("mask")),
    };
    let mut palette = [[0; 4]; 256];
    for (index, entry) in palette.iter_mut().enumerate() {
        let color = convert.color(&[convert.value(index as u16, 0)], budget)?;
        if color.is_none {
            return Ok(None);
        }
        let [r, g, b] = color.rgb.map(byte);
        let hidden = key
            .as_deref()
            .is_some_and(|k| (k[0]..=k[1]).contains(&(index as f64)));
        *entry = [r, g, b, if hidden { 0 } else { 255 }];
    }
    let samples = flate::read(src, header, 1, target, Some(&palette))?;
    let (w, h) = (samples.width, samples.height);
    let bitmap = Bitmap::from_raw(w, h, w * 4, 4, samples.data.into_owned())?;
    let mask = soft.map(|(bitmap, interpolate, _)| {
        Box::new(PdfImageLayer {
            bitmap,
            mask: None,
            interpolate,
            mask_mode: 0,
            matte: None,
        })
    });
    Ok(Some(Decoded {
        layer: PdfImageLayer {
            bitmap,
            mask_mode: if mask.is_some() { MASK_GRAY } else { 0 },
            mask,
            interpolate: header.interpolate,
            matte: None,
        },
        inks: None,
        shaped: key.is_some(),
        scan_matrix: None,
    }))
}

fn stencil_bitmap(
    src: &Source<'_, '_>,
    header: &Header,
    target: &Target,
    rgb: [u8; 3],
) -> Result<(Bitmap, Option<[f64; 6]>)> {
    if header.width.max(header.height) > 8192 || header.width * header.height > 16 * 1024 * 1024 {
        let (size, grid) = scan::placement(src, header, target)?;
        if src.get(b"ColorSpace", b"CS").is_some() {
            return Err(bad("mask"));
        }
        let palette = match src.decode(1)? {
            None => [[0; 3], [255; 3]],
            Some(v) if v[0] == (0., 1.) => [[0; 3], [255; 3]],
            Some(v) if v[0] == (1., 0.) => [[255; 3], [0; 3]],
            _ => return Err(bad("mask Decode")),
        };
        let samples = scan::samples(src, header)?;
        let mut bitmap = scan::render(&samples, size, palette, src.control)?;
        for pixel in bitmap.pixels.as_chunks_mut::<4>().0 {
            *pixel = [rgb[0], rgb[1], rgb[2], 255 - pixel[0]];
        }
        return Ok((bitmap, grid));
    }
    let (w, h, bits) = src.stencil(header)?;
    let data = bits
        .into_iter()
        .flat_map(|on| [rgb[0], rgb[1], rgb[2], if on { 255 } else { 0 }])
        .collect();
    Ok((
        reduce(Bitmap::from_raw(w, h, w * 4, 4, data)?, target.size)?,
        None,
    ))
}

fn stencil_image(src: &Source<'_, '_>, header: &Header, target: Target) -> Result<Option<Decoded>> {
    let color = target.stencil;
    let (bitmap, scan_matrix) = stencil_bitmap(src, header, &target, color.rgb.map(byte))?;
    if color.is_none {
        return Ok(None);
    }
    let inks = match color.cmyk {
        Some(inks) if target.inks => {
            let mut plane = Bitmap::new(bitmap.width, bitmap.height, PixelFormat::Rgba8)?;
            plane.pixels.as_chunks_mut::<4>().0.fill(inks.map(byte));
            Some(plane)
        }
        _ => None,
    };
    Ok(Some(Decoded {
        layer: PdfImageLayer {
            bitmap,
            mask: None,
            interpolate: header.interpolate,
            mask_mode: 0,
            matte: None,
        },
        inks,
        shaped: true,
        scan_matrix,
    }))
}

struct Convert<'c> {
    space: &'c ColorSpace,
    ranges: &'c [(f64, f64)],
    top: f64,
    gray: bool,
    preview_cmyk: bool,
    intent: RenderingIntent,
}

type Planes = (Vec<u8>, Option<Vec<u8>>);

/// Native image preview model from src/pdf_image.c. Evaluate after PDF
/// Decode and round the RGB bytes before any group color-space conversion.
fn display_cmyk(inks: [f64; 4]) -> [u8; 3] {
    const MODEL: [[f64; 14]; 3] = [
        [
            -285.233_10,
            -5.497_00,
            17.511_93,
            -189.481_81,
            -4.387_33,
            1.714_98,
            -2.521_73,
            -21.861_22,
            54.486_15,
            18.822_91,
            212.256_62,
            -5.609_67,
            -17.873_87,
            -21.248_92,
        ],
        [
            -79.297_08,
            -190.945_33,
            -24.867_42,
            -187.804_54,
            8.841_04,
            -15.310_36,
            4.444_34,
            -20.737_33,
            60.118_03,
            6.871_43,
            31.159_10,
            17.575_25,
            131.352_51,
            9.863_29,
        ],
        [
            -14.183_58,
            -112.238_84,
            -193.582_09,
            -180.126_14,
            0.884_25,
            10.495_93,
            0.032_96,
            -22.338_17,
            8.078_68,
            30.899_78,
            -0.238_83,
            63.023_78,
            50.606_96,
            115.603_84,
        ],
    ];
    let [cyan, magenta, yellow, black] = inks.map(|v| v.clamp(0., 1.));
    MODEL.map(|a| {
        let v = 255.
            + cyan * (a[0] + a[4] * cyan + a[8] * magenta + a[9] * yellow + a[10] * black)
            + magenta * (a[1] + a[5] * magenta + a[11] * yellow + a[12] * black)
            + yellow * (a[2] + a[6] * yellow + a[13] * black)
            + black * (a[3] + a[7] * black);
        (v.clamp(0., 255.) + 0.5) as u8
    })
}

impl Convert<'_> {
    fn direct_rgb(&self, samples: &Samples<'_>) -> bool {
        matches!(self.space, ColorSpace::DeviceRGB)
            && !self.gray
            && samples.bpc == 8
            && samples.components == 3
            && matches!(self.ranges, [(0., 1.), (0., 1.), (0., 1.)])
    }

    fn color(&self, v: &[f64], budget: &mut EvalBudget<'_>) -> Result<EvaluatedColor> {
        let mut c = if self.preview_cmyk {
            let rgb = display_cmyk([v[0], v[1], v[2], v[3]]);
            EvaluatedColor::from_rgb(rgb.map(|x| f64::from(x) / 255.))
        } else {
            self.space.eval(v, self.intent, budget)?
        };
        if self.gray {
            c = EvaluatedColor::from_rgb([rgb_to_gray_srgb(c.rgb); 3]);
        }
        Ok(c)
    }

    fn value(&self, raw: u16, i: usize) -> f64 {
        let (lo, hi) = self.ranges[i];
        lo + f64::from(raw) / self.top * (hi - lo)
    }

    /// Convert each of up to 256 sample values when it first appears.
    fn look_up(
        &self,
        samples: &Samples<'_>,
        budget: &mut EvalBudget<'_>,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Planes>> {
        let width = samples.width as usize;
        let mut rgba = vec![0; width * samples.height as usize * 4];
        let mut table: [Option<[u8; 4]>; 256] = [None; 256];
        let mut row = Vec::new();
        for (y, line) in rgba.chunks_exact_mut(width.max(1) * 4).enumerate() {
            if y % 16 == 0 {
                check_cancelled(control)?;
            }
            samples.row(y, &mut row);
            for (&sample, pixel) in row.iter().zip(line.as_chunks_mut::<4>().0) {
                let at = usize::from(sample) & 255;
                *pixel = if let Some(known) = table[at] {
                    known
                } else {
                    let color = self.color(&[self.value(sample, 0)], budget)?;
                    if color.is_none {
                        return Ok(None);
                    }
                    let [r, g, b] = color.rgb.map(byte);
                    *table[at].insert([r, g, b, 255])
                };
            }
        }
        Ok(Some((rgba, None)))
    }

    #[allow(clippy::too_many_arguments)]
    fn run(
        &self,
        samples: &Samples<'_>,
        matte: Option<(&[f64], &[u8])>,
        key: Option<&[f64]>,
        alpha: Option<&[u8]>,
        want_inks: bool,
        budget: &mut EvalBudget<'_>,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Planes>> {
        let n = self.ranges.len();
        let count = samples.width as usize * samples.height as usize;
        // Opaque gray and palette images only look their samples up.
        if n == 1
            && samples.components == 1
            && samples.bpc <= 8
            && matte.is_none()
            && key.is_none()
            && alpha.is_none()
            && !want_inks
        {
            return self.look_up(samples, budget, control);
        }
        let mut rgba = Vec::with_capacity(count * 4);
        let mut inks = want_inks.then(|| Vec::with_capacity(count * 4));
        // Tint transforms can be costly, so equal source colors convert once.
        let mut cache: HashMap<[u16; 4], ([u8; 3], [u8; 4])> = HashMap::new();
        // Gray and palette samples index a table, as hashing every pixel
        // takes longer than the rest of the conversion.
        let single = n == 1 && matte.is_none() && samples.bpc <= 8;
        let mut table: [Option<([u8; 3], [u8; 4])>; 256] = [None; 256];
        let device_rgb = matches!(self.space, ColorSpace::DeviceRGB) && !self.gray;
        let mut row = Vec::new();
        let mut values = vec![0.0; n];
        let mut index = 0;
        for y in 0..samples.height as usize {
            if y % 16 == 0 {
                check_cancelled(control)?;
            }
            samples.row(y, &mut row);
            for px in row.chunks_exact(samples.components) {
                let opaque = alpha.map_or(255, |a| a[index]);
                let masked = key.is_some_and(|k| {
                    px[..n]
                        .iter()
                        .zip(k.as_chunks::<2>().0)
                        .all(|(&v, r)| (r[0]..=r[1]).contains(&f64::from(v)))
                });
                let mut id = [0; 4];
                let keyed = n <= 4 && matte.is_none();
                if keyed {
                    id[..n].copy_from_slice(&px[..n]);
                }
                let known = if single {
                    table[usize::from(px[0]) & 255]
                } else {
                    keyed.then(|| cache.get(&id).copied()).flatten()
                };
                let (rgb, ink) = if let Some(hit) = known {
                    hit
                } else {
                    for (i, v) in values.iter_mut().enumerate() {
                        *v = self.value(px[i], i);
                    }
                    if let Some((m, mask)) = matte {
                        let a = f64::from(mask[index]) / 255.0;
                        for (v, &m) in values.iter_mut().zip(m) {
                            if a > 0.0 {
                                *v = m + (*v - m) / a;
                            }
                        }
                    }
                    let c = if device_rgb {
                        EvaluatedColor::from_rgb([values[0], values[1], values[2]])
                    } else {
                        self.color(&values, budget)?
                    };
                    if c.is_none {
                        return Ok(None);
                    }
                    let out = (c.rgb.map(byte), c.cmyk.unwrap_or_default().map(byte));
                    if single {
                        table[usize::from(px[0]) & 255] = Some(out);
                    } else if keyed && cache.len() < 65_536 {
                        cache.insert(id, out);
                    }
                    out
                };
                rgba.extend(rgb);
                rgba.push(if masked { 0 } else { opaque });
                if let Some(inks) = &mut inks {
                    inks.extend(ink);
                }
                index += 1;
            }
        }
        Ok(Some((rgba, inks)))
    }
}

// Some permissive decoders yield an empty canvas after a malformed segment.
// Check the framing of embedded, sequential JBIG2 streams before decoding.
fn validate_jbig2(
    mut data: &[u8],
    header: &Header,
    control: Option<&Control<'_>>,
    packed: bool,
) -> Result<()> {
    let number = |b: &[u8]| u32::from_be_bytes(b[..4].try_into().unwrap());
    if data.starts_with(b"\x97JB2") {
        if packed {
            return Err(bad("expected embedded JBIG2 scan"));
        }
        return Ok(());
    }
    let mut page = false;
    let mut region = false;
    // Page information alone paints the declared default pixel. Track
    // this narrow case separately so damaged regions still fail validation.
    let mut uniform = true;
    let mut association = 0;
    let mut ended = false;
    while !data.is_empty() {
        check_cancelled(control)?;
        if data.len() < 11 {
            return Err(bad("JBIG2 segment header"));
        }
        let id = number(data);
        let flags = data[4];
        let kind = flags & 63;
        let mut count = (data[5] >> 5) as usize;
        let mut pos = 6;
        if count == 7 {
            count = (number(&data[5..]) & 0x1fff_ffff) as usize;
            pos = 9 + (count + 1).div_ceil(8);
        } else if count > 4 {
            return Err(bad("JBIG2 references"));
        }
        let unit = if id <= 256 {
            1
        } else if id <= 65536 {
            2
        } else {
            4
        };
        pos += count * unit + if flags & 64 == 0 { 1 } else { 4 };
        if pos + 4 > data.len() {
            return Err(bad("JBIG2 segment bounds"));
        }
        let owner = if flags & 64 == 0 {
            u32::from(data[pos - 1])
        } else {
            number(&data[pos - 4..])
        };
        let length = number(&data[pos..]) as usize;
        data = &data[pos + 4..];
        if !packed && length == u32::MAX as usize && kind == 38 {
            return Ok(());
        }
        let body = data
            .get(..length)
            .ok_or_else(|| bad("JBIG2 segment length"))?;
        uniform &= count == 0
            && match kind {
                48 => {
                    !page
                        && owner != 0
                        && length == 19
                        && body[16] & 128 == 0
                        && body[17] & 128 == 0
                }
                49 if page && owner == association && !ended && length == 0 => {
                    ended = true;
                    true
                }
                51 => page && owner == 0 && length == 0 && data.is_empty(),
                _ => false,
            };
        if matches!(kind, 6 | 7 | 22 | 23 | 38 | 39 | 42 | 43 | 48) {
            if length < if kind == 48 { 19 } else { 17 } {
                return Err(bad("JBIG2 region length"));
            }
            let (w, h) = (number(body), number(&body[4..]));
            if kind == 48 {
                if packed && (page || h == u32::MAX) {
                    return Err(bad("ambiguous JBIG2 page height"));
                }
                page = true;
                association = owner;
                uniform &= h == header.height;
                if w != header.width || (h != u32::MAX && h != header.height) {
                    return Err(bad("JBIG2 page geometry"));
                }
            } else {
                if w == 0 || h == 0 || w > header.width || h > header.height {
                    return Err(bad("JBIG2 region geometry"));
                }
                region = true;
            }
        }
        data = &data[length..];
    }
    if !(region || (page && uniform)) || packed && !page {
        return Err(bad("JBIG2 page lacks an image region"));
    }
    Ok(())
}

#[cfg(test)]
mod rgb_tests {
    use super::{ColorSpace, Control, Convert, Cow, EvalBudget, RenderingIntent, Samples};
    use std::cell::Cell;

    #[test]
    fn identity_rgb_matches_general_conversion_and_checks_cancellation() {
        let mut data = Vec::new();
        for y in 0..17u8 {
            for v in 0..=255u8 {
                data.extend(match y {
                    3 => [0; 3],
                    4 => [255; 3],
                    5 => [31, 97, 151],
                    6 if v < 255 => [0; 3],
                    _ => [v, v.reverse_bits(), v.wrapping_add(y)],
                });
            }
            data.extend([1, 2, 3, 4]);
        }
        let mut samples = Samples {
            data: Cow::Owned(data),
            width: 256,
            height: 17,
            bpc: 8,
            components: 3,
            stride: 772,
        };
        let mut convert = Convert {
            space: &ColorSpace::DeviceRGB,
            ranges: &[(0., 1.); 3],
            top: 255.,
            gray: false,
            preview_cmyk: false,
            intent: RenderingIntent::Perceptual,
        };
        assert!(convert.direct_rgb(&samples));
        let (rgba, _) = convert
            .run(
                &samples,
                None,
                None,
                None,
                false,
                &mut EvalBudget::new(None),
                None,
            )
            .unwrap()
            .unwrap();
        assert_eq!(samples.opaque_rgb(None, None).unwrap(), rgba);
        let mask: Vec<u8> = (0..17u8)
            .flat_map(|y| {
                (0..=255u8).map(move |v| match y {
                    0 => 0,
                    1 => 255,
                    2 => (v & 1) * 255,
                    _ => v.wrapping_add(y),
                })
            })
            .collect();
        for colors in [
            [0.; 3],
            [1.; 3],
            [0.125, 0.45, 0.85],
            [31., 97., 151.].map(|v| v / 255.),
        ] {
            let matte = Some((colors.as_slice(), mask.as_slice()));
            let (expected, _) = convert
                .run(
                    &samples,
                    matte,
                    None,
                    None,
                    false,
                    &mut EvalBudget::new(None),
                    None,
                )
                .unwrap()
                .unwrap();
            assert_eq!(samples.opaque_rgb(matte, None).unwrap(), expected);
        }
        let calls = Cell::new(0);
        let cancel = || {
            calls.set(calls.get() + 1);
            calls.get() == 2
        };
        assert!(
            samples
                .opaque_rgb(None, Some(&Control::with_cancel(&cancel)))
                .is_err()
        );
        assert_eq!(calls.get(), 2);
        samples.bpc = 16;
        assert!(!convert.direct_rgb(&samples));
        samples.bpc = 8;
        samples.components = 4;
        assert!(!convert.direct_rgb(&samples));
        samples.components = 3;
        convert.gray = true;
        assert!(!convert.direct_rgb(&samples));
        convert.gray = false;
        let replaced = ColorSpace::Default(Box::new(ColorSpace::DeviceRGB));
        let icc = ColorSpace::IccBased {
            n: 3,
            range: vec![(0., 1.); 3],
            source: super::super::color::IccSource::Alternate(Box::new(ColorSpace::DeviceRGB)),
        };
        convert.space = &icc;
        assert!(!convert.direct_rgb(&samples));
        convert.space = &replaced;
        assert!(!convert.direct_rgb(&samples));
    }
}
