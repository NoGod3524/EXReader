// SPDX-License-Identifier: MIT
//! Small nested clips keep the exact per-pixel coverage of their full masks.
use exreader_core::error::Status;
use exreader_pdf::renderer::{
    PdfCanvas, PdfCanvasConfig, PdfDevice, PdfDrawState, PdfFillRule, PdfPathStyle,
};
use hayro_interpret::kurbo::{Rect, Shape};

const ID: [f64; 6] = [1., 0., 0., 1., 0., 0.];
const WIDTH: u32 = 52;
const HEIGHT: u32 = 36;

fn canvas(budget: usize) -> PdfCanvas<'static> {
    PdfCanvas::create(
        &PdfCanvasConfig {
            width: WIDTH,
            height: HEIGHT,
            channels: 4,
            background: 0,
            mask_budget: budget,
            layer_budget: 0,
            work_budget: 0,
        },
        None,
    )
    .unwrap()
}

fn coverage(rect: Rect, x: u32, y: u32) -> u16 {
    let x = f64::from(x);
    let y = f64::from(y);
    let w = (rect.x1.min(x + 1.) - rect.x0.max(x)).max(0.);
    let h = (rect.y1.min(y + 1.) - rect.y0.max(y)).max(0.);
    (w * h * 255.).round() as u16
}

#[test]
fn nested_fractional_viewport_and_partial_rectangles_round_at_every_intersection() {
    let mut c = canvas(0);
    let first = Rect::new(-10., 5.125, 70., 31.875);
    let second = Rect::new(2.25, 5.25, 19.75, 32.125);
    let third = Rect::new(2.625, 4.75, 21.25, 31.75);
    for rect in [first, second, third] {
        c.clip(&rect.to_path(0.1), ID, PdfFillRule::NonZero, false)
            .unwrap();
    }
    c.path(
        &Rect::new(0., 0., 52., 36.).to_path(0.1),
        ID,
        &PdfPathStyle::default(),
        None,
    )
    .unwrap();
    let image = c.take().unwrap();
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let mut expected = 255;
            for rect in [first, second, third] {
                expected = (expected * coverage(rect, x, y) + 127) / 255;
            }
            assert_eq!(
                image.pixel_rgba(x, y).unwrap()[3],
                expected as u8,
                "({x},{y})"
            );
        }
    }
}

#[test]
fn tiny_clips_still_charge_the_full_mask_and_recycled_storage_is_clear() {
    let bytes = (WIDTH * HEIGHT) as usize;
    let small = Rect::new(2., 2., 5., 5.).to_path(0.1);
    let mut too_small = canvas(bytes - 1);
    assert_eq!(
        too_small
            .clip(&small, ID, PdfFillRule::NonZero, false)
            .unwrap_err()
            .status,
        Status::Limit
    );
    let mut exact = canvas(bytes);
    exact.state(PdfDrawState::Save).unwrap();
    exact.clip(&small, ID, PdfFillRule::NonZero, false).unwrap();
    exact.state(PdfDrawState::Restore).unwrap();
    exact
        .clip(
            &small,
            [1., 0., 0., 1., 15., 1.],
            PdfFillRule::NonZero,
            false,
        )
        .unwrap();
    exact
        .path(
            &Rect::new(0., 0., 52., 36.).to_path(0.1),
            ID,
            &PdfPathStyle::default(),
            None,
        )
        .unwrap();
    let out = exact.take().unwrap();
    assert_eq!(out.pixel_rgba(3, 3).unwrap()[3], 0);
    assert_eq!(out.pixel_rgba(18, 4).unwrap()[3], 255);
}

#[test]
fn clip_union_keeps_disjoint_members_and_intersects_with_prior_mask() {
    let mut c = canvas(0);
    c.clip(
        &Rect::new(3., 2., 20., 19.).to_path(0.1),
        ID,
        PdfFillRule::NonZero,
        false,
    )
    .unwrap();
    c.state(PdfDrawState::BeginClip).unwrap();
    for rect in [Rect::new(-5., 0., 6., 8.), Rect::new(15., 12., 37., 15.)] {
        c.clip(&rect.to_path(0.1), ID, PdfFillRule::NonZero, true)
            .unwrap();
    }
    c.state(PdfDrawState::EndClip).unwrap();
    c.path(
        &Rect::new(0., 0., 52., 36.).to_path(0.1),
        ID,
        &PdfPathStyle::default(),
        None,
    )
    .unwrap();
    let image = c.take().unwrap();
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let filled = ((3..6).contains(&x) && (2..8).contains(&y))
                || ((15..20).contains(&x) && (12..15).contains(&y));
            assert_eq!(
                image.pixel_rgba(x, y).unwrap()[3],
                if filled { 255 } else { 0 }
            );
        }
    }
}
