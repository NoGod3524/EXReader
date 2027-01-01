// SPDX-License-Identifier: MIT
//! Portable ICC evaluation for targets without a LittleCMS runtime.
use exreader_core::{
    error::{Control, Error, Result, check_cancelled},
    icc_profile::{ColorSpace, Intent, MAX_PROFILE_BYTES, default_cmyk_bytes, inspect},
};
use moxcms::{
    ColorProfile, Layout, ParsingOptions, RenderingIntent, TransformF32Executor, TransformOptions,
};
use std::sync::{Arc, OnceLock};

type Transform = Arc<TransformF32Executor>;

struct Engine {
    source: ColorProfile,
    space: ColorSpace,
    forward: [OnceLock<Option<Transform>>; 4],
    reverse: OnceLock<Option<Transform>>,
}

/// The input profile and compiled pipelines are shared between cloned paint
/// states. Most documents need only a single relative-colorimetric pipeline.
#[derive(Clone)]
pub(in crate::renderer) struct IccProfile(Arc<Engine>);

fn options(intent: Intent) -> TransformOptions {
    let rendering_intent = match intent {
        Intent::Perceptual => RenderingIntent::Perceptual,
        Intent::RelativeColorimetric => RenderingIntent::RelativeColorimetric,
        Intent::AbsoluteColorimetric => RenderingIntent::AbsoluteColorimetric,
        Intent::Saturation => RenderingIntent::Saturation,
    };
    TransformOptions {
        rendering_intent,
        ..Default::default()
    }
}

fn srgb() -> &'static ColorProfile {
    static RGB: OnceLock<ColorProfile> = OnceLock::new();
    RGB.get_or_init(ColorProfile::new_srgb)
}

impl IccProfile {
    pub(in crate::renderer) fn open(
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
        let limits = ParsingOptions {
            max_profile_size: MAX_PROFILE_BYTES + 1,
            max_allowed_clut_size: MAX_PROFILE_BYTES,
            max_allowed_trc_size: 40_000,
        };
        let Ok(source) = ColorProfile::new_from_slice_with_options(data, limits) else {
            return Ok(None);
        };
        let profile = Self(Arc::new(Engine {
            source,
            space,
            forward: Default::default(),
            reverse: OnceLock::new(),
        }));
        let usable = profile.forward(Intent::default()).is_some();
        check_cancelled(control)?;
        Ok(usable.then_some(profile))
    }

    pub(in crate::renderer) fn default_cmyk(control: Option<&Control<'_>>) -> Result<Self> {
        Self::open(default_cmyk_bytes()?, 4, control)?
            .ok_or_else(|| Error::format("Invalid default CMYK resource"))
    }

    pub(in crate::renderer) fn color_space(&self) -> ColorSpace {
        self.0.space
    }

    fn forward(&self, intent: Intent) -> Option<&Transform> {
        self.0.forward[intent as usize]
            .get_or_init(|| {
                // moxcms selects the color model from the profile. Rgba here is
                // its four-component layout without an additional alpha channel.
                let layout = match self.0.space {
                    ColorSpace::Gray => Layout::Gray,
                    ColorSpace::Rgb | ColorSpace::Lab => Layout::Rgb,
                    ColorSpace::Cmyk => Layout::Rgba,
                };
                self.0
                    .source
                    .create_transform_f32(layout, srgb(), Layout::Rgb, options(intent))
                    .ok()
            })
            .as_ref()
    }

    pub(in crate::renderer) fn to_rgb(&self, values: &[f64], intent: Intent) -> Result<[f64; 3]> {
        if values.len() != self.0.space.channels() || !values.iter().all(|v| v.is_finite()) {
            return Err(Error::argument("Invalid ICC sample"));
        }
        let mut sample = [0f32; 4];
        for (dst, &v) in sample.iter_mut().zip(values) {
            *dst = v.clamp(0., 1.) as f32;
        }
        if self.0.space == ColorSpace::Lab {
            sample[0] = (values[0].clamp(0., 100.) / 100.) as f32;
            for i in 1..=2 {
                sample[i] = ((values[i].clamp(-128., 127.) + 128.) / 255.) as f32;
            }
        }
        let pipeline = self
            .forward(intent)
            .or_else(|| self.forward(Intent::default()))
            .ok_or_else(|| Error::format("Missing ICC transform"))?;
        convert(pipeline, &sample[..values.len()])
    }

