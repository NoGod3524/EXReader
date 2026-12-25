// SPDX-License-Identifier: MIT
//! Device conversion between CMYK inks and display RGB.
//!
//! With the `icc` feature, each drawing thread opens the bundled profile once
//! and reuses its transforms. Otherwise the conversion uses device formulas.

#[cfg(feature = "icc")]
pub(super) use profile::{cmyk_from_rgb, cmyk_to_rgb, commit_work, paint_rgb, prepare, settle};

#[cfg(feature = "icc")]
mod profile {
    use super::super::canvas::{GROUP_CMYK, GROUP_GRAY, GROUP_RGB};
    use exreader_core::error::{Control, Error, Result, check_cancelled};
    use exreader_core::icc::{IccProfile, Intent};
    use std::cell::{Cell, RefCell};

    const SLOTS: usize = 256;

    /// Direct-mapped cache of exact inputs. Flat paint repeats few colors.
    struct Memo<const I: usize, const O: usize>(Vec<([u64; I], [f64; O])>);

    impl<const I: usize, const O: usize> Memo<I, O> {
        fn new() -> Self {
            // The initial key is a NaN, which no converted input contains.
            Self(vec![([u64::MAX; I], [0.; O]); SLOTS])
        }
        fn get(
            &mut self,
            input: [f64; I],
            convert: impl FnOnce() -> Result<[f64; O]>,
        ) -> Result<[f64; O]> {
            let key = input.map(f64::to_bits);
            let hash = key.iter().fold(0_u64, |hash, &bits| {
                (hash.rotate_left(5) ^ bits).wrapping_mul(0x517c_c1b7_2722_0a95)
            });
            let slot = &mut self.0[(hash >> 56) as usize];
            if slot.0 != key {
                *slot = (key, convert()?);
            }
            Ok(slot.1)
        }
    }

    struct Display {
        profile: IccProfile,
        forward: Memo<4, 3>,
        inverse: Memo<3, 4>,
    }

    thread_local! {
        static DISPLAY: RefCell<Option<Display>> = const { RefCell::new(None) };
        // Pixel conversions have no result channel. The enclosing canvas
        // operation reports the first failure through `settle`.
        static FAULT: Cell<Option<Error>> = const { Cell::new(None) };
    }

    fn with<T>(
        control: Option<&Control<'_>>,
        op: impl FnOnce(&mut Display) -> Result<T>,
    ) -> Result<T> {
        DISPLAY.with_borrow_mut(|slot| {
            if slot.is_none() {
                *slot = Some(Display {
                    profile: IccProfile::default_cmyk(control)?,
                    forward: Memo::new(),
                    inverse: Memo::new(),
                });
            }
            op(slot.as_mut().expect("opened display profile"))
        })
    }

    fn defer<const N: usize>(result: Result<[f64; N]>) -> [f64; N] {
        result.unwrap_or_else(|error| {
            FAULT.set(Some(FAULT.take().unwrap_or(error)));
            [0.; N]
        })
    }

    /// Open the display profile before entering a pixel loop.
    pub(in super::super) fn prepare(control: Option<&Control<'_>>) -> Result<()> {
        check_cancelled(control)?;
        with(control, |_| Ok(()))
    }

    /// Fail an operation if one of its pixel conversions failed.
    pub(in super::super) fn settle<T>(result: Result<T>) -> Result<T> {
        let fault = FAULT.take();
        result.and_then(|value| fault.map_or(Ok(value), Err))
    }

    pub(in super::super) fn cmyk_to_rgb(cmyk: [f64; 4]) -> [f64; 3] {
        defer(with(None, |display| {
            let Display {
                profile, forward, ..
            } = display;
            forward.get(cmyk, || profile.to_rgb(&cmyk, Intent::RelativeColorimetric))
        }))
    }

    pub(in super::super) fn cmyk_from_rgb(rgb: [f64; 3]) -> [f64; 4] {
        defer(with(None, |display| {
            let Display {
                profile, inverse, ..
            } = display;
            inverse.get(rgb, || profile.from_rgb(rgb))
        }))
    }

    /// Finished RGB sources reach an ink group as display bytes.
    pub(in super::super) fn paint_rgb(rgb: [f64; 3]) -> [f64; 3] {
        rgb.map(|v| (v.clamp(0., 1.) * 255.).round() / 255.)
    }

    /// Extra work per pixel when a group commit changes color space.
    pub(in super::super) fn commit_work(from: u32, to: u32) -> usize {
        match (from, to) {
            (GROUP_CMYK, GROUP_RGB | GROUP_GRAY) => 64,
            (GROUP_RGB | GROUP_GRAY, GROUP_CMYK) => 96,
            _ => 0,
        }
    }
}

#[cfg(not(feature = "icc"))]
mod formula {
    use exreader_core::error::{Control, Result};

    #[allow(clippy::unnecessary_wraps)]
    pub(in super::super) fn prepare(_control: Option<&Control<'_>>) -> Result<()> {
        Ok(())
    }
    pub(in super::super) fn settle<T>(result: Result<T>) -> Result<T> {
        result
    }
    pub(in super::super) fn cmyk_to_rgb([c, m, y, k]: [f64; 4]) -> [f64; 3] {
        [c, m, y].map(|v| (1. - v - k).max(0.))
    }
    pub(in super::super) fn cmyk_from_rgb([r, g, b]: [f64; 3]) -> [f64; 4] {
        let max = r.max(g).max(b);
        [max - r, max - g, max - b, 1. - max]
    }
    pub(in super::super) fn paint_rgb(rgb: [f64; 3]) -> [f64; 3] {
        rgb
    }
    pub(in super::super) fn commit_work(_from: u32, _to: u32) -> usize {
        0
    }
}
#[cfg(not(feature = "icc"))]
pub(super) use formula::{cmyk_from_rgb, cmyk_to_rgb, commit_work, paint_rgb, prepare, settle};
