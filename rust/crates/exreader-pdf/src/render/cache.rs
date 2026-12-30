// SPDX-License-Identifier: MIT

//! Shared pixel budget for recent pages and sampled image XObjects.
//! Keep data in RAM only. Never hold the lock during interpretation
//! or while copying pixels into a caller-owned buffer.

use super::{Bitmap, Control, RenderOptions, Result, TileRect};
use crate::renderer::image::RgbImage;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_VIEWS: usize = 8;
// Small repeated icons can coexist with a few page-sized backgrounds.
// Reserve at least half the shared byte budget for page turns.
const MAX_IMAGES: usize = 24;
const MAX_LARGE_IMAGES: usize = 4;
const SMALL_IMAGE_BYTES: usize = 256 * 1024;
pub(crate) const MAX_IMAGE_BYTES: usize = MAX_BYTES / 2;

/// Sampled before clipping and blending. The device rectangle and tile
/// offset distinguish two crops of the same placement. Only immutable,
/// resource-independent image XObjects may use this key.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ImageKey {
    pub(crate) object: RgbImage,
    pub(crate) matrix: [u64; 6],
    pub(crate) alpha: u64,
    pub(crate) origin: [u32; 2],
    pub(crate) rect: [u32; 4],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    View {
        page: usize,
        scale: u64,
        tile: Option<TileRect>,
        background: u32,
        channels: u32,
    },
    Image(ImageKey),
}

/// A uniform RGB source under a varying mask needs only one color and
/// one alpha byte per pixel. All other entries retain their bitmap format.
#[derive(Clone)]
pub(crate) struct Cached {
    pub(crate) bitmap: Arc<Bitmap>,
    pub(crate) solid: Option<[u8; 4]>,
}

#[derive(Default)]
struct Recent {
    views: VecDeque<(Key, Cached)>,
    bytes: usize,
}

impl Recent {
    fn get(&mut self, key: Key) -> Option<Cached> {
        let at = self.views.iter().position(|(k, _)| *k == key)?;
        let (_, pixels) = self.views.remove(at)?;
        self.views.push_front((key, pixels.clone()));
        Some(pixels)
    }

    fn insert(&mut self, key: Key, image: Bitmap) {
        self.insert_layer(key, image, None);
    }

    fn insert_layer(&mut self, key: Key, image: Bitmap, solid: Option<[u8; 4]>) {
        let bytes = image.pixels.capacity();
        let sampled = matches!(key, Key::Image(_));
        let limit = if sampled { MAX_IMAGE_BYTES } else { MAX_BYTES };
        if bytes > limit || self.get(key).is_some() {
            return;
        }
        let mut left = limit - bytes;
        let mut slots = (if sampled { MAX_IMAGES } else { MAX_VIEWS }) - 1;
        let mut large = MAX_LARGE_IMAGES - usize::from(sampled && bytes > SMALL_IMAGE_BYTES);
        self.views.retain(|(k, stored)| {
            if matches!(k, Key::Image(_)) != sampled {
                return true;
            }
            let n = stored.bitmap.pixels.capacity();
            let big = sampled && n > SMALL_IMAGE_BYTES;
            if slots == 0 || n > left || (big && large == 0) {
                self.bytes -= n;
                return false;
            }
            left -= n;
            slots -= 1;
            large -= usize::from(big);
            true
        });
        while self.bytes + bytes > MAX_BYTES {
            let Some((_, old)) = self.views.pop_back() else {
                return;
            };
            self.bytes -= old.bitmap.pixels.capacity();
        }
        self.bytes += bytes;
        self.views.push_front((
            key,
            Cached {
                bitmap: Arc::new(image),
                solid,
            },
        ));
    }
}

#[derive(Default)]
pub(crate) struct PageCache(Mutex<Recent>);

impl PageCache {
    pub(crate) fn sampled_image(&self, key: ImageKey) -> Option<Cached> {
        self.0.lock().ok()?.get(Key::Image(key))
    }

    pub(crate) fn remember_image(&self, key: ImageKey, image: Bitmap, solid: Option<[u8; 4]>) {
        if let Ok(mut cache) = self.0.lock() {
            cache.insert_layer(Key::Image(key), image, solid);
        }
    }

