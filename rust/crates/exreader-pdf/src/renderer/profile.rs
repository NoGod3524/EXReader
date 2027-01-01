// SPDX-License-Identifier: MIT

//! ICC conversions used by the color engine.
//!
//! [`Profiles`] belongs to one render or text scan. It opens every embedded
//! profile stream once, so operators, tiles and images that select the same
//! space share its transforms. Builds without either ICC backend use
//! the Alternate color space. LittleCMS takes priority if both features are set.

#[cfg(any(feature = "icc", feature = "portable-icc"))]
pub(crate) use enabled::{Profile, Profiles};
#[cfg(feature = "icc")]
pub(super) use exreader_core::icc::{IccProfile, Intent};
#[cfg(all(feature = "portable-icc", not(feature = "icc")))]
mod portable;
#[cfg(all(feature = "portable-icc", not(feature = "icc")))]
pub(super) use exreader_core::icc_profile::Intent;
#[cfg(not(any(feature = "icc", feature = "portable-icc")))]
pub(crate) use fallback::{Profile, Profiles};
#[cfg(all(feature = "portable-icc", not(feature = "icc")))]
pub(super) use portable::IccProfile;

#[cfg(any(feature = "icc", feature = "portable-icc"))]
mod enabled {
    use std::borrow::Cow;
    use std::collections::HashMap;
    use std::fmt;
    use std::io::Read as _;
    use std::sync::OnceLock;

    use super::{IccProfile, Intent};
    use exreader_core::error::{Control, Error, Result};
    use exreader_core::icc_profile::MAX_PROFILE_BYTES;
    use hayro_syntax::Filter;
    use hayro_syntax::object::{ObjectIdentifier, Stream};

    use super::super::color::RenderingIntent;
    use super::super::surface::cmyk_to_rgb;

    /// Retained streams and their total decoded size. Further profiles still
    /// work, but are opened again by the next operator that selects them.
    const MAX_ENTRIES: usize = 64;
    const MAX_BYTES: usize = 16 * 1024 * 1024;
    /// Memo identity of the built-in DeviceCMYK profile.
    const DEVICE: usize = 0;

    impl From<RenderingIntent> for Intent {
        fn from(intent: RenderingIntent) -> Self {
            match intent {
                RenderingIntent::Perceptual => Self::Perceptual,
                RenderingIntent::RelativeColorimetric => Self::RelativeColorimetric,
                RenderingIntent::Saturation => Self::Saturation,
                RenderingIntent::AbsoluteColorimetric => Self::AbsoluteColorimetric,
            }
        }
    }

    /// A usable embedded profile. Clones share the compiled transforms.
    #[derive(Clone)]
    pub(crate) struct Profile {
        id: usize,
        icc: IccProfile,
    }

