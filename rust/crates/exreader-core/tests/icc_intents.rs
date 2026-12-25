// SPDX-License-Identifier: MIT
//! Source black compensation of the perceptual and saturation intents.
#![cfg(feature = "icc")]

use exreader_core::{
    error::{Control, Status},
    icc::{IccProfile, Intent, default_cmyk_bytes},
};
use lcms2::{Flags, PixelFormat, Pod, Profile, Transform};
use std::cell::Cell;

const INTENTS: [(Intent, lcms2::Intent); 4] = [
    (Intent::Perceptual, lcms2::Intent::Perceptual),
    (
        Intent::RelativeColorimetric,
        lcms2::Intent::RelativeColorimetric,
    ),
    (Intent::Saturation, lcms2::Intent::Saturation),
    (
        Intent::AbsoluteColorimetric,
        lcms2::Intent::AbsoluteColorimetric,
    ),
];
const COMPENSATED: [Intent; 2] = [Intent::Perceptual, Intent::Saturation];
const GRID: usize = 9 * 9 * 9 * 9;

/// Inks of one point in a grid of nine steps per channel, cyan fastest.
fn grid(mut index: usize) -> [f64; 4] {
    std::array::from_fn(|_| {
        let step = index % 9;
        index /= 9;
        step as f64 / 8.
    })
}

/// Bits of the plain LittleCMS conversion with the flags of the service.
fn direct<const N: usize>(
    profile: &[u8],
    format: PixelFormat,
    intent: lcms2::Intent,
    scale: f64,
    samples: &[[f64; N]],
) -> Vec<[u64; 3]>
where
    [f64; N]: Pod,
{
    let mut flags = Flags::NO_OPTIMIZE;
    if intent == lcms2::Intent::RelativeColorimetric {
        flags = flags | Flags::BLACKPOINT_COMPENSATION;
    }
    let transform = Transform::<[f64; N], [f64; 3]>::new_flags(
        &Profile::new_icc(profile).unwrap(),
        format,
        &Profile::new_srgb(),
        PixelFormat::RGB_DBL,
        intent,
        flags | Flags::NO_CACHE,
    )
    .unwrap();
    let native: Vec<_> = samples.iter().map(|s| s.map(|v| v * scale)).collect();
    let mut rgb = vec![[0.; 3]; samples.len()];
    transform.transform_pixels(&native, &mut rgb);
    rgb.iter()
        .map(|p| p.map(|v| v.clamp(0., 1.).to_bits()))
        .collect()
}

fn service<const N: usize>(
    profile: &IccProfile,
    intent: Intent,
    samples: &[[f64; N]],
) -> Vec<[u64; 3]> {
    let mut rgb = vec![[0.; 3]; samples.len()];
    profile
        .to_rgb_batch(samples.as_flattened(), &mut rgb, intent, None)
        .unwrap();
    rgb.iter().map(|p| p.map(f64::to_bits)).collect()
}

#[test]
fn saturated_red_in_every_intent() {
    let profile = IccProfile::default_cmyk(None).unwrap();
    let red = INTENTS.map(|(intent, _)| {
        let [r, g, b, _] = profile.to_rgba8(&[0., 1., 1., 0.], 255, intent).unwrap();
        [r, g, b]
    });
    assert_eq!(red, [[232, 0, 0], [231, 0, 17], [232, 0, 0], [223, 28, 41]]);
}

/// Values computed by LittleCMS 2.19 for the default profile. Release 2.20
/// alone gives, for example, a blue of 24 for full ink.
#[test]
fn chromatic_black_matches_littlecms_2_19() {
    let profile = IccProfile::default_cmyk(None).unwrap();
    for intent in COMPENSATED {
        for (index, expected) in [
            (0, [255, 255, 255]),
            (80, [32, 6, 117]),
            (729, [215, 215, 213]),
            (1500, [54, 89, 136]),
            (2002, [111, 61, 51]),
            (3280, [83, 73, 68]),
            (4499, [0, 32, 56]),
            (5832, [20, 5, 0]),
            (6560, [0, 0, 0]),
        ] {
            let mut rgb = [[0; 3]];
            profile
                .display_u8(&grid(index), &mut rgb, intent, None)
                .unwrap();
            assert_eq!(rgb[0], expected, "{intent:?} at {index}");
        }
    }
}

#[test]
fn only_version_2_perceptual_and_saturation_change() {
    let samples: Vec<_> = (0..GRID).step_by(7).map(grid).collect();
    let version_2 = default_cmyk_bytes().unwrap();
    // LittleCMS uses a fixed perceptual black for version 4 profiles.
    let mut version_4 = version_2.to_vec();
    version_4[8..12].copy_from_slice(&[4, 0x20, 0, 0]);
    for (bytes, changes) in [(version_2, true), (&version_4, false)] {
        let profile = IccProfile::open(bytes, 4, None).unwrap().unwrap();
        for (intent, native) in INTENTS {
            let expected = direct(bytes, PixelFormat::CMYK_DBL, native, 100., &samples);
            let same = service(&profile, intent, &samples) == expected;
            assert_eq!(same, !(changes && COMPENSATED.contains(&intent)));
        }
    }
}

