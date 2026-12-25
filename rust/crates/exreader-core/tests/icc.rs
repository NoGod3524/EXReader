// SPDX-License-Identifier: MIT
//! Direct LittleCMS comparisons and public service contracts.
#![cfg(feature = "icc")]

use exreader_core::{
    error::{Control, Status},
    icc::{ColorSpace, IccProfile, Intent, MAX_PROFILE_BYTES, default_cmyk_bytes},
};
use lcms2::{CIExyY, Flags, PixelFormat, Profile, ToneCurve, Transform};
use std::cell::Cell;

const REL: Intent = Intent::RelativeColorimetric;
const INTENTS: [Intent; 4] = [
    Intent::Perceptual,
    REL,
    Intent::Saturation,
    Intent::AbsoluteColorimetric,
];

#[test]
fn cmyk_reference_and_rounding_boundaries() {
    let bytes = default_cmyk_bytes().unwrap();
    assert_eq!(bytes.len(), 227_488);
    assert!(std::ptr::eq(bytes, default_cmyk_bytes().unwrap()));
    let profile = IccProfile::default_cmyk(None).unwrap();
    assert_eq!(profile.color_space(), ColorSpace::Cmyk);
    let input = Profile::new_icc(bytes).unwrap();
    let output = Profile::new_srgb();
    // The other intents use the source black covered by `icc_intents.rs`.
    for (intent, native) in [
        (REL, lcms2::Intent::RelativeColorimetric),
        (
            Intent::AbsoluteColorimetric,
            lcms2::Intent::AbsoluteColorimetric,
        ),
    ] {
        let mut flags = Flags::NO_OPTIMIZE;
        if intent == REL {
            flags = flags | Flags::BLACKPOINT_COMPENSATION;
        }
        let transform = Transform::<[f64; 4], [f64; 3]>::new_flags(
            &input,
            PixelFormat::CMYK_DBL,
            &output,
            PixelFormat::RGB_DBL,
            native,
            flags | Flags::NO_CACHE,
        )
        .unwrap();
        let count = if intent == REL { 65536 } else { 256 };
        for start in (0..count).step_by(256) {
            for bias in [0., 0.5] {
                let raw: Vec<[f64; 4]> = (start..start + 256_u32)
                    .map(|code| {
                        [1_u32, 1543, 32749, 54371].map(|step| {
                            let value = (code.wrapping_mul(step).wrapping_add(step * 3)) & 65535;
                            (f64::from(value) + bias) / 65535.
                        })
                    })
                    .collect();
                let percent: Vec<_> = raw
                    .iter()
                    .map(|pixel| pixel.map(|v| v.min(1.) * 100.))
                    .collect();
                let mut expected = [[0.; 3]; 256];
                transform.transform_pixels(&percent, &mut expected);
                let mut actual = [[0.; 3]; 256];
                profile
                    .to_rgb_batch(raw.as_flattened(), &mut actual, intent, None)
                    .unwrap();
                let mut rounded = [[0; 3]; 256];
                profile
                    .display_u8(raw.as_flattened(), &mut rounded, intent, None)
                    .unwrap();
                for i in 0..256 {
                    let rgb = expected[i].map(|v| v.clamp(0., 1.));
                    assert_eq!(actual[i].map(f64::to_bits), rgb.map(f64::to_bits));
                    assert_eq!(rounded[i], rgb.map(|v| (v * 255.).round() as u8));
                }
                assert_eq!(
                    profile.to_rgb(&raw[0], intent).unwrap().map(f64::to_bits),
                    actual[0].map(f64::to_bits)
                );
            }
        }
    }
}

#[test]
fn reverse_is_relative_and_normalized() {
    let profile = IccProfile::default_cmyk(None).unwrap();
    let input = Profile::new_srgb();
    let output = Profile::new_icc(default_cmyk_bytes().unwrap()).unwrap();
    let transform = Transform::<[f64; 3], [f64; 4]>::new_flags(
        &input,
        PixelFormat::RGB_DBL,
        &output,
        PixelFormat::CMYK_DBL,
        lcms2::Intent::RelativeColorimetric,
        Flags::NO_OPTIMIZE | Flags::BLACKPOINT_COMPENSATION | Flags::NO_CACHE,
    )
    .unwrap();
    for color in [[1., 1., 1.], [0., 0., 0.], [0.23, 0.46, 0.95], [1., 0., 0.]] {
        let mut percent = [[0.; 4]];
        transform.transform_pixels(&[color], &mut percent);
        let expected = percent[0].map(|v| (v / 100.).clamp(0., 1.));
        assert_eq!(
            profile.from_rgb(color).unwrap().map(f64::to_bits),
            expected.map(f64::to_bits)
        );
    }
}

