// SPDX-License-Identifier: MIT

//! Owned grayscale / straight-RGBA bitmaps and PNG/BMP encoders matching `src/core.c`.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use crate::error::{Error, Limits, Result};

/// Supported bitmap pixel layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    /// 8-bit luminance grayscale (1 byte per pixel).
    Gray8 = 1,
    /// Straight (unpremultiplied) 8-bit RGBA (4 bytes per pixel).
    Rgba8 = 4,
}

impl PixelFormat {
    /// Number of bytes/channels per pixel.
    pub fn channels(self) -> u32 {
        self as u32
    }

    /// Construct from channel count (`0` accepted as grayscale, matching `exr_bitmap`).
    pub fn from_channels(channels: u32) -> Result<Self> {
        match channels {
            0 | 1 => Ok(Self::Gray8),
            4 => Ok(Self::Rgba8),
            _ => Err(Error::argument("Bitmap channels must be 0, 1, or 4")),
        }
    }
}

/// Owned raster image buffer (`exr_bitmap`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bitmap {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Row stride in bytes (`>= width * channels`).
    pub stride: u32,
    /// Channel count (`1` for gray or `4` for straight RGBA).
    pub channels: u32,
    /// Tightly or padded row-major pixel bytes.
    pub pixels: Vec<u8>,
}

impl Bitmap {
    /// Allocate a zero-initialized bitmap respecting `MAX_BITMAP_DIM` and `MAX_BITMAP_BYTES`.
    pub fn new(width: u32, height: u32, format: PixelFormat) -> Result<Self> {
        Self::filled(width, height, format, 0)
    }

    /// Allocate a bitmap filled with a packed `0xRRGGBBAA` color.
    pub fn filled(width: u32, height: u32, format: PixelFormat, rgba: u32) -> Result<Self> {
        let channels = format.channels();
        validate_dimensions(width, height, channels)?;
        let stride = width
            .checked_mul(channels)
            .ok_or_else(|| Error::argument("Bitmap stride overflow"))?;
        let total = (stride as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| Error::argument("Bitmap size overflow"))?;
        if total > Limits::MAX_BITMAP_BYTES {
            return Err(Error::limit("Bitmap exceeds 64 MiB pixel budget"));
        }
        // Initialize the final storage once. Transparent groups can use
        // zeroed memory and white paper needs just a single byte fill.
        let [r, g, b, a] = rgba.to_be_bytes();
        let pixels = match format {
            PixelFormat::Gray8 => vec![rgba_to_gray(r, g, b); total],
            PixelFormat::Rgba8 if r == g && g == b && b == a => vec![r; total],
            PixelFormat::Rgba8 => vec![[r, g, b, a]; total / 4].into_flattened(),
        };
        Ok(Self {
            width,
            height,
            stride,
            channels,
            pixels,
        })
    }

    /// Construct from pre-rendered bytes after validating dimensions, stride, and bounds.
    pub fn from_raw(
        width: u32,
        height: u32,
        stride: u32,
        channels: u32,
        pixels: Vec<u8>,
    ) -> Result<Self> {
        let format = PixelFormat::from_channels(channels)?;
        let bitmap = Self {
            width,
            height,
            stride,
            channels: format.channels(),
            pixels,
        };
        bitmap.validate()?;
        Ok(bitmap)
    }

    /// Validate bitmap metadata and buffer length.
    pub fn validate(&self) -> Result<PixelFormat> {
        let format = PixelFormat::from_channels(self.channels)?;
        let ch = format.channels();
        validate_dimensions(self.width, self.height, ch)?;
        let min_stride = self
            .width
            .checked_mul(ch)
            .ok_or_else(|| Error::argument("Bitmap stride overflow"))?;
        if self.stride < min_stride {
            return Err(Error::argument("Bitmap stride is smaller than row width"));
        }
        let needed = (self.stride as usize)
            .checked_mul(self.height as usize)
            .ok_or_else(|| Error::argument("Bitmap byte size overflow"))?;
        if self.pixels.len() < needed {
            return Err(Error::argument("Bitmap pixel buffer is truncated"));
        }
        let active_bytes = (min_stride as usize)
            .checked_mul(self.height as usize)
            .ok_or_else(|| Error::argument("Bitmap active size overflow"))?;
        if active_bytes > Limits::MAX_BITMAP_BYTES {
            return Err(Error::argument("Bitmap exceeds 64 MiB pixel budget"));
        }
        Ok(format)
    }

    /// Read pixel `(x, y)` as `[r, g, b, a]`.
    pub fn pixel_rgba(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let ch = if self.channels == 0 { 1 } else { self.channels };
        let off = (y as usize) * (self.stride as usize) + (x as usize) * (ch as usize);
        if ch == 1 {
            let g = *self.pixels.get(off)?;
            Some([g, g, g, 255])
        } else if ch == 4 {
            let p = self.pixels.get(off..off + 4)?;
            Some([p[0], p[1], p[2], p[3]])
        } else {
            None
        }
    }