#[test]
fn missing_intent_table_keeps_the_ordinary_transform() {
    // Without its saturation table the profile has no black point for that
    // intent, and LittleCMS reads the default table uncompensated.
    let mut bytes = default_cmyk_bytes().unwrap().to_vec();
    let count = u32::from_be_bytes(bytes[128..132].try_into().unwrap()) as usize;
    let entry = bytes[132..132 + count * 12]
        .as_chunks_mut::<12>()
        .0
        .iter_mut()
        .find(|entry| &entry[..4] == b"A2B2")
        .unwrap();
    entry[..4].copy_from_slice(b"none");
    let profile = IccProfile::open(&bytes, 4, None).unwrap().unwrap();
    let samples: Vec<_> = (0..GRID).step_by(31).map(grid).collect();
    let expected = direct(
        &bytes,
        PixelFormat::CMYK_DBL,
        lcms2::Intent::Saturation,
        100.,
        &samples,
    );
    assert_eq!(service(&profile, Intent::Saturation, &samples), expected);
}

#[test]
fn rgb_profiles_keep_the_ordinary_transform() {
    let mut source = Profile::new_srgb();
    source.set_version(2.1);
    let bytes = source.icc().unwrap();
    let profile = IccProfile::open(&bytes, 3, None).unwrap().unwrap();
    let samples: Vec<_> = (0..GRID)
        .step_by(31)
        .map(|index| {
            let [r, g, b, _] = grid(index);
            [r, g, b]
        })
        .collect();
    for (intent, native) in INTENTS {
        let expected = direct(&bytes, PixelFormat::RGB_DBL, native, 1., &samples);
        assert_eq!(service(&profile, intent, &samples), expected);
    }
}

#[test]
fn single_batch_and_byte_conversions_agree() {
    let profile = IccProfile::default_cmyk(None).unwrap();
    let samples: Vec<_> = (0..GRID).step_by(9).map(grid).collect();
    let bytes: Vec<_> = samples
        .iter()
        .flatten()
        .map(|v| (v * 255.).round() as u8)
        .collect();
    let exact: Vec<_> = bytes.iter().map(|&v| f64::from(v) / 255.).collect();
    for intent in COMPENSATED {
        let batch = service(&profile, intent, &samples);
        for (sample, expected) in samples.iter().zip(&batch) {
            let single = profile.to_rgb(sample, intent).unwrap();
            assert_eq!(single.map(f64::to_bits), *expected);
        }
        let mut packed = vec![[0; 3]; samples.len()];
        profile
            .display_bytes(&bytes, &mut packed, intent, None)
            .unwrap();
        for (sample, expected) in exact.as_chunks::<4>().0.iter().zip(&packed) {
            assert_eq!(
                profile.to_rgba8(sample, 255, intent).unwrap()[..3],
                *expected
            );
        }
    }
}

#[test]
fn compensated_batches_stop_between_chunks() {
    let profile = IccProfile::default_cmyk(None).unwrap();
    let calls = Cell::new(0);
    let callback = || {
        calls.set(calls.get() + 1);
        calls.get() == 2
    };
    let control = Control::with_cancel(&callback);
    let mut rgb = [[0.5; 3]; 600];
    let error = profile
        .to_rgb_batch(
            &vec![0.; 600 * 4],
            &mut rgb,
            Intent::Saturation,
            Some(&control),
        )
        .unwrap_err();
    assert_eq!(error.status, Status::Cancelled);
    assert!(rgb[..256].as_flattened().iter().all(|v| *v > 0.99));
    assert_eq!(rgb[256..], [[0.5; 3]; 344]);
}

/// Full grid check against an external table. `EXREADER_ICC_REFERENCE` names
/// a text file with one `intent r g b` row per sample for the default profile:
/// for each intent saturated red, then the grid.
#[test]
#[ignore = "needs a reference table from a LittleCMS 2.19 build"]
fn full_grid_matches_an_external_reference() {
    let path = std::env::var_os("EXREADER_ICC_REFERENCE").expect("EXREADER_ICC_REFERENCE");
    let table = std::fs::read_to_string(path).unwrap();
    let rows: Vec<Vec<i32>> = table
        .lines()
        .map(|line| line.split(' ').map(|v| v.parse().unwrap()).collect())
        .collect();
    let samples: Vec<_> = std::iter::once([0., 1., 1., 0.])
        .chain((0..GRID).map(grid))
        .collect();
    assert_eq!(rows.len(), samples.len() * 4);
    let profile = IccProfile::default_cmyk(None).unwrap();
    for (rows, (intent, _)) in rows.chunks(samples.len()).zip(INTENTS) {
        let mut rgb = vec![[0; 3]; samples.len()];
        profile
            .display_u8(samples.as_flattened(), &mut rgb, intent, None)
            .unwrap();
        let gaps: Vec<i32> = rows
            .iter()
            .zip(&rgb)
            .map(|(row, pixel)| {
                assert_eq!(row[0], intent as i32);
                (0..3)
                    .map(|i| (row[i + 1].clamp(0, 255) - i32::from(pixel[i])).abs())
                    .max()
                    .unwrap()
            })
            .collect();
        let differing = gaps.iter().filter(|gap| **gap != 0).count();
        println!(
            "{intent:?}: {differing} of {} differ, largest gap {}",
            gaps.len(),
            gaps.iter().max().unwrap()
        );
        // Single precision stages may round a sample at a byte boundary
        // either way.
        assert!(differing * 1000 <= gaps.len() && gaps.iter().all(|gap| *gap <= 1));
    }
}
