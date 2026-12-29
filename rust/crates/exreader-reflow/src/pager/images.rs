// SPDX-License-Identifier: MIT

//! Transient image measurements for a paginated flow. Finished pages own
//! their bitmaps. Checkpoints store only resource IDs and box geometry.
use crate::graphics::image_page_dimensions;
use crate::layout::{BOX_IMAGE_PLACEHOLDER, BoxKind, ImageDecodeFn, LayoutBox, decode_resource};
use exreader_core::{
    bitmap::Bitmap,
    document::Document,
    error::{Error, Result, Status},
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Weak},
};

pub(crate) const IMAGE_BYTES: usize = 64 * 1024 * 1024;
const REUSE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(crate) struct Dimensions {
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl From<&Bitmap> for Dimensions {
    fn from(image: &Bitmap) -> Self {
        Self {
            width: image.width,
            height: image.height,
        }
    }
}

#[derive(Default)]
struct Pending {
    bitmaps: HashMap<usize, Bitmap>,
    bytes: usize,
}

type ImageGroup = Vec<(usize, Bitmap)>;
type Images = Arc<ImageGroup>;

#[derive(Default)]
struct Recent {
    // Only small groups survive the release of their pages.
    small: VecDeque<Images>,
    // Groups outside the reuse window count only while a page owns them.
    live: Vec<Weak<ImageGroup>>,
}

#[derive(Default)]
pub(crate) struct PageImages {
    error: RefCell<Option<Error>>,
    pending: RefCell<Pending>,
    recent: RefCell<Recent>,
    #[cfg(test)]
    lookahead_limit: std::cell::Cell<Option<usize>>,
}

fn retained_pixel_bytes(group: &[(usize, Bitmap)]) -> usize {
    // A custom decoder can return a short slice of a larger allocation.
    group
        .iter()
        .map(|(_, bitmap)| bitmap.pixels.capacity())
        .sum()
}

fn decode(doc: &Document, id: usize, custom: Option<&ImageDecodeFn>) -> Result<Bitmap> {
    let bytes = doc.resource_bytes(id)?;
    decode_resource(&bytes, &doc.resources()[id], custom)
}

// The built-in decoders use the same dimensions as the header for these
// single-image formats. A failed probe leaves the normal decoder in charge.
fn header_size(bytes: &[u8]) -> Option<Dimensions> {
    let single = bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"\xff\xd8\xff")
        || (bytes.len() >= 14 && bytes.starts_with(b"BM"));
    let (width, height) = single.then(|| image_page_dimensions(bytes, 0).ok())??;
    Some(Dimensions { width, height })
}

pub(crate) fn is_fatal(error: &Error) -> bool {
    matches!(
        error.status,
        Status::Argument | Status::Memory | Status::Limit | Status::Cancelled
    )
}

impl PageImages {
    pub(crate) fn take_error(&self) -> Option<Error> {
        self.error.borrow_mut().take()
    }

    fn cached(&self, matches: impl Fn(&Images) -> bool) -> Option<Images> {
        let mut recent = self.recent.borrow_mut();
        recent.live.retain(|group| group.strong_count() != 0);
        if let Some(pos) = recent.small.iter().rposition(&matches) {
            let group = recent.small.remove(pos)?;
            recent.small.push_back(Arc::clone(&group));
            return Some(group);
        }
        recent
            .live
            .iter()
            .rev()
            .find_map(|group| group.upgrade().filter(&matches))
    }

    fn containing(&self, id: usize) -> Option<Images> {
        self.cached(|group| group.iter().any(|(key, _)| *key == id))
    }