    /// Convert this bitmap to 8-bit grayscale (`exr_bitmap_to_gray`).
    pub fn to_gray(&self) -> Result<Self> {
        let format = self.validate()?;
        if format == PixelFormat::Gray8 {
            return Ok(self.clone());
        }
        let mut out = Self::new(self.width, self.height, PixelFormat::Gray8)?;
        for y in 0..self.height as usize {
            let src_row = &self.pixels[y * self.stride as usize..];
            let dst_row = &mut out.pixels[y * out.stride as usize..][..self.width as usize];
            for (x, dst) in dst_row.iter_mut().enumerate() {
                let p = &src_row[x * 4..x * 4 + 4];
                *dst = rgba_to_gray(p[0], p[1], p[2]);
            }
        }
        Ok(out)
    }

    /// Encode this bitmap to PNG bytes using the pure-Rust `png` crate.
    pub fn encode_png(&self) -> Result<Vec<u8>> {
        let format = self.validate()?;
        let row_bytes = (self.width * format.channels()) as usize;
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_color(match format {
                PixelFormat::Gray8 => png::ColorType::Grayscale,
                PixelFormat::Rgba8 => png::ColorType::Rgba,
            });
            let mut writer = encoder
                .write_header()
                .map_err(|err| Error::format(format!("PNG header error: {err}")))?;
            if self.stride as usize == row_bytes {
                writer
                    .write_image_data(&self.pixels[..row_bytes * self.height as usize])
                    .map_err(|err| Error::format(format!("PNG encode error: {err}")))?;
            } else {
                let mut packed = Vec::with_capacity(row_bytes * self.height as usize);
                for y in 0..self.height as usize {
                    let start = y * self.stride as usize;
                    packed.extend_from_slice(&self.pixels[start..start + row_bytes]);
                }
                writer
                    .write_image_data(&packed)
                    .map_err(|err| Error::format(format!("PNG encode error: {err}")))?;
            }
        }
        Ok(out)
    }

    /// Write this bitmap to a PNG file (`exr_bitmap_write_png`).
    pub fn write_png(&self, path: impl AsRef<Path>) -> Result<()> {
        let bytes = self.encode_png()?;
        write_all_bytes(path, &bytes)
    }

    /// Encode this bitmap as a 24-bit bottom-up BMP composited onto white (`exr_bitmap_write_bmp`).
    pub fn encode_bmp(&self) -> Result<Vec<u8>> {
        let format = self.validate()?;
        let bmp_stride = ((self.width as usize) * 3 + 3) & !3usize;
        let pixel_bytes = bmp_stride
            .checked_mul(self.height as usize)
            .ok_or_else(|| Error::argument("BMP byte size overflow"))?;
        let file_size = 54usize
            .checked_add(pixel_bytes)
            .ok_or_else(|| Error::argument("BMP file size overflow"))?;
        let file_size_u32 = u32::try_from(file_size)
            .map_err(|_| Error::limit("BMP output exceeds 4 GiB header limit"))?;

        let mut out = Vec::with_capacity(file_size);
        let mut head = [0u8; 54];
        head[0] = b'B';
        head[1] = b'M';
        head[2..6].copy_from_slice(&file_size_u32.to_le_bytes());
        head[10..14].copy_from_slice(&54u32.to_le_bytes());
        head[14..18].copy_from_slice(&40u32.to_le_bytes());
        head[18..22].copy_from_slice(&self.width.to_le_bytes());
        head[22..26].copy_from_slice(&self.height.to_le_bytes());
        head[26] = 1;
        head[28] = 24;
        out.extend_from_slice(&head);

        let mut row = vec![0u8; bmp_stride];
        for y in (0..self.height as usize).rev() {
            let src = &self.pixels[y * self.stride as usize..];
            match format {
                PixelFormat::Gray8 => {
                    for x in 0..self.width as usize {
                        let g = src[x];
                        row[x * 3] = g;
                        row[x * 3 + 1] = g;
                        row[x * 3 + 2] = g;
                    }
                }
                PixelFormat::Rgba8 => {
                    for x in 0..self.width as usize {
                        let p = &src[x * 4..x * 4 + 4];
                        let a = u32::from(p[3]);
                        let inv = 255 - a;
                        row[x * 3] = ((u32::from(p[2]) * a + 255 * inv) / 255) as u8;
                        row[x * 3 + 1] = ((u32::from(p[1]) * a + 255 * inv) / 255) as u8;
                        row[x * 3 + 2] = ((u32::from(p[0]) * a + 255 * inv) / 255) as u8;
                    }
                }
            }
            out.extend_from_slice(&row);
        }
        Ok(out)
    }

    /// Write this bitmap to a 24-bit BMP file (`exr_bitmap_write_bmp`).
    pub fn write_bmp(&self, path: impl AsRef<Path>) -> Result<()> {
        let bytes = self.encode_bmp()?;
        write_all_bytes(path, &bytes)
    }
}

