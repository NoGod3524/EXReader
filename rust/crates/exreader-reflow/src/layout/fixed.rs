// SPDX-License-Identifier: MIT

//! EPUB pre-paginated pages share a native CSS coordinate space across
//! whole-document layout, sequential paging and random-access replay.

use super::*;

pub(super) fn fixed_chapter(doc: &Document) -> Option<usize> {
    let mut spine = doc
        .chapters()
        .iter()
        .enumerate()
        .filter(|(_, c)| c.in_spine && c.linear);
    let (index, _) = spine.next()?;
    (spine.next().is_none() && doc.rendition(index)?.fixed).then_some(index)
}

#[derive(Clone, Copy)]
pub(super) struct ContainingBlock {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl<'a> FlowBuilder<'a> {
    pub(super) fn for_fixed_page(
        document: DocumentRef<'a>,
        chapter: usize,
        font: Option<Arc<FontSet>>,
        config: &LayoutConfig,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let doc = document.get();
        let rend = doc.rendition(chapter).unwrap_or_default();
        let images = decode_document_images(doc, config.decode_image.as_ref(), control)?;
        // 1. Content <meta name="viewport">
        let mut vp: Option<(f32, f32, ViewportSource)> = None;
        for node in doc.nodes().iter().filter(|n| n.chapter == Some(chapter)) {
            if node
                .name
                .as_deref()
                .map(local_name)
                .is_some_and(|t| t.eq_ignore_ascii_case("meta"))
                && node
                    .attribute("name")
                    .is_some_and(|n| n.eq_ignore_ascii_case("viewport"))
                && let Some(content) = node.attribute("content")
                && let Some((w, h)) = parse_viewport(content)
            {
                vp = Some((w, h, ViewportSource::Content));
                break;
            }
        }
        // 2. Package rendition:viewport
        if vp.is_none() && rend.viewport_width >= 1.0 && rend.viewport_height >= 1.0 {
            vp = Some((
                rend.viewport_width,
                rend.viewport_height,
                ViewportSource::Package,
            ));
        }
        // 3. First image intrinsic size
        if vp.is_none()
            && let Some((_, bm)) = images.first()
        {
            vp = Some((bm.width as f32, bm.height as f32, ViewportSource::Image));
        }
        // 4. Fallback to requested page size
        let (nw, nh, source_kind) =
            vp.unwrap_or((config.page.width, config.page.height, ViewportSource::Page));
        let scale = (config.page.width / nw).min(config.page.height / nh);
        let ox = (config.page.width - nw * scale) * 0.5;
        let oy = (config.page.height - nh * scale) * 0.5;

        let styles =
            StyleSheet::compute_layout(doc, 16.0, 1.2, 0.0, config.direction, true, None, control)?;
        let effective_font = resolve_effective_font(doc, font, &styles, config.embedded_fonts)?;
        let source = DocumentFlowSource {
            doc: document,
            styles,
        };
        let mut flow = Self::new(
            Box::new(source),
            effective_font,
            config.clone(),
            images,
            WritingMode::HorizontalTb,
        );
        flow.fixed_page = Some(FixedViewport {
            fixed: true,
            source: source_kind,
            width: nw,
            height: nh,
            scale,
            x: ox,
            y: oy,
        });
        flow.streaming = true;
        Ok(flow)
    }