    fn remember(&self, group: &Images) {
        let size = retained_pixel_bytes(group);
        if size == 0 {
            return;
        }
        let mut recent = self.recent.borrow_mut();
        let Recent { small, live } = &mut *recent;
        live.retain(|old| old.strong_count() != 0);
        if size > REUSE_BYTES {
            live.push(Arc::downgrade(group));
            return;
        }
        // Reserve room for the new group before taking a strong reference.
        let mut budget = REUSE_BYTES - size;
        for (pos, old) in small.iter().enumerate().rev() {
            let size = retained_pixel_bytes(old);
            if size > budget {
                for evicted in small.drain(..=pos) {
                    if Arc::strong_count(&evicted) > 1 {
                        live.push(Arc::downgrade(&evicted));
                    }
                }
                break;
            }
            budget -= size;
        }
        small.push_back(Arc::clone(group));
    }

    fn lookahead_remaining(&self) -> usize {
        let limit = IMAGE_BYTES;
        #[cfg(test)]
        let limit = self.lookahead_limit.get().unwrap_or(limit);
        let recent = self.recent.borrow();
        let resident = recent
            .small
            .iter()
            .map(|group| retained_pixel_bytes(group))
            .chain(
                recent
                    .live
                    .iter()
                    .filter_map(Weak::upgrade)
                    .map(|group| retained_pixel_bytes(&group)),
            )
            .sum::<usize>();
        limit
            .saturating_sub(resident)
            .saturating_sub(self.pending.borrow().bytes)
    }

