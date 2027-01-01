// SPDX-License-Identifier: MIT
//! Shared ICC input validation, rendering intents and bundled CMYK data.
use crate::error::{Error, Result};
use flate2::read::ZlibDecoder;
use std::io::Read;
use std::sync::OnceLock;

/// Maximum size of decoded ICC profile data.
pub const MAX_PROFILE_BYTES: usize = 4 * 1024 * 1024;
/// Cumulative tag-data budget, counting aliased ranges separately.
pub const MAX_TAG_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_BYTES: usize = 227_488;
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

/// Validate the tag directory and cumulative size before invoking a color engine.
pub fn inspect(data: &[u8]) -> Result<Option<ColorSpace>> {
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
