// SPDX-License-Identifier: MIT

//! Perceptual and saturation black point compensation for version 2 CMYK.
//!
//! The version 4 sRGB output makes LittleCMS compensate these intents even
//! without the flag. Release 2.20 reduces the source black to its lightness,
//! while 2.19 keeps its chroma. Here the profile is evaluated to XYZ without
//! compensation, and the chromatic black is mapped to zero before sRGB.

use super::{CHUNK, Cmyk, Engine, Intent, Pipeline, Rgb};
use crate::error::{Error, Result};
use lcms2::{CIExyY, Flags, PixelFormat, Profile, ThreadContext, Transform};

/// Profile connection space illuminant.
const D50: Rgb = [0.9642, 1.0, 0.8249];
const D50_CHROMATICITY: CIExyY = CIExyY {
    x: 0.3457,
    y: 0.3585,
    Y: 1.0,
};
const VERSION_4: u32 = 0x0400_0000;

/// Device to sRGB conversion with an explicit source black.
pub(super) struct Compensated {
    to_xyz: Pipeline<Cmyk, Rgb>,
    to_rgb: Pipeline<Rgb, Rgb>,
    scale: Rgb,
    offset: Rgb,
}

impl Compensated {
    /// `None` keeps the ordinary transform. That covers the colorimetric
    /// intents, version 4 profiles with their fixed perceptual black, and
    /// profiles without a black point for this intent.
    pub(super) fn new(engine: &Engine, intent: Intent) -> Result<Option<Self>> {
        let input = &engine.input;
        if !matches!(intent, Intent::Perceptual | Intent::Saturation)
            || input.encoded_icc_version() >= VERSION_4
            || input.detect_black_point(intent.native()).is_none()
        {
            return Ok(None);
        }
        let black = source_black(engine, intent)?;
        // A version 2 XYZ profile does not trigger implicit compensation.
        let mut xyz = Profile::new_xyz_context(&engine.context);
        xyz.set_version(2.1);
        Ok(Some(Self {
            to_xyz: link(
                &engine.context,
                (input, PixelFormat::CMYK_DBL),
                (&xyz, PixelFormat::XYZ_DBL),
                intent,
            )?,
            to_rgb: link(
                &engine.context,
                (&xyz, PixelFormat::XYZ_DBL),
                (&engine.output, PixelFormat::RGB_DBL),
                Intent::RelativeColorimetric,
            )?,
            scale: std::array::from_fn(|i| D50[i] / (D50[i] - black[i])),
            offset: std::array::from_fn(|i| -D50[i] * black[i] / (D50[i] - black[i])),
        }))
    }

    /// Convert at most one chunk of ink percentages to unclamped sRGB.
    pub(super) fn transform_pixels(&self, inks: &[Cmyk], output: &mut [Rgb]) {
        let mut buffer = [[0.0; 3]; CHUNK];
        let xyz = &mut buffer[..inks.len()];
        self.to_xyz.transform_pixels(inks, xyz);
        for pixel in xyz.iter_mut() {
            for (i, v) in pixel.iter_mut().enumerate() {
                *v = *v * self.scale[i] + self.offset[i];
            }
        }
        self.to_rgb.transform_pixels(xyz, output);
    }
}

/// Link two profiles without requesting black point compensation.
fn link<I: lcms2::Pod, O: lcms2::Pod>(
    context: &ThreadContext,
    (input, input_format): (&Profile<ThreadContext>, PixelFormat),
    (output, output_format): (&Profile<ThreadContext>, PixelFormat),
    intent: Intent,
) -> Result<Pipeline<I, O>> {
    Transform::new_flags_context(
        context,
        input,
        input_format,
        output,
        output_format,
        intent.native(),
        Flags::NO_CACHE | Flags::NO_OPTIMIZE,
    )
    .map_err(|_| Error::format("ICC rendering intent is unavailable"))
}

/// XYZ of full ink in this intent. Its lightness is limited to L* 50, and
/// the light "black" of a negative profile counts as L* 0.
fn source_black(engine: &Engine, intent: Intent) -> Result<Rgb> {
    let lab = Profile::new_lab2_context(&engine.context, &D50_CHROMATICITY)
        .map_err(|_| Error::format("ICC rendering intent is unavailable"))?;
    let transform: Pipeline<Cmyk, Rgb> = link(
        &engine.context,
        (&engine.input, PixelFormat::CMYK_DBL),
        (&lab, PixelFormat::Lab_DBL),
        intent,
    )?;
    let mut black = [[0.0; 3]];
    transform.transform_pixels(&[[100.0; 4]], &mut black);
    let [lightness, a, b] = black[0];
    let lightness = if lightness > 95.0 {
        0.0
    } else {
        lightness.clamp(0.0, 50.0)
    };
    Ok(lab_to_xyz([lightness, a, b]))
}

fn lab_to_xyz([lightness, a, b]: Rgb) -> Rgb {
    let y = (lightness + 16.0) / 116.0;
    let decoded = [y + 0.002 * a, y, y - 0.005 * b].map(|t| {
        if t <= 24.0 / 116.0 {
            (108.0 / 841.0) * (t - 16.0 / 116.0)
        } else {
            t * t * t
        }
    });
    std::array::from_fn(|i| decoded[i] * D50[i])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lab_decoding_reaches_white_and_zero() {
        assert_eq!(lab_to_xyz([0.0; 3]), [0.0; 3]);
        assert_eq!(lab_to_xyz([100.0, 0.0, 0.0]), D50);
        // A positive a* raises only X, and a positive b* lowers only Z.
        let gray = lab_to_xyz([20.0, 0.0, 0.0]);
        let tinted = lab_to_xyz([20.0, 5.0, 5.0]);
        assert!(tinted[0] > gray[0] && tinted[2] < gray[2]);
        assert_eq!(tinted[1].to_bits(), gray[1].to_bits());
    }
}