    pub(crate) fn memory_size(&self) -> usize {
        self.0.lock().map_or(0, |cache| {
            cache.bytes
                + cache.views.capacity() * size_of::<(Key, Cached)>()
                + cache.views.len() * (size_of::<Bitmap>() + 2 * size_of::<usize>())
        })
    }

    pub(crate) fn render(
        &self,
        page: usize,
        scale: f64,
        tile: Option<TileRect>,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
        draw: impl FnOnce(Option<&Self>) -> Result<Bitmap>,
    ) -> Result<Bitmap> {
        // Hosts can observe progress and cancellation. Explicit limits
        // must be enforced by the renderer even on a previously read page.
        if control.is_some()
            || options.work_budget != 0
            || options.mask_budget != 0
            || options.layer_budget != 0
        {
            return draw(None);
        }
        let key = Key::View {
            page,
            scale: scale.to_bits(),
            tile,
            background: options.background,
            channels: options.channels,
        };
        let hit = self.0.lock().ok().and_then(|mut cache| cache.get(key));
        if let Some(image) = hit {
            return Ok((*image.bitmap).clone());
        }
        let output = draw(Some(self))?;
        if output.pixels.len() <= MAX_BYTES {
            let image = output.clone();
            if let Ok(mut cache) = self.0.lock() {
                cache.insert(key, image);
            }
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ImageKey, Key, MAX_BYTES, MAX_IMAGE_BYTES, MAX_IMAGES, MAX_LARGE_IMAGES, MAX_VIEWS,
        PageCache, Recent, RgbImage,
    };
    use crate::{PdfDocument, PdfOpenOptions};
    use exreader_core::bitmap::{Bitmap, PixelFormat};
    use exreader_core::error::{Control, Error, Status};
    use exreader_core::fixed::{FixedDocument, RenderOptions, TileRect};

    fn key(page: usize) -> Key {
        Key::View {
            page,
            scale: 1.0f64.to_bits(),
            tile: None,
            channels: 4,
            background: 0xffff_ffff,
        }
    }

    fn bitmap() -> Bitmap {
        Bitmap::filled(4, 3, PixelFormat::Rgba8, 0x4a71_53ff).unwrap()
    }

    #[test]
    fn lru_obeys_both_limits_and_deduplicates() {
        let mut cache = Recent::default();
        for page in 0..MAX_VIEWS {
            cache.insert(key(page), bitmap());
        }
        cache.insert(key(0), bitmap());
        cache.insert(key(MAX_VIEWS), bitmap());
        assert_eq!(cache.views.len(), MAX_VIEWS);
        assert!(cache.get(key(0)).is_some());
        assert!(cache.get(key(1)).is_none());
        let large = Bitmap::new(2048, 1024, PixelFormat::Rgba8).unwrap();
        cache.insert(key(20), large);
        assert_eq!(cache.views.len(), 1);
        assert_eq!(cache.bytes, MAX_BYTES);
        cache.insert(key(21), bitmap());
        assert!(cache.get(key(20)).is_none());
    }

    #[test]
    fn sampled_images_share_the_page_budget_and_concurrent_hits_are_deduplicated() {
        let cache = PageCache::default();
        let image_key = |id| ImageKey {
            object: RgbImage {
                source: hayro_syntax::object::ObjectIdentifier::new(id, 0),
                mask: None,
                matte: None,
                interpolate: false,
                size: [0; 2],
                intent: 0,
                tile: false,
                reduce_masks: false,
            },
            matrix: [0; 6],
            alpha: 1f64.to_bits(),
            origin: [0; 2],
            rect: [0, 0, 4, 3],
        };
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    cache.remember_image(image_key(1), bitmap(), None);
                    assert_eq!(
                        cache.sampled_image(image_key(1)).unwrap().bitmap.pixels,
                        bitmap().pixels
                    );
                });
            }
        });
        let mut recent = cache.0.lock().unwrap();
        assert_eq!(recent.views.len(), 1);
        for id in 2..40 {
            recent.insert(Key::Image(image_key(id)), bitmap());
        }
        assert_eq!(recent.views.len(), MAX_IMAGES);
        for page in 0..=MAX_VIEWS {
            recent.insert(key(page), bitmap());
        }
        assert_eq!(recent.views.len(), 32);
        assert!(recent.get(key(0)).is_none());
        for id in 40..45 {
            let image = Bitmap::new(257, 256, PixelFormat::Rgba8).unwrap();
            recent.insert(Key::Image(image_key(id)), image);
        }
        assert!(recent.get(Key::Image(image_key(40))).is_none());
        assert_eq!(
            recent
                .views
                .iter()
                .filter(|(_, b)| b.bitmap.width == 257)
                .count(),
            MAX_LARGE_IMAGES
        );
        assert!(recent.get(Key::Image(image_key(39))).is_some());
        let oversized = Bitmap::new(1025, 1024, PixelFormat::Rgba8).unwrap();
        recent.insert(Key::Image(image_key(45)), oversized);
        assert!(recent.get(Key::Image(image_key(45))).is_none());
        *recent = Recent::default();
        let large = || Bitmap::new(1024, 1024, PixelFormat::Rgba8).unwrap();
        recent.insert(Key::Image(image_key(16)), large());
        assert_eq!(recent.bytes, MAX_IMAGE_BYTES);
        recent.insert(key(0), large());
        assert_eq!(recent.bytes, MAX_BYTES);
        recent.insert(Key::Image(image_key(17)), large());
        assert_eq!(recent.bytes, MAX_BYTES);
        assert!(recent.get(key(0)).is_some());
        assert!(recent.get(Key::Image(image_key(16))).is_none());
    }

    fn image_document(soft: Option<lopdf::Dictionary>) -> PdfDocument {
        use lopdf::{Document, Stream, dictionary};
        let mut pdf = Document::with_version("1.7");
        let tree = pdf.new_object_id();
        let mut source = dictionary! {
                "Type"=>"XObject", "Subtype"=>"Image", "ColorSpace"=>"DeviceRGB",
                "Width"=>2, "Height"=>1, "BitsPerComponent"=>8, "Interpolate"=>true,
        };
        if let Some(mut mask) = soft {
            mask.set("Type", "XObject");
            mask.set("Subtype", "Image");
            mask.set("Width", 2);
            mask.set("Height", 1);
            mask.set("BitsPerComponent", 8);
            mask.set("ColorSpace", "DeviceGray");
            source.set("SMask", pdf.add_object(Stream::new(mask, vec![0, 127])));
        }
        let image = pdf.add_object(Stream::new(source, vec![255, 0, 0, 0, 0, 255]));
        let contents = pdf.add_object(Stream::new(
            dictionary! {},
            b"q 31 0 0 9 0 0 cm /I Do Q".to_vec(),
        ));
        let mut kids: Vec<lopdf::Object> = Vec::new();
        for override_rgb in [false, false, true] {
            let mut resources = dictionary! {"XObject"=>dictionary!{"I"=>image}};
            if override_rgb {
                resources.set("ColorSpace", dictionary! {"DefaultRGB"=>"DeviceGray"});
            }
            let page = pdf.add_object(dictionary! {
                "Type"=>"Page", "Parent"=>tree, "MediaBox"=>vec![0.into(),0.into(),31.into(),9.into()],
                "Resources"=>resources, "Contents"=>contents,
            });
            kids.push(page.into());
        }
        pdf.objects.insert(
            tree,
            dictionary! {"Type"=>"Pages", "Kids"=>kids, "Count"=>3}.into(),
        );
        let root = pdf.add_object(dictionary! {"Type"=>"Catalog", "Pages"=>tree});
        pdf.trailer.set("Root", root);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None)
            .unwrap()
            .with_page_cache()
    }

    #[test]
    fn shared_rgb_and_gray_masks_respect_page_overrides_and_mask_parameters() {
        use lopdf::dictionary;
        for (mask, expected) in [
            (None, 1),
            (Some(dictionary! {}), 1),
            (Some(dictionary! {"Interpolate"=>false}), 1),
            (Some(dictionary! {"Interpolate"=>true}), 0),
            (Some(dictionary! {"Decode"=>vec![1.into(),0.into()]}), 0),
            (
                Some(dictionary! {"Matte"=>vec![0.into(),0.into(),0.into()]}),
                1,
            ),
            (
                Some(dictionary! {"Matte"=>vec![0.5.into(),1.into(),0.into()]}),
                1,
            ),
            (
                Some(dictionary! {"Matte"=>vec![1.into(),1.into(),1.into()], "Interpolate"=>true}),
                0,
            ),
        ] {
            let doc = image_document(mask);
            let opts = RenderOptions::default();
            let first = doc.render(0, 1., &opts, None).unwrap();
            assert_eq!(first.pixels, doc.render(1, 1., &opts, None).unwrap().pixels);
            let keep_running = || false;
            assert_eq!(
                first.pixels,
                doc.render(1, 1., &opts, Some(&Control::with_cancel(&keep_running)))
                    .unwrap()
                    .pixels
            );
            let cached = doc.page_cache.as_ref().unwrap().0.lock().unwrap();
            assert_eq!(
                cached
                    .views
                    .iter()
                    .filter(|(k, _)| matches!(k, Key::Image(_)))
                    .count(),
                expected
            );
            drop(cached);
            assert_eq!(
                doc.render(2, 1., &opts, None).unwrap_err().status,
                Status::Format
            );
        }
    }

    #[test]
    fn invalid_mattes_are_never_saved() {
        use lopdf::dictionary;
        for values in [vec![0.into()], vec![0.into(), 2.into(), 0.into()]] {
            let doc = image_document(Some(dictionary! {"Matte"=>values}));
            for page in 0..2 {
                assert_eq!(
                    doc.render(page, 1., &RenderOptions::default(), None)
                        .unwrap_err()
                        .status,
                    Status::Format
                );
            }
            assert!(
                doc.page_cache
                    .as_ref()
                    .unwrap()
                    .0
                    .lock()
                    .unwrap()
                    .views
                    .is_empty()
            );
        }
    }

    #[test]
    fn only_successes_are_cached_and_caller_owns_the_copy() {
        let cache = PageCache::default();
        let options = RenderOptions::default();
        let render = |draw: fn() -> super::Result<Bitmap>| {
            cache.render(0, 1., None, &options, None, |_| draw())
        };
        assert!(render(|| Err(Error::limit("no bitmap"))).is_err());
        let mut first = render(|| Ok(bitmap())).unwrap();
        first.pixels.fill(0);
        let mut copy = render(|| panic!("unexpected rasterization")).unwrap();
        assert_eq!(copy.pixels, bitmap().pixels);
        copy.pixels.fill(0);
        assert_eq!(
            render(|| panic!("unexpected rasterization"))
                .unwrap()
                .pixels,
            bitmap().pixels
        );
    }

    #[test]
    fn warm_views_respect_callbacks_limits_scale_and_subdivision() {
        let doc = PdfDocument::open_memory(
            include_bytes!("../../../../../tests/fixtures/pdf-blend/flat.pdf"),
            &PdfOpenOptions::default(),
            None,
        )
        .unwrap()
        .with_page_cache();
        let before = doc.memory_size();
        let options = RenderOptions::default();
        let full = doc.render(0, 1., &options, None).unwrap();
        assert!(doc.memory_size() >= before + full.pixels.len());
        let cancelled = || true;
        let err = doc
            .render(0, 1., &options, Some(&Control::with_cancel(&cancelled)))
            .unwrap_err();
        assert_eq!(err.status, Status::Cancelled);
        for limits in [
            RenderOptions {
                work_budget: 1,
                ..options
            },
            RenderOptions {
                layer_budget: 1,
                ..options
            },
        ] {
            assert_eq!(
                doc.render(0, 1., &limits, None).unwrap_err().status,
                Status::Limit
            );
        }
        let zoomed = doc.render(0, 2., &options, None).unwrap();
        assert_eq!(zoomed.width, 2 * full.width);
        let gray = doc
            .render(
                0,
                1.,
                &RenderOptions {
                    channels: 1,
                    ..options
                },
                None,
            )
            .unwrap();
        assert_eq!(gray.channels, 1);
        let tile = TileRect {
            x: 8,
            y: 4,
            width: 10,
            height: 3,
        };
        let region = doc.render_tile(0, 1., tile, &options, None).unwrap();
        for y in 0..tile.height {
            for x in 0..tile.width {
                assert_eq!(
                    region.pixel_rgba(x, y),
                    full.pixel_rgba(x + tile.x, y + tile.y)
                );
            }
        }
    }
}