#[test]
fn embedded_profiles_and_alpha() {
    let srgb = Profile::new_srgb().icc().unwrap();
    let rgb = IccProfile::open(&srgb, 3, None).unwrap().unwrap();
    assert!(IccProfile::open(&srgb, 1, None).unwrap().is_none());
    drop(srgb);
    assert_eq!(rgb.to_rgba8(&[0.25, 0.5, 0.75], 0, REL).unwrap(), [0; 4]);
    assert_eq!(
        rgb.to_rgba8(&[12. / 255., 128. / 255., 240. / 255.], 77, REL)
            .unwrap(),
        [12, 128, 240, 77]
    );
    assert_eq!(rgb.from_rgb([0.; 3]).unwrap_err().status, Status::Argument);
    let white = CIExyY {
        x: 0.3457,
        y: 0.3585,
        Y: 1.0,
    };
    let gray = Profile::new_gray(&white, &ToneCurve::new(1.))
        .unwrap()
        .icc()
        .unwrap();
    let profile = IccProfile::open(&gray, 1, None).unwrap().unwrap();
    assert_eq!(
        profile.to_rgba8(&[0.5], 255, REL).unwrap(),
        [188, 188, 188, 255]
    );
    let context = lcms2::ThreadContext::new();
    let lab = Profile::new_lab4_context(&context, &white)
        .unwrap()
        .icc()
        .unwrap();
    let lab = IccProfile::open(&lab, 3, None).unwrap().unwrap();
    assert_eq!(lab.color_space(), ColorSpace::Lab);
    assert_eq!(
        lab.to_rgba8(&[50., 0., 0.], 255, REL).unwrap(),
        [119, 119, 119, 255]
    );
}

#[test]
fn cancellation_and_failure_contracts() {
    let stop = Control::with_cancel(&|| true);
    let profile = IccProfile::default_cmyk(None).unwrap();
    let mut out = [[0.; 3]; 257];
    let values = [0.; 257 * 4];
    assert_eq!(
        profile
            .to_rgb_batch(&values, &mut out, Intent::Perceptual, Some(&stop))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    let calls = Cell::new(0);
    let callback = || {
        calls.set(calls.get() + 1);
        calls.get() == 2
    };
    let ctl = Control::with_cancel(&callback);
    assert_eq!(
        profile
            .to_rgb_batch(&values, &mut out, REL, Some(&ctl))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    assert_eq!(out[256].map(f64::to_bits), [0; 3]);
    assert_eq!(
        profile.to_rgb(&[1.; 3], REL).unwrap_err().status,
        Status::Argument
    );
    assert_eq!(
        profile.to_rgb(&[f64::NAN; 4], REL).unwrap_err().status,
        Status::Format
    );
    assert_eq!(Intent::try_from(4).unwrap_err().status, Status::Argument);
    assert!(IccProfile::open(&[0; 160], 4, None).unwrap().is_none());
    assert!(
        matches!(IccProfile::open(&vec![0;MAX_PROFILE_BYTES+1],4,None),Err(e) if e.status==Status::Limit)
    );
}

#[test]
fn shared_profile_across_threads() {
    let profile = IccProfile::default_cmyk(None).unwrap();
    std::thread::scope(|scope| {
        for intent in INTENTS {
            let local = profile.clone();
            scope.spawn(move || {
                for _ in 0..48 {
                    let rgb = local.to_rgb(&[0.2, 0.7, 0.5, 0.1], intent).unwrap();
                    assert!(rgb.iter().all(|v| (0. ..=1.).contains(v)));
                    assert!(
                        local
                            .from_rgb(rgb)
                            .unwrap()
                            .iter()
                            .all(|v| (0. ..=1.).contains(v))
                    );
                }
            });
        }
    });
}

#[test]
fn packed_bytes_and_inverse_cross_chunk_boundaries() {
    let profile = IccProfile::default_cmyk(None).unwrap();
    let source: Vec<u8> = (0..=u8::MAX).cycle().take(513 * 4).collect();
    let mut rgb = vec![[0; 3]; 513];
    profile.display_bytes(&source, &mut rgb, REL, None).unwrap();
    let colors: Vec<_> = rgb
        .iter()
        .map(|pixel| pixel.map(|v| f64::from(v) / 255.))
        .collect();
    let mut cmyk = vec![[0.; 4]; 513];
    profile.from_rgb_batch(&colors, &mut cmyk, None).unwrap();
    for (i, pixel) in source.as_chunks::<4>().0.iter().enumerate() {
        let values = pixel.map(|v| f64::from(v) / 255.);
        assert_eq!(profile.to_rgba8(&values, 255, REL).unwrap()[..3], rgb[i]);
        assert_eq!(
            profile.from_rgb(colors[i]).unwrap().map(f64::to_bits),
            cmyk[i].map(f64::to_bits)
        );
    }
    let srgb = Profile::new_srgb().icc().unwrap();
    let source = IccProfile::open(&srgb, 3, None).unwrap().unwrap();
    let mut output = [[0; 3]];
    source
        .display_bytes(&[12, 128, 240], &mut output, REL, None)
        .unwrap();
    assert_eq!(output[0], [12, 128, 240]);
}

#[test]
fn malformed_directory_and_resource_budgets() {
    let mut bytes = default_cmyk_bytes().unwrap().to_vec();
    bytes[136..140].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(IccProfile::open(&bytes, 4, None).unwrap().is_none());
    let mut bytes = default_cmyk_bytes().unwrap().to_vec();
    bytes[128..132].copy_from_slice(&4097_u32.to_be_bytes());
    assert!(matches!(IccProfile::open(&bytes,4,None),Err(e) if e.status==Status::Limit));
    let mut bytes = default_cmyk_bytes().unwrap().to_vec();
    bytes[128..132].copy_from_slice(&100_u32.to_be_bytes());
    for entry in bytes[132..1332].as_chunks_mut::<12>().0 {
        entry[4..8].copy_from_slice(&2048_u32.to_be_bytes());
        entry[8..12].copy_from_slice(&200_000_u32.to_be_bytes());
    }
    assert!(matches!(IccProfile::open(&bytes,4,None),Err(e) if e.status==Status::Limit));
}