    #[expect(
        clippy::wrong_self_convention,
        reason = "Implements the shared IccProfile::from_rgb backend interface"
    )]
    pub(in crate::renderer) fn from_rgb(&self, rgb: [f64; 3]) -> Result<[f64; 4]> {
        if self.0.space != ColorSpace::Cmyk {
            return Err(Error::argument("Inverse conversion requires CMYK"));
        }
        if !rgb.iter().all(|v| v.is_finite()) {
            return Err(Error::argument("Invalid ICC sample"));
        }
        let pipeline = self
            .0
            .reverse
            .get_or_init(|| {
                srgb()
                    .create_transform_f32(
                        Layout::Rgb,
                        &self.0.source,
                        Layout::Rgba,
                        options(Intent::default()),
                    )
                    .ok()
            })
            .as_ref()
            .ok_or_else(|| Error::format("Missing reverse CMYK transform"))?;
        convert(pipeline, &rgb.map(|v| v.clamp(0., 1.) as f32))
    }
}

fn convert<const N: usize>(pipeline: &Transform, input: &[f32]) -> Result<[f64; N]> {
    let mut output = [0f32; N];
    pipeline
        .transform(input, &mut output)
        .map_err(|_| Error::format("ICC conversion failed"))?;
    if !output.iter().all(|v| v.is_finite()) {
        return Err(Error::format("Nonfinite ICC color"));
    }
    Ok(output.map(|v| f64::from(v.clamp(0., 1.))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_rgb_and_gray_profiles_change_the_paint() {
        let gray = ColorProfile::new_gray_with_gamma(1.).encode().unwrap();
        let linear = IccProfile::open(&gray, 1, None).unwrap().unwrap();
        assert!(linear.from_rgb([0.; 3]).is_err());
        let rgb = linear.to_rgb(&[0.5], Intent::default()).unwrap();
        assert!(rgb.iter().all(|v| (0.70..0.77).contains(v)), "{rgb:?}");
        let wide = ColorProfile::new_adobe_rgb().encode().unwrap();
        let profile = IccProfile::open(&wide, 3, None).unwrap().unwrap();
        let rgb = profile
            .to_rgb(&[0.4, 0.6, 0.2], Intent::Perceptual)
            .unwrap();
        assert!(rgb[0] < 0.35, "{rgb:?}");
        assert!(IccProfile::open(&wide, 4, None).unwrap().is_none());
        assert!(IccProfile::open(&wide[..130], 3, None).unwrap().is_none());
        assert!(IccProfile::open(&vec![0; MAX_PROFILE_BYTES + 1], 4, None).is_err());
    }

    #[test]
    fn display_profile_handles_both_directions() {
        let profile = IccProfile::default_cmyk(None).unwrap();
        let paper = profile.to_rgb(&[0.; 4], Intent::default()).unwrap();
        let cyan = profile
            .to_rgb(&[1., 0., 0., 0.], Intent::default())
            .unwrap();
        assert!(paper.iter().all(|&v| v > 0.92), "{paper:?}");
        assert!(
            cyan[0] < cyan[1] && cyan[1] < cyan[2] && cyan[1] < 0.95,
            "{cyan:?}"
        );
        assert!(profile.from_rgb([0., f64::INFINITY, 1.]).is_err());
        let inks = profile.from_rgb([0.20, 0.45, 0.72]).unwrap();
        let rgb = profile.to_rgb(&inks, Intent::default()).unwrap();
        for (actual, expected) in rgb.into_iter().zip([0.20, 0.45, 0.72]) {
            assert!((actual - expected).abs() < 0.15, "{inks:?} -> {rgb:?}");
        }
    }
}
