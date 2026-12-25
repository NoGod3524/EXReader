// SPDX-License-Identifier: MIT
use super::*;

/// Ordered state callbacks for drawing consumers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum DrawState {
    /// Push graphics state.
    Save,
    /// Pop graphics state.
    Restore,
    /// Start a clip union.
    BeginClip,
    /// Apply a completed clip union.
    EndClip,
}
/// One straight-color sample with intrinsic shape and opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintSample {
    /// RGB in the first three entries, or four DeviceCMYK inks.
    pub components: [f64; 4],
    /// Fraction of the element occupying this sample.
    pub shape: f64,
    /// Opacity independent of shape.
    pub opacity: f64,
}
/// Borrowed synchronous paint provider. Errors stop sampling immediately.
pub trait PaintSource {
    /// Sample a point in source coordinates for GROUP_RGB or GROUP_CMYK.
    fn sample(&mut self, x: f64, y: f64, space: u32) -> Result<PaintSample>;
}
impl<F: FnMut(f64, f64, u32) -> Result<PaintSample>> PaintSource for F {
    fn sample(&mut self, x: f64, y: f64, space: u32) -> Result<PaintSample> {
        self(x, y, space)
    }
}
/// Base graphics callbacks. Image matrices transform a unit square to device pixels.
pub trait DrawSink {
    /// Paint a path.
    fn path(&mut self, path: &[PathSegment], matrix: [f64; 6], style: &DrawStyle) -> Result<()>;
    /// Paint a masked image.
    fn image(&mut self, layer: &ImageLayer, matrix: [f64; 6], alpha: f64) -> Result<()>;
    /// Apply a clip or add to an open clip union.
    fn clip(
        &mut self,
        path: &[PathSegment],
        matrix: [f64; 6],
        rule: FillRule,
        accumulate: bool,
    ) -> Result<()>;
    /// Handle an ordered graphics-state event.
    fn state(&mut self, event: DrawState) -> Result<()>;
}
/// Extended callbacks for compositing, native inks and procedural shading.
pub trait DrawSinkEx: DrawSink {
    /// Change blend function.
    fn blend(&mut self, mode: BlendMode) -> Result<()>;
    /// Begin an isolated layer.
    fn begin_layer(&mut self, opacity: f64, mode: BlendMode) -> Result<()> {
        self.begin_group(opacity, mode, GROUP_ISOLATED | GROUP_RGB)
    }
    /// Begin a general transparency group.
    fn begin_group(&mut self, opacity: f64, mode: BlendMode, flags: u32) -> Result<()>;
    /// Commit or discard the innermost group.
    fn end_layer(&mut self, commit: bool) -> Result<()>;
    /// Set or clear a page-space soft mask.
    fn soft_mask(&mut self, mask: Option<&[u8]>, width: u32, height: u32) -> Result<()>;
    /// Device extent required to construct soft masks.
    fn extent(&self) -> (u32, u32);
    /// Paint a shading bitmap.
    fn shading(&mut self, bitmap: &Bitmap, matrix: [f64; 6]) -> Result<()>;
    /// Paint native CMYK path colors.
    fn path_cmyk(
        &mut self,
        path: &[PathSegment],
        matrix: [f64; 6],
        style: &DrawStyle,
        fill: [f64; 4],
        stroke: [f64; 4],
    ) -> Result<()>;
    /// Paint native image inks with RGB fallback.
    fn image_cmyk(
        &mut self,
        layer: &ImageLayer,
        inks: &Bitmap,
        matrix: [f64; 6],
        alpha: f64,
    ) -> Result<()>;
    /// Query the native sample space.
    fn image_space(&self) -> u32;
    /// Select shape and opacity sources.
    fn alpha_source(&mut self, flags: u32) -> Result<()>;
    /// Consume a borrowed procedural paint source.
    fn paint(&mut self, source: &mut dyn PaintSource, matrix: [f64; 6], alpha: f64) -> Result<()>;
}
impl Canvas<'_> {
    /// Borrow the base graphics callbacks for synchronous drawing.
    pub fn get_sink(&mut self) -> Result<&mut dyn DrawSink> {
        self.run(|_| Ok(()))?;
        Ok(self)
    }
    /// Borrow all extended graphics callbacks for synchronous drawing.
    pub fn get_sink_ex(&mut self) -> Result<&mut dyn DrawSinkEx> {
        self.run(|_| Ok(()))?;
        Ok(self)
    }
}
impl DrawSink for Canvas<'_> {
    fn path(&mut self, path: &[PathSegment], matrix: [f64; 6], style: &DrawStyle) -> Result<()> {
        self.draw_path(path, matrix, style)
    }
    fn image(&mut self, layer: &ImageLayer, matrix: [f64; 6], alpha: f64) -> Result<()> {
        Self::image(self, layer, matrix, alpha)
    }
    fn clip(
        &mut self,
        path: &[PathSegment],
        matrix: [f64; 6],
        rule: FillRule,
        accumulate: bool,
    ) -> Result<()> {
        Self::clip(self, path, matrix, rule, accumulate)
    }
    fn state(&mut self, event: DrawState) -> Result<()> {
        match event {
            DrawState::Save => self.save(),
            DrawState::Restore => self.restore(),
            DrawState::BeginClip => self.begin_clip(),
            DrawState::EndClip => self.end_clip(),
        }
    }
}
impl DrawSinkEx for Canvas<'_> {
    fn blend(&mut self, mode: BlendMode) -> Result<()> {
        self.set_blend(mode)
    }
    fn begin_group(&mut self, opacity: f64, mode: BlendMode, flags: u32) -> Result<()> {
        Self::begin_group(self, opacity, mode, flags)
    }
    fn end_layer(&mut self, commit: bool) -> Result<()> {
        Self::end_layer(self, commit)
    }
    fn soft_mask(&mut self, mask: Option<&[u8]>, width: u32, height: u32) -> Result<()> {
        if mask.is_some() && (width, height) != self.extent() {
            return self.run(|_| Err(Error::argument("Invalid soft mask extent")));
        }
        self.set_soft_mask(mask.map(<[u8]>::to_vec))
    }
    fn extent(&self) -> (u32, u32) {
        (self.width(), self.height())
    }
    fn shading(&mut self, bitmap: &Bitmap, matrix: [f64; 6]) -> Result<()> {
        Self::shading(self, bitmap, matrix)
    }
    fn path_cmyk(
        &mut self,
        path: &[PathSegment],
        matrix: [f64; 6],
        style: &DrawStyle,
        fill: [f64; 4],
        stroke: [f64; 4],
    ) -> Result<()> {
        self.draw_path_cmyk(path, matrix, style, fill, stroke)
    }
    fn image_cmyk(
        &mut self,
        layer: &ImageLayer,
        inks: &Bitmap,
        matrix: [f64; 6],
        alpha: f64,
    ) -> Result<()> {
        Self::image_cmyk(self, layer, inks, matrix, alpha)
    }
    fn image_space(&self) -> u32 {
        Self::image_space(self)
    }
    fn alpha_source(&mut self, flags: u32) -> Result<()> {
        self.set_alpha_source(flags)
    }
    fn paint(&mut self, source: &mut dyn PaintSource, matrix: [f64; 6], alpha: f64) -> Result<()> {
        Self::paint(self, source, matrix, alpha)
    }
}
