// SPDX-License-Identifier: MIT
//! Borrowed slide primitives for the base callbacks of both sink versions.
use super::*;
use exreader_fixed::PresentationSink;
use exreader_reflow::graphics::{DrawStyle, ImageLayer, PathSegment};

pub(super) struct Target<'a> {
    sink: exr_draw_sink,
    control: Option<&'a Control<'a>>,
}
impl<'a> Target<'a> {
    pub(super) fn new(sink: Sink<'_>, control: Option<&'a Control<'a>>) -> Self {
        Self {
            sink: match sink {
                Sink::Base(b) => *b,
                Sink::Extended(ex) => ex.base,
            },
            control,
        }
    }
    fn state(&self, op: exr_draw_state) -> Result<()> {
        let Some(f) = self.sink.state else {
            return Ok(());
        };
        let mut err = exr_error::default();
        // SAFETY: context remains live for the synchronous call.
        callback(unsafe { f(self.sink.context, op, &raw mut err) }, &err)
    }
}

fn segments(path: &[PathSegment]) -> Vec<exr_path_segment> {
    path.iter()
        .map(|s| exr_path_segment {
            verb: s.verb as exr_path_verb,
            points: s.points.map(|p| exr_path_point { x: p.x, y: p.y }),
        })
        .collect()
}

impl PresentationSink for Target<'_> {
    fn wants_paths(&self) -> bool {
        self.sink.path.is_some()
    }
    fn wants_images(&self) -> bool {
        self.sink.image.is_some()
    }
    fn can_clip(&self) -> bool {
        self.sink.state.is_some() && self.sink.clip.is_some()
    }
    fn save(&mut self) -> Result<()> {
        check_cancelled(self.control)?;
        self.state(EXR_DRAW_SAVE)
    }
    fn restore(&mut self) -> Result<()> {
        // A successful save must be balanced even when cancellation is pending.
        self.state(EXR_DRAW_RESTORE)
    }
    fn clip(&mut self, path: &[PathSegment], matrix: [f64; 6]) -> Result<()> {
        let Some(f) = self.sink.clip else {
            return Ok(());
        };
        check_cancelled(self.control)?;
        let wire = segments(path);
        let mut err = exr_error::default();
        // SAFETY: both arrays and the error record live through the callback.
        let status = unsafe {
            f(
                self.sink.context,
                array_ptr(&wire),
                wire.len(),
                matrix.as_ptr(),
                EXR_FILL_NONZERO,
                0,
                &raw mut err,
            )
        };
        callback(status, &err)?;
        check_cancelled(self.control)
    }
    fn draw_path(
        &mut self,
        path: &[PathSegment],
        matrix: [f64; 6],
        style: &DrawStyle,
    ) -> Result<()> {
        let Some(f) = self.sink.path else {
            return Ok(());
        };
        check_cancelled(self.control)?;
        let wire = segments(path);
        let style = exr_draw_style {
            fill: style.fill,
            stroke: style.stroke,
            flags: style.flags,
            rule: style.rule as exr_fill_rule,
            line: exr_path_stroke {
                width: style.line.width,
                miter_limit: style.line.miter_limit,
                cap: style.line.cap as exr_line_cap,
                join: style.line.join as exr_line_join,
            },
            dashes: array_ptr(&style.dashes),
            dash_count: style.dashes.len(),
            dash_phase: style.dash_phase,
            stroke_matrix: style
                .stroke_matrix
                .as_ref()
                .map_or(std::ptr::null(), |m| m.as_ptr()),
        };
        let mut err = exr_error::default();
        // SAFETY: path, style and all borrowed arrays outlive the invocation.
        let status = unsafe {
            f(
                self.sink.context,
                array_ptr(&wire),
                wire.len(),
                matrix.as_ptr(),
                &raw const style,
                &raw mut err,
            )
        };
        callback(status, &err)?;
        check_cancelled(self.control)
    }
    fn image(&mut self, layer: &ImageLayer, matrix: [f64; 6], alpha: f64) -> Result<()> {
        let Some(f) = self.sink.image else {
            return Ok(());
        };
        check_cancelled(self.control)?;
        let b = &layer.bitmap;
        let image = exr_image_layer {
            bitmap: exr_bitmap {
                width: b.width,
                height: b.height,
                stride: b.stride,
                channels: b.channels,
                pixels: b.pixels.as_ptr().cast_mut(),
            },
            interpolate: layer.interpolate.into(),
            mask_mode: layer.mask_mode,
            has_matte: layer.matte.is_some().into(),
            matte: layer.matte.unwrap_or_default(),
            ..Default::default()
        };
        let mut err = exr_error::default();
        // SAFETY: the host borrows the texture read-only for this call.
        let status = unsafe {
            f(
                self.sink.context,
                &raw const image,
                matrix.as_ptr(),
                alpha,
                &raw mut err,
            )
        };
        callback(status, &err)?;
        check_cancelled(self.control)
    }
}