    pub(super) fn next_fixed_page(
        &mut self,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Layout>> {
        if self.stream_page_count != 0 {
            return Ok(None);
        }
        let page = self.build_native_page(control, None)?;
        self.stream_page_count += 1;
        Ok(Some(page))
    }

    pub(super) fn build_native_page(
        &self,
        control: Option<&Control<'_>>,
        item_limit: Option<usize>,
    ) -> Result<Layout> {
        let viewport = self
            .fixed_page
            .ok_or_else(|| Error::argument("Missing fixed viewport"))?;
        let FixedViewport {
            width: nw,
            height: nh,
            scale,
            x: ox,
            y: oy,
            ..
        } = viewport;
        let config = &self.config;
        let mut native_cfg = config.clone();
        native_cfg.page = LayoutOptions {
            width: nw,
            height: nh,
            margin: 0.0,
            font_size: 16.0,
            line_height: 1.2,
            paragraph_spacing: 0.0,
        };
        native_cfg.document_css = true;
        native_cfg.user_css = None;
        let mut builder = self.sub_builder(native_cfg, WritingMode::HorizontalTb);
        builder.honor_absolute = true;
        let mut lay = builder.run(control, item_limit)?;
        // Scale and center single page uniformly.
        lay.width = config.page.width;
        lay.height = config.page.height;
        lay.pages.truncate(1);
        if let Some(p) = lay.pages.first_mut() {
            p.line_start = 0;
            p.line_count = lay.lines.len();
            p.box_start = 0;
            p.box_count = lay.boxes.len();
        }
        for l in &mut lay.lines {
            l.page = 0;
            l.x = l.x * scale + ox;
            l.y = l.y * scale + oy;
            l.width *= scale;
            l.height *= scale;
        }
        for g in &mut lay.glyphs {
            g.page = 0;
            g.x = g.x * scale + ox;
            g.baseline = g.baseline * scale + oy;
            g.advance *= scale;
            g.size *= scale;
            g.line_height *= scale;
            g.offset_x *= scale;
            g.offset_y *= scale;
            g.clip_left = g.clip_left * scale + ox;
            g.clip_right = g.clip_right * scale + ox;
        }
        for b in &mut lay.boxes {
            b.page = 0;
            b.x = b.x * scale + ox;
            b.y = b.y * scale + oy;
            b.width *= scale;
            b.height *= scale;
            b.border_width *= scale;
        }

        lay.fixed_viewport = viewport;
        Ok(lay)
    }

    pub(super) fn layout_absolute(
        &mut self,
        node: usize,
        static_x: f32,
        mut style: ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let cb = self.containing_block.unwrap_or(ContainingBlock {
            x: 0.0,
            y: 0.0,
            width: self.content_w,
            height: self.content_h,
        });
        let length = |value, extent| match value {
            CssLength::Px(px) => Some(px),
            CssLength::Percent(percent) => Some(share(percent, extent)),
            CssLength::Auto => None,
        };
        let [top, right, bottom, left] = style.inset;
        let (left, right) = (length(left, cb.width), length(right, cb.width));
        let (top, bottom) = (length(top, cb.height), length(bottom, cb.height));
        let inset = |i: usize| style.padding[i].max(0.0) + border_width(style.borders[i]);
        let (dx, dy) = (inset(3), inset(0));
        let (extra_w, extra_h) = (dx + inset(1), dy + inset(2));
        let mut w = length(style.width, cb.width);
        let mut h = length(style.height, cb.height);
        if self.source.kind(node) == NodeKind::Image {
            if let Some((_, Some(bitmap))) = self.resolve_image_for_node(node) {
                let ratio = bitmap.width as f32 / bitmap.height.max(1) as f32;
                let width =
                    w.unwrap_or_else(|| h.map_or(bitmap.width as f32, |height| height * ratio));
                w = Some(width);
                h = Some(h.unwrap_or(width / ratio));
            }
        } else if let (None, Some(t), Some(b)) = (h, top, bottom) {
            h = Some((cb.height - t - b - extra_h).max(0.0));
        }
        let width = w
            .unwrap_or(cb.width - left.unwrap_or(0.0) - right.unwrap_or(0.0) - extra_w)
            .max(0.0);
        let outer_w = width + extra_w;
        let x = left.map_or_else(
            || right.map_or(static_x, |r| cb.x + cb.width - r - outer_w),
            |l| cb.x + l,
        );
        let saved_cursor = self.cursor_block;
        // Auto height needs the laid-out subtree before the bottom inset can be applied.
        let y = top.map_or_else(
            || {
                bottom.map_or(saved_cursor, |b| {
                    h.map_or(0.0, |height| cb.y + cb.height - b - height - extra_h)
                })
            },
            |t| cb.y + t,
        );
        style.width = CssLength::Px(width);
        style.height = h.map_or(CssLength::Auto, CssLength::Px);
        style.float_side = FloatSide::None;
        style.position = PositionMode::Static;
        // Percentages are resolved against the containing block already.
        style.margin_pct = [0.; 4];
        style.padding_pct = [None; 4];
        let saved_cb = self.containing_block.replace(ContainingBlock {
            x: x + dx,
            y: y + dy,
            width,
            height: h.unwrap_or(cb.height),
        });
        let saved_floats = std::mem::take(&mut self.floats);
        let (line_start, glyph_start, box_start) =
            (self.lines.len(), self.glyphs.len(), self.boxes.len());
        self.cursor_block = y;
        let result = self.layout_in_flow(node, x, outer_w, style, control);
        if let (None, None, Some(b)) = (h, top, bottom) {
            let shift = cb.y + cb.height - b - self.cursor_block;
            for line in &mut self.lines[line_start..] {
                line.y += shift;
            }
            for glyph in &mut self.glyphs[glyph_start..] {
                glyph.baseline += shift;
            }
            for rect in &mut self.boxes[box_start..] {
                rect.y += shift;
            }
        }
        self.cursor_block = saved_cursor;
        self.containing_block = saved_cb;
        self.floats = saved_floats;
        result
    }
}