    impl fmt::Debug for Profile {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("Profile")
                .field("id", &self.id)
                .field("space", &self.icc.color_space())
                .finish()
        }
    }

    /// The last conversion. Glyph runs and tables repaint one color.
    struct Memo {
        id: usize,
        intent: RenderingIntent,
        values: [u64; 4],
        rgb: [f64; 3],
    }

    #[derive(Default)]
    pub(crate) struct Profiles {
        embedded: HashMap<(ObjectIdentifier, usize), Option<Profile>>,
        bytes: usize,
        opened: usize,
        memo: Option<Memo>,
    }

    impl Profiles {
        /// Open an ICCBased stream. `None` selects its Alternate.
        pub(crate) fn open(
            &mut self,
            stream: &Stream<'_>,
            id: Option<ObjectIdentifier>,
            channels: usize,
            control: Option<&Control<'_>>,
        ) -> Result<Option<Profile>> {
            let key = id.map(|id| (id, channels));
            if let Some(found) = key.and_then(|key| self.embedded.get(&key)) {
                return Ok(found.clone());
            }
            let data = decode(stream)?;
            let profile = IccProfile::open(&data, channels, control)?.map(|icc| {
                self.opened += 1;
                Profile {
                    id: DEVICE + self.opened,
                    icc,
                }
            });
            if let Some(key) = key
                && self.embedded.len() < MAX_ENTRIES
                && data.len() <= MAX_BYTES - self.bytes
            {
                self.bytes += data.len();
                self.embedded.insert(key, profile.clone());
            }
            Ok(profile)
        }

        /// Convert components in the native units of an embedded profile.
        pub(crate) fn convert(
            &mut self,
            profile: &Profile,
            values: &[f64],
            intent: RenderingIntent,
        ) -> Result<[f64; 3]> {
            self.memoized(profile.id, values, intent, || {
                profile.icc.to_rgb(values, intent.into())
            })
        }

        /// Convert DeviceCMYK inks through the display profile.
        pub(crate) fn device_cmyk(
            &mut self,
            inks: [f64; 4],
            intent: RenderingIntent,
        ) -> Result<[f64; 3]> {
            self.memoized(DEVICE, &inks, intent, || {
                // The canvas converts ink groups with the default intent.
                // Direct paint has to agree with it exactly.
                if intent == RenderingIntent::RelativeColorimetric {
                    Ok(cmyk_to_rgb(inks))
                } else {
                    display()?.to_rgb(&inks, intent.into())
                }
            })
        }

        fn memoized(
            &mut self,
            id: usize,
            values: &[f64],
            intent: RenderingIntent,
            convert: impl FnOnce() -> Result<[f64; 3]>,
        ) -> Result<[f64; 3]> {
            let mut key = [0; 4];
            for (slot, value) in key.iter_mut().zip(values) {
                *slot = value.to_bits();
            }
            if let Some(memo) = &self.memo
                && (memo.id, memo.intent, memo.values) == (id, intent, key)
            {
                return Ok(memo.rgb);
            }
            let rgb = convert()?;
            self.memo = Some(Memo {
                id,
                intent,
                values: key,
                rgb,
            });
            Ok(rgb)
        }
    }

    fn display() -> Result<&'static IccProfile> {
        static PROFILE: OnceLock<Result<IccProfile>> = OnceLock::new();
        PROFILE
            .get_or_init(|| IccProfile::default_cmyk(None))
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Decode at most one byte beyond the profile limit, which `open` rejects.
    fn decode<'s>(stream: &'s Stream<'_>) -> Result<Cow<'s, [u8]>> {
        let bad = || Error::format("Cannot decode PDF ICC profile");
        let dict = stream.dict();
        if stream.filters().as_slice() == [Filter::FlateDecode]
            && !dict.contains_key(b"DecodeParms")
            && !dict.contains_key(b"DP")
        {
            let mut data = Vec::new();
            flate2::read::ZlibDecoder::new(&*stream.raw_data())
                .take(MAX_PROFILE_BYTES as u64 + 1)
                .read_to_end(&mut data)
                .map_err(|_| bad())?;
            return Ok(Cow::Owned(data));
        }
        stream.decoded_data().map_err(|_| bad())
    }
}

#[cfg(not(any(feature = "icc", feature = "portable-icc")))]
mod fallback {
    use exreader_core::error::{Control, Result};
    use hayro_syntax::object::{ObjectIdentifier, Stream};

    use super::super::color::RenderingIntent;
    use super::super::surface::cmyk_to_rgb;

    /// No profile can be opened in this build.
    #[derive(Clone, Debug)]
    pub(crate) enum Profile {}

    #[derive(Default)]
    pub(crate) struct Profiles {}

    // Keep the signatures of the profile-backed conversions.
    #[allow(clippy::unnecessary_wraps, clippy::unused_self)]
    impl Profiles {
        pub(crate) fn open(
            &mut self,
            _stream: &Stream<'_>,
            _id: Option<ObjectIdentifier>,
            _channels: usize,
            _control: Option<&Control<'_>>,
        ) -> Result<Option<Profile>> {
            Ok(None)
        }

        pub(crate) fn convert(
            &mut self,
            profile: &Profile,
            _values: &[f64],
            _intent: RenderingIntent,
        ) -> Result<[f64; 3]> {
            match *profile {}
        }

        pub(crate) fn device_cmyk(
            &mut self,
            inks: [f64; 4],
            _intent: RenderingIntent,
        ) -> Result<[f64; 3]> {
            Ok(cmyk_to_rgb(inks))
        }
    }
}
