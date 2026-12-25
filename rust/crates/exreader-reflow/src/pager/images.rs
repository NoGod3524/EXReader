// SPDX-License-Identifier: MIT

//! Transient image measurements for a paginated flow. Finished pages own
//! their bitmaps. Checkpoints store only resource IDs and box geometry.
use crate::{
    graphics::decode_image,
    layout::{BOX_IMAGE_PLACEHOLDER, BoxKind, ImageDecodeFn, LayoutBox},
};
use exreader_core::{
    bitmap::Bitmap,
    document::Document,
    error::{Error, Result, Status},
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

pub(crate) const IMAGE_BYTES: usize = 64 * 1024 * 1024;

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

type Images = Arc<Vec<(usize, Bitmap)>>;

#[derive(Default)]
pub(crate) struct PageImages {
    error: RefCell<Option<Error>>,
    pending: RefCell<Pending>,
    // Keep small reusable assets across seeks. A cache miss trims large,
    // stale buffers before invoking the decoder again.
    recent: RefCell<VecDeque<Images>>,
}

fn decode(doc: &Document, id: usize, custom: Option<&ImageDecodeFn>) -> Result<Bitmap> {
    let bytes = doc.resource_bytes(id)?;
    match custom {
        Some(cb) => cb(&bytes, &doc.resources()[id].media_type),
        None => decode_image(&bytes),
    }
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
    fn cached(&self, id: usize) -> Option<Images> {
        let mut recent = self.recent.borrow_mut();
        let pos = recent
            .iter()
            .position(|group| group.iter().any(|(key, _)| *key == id))?;
        let group = recent.remove(pos)?;
        recent.push_back(group.clone());
        Some(group)
    }

    fn trim(&self) {
        let mut recent = self.recent.borrow_mut();
        let mut budget = 8 * 1024 * 1024usize;
        for (pos, group) in recent.iter().enumerate().rev() {
            let size = group.iter().map(|(_, b)| b.pixels.len()).sum::<usize>();
            if size > budget {
                recent.drain(..=pos);
                break;
            }
            budget -= size;
        }
    }

    pub(crate) fn measure(
        &self,
        doc: &Document,
        id: usize,
        custom: Option<&ImageDecodeFn>,
    ) -> Option<Dimensions> {
        if let Some(image) = self.pending.borrow().bitmaps.get(&id) {
            return Some(image.into());
        }
        if let Some(group) = self.cached(id) {
            return group
                .iter()
                .find(|(key, _)| *key == id)
                .map(|(_, b)| b.into());
        }
        self.trim();
        let image = match decode(doc, id, custom) {
            Ok(image) => image,
            Err(error) => {
                if is_fatal(&error) {
                    self.error.borrow_mut().get_or_insert(error);
                }
                return None;
            }
        };
        let size = Dimensions::from(&image);
        let mut pending = self.pending.borrow_mut();
        // Inline lookahead can span multiple pages. A discarded measurement
        // is decoded again if it eventually reaches a visible page.
        if image.pixels.len() <= IMAGE_BYTES.saturating_sub(pending.bytes) {
            pending.bytes += image.pixels.len();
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
        if let Some(first) = ids.first()
            && let Some(group) = self.cached(*first)
            && group.len() == ids.len()
            && group.iter().all(|(key, _)| seen.contains(key))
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
                    pending.bytes -= image.pixels.len();
                }
                image
            };
            let image = match measured {
                Some(bitmap) => bitmap,
                None => {
                    if let Some(image) = self.cached(id).and_then(|group| {
                        group
                            .iter()
                            .find(|(key, _)| *key == id)
                            .map(|(_, b)| b.clone())
                    }) {
                        image
                    } else {
                        self.trim();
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
        if !result.is_empty() {
            self.trim();
            self.recent.borrow_mut().push_back(result.clone());
        }
        Ok(result)
    }
    pub(crate) fn clear(&self) {
        *self.pending.borrow_mut() = Pending::default();
    }
}