/// Composite straight RGBA over an opaque/translucent packed `0xRRGGBBAA` background.
pub fn blend_over_background(fg: [u8; 4], bg_rgba: u32) -> [u8; 4] {
    let [br, bg, bb, ba] = bg_rgba.to_be_bytes();
    let sa = f64::from(fg[3]) / 255.0;
    let da = f64::from(ba) / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a == 0.0 {
        return [0, 0, 0, 0];
    }
    let mix = |sc: u8, dc: u8| -> u8 {
        let value = (f64::from(sc) * sa + f64::from(dc) * da * (1.0 - sa)) / out_a;
        value.round().clamp(0.0, 255.0) as u8
    };
    [
        mix(fg[0], br),
        mix(fg[1], bg),
        mix(fg[2], bb),
        (out_a * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

/// Straight RGBA source-over. Keep the integer denominator until the final
/// division so an exact half-byte cannot round down.
#[doc(hidden)]
#[inline]
pub fn rgba_source_over(fg: [u8; 4], bg: [u8; 4]) -> [u8; 4] {
    let a = u32::from(fg[3]);
    if a == 0 {
        return bg;
    }
    let source = a * 255;
    let retained = u32::from(bg[3]) * (255 - a);
    let total = source + retained;
    let channel = |i: usize| {
        let sum = u32::from(fg[i]) * source + u32::from(bg[i]) * retained;
        ((sum + total / 2) / total) as u8
    };
    [
        channel(0),
        channel(1),
        channel(2),
        ((total + 127) / 255) as u8,
    ]
}

/// Composite a fill and stroke as one element on a straight RGBA surface
/// without a separate shape plane. Both paints blend with the original
/// backdrop before the clip and soft mask weight the combined element.
#[doc(hidden)]
#[inline]
pub fn compound_rgba(
    dst: [u8; 4],
    [fill, stroke]: [[u8; 4]; 2],
    [fill_mask, stroke_mask]: [u8; 2],
    clip: u8,
    opacity: u8,
    over: impl Fn([u8; 4]) -> [u8; 4],
) -> [u8; 4] {
    let fill_mask = if fill[3] == 0 { 0 } else { fill_mask };
    let stroke_mask = if stroke[3] == 0 { 0 } else { stroke_mask };
    if fill_mask | stroke_mask == 0 || clip == 0 || opacity == 0 {
        return dst;
    }
    if clip == 255 && opacity == 255 {
        if stroke_mask == 255 {
            return over(stroke);
        }
        if fill_mask == 255 && stroke_mask == 0 {
            return over(fill);
        }
    }
    let unit = |v: u8| f64::from(v) / 255.0;
    let fw = unit(fill_mask) * (1.0 - unit(stroke_mask)) * unit(clip);
    let sw = unit(stroke_mask) * unit(clip);
    let bw = 1.0 - fw - sw;
    let fp = if fw > 0.0 { over(fill) } else { dst };
    let sp = if sw > 0.0 { over(stroke) } else { dst };
    let (fa, sa, ba) = (unit(fp[3]), unit(sp[3]), unit(dst[3]));
    let mask = unit(opacity);
    let retained = (mask * bw + (1.0 - mask)) * ba;
    let alpha = mask * (fw * fa + sw * sa) + retained;
    let mut mixed = [0u8; 4];
    if alpha > 0.0 {
        for ch in 0..3 {
            let v = (mask * fw * fa * f64::from(fp[ch])
                + mask * sw * sa * f64::from(sp[ch])
                + retained * f64::from(dst[ch]))
                / alpha;
            mixed[ch] = (v + 0.5).clamp(0.0, 255.0) as u8;
        }
    }
    mixed[3] = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    mixed
}

fn validate_dimensions(width: u32, height: u32, channels: u32) -> Result<()> {
    if width == 0
        || height == 0
        || width > Limits::MAX_BITMAP_DIM
        || height > Limits::MAX_BITMAP_DIM
    {
        return Err(Error::argument(format!(
            "Bitmap dimensions must be in 1..={}",
            Limits::MAX_BITMAP_DIM
        )));
    }
    if channels != 1 && channels != 4 {
        return Err(Error::argument("Bitmap channels must be 1 or 4"));
    }
    Ok(())
}

fn rgba_to_gray(r: u8, g: u8, b: u8) -> u8 {
    // BT.601 integer luminance approximation matching typical CPU grayscale output.
    ((u32::from(r) * 77 + u32::from(g) * 150 + u32::from(b) * 29 + 128) >> 8) as u8
}

fn write_all_bytes(path: impl AsRef<Path>, bytes: &[u8]) -> Result<()> {
    let file = File::create(path.as_ref())
        .map_err(|err| Error::io(format!("Cannot create output: {err}")))?;
    let mut writer = BufWriter::new(file);
    writer
        .write_all(bytes)
        .map_err(|err| Error::io(format!("Write failed: {err}")))?;
    writer
        .flush()
        .map_err(|err| Error::io(format!("Flush failed: {err}")))
}