    fn measured<T>(&self, result: Result<T>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                if is_fatal(&error) {
                    self.error.borrow_mut().get_or_insert(error);
                }
                None
            }
        }
    }

    pub(crate) fn measure(
        &self,
        doc: &Document,
        id: usize,
        custom: Option<&ImageDecodeFn>,
    ) -> Option<Dimensions> {
        self.measure_with_probe(doc, id, custom, None)
    }

    /// The caller supplies the same placement test for an image and for its
    /// damaged-image placeholder. A header alone can establish a page break
    /// only when neither could fit. No speculative pixels are retained then.
    pub(crate) fn measure_with_probe(
        &self,
        doc: &Document,
        id: usize,
        custom: Option<&ImageDecodeFn>,
        crosses_page: Option<&dyn Fn(Option<Dimensions>) -> bool>,
    ) -> Option<Dimensions> {
        if let Some(image) = self.pending.borrow().bitmaps.get(&id) {
            return Some(image.into());
        }
        if let Some(group) = self.containing(id) {
            return group
                .iter()
                .find(|(key, _)| *key == id)
                .map(|(_, b)| b.into());
        }
        let bytes = self.measured(doc.resource_bytes(id))?;
        let page = crosses_page
            .filter(|_| custom.is_none())
            .map(|crosses| (self.lookahead_remaining(), crosses));
        if let Some((remaining, crosses)) = page
            && remaining < IMAGE_BYTES
            && let Some(header) = header_size(&bytes)
            && header.width as usize * header.height as usize * 4 > remaining
            && crosses(Some(header))
            && crosses(None)
        {
            return Some(header);
        }
        let image = self.measured(decode_resource(&bytes, &doc.resources()[id], custom))?;
        let size = Dimensions::from(&image);
        let allocation = image.pixels.capacity();
        if let Some((remaining, crosses)) = page
            && allocation > remaining
            && crosses(Some(size))
        {
            return Some(size);
        }
        // Inline lookahead can span multiple pages. A discarded measurement
        // is decoded again if it eventually reaches a visible page.
        // A host decoder can return a small slice of a much larger allocation.
        let mut pending = self.pending.borrow_mut();
        if allocation <= IMAGE_BYTES.saturating_sub(pending.bytes) {
            pending.bytes += allocation;
            pending.bitmaps.insert(id, image);
        }
        Some(size)
    }

    pub(crate) fn finish(
        &self,
        doc: &Document,
        boxes: &[LayoutBox],
        custom: Option<&ImageDecodeFn>,
    ) -> Result<Images> {
        if let Some(error) = self.take_error() {
            return Err(error);
        }
        let mut seen = HashSet::new();
        let ids: Vec<_> = boxes
            .iter()
            .filter(|b| {
                b.kind == BoxKind::Image
                    && b.flags & BOX_IMAGE_PLACEHOLDER == 0
                    && seen.insert(b.resource)
            })
            .map(|b| b.resource)
            .collect();
        if !ids.is_empty()
            && let Some(group) = self.cached(|group| {
                group.len() == ids.len() && group.iter().all(|(key, _)| seen.contains(key))
            })
        {
            return Ok(group);
        }
        let mut images = Vec::new();
        let mut remaining = IMAGE_BYTES;
        for id in ids {
            let measured = {
                let mut pending = self.pending.borrow_mut();
                let image = pending.bitmaps.remove(&id);
                if let Some(ref image) = image {
                    pending.bytes -= image.pixels.capacity();
                }
                image
            };
            let image = match measured {
                Some(bitmap) => bitmap,
                None => {
                    if let Some(image) = self.containing(id).and_then(|group| {
                        group
                            .iter()
                            .find(|(key, _)| *key == id)
                            .map(|(_, b)| b.clone())
                    }) {
                        image
                    } else {
                        decode(doc, id, custom)?
                    }
                }
            };
            remaining = remaining
                .checked_sub(image.pixels.len())
                .ok_or_else(|| Error::limit("Decoded page images exceed 64 MiB"))?;
            images.push((id, image));
        }
        let result = Arc::new(images);
        self.remember(&result);
        Ok(result)
    }

    pub(crate) fn clear(&self) {
        *self.pending.borrow_mut() = Pending::default();
        self.recent
            .borrow_mut()
            .live
            .retain(|group| group.strong_count() != 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        layout::{LayoutConfig, LayoutOptions},
        pager::Pager,
    };
    use exreader_core::{
        bitmap::PixelFormat,
        document::{
            Attribute, ChapterInput, DocumentInput, NodeInput, NodeKind, Resource, ResourceInput,
        },
        error::Format,
    };
    use std::io::Cursor;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn image_pager(styles: &[&str], decode: ImageDecodeFn) -> Pager {
        let images = (0..styles.len()).map(|id| vec![id as u8]).collect();
        pager_with_images(styles, images, 100., Some(decode))
    }

    fn pager_with_images(
        styles: &[&str],
        images: Vec<Vec<u8>>,
        height: f32,
        decode: Option<ImageDecodeFn>,
    ) -> Pager {
        assert_eq!(styles.len(), images.len());
        let media_type = if decode.is_some() {
            "image/custom"
        } else {
            "image/bmp"
        };
        let node = |kind, parent, attributes| NodeInput {
            kind,
            parent,
            name: None,
            text: None,
            attributes,
        };
        let mut nodes = vec![
            node(NodeKind::Document, None, vec![]),
            node(NodeKind::Chapter, Some(0), vec![]),
        ];
        let mut resources = Vec::new();
        for (id, (style, data)) in styles.iter().zip(images).enumerate() {
            let path = format!("{id}.img");
            nodes.push(node(
                NodeKind::Image,
                Some(1),
                vec![
                    Attribute::new("src", &path),
                    Attribute::new("style", *style),
                ],
            ));
            resources.push(ResourceInput {
                id: id.to_string(),
                path,
                media_type: media_type.into(),
                properties: String::new(),
                data: Some(data),
            });
        }
        let doc = Document::create(&DocumentInput {
            nodes,
            chapters: vec![ChapterInput {
                id: "body".into(),
                path: "book.xhtml".into(),
                root: 1,
                in_reading_order: true,
            }],
            resources,
            ..Default::default()
        })
        .unwrap();
        let config = LayoutConfig {
            page: LayoutOptions {
                width: 100.,
                height,
                margin: 0.,
                ..Default::default()
            },
            decode_image: decode,
            ..Default::default()
        };
        Pager::create(Arc::new(doc), None, &config).unwrap()
    }

    fn bmp(red: u8) -> Vec<u8> {
        let mut data = Cursor::new(Vec::new());
        image::RgbImage::from_pixel(2, 2, image::Rgb([red, 0, 0]))
            .write_to(&mut data, image::ImageFormat::Bmp)
            .unwrap();
        data.into_inner()
    }

    fn bmp_pager(images: Vec<Vec<u8>>, height: f32) -> Pager {
        let styles = vec!["display:block;width:100%;margin:0"; images.len()];
        pager_with_images(&styles, images, height, None)
    }

    #[test]
    fn a_cached_page_and_a_visible_picture_leave_no_room_for_a_third_bitmap() {
        let mut pager = bmp_pager(vec![bmp(1), bmp(2), bmp(3)], 100.);
        // Two 2 × 2 RGBA images fit exactly. This changes only the lookahead
        // threshold for this pager, leaving the actual page budget untouched.
        let assets = pager.flow.page_images_for_test().unwrap();
        assets.lookahead_limit.set(Some(32));
        pager.set_cache(1, 0).unwrap();
        for id in 0..3 {
            let page = pager.get(id, None).unwrap();
            assert_eq!(page.images().len(), 1);
            assert_eq!(page.image(id).unwrap().pixels[0], id as u8 + 1);
            let pictures: Vec<_> = page
                .boxes()
                .iter()
                .filter(|b| b.kind == BoxKind::Image)
                .collect();
            assert_eq!(pictures.len(), 1);
            assert_eq!((pictures[0].width, pictures[0].height), (100., 100.));
            let assets = pager.flow.page_images_for_test().unwrap();
            let pending = assets.pending.borrow();
            assert_eq!(pending.bytes, if id == 0 { 16 } else { 0 });
            assert!(!pending.bitmaps.contains_key(&2));
        }
    }

    #[test]
    fn a_header_can_defer_a_decode_limit_until_the_picture_is_visible() {
        // This header describes exactly 64 MiB of RGBA. The decoder rejects
        // that working size before allocating a surface or reading pixels.
        let mut large = bmp(2);
        large.truncate(54);
        for at in [18, 22] {
            large[at..at + 4].copy_from_slice(&4096u32.to_le_bytes());
        }
        assert_eq!(image_page_dimensions(&large, 0).unwrap(), (4096, 4096));
        let mut pager = bmp_pager(vec![bmp(1), large.clone()], 100.);
        let first = pager.next(None).unwrap().unwrap();
        assert_eq!(first.images().len(), 1);
        assert_eq!(first.image(0).unwrap().pixels[0], 1);
        assert_eq!(pager.next(None).unwrap_err().status, Status::Limit);

        let mut together = bmp_pager(vec![bmp(1), large], 200.);
        assert_eq!(together.next(None).unwrap_err().status, Status::Limit);
    }

    #[test]
    fn a_damaged_picture_uses_the_page_where_its_placeholder_fits() {
        let mut damaged = bmp(2);
        damaged.truncate(54);
        assert_eq!(image_page_dimensions(&damaged, 0).unwrap(), (2, 2));
        for (height, on_second_page) in [(100., true), (175., false)] {
            let mut pager = bmp_pager(vec![bmp(1), damaged.clone()], height);
            let assets = pager.flow.page_images_for_test().unwrap();
            assets.lookahead_limit.set(Some(16));
            let first = pager.next(None).unwrap().unwrap();
            let page = if on_second_page {
                assert!(!first.boxes().iter().any(|b| b.resource == 1));
                pager.next(None).unwrap().unwrap()
            } else {
                first
            };
            let placeholder = page
                .boxes()
                .iter()
                .find(|b| b.kind == BoxKind::Image && b.resource == 1)
                .unwrap();
            assert_eq!(
                placeholder.flags & BOX_IMAGE_PLACEHOLDER,
                BOX_IMAGE_PLACEHOLDER
            );
            assert_eq!((placeholder.width, placeholder.height), (100., 50.));
            assert!(page.image(1).is_none());
            assert!(pager.next(None).unwrap().is_none());
        }
    }

    #[test]
    fn unboxed_image_is_released_at_eof_in_both_paging_modes() {
        for cached in [false, true] {
            let mut pager = image_pager(
                &["display:block;width:0px"],
                Arc::new(|_, _| Bitmap::new(1, 1, PixelFormat::Rgba8)),
            );
            if cached {
                assert_eq!(pager.get(0, None).unwrap().images().len(), 0);
            } else {
                assert_eq!(pager.next(None).unwrap().unwrap().images().len(), 0);
            }
            // Sizing decoded the resource, but zero width suppressed its box.
            let assets = pager.flow.page_images_for_test().unwrap();
            assert_eq!(assets.pending.borrow().bytes, 4);

            if cached {
                assert_eq!(pager.get(1, None).unwrap_err().status, Status::Argument);
            } else {
                assert!(pager.next(None).unwrap().is_none());
            }
            let pending = pager.flow.page_images_for_test().unwrap().pending.borrow();
            assert_eq!(pending.bytes, 0);
            assert!(pending.bitmaps.is_empty());
        }
    }

    #[test]
    fn measured_image_charges_and_releases_its_entire_allocation() {
        let mut doc = Document::new_empty(Format::Custom);
        doc.resources.push(Resource {
            id: "img".into(),
            path: "image.bin".into(),
            media_type: "image/custom".into(),
            properties: String::new(),
            data: Some(vec![0]),
        });
        let decode: ImageDecodeFn = Arc::new(|_, _| {
            let mut pixels = Vec::with_capacity(1024);
            pixels.extend_from_slice(&[255; 4]);
            Bitmap::from_raw(1, 1, 4, 4, pixels)
        });
        let assets = PageImages::default();
        assert!(assets.measure(&doc, 0, Some(&decode)).is_some());
        {
            let pending = assets.pending.borrow();
            let allocation = pending.bitmaps[&0].pixels.capacity();
            assert!(allocation >= 1024);
            assert_eq!(pending.bytes, allocation);
        }
        let page = assets.finish(&doc, &[picture(0)], None).unwrap();
        assert_eq!(page[0].1.pixels.len(), 4);
        assert_eq!(assets.pending.borrow().bytes, 0);
    }

    #[test]
    fn pending_survives_page_break_and_retries_after_decode_error() {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&calls);
        let mut pager = image_pager(
            &["width:100%", "width:100%"],
            Arc::new(move |_, _| {
                if count.fetch_add(1, Ordering::Relaxed) == 0 {
                    return Err(Error::cancelled());
                }
                Bitmap::new(1, 1, PixelFormat::Rgba8)
            }),
        );
        assert_eq!(pager.next(None).unwrap_err().status, Status::Cancelled);
        assert_eq!(pager.flow.stream_position(), 0);

        // The second square was measured before the first page was sealed.
        let first = pager.next(None).unwrap().unwrap();
        assert_eq!(first.images().len(), 1);
        assert_eq!(first.images()[0].0, 0);
        let assets = pager.flow.page_images_for_test().unwrap();
        assert!(assets.pending.borrow().bitmaps.contains_key(&1));
        let before = calls.load(Ordering::Relaxed);

        let second = pager.next(None).unwrap().unwrap();
        assert_eq!(second.images().len(), 1);
        assert_eq!(second.images()[0].0, 1);
        assert_eq!(calls.load(Ordering::Relaxed), before);
        assert!(pager.next(None).unwrap().is_none());
    }

    fn picture(resource: usize) -> LayoutBox {
        LayoutBox {
            kind: BoxKind::Image,
            node: 0,
            page: 0,
            resource,
            start: 0,
            end: 0,
            x: 0.,
            y: 0.,
            width: 800.,
            height: 800.,
            border_width: 0.,
            background: 0,
            border_color: 0,
            flags: 0,
        }
    }

    #[test]
    fn large_images_follow_page_ownership_across_lookahead_and_replay() {
        let mut doc = Document::new_empty(Format::Custom);
        for id in 0..2 {
            doc.resources.push(Resource {
                id: id.to_string(),
                path: format!("{id}.img"),
                media_type: "image/custom".into(),
                properties: String::new(),
                data: Some(vec![id]),
            });
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&calls);
        let decode: ImageDecodeFn = Arc::new(move |bytes, _| {
            count.fetch_add(1, Ordering::Relaxed);
            let mut image = Bitmap::new(3000, 3000, PixelFormat::Rgba8)?;
            image.pixels[0] = bytes[0];
            Ok(image)
        });
        let assets = PageImages::default();

        // Both dimensions are available before the page break. Only the
        // first bitmap fits in the pending measurement budget.
        for id in 0..2 {
            let size = assets.measure(&doc, id, Some(&decode)).unwrap();
            assert_eq!((size.width, size.height), (3000, 3000));
        }
        assert_eq!(assets.pending.borrow().bytes, 36_000_000);
        let first = assets.finish(&doc, &[picture(0)], Some(&decode)).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(Arc::strong_count(&first), 1);

        // Replaying a checkpoint clears pending measurements. An empty page
        // must not displace the still-live group or cause another decode.
        assets.clear();
        assert!(assets.finish(&doc, &[], Some(&decode)).unwrap().is_empty());
        let same = assets
            .finish(&doc, &[picture(0), picture(0)], Some(&decode))
            .unwrap();
        assert!(Arc::ptr_eq(&first, &same));
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert_eq!(assets.lookahead_remaining(), IMAGE_BYTES - 36_000_000);
        drop(same);

        let second = assets.finish(&doc, &[picture(1)], Some(&decode)).unwrap();
        assert_eq!(second[0].1.pixels[0], 1);
        assert_eq!(calls.load(Ordering::Relaxed), 3);
        assert_eq!(assets.lookahead_remaining(), 0);
        assert_eq!(Arc::strong_count(&first), 1);
        assert_eq!(Arc::strong_count(&second), 1);
        let released_first = Arc::downgrade(&first);
        drop(first);
        assert!(released_first.upgrade().is_none());
        assert_eq!(assets.lookahead_remaining(), IMAGE_BYTES - 36_000_000);
        let released = Arc::downgrade(&second);
        drop(second);
        assert!(released.upgrade().is_none());
        assert_eq!(assets.lookahead_remaining(), IMAGE_BYTES);
        assert!(assets.containing(0).is_none());
        assert!(assets.recent.borrow().live.is_empty());

        // A page which actually contains both images still exceeds 64 MiB.
        let error = assets
            .finish(&doc, &[picture(0), picture(1)], Some(&decode))
            .unwrap_err();
        assert_eq!(error.status, Status::Limit);
    }

    #[test]
    fn small_groups_fit_the_reuse_budget_immediately_after_insert() {
        let assets = PageImages::default();
        let insert = |id, rows| {
            let image = Bitmap::new(1024, rows, PixelFormat::Rgba8).unwrap();
            let group = Arc::new(vec![(id, image)]);
            assets.remember(&group);
            Arc::downgrade(&group)
        };
        let first = insert(0, 1024);
        let second = insert(1, 1024);
        assert!(second.upgrade().is_some());
        assert!(assets.containing(0).is_some());

        // The hit moved the first 4 MiB group behind the second.
        let third = insert(2, 1);
        assert!(first.upgrade().is_some());
        assert!(second.upgrade().is_none());
        assert!(third.upgrade().is_some());

        let exact = insert(3, 2048);
        assert!(first.upgrade().is_none());
        assert!(third.upgrade().is_none());
        assert!(exact.upgrade().is_some());
        let larger = insert(4, 2049);
        assert!(larger.upgrade().is_none());
        assert!(exact.upgrade().is_some());

        // A small image backed by an oversized decoder allocation also
        // belongs in the weak slot.
        let mut pixels = Vec::with_capacity(REUSE_BYTES + 1);
        pixels.extend_from_slice(&[0; 4]);
        let image = Bitmap::from_raw(1, 1, 4, 4, pixels).unwrap();
        let spare = Arc::new(vec![(5, image)]);
        assets.remember(&spare);
        assert_eq!(Arc::strong_count(&spare), 1);
        assert!(exact.upgrade().is_some());
    }
}
