// SPDX-License-Identifier: MIT

//! Integration tests for `exreader-core`.

use std::sync::atomic::{AtomicUsize, Ordering};

use exreader_core::bitmap::{Bitmap, PixelFormat, blend_over_background};
use exreader_core::error::{Control, Limits, Status};
use exreader_core::fixed::{
    AnchorState, FixedAnchor, FixedText, READING_BIDI, REGION_INVISIBLE, REGION_VERTICAL,
    TextRegion,
};
use exreader_core::source::{
    ByteSource, CachedByteSource, FileSource, MemorySource, read_exact_at,
};
use exreader_core::text::{
    SearchOptions, decode_text, find_bytes_kmp, find_mapped, is_safe_uri, parse_decimal_prefix,
    resolve_path, uri_decode,
};
use exreader_core::viewport::{PageGeometry, Viewport};

#[test]
fn viewport_rotations_and_inverse() {
    let page = PageGeometry::y_up([10.0, 20.0, 210.0, 320.0], 2.0, 0);
    let view = Viewport::new(&page, 0.5).expect("valid viewport");
    assert_eq!(view.width, 200.0);
    assert_eq!(view.height, 300.0);
    let (px, py) = view.transform_point(10.0, 320.0);
    assert!((px - 0.0).abs() < 1e-9);
    assert!((py - 0.0).abs() < 1e-9);
    let (bx, by) = view.inverse_transform_point(123.5, 88.25);
    let (px2, py2) = view.transform_point(bx, by);
    assert!((px2 - 123.5).abs() < 1e-9);
    assert!((py2 - 88.25).abs() < 1e-9);

    for rot in [0, 90, 180, 270] {
        let g = PageGeometry::y_up([0.0, 0.0, 612.0, 792.0], 1.0, rot);
        let v = Viewport::new(&g, 96.0 / 72.0).expect("viewport");
        let (rx, ry) = v.inverse_transform_point(v.width * 0.3, v.height * 0.7);
        let (tx, ty) = v.transform_point(rx, ry);
        assert!((tx - v.width * 0.3).abs() < 1e-9);
        assert!((ty - v.height * 0.7).abs() < 1e-9);
        if rot % 180 == 90 {
            assert!((v.width - 1056.0).abs() < 1e-6);
            assert!((v.height - 816.0).abs() < 1e-6);
        } else {
            assert!((v.width - 816.0).abs() < 1e-6);
            assert!((v.height - 1056.0).abs() < 1e-6);
        }
    }

    let tile = view.crop_tile(20, 30, 50, 60).expect("valid tile");
    assert_eq!(tile.width, 50.0);
    assert_eq!(tile.height, 60.0);
    let (sx, sy) = view.inverse_transform_point(20.0, 30.0);
    let (tx, ty) = tile.transform_point(sx, sy);
    assert!(tx.abs() < 1e-9 && ty.abs() < 1e-9);
    assert_eq!(
        view.crop_tile(190, 0, 20, 10).unwrap_err().status,
        Status::Argument
    );
}

#[test]
fn viewport_rejects_invalid_geometry() {
    assert_eq!(
        Viewport::new(&PageGeometry::y_up([0.0, 0.0, 0.0, 10.0], 1.0, 0), 1.0)
            .unwrap_err()
            .status,
        Status::Argument
    );
    assert_eq!(
        Viewport::new(&PageGeometry::y_up([0.0, 0.0, 10.0, 10.0], 1.0, 45), 1.0)
            .unwrap_err()
            .status,
        Status::Argument
    );
    assert_eq!(
        Viewport::new(&PageGeometry::y_up([0.0, 0.0, 1e6, 1e6], 1.0, 0), 100.0)
            .unwrap_err()
            .status,
        Status::Limit
    );
}

struct ShortReadSource {
    data: Vec<u8>,
    max_step: usize,
    reads: AtomicUsize,
}

impl ByteSource for ShortReadSource {
    fn size(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> exreader_core::error::Result<usize> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        let start = offset as usize;
        if start >= self.data.len() {
            return Ok(0);
        }
        let n = (self.data.len() - start).min(buf.len()).min(self.max_step);
        buf[..n].copy_from_slice(&self.data[start..start + n]);
        Ok(n)
    }
}

struct EarlyEofSource;

impl ByteSource for EarlyEofSource {
    fn size(&self) -> u64 {
        16
    }

    fn read_at(&self, _offset: u64, _buf: &mut [u8]) -> exreader_core::error::Result<usize> {
        Ok(0)
    }
}

#[test]
fn sources_retry_short_reads_cache_and_enforce_limits() {
    let payload: Vec<u8> = (0..1000).map(|i| (i % 251) as u8).collect();
    let short = ShortReadSource {
        data: payload.clone(),
        max_step: 7,
        reads: AtomicUsize::new(0),
    };
    let mut out = vec![0u8; 100];
    read_exact_at(&short, 50, &mut out, None).expect("short reads retried");
    assert_eq!(&out[..], &payload[50..150]);
    assert!(short.reads.load(Ordering::Relaxed) >= 15);

    assert_eq!(
        read_exact_at(&EarlyEofSource, 0, &mut out[..4], None)
            .unwrap_err()
            .status,
        Status::Io
    );

    let cached = CachedByteSource::new(MemorySource::from_vec(payload.clone()), 64, 192);
    let mut buf = vec![0u8; 150];
    assert_eq!(cached.read_at(10, &mut buf).unwrap(), 150);
    assert_eq!(&buf[..], &payload[10..160]);
    assert!(cached.cached_bytes() <= 192);

    let mut small = vec![0u8; 128];
    assert_eq!(cached.read_at(200, &mut small).unwrap(), 128);
    assert_eq!(&small[..], &payload[200..328]);
    assert!(cached.cached_bytes() <= 192);

    let dir = std::env::temp_dir().join("exreader_core_source_test");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("sample.bin");
    std::fs::write(&path, &payload).unwrap();
    assert_eq!(
        FileSource::open_with_limit(&path, 500).unwrap_err().status,
        Status::Limit
    );
    let file_src = FileSource::open(&path).unwrap();
    assert_eq!(file_src.size(), payload.len() as u64);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn utf_decoding_and_uri_helpers() {
    assert_eq!(
        decode_text(b"\xef\xbb\xbfhi\r\nby\r!").unwrap(),
        "hi\nby\n!"
    );
    assert_eq!(
        decode_text(&[0xff, 0xfe, b'A', 0, 0x3d, 0xd8, 0x00, 0xde]).unwrap(),
        "A\u{1f600}"
    );
    assert_eq!(
        decode_text(&[0xfe, 0xff, 0, b'B', 0x4e, 0x2d]).unwrap(),
        "B中"
    );
    assert_eq!(
        decode_text(&[0xff, 0xfe, 0x00, 0xd8]).unwrap_err().status,
        Status::Encoding
    );
    assert_eq!(decode_text(b"a\0b").unwrap_err().status, Status::Encoding);

    assert!(is_safe_uri("https://example.org/path?a=1"));
    assert!(is_safe_uri("HTTP://example.org"));
    assert!(is_safe_uri("mailto:reader@example.org"));
    assert!(!is_safe_uri("javascript:alert(1)"));
    assert!(!is_safe_uri("https://example.org/ bad"));
    assert!(!is_safe_uri("https://example.org\\x"));
    assert!(!is_safe_uri("https://"));

    assert_eq!(uri_decode("a%20b%C3%A9").as_deref(), Some("a bé"));
    assert_eq!(uri_decode("bad%ZZ"), None);
    assert_eq!(
        resolve_path("OEBPS/text/ch1.xhtml", "../images/pic.png#top").as_deref(),
        Some("OEBPS/images/pic.png")
    );
    assert_eq!(resolve_path("a/b.xhtml", "../../escape"), None);
    assert_eq!(parse_decimal_prefix("  -12.5e2px"), Some((-1250.0, 9)));
}

#[test]
fn search_kmp_and_unicode_mapping() {
    let text = "Afi\u{4e00}\0AAA\u{1f600}";
    assert_eq!(
        find_bytes_kmp(text.as_bytes(), b"fi", 0, None).unwrap(),
        Some((1, 3))
    );
    assert_eq!(
        find_bytes_kmp(text.as_bytes(), b"\0AA", 0, None).unwrap(),
        Some((6, 9))
    );
    // Starting inside a 3-byte UTF-8 char rounds forward cleanly.
    assert_eq!(
        find_bytes_kmp(text.as_bytes(), b"AAA", 4, None).unwrap(),
        Some((7, 10))
    );
    assert_eq!(
        find_bytes_kmp(text.as_bytes(), b"missing", 0, None).unwrap(),
        None
    );

    let ligature = "o\u{fb01}ce Stra\u{00df}e cafe\u{0301}";
    let opts = SearchOptions::unicode_insensitive();
    let m1 = find_mapped(ligature, "FI", 0, opts, None).unwrap().unwrap();
    assert_eq!(&ligature[m1.0..m1.1], "\u{fb01}");
    let m2 = find_mapped(ligature, "strasse", 0, opts, None)
        .unwrap()
        .unwrap();
    assert_eq!(&ligature[m2.0..m2.1], "Stra\u{00df}e");
    let m3 = find_mapped(ligature, "CAF\u{00c9}", 0, opts, None)
        .unwrap()
        .unwrap();
    assert_eq!(&ligature[m3.0..m3.1], "cafe\u{0301}");

    let cancel = || true;
    let ctrl = Control::with_cancel(&cancel);
    assert_eq!(
        find_bytes_kmp(b"abcdef", b"cd", 0, Some(&ctrl))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    assert_eq!(
        find_bytes_kmp(b"a", &vec![b'a'; Limits::MAX_QUERY + 1], 0, None)
            .unwrap_err()
            .status,
        Status::Limit
    );
}

#[test]
fn bitmap_background_preserves_channels_and_limits() {
    for rgba in [0u32, 0xFFFF_FFFF, 0x5555_5555, 0x1122_3300, 0xC0FF_EE80] {
        let bmp = Bitmap::filled(19, 7, PixelFormat::Rgba8, rgba).unwrap();
        assert_eq!(bmp.pixels, rgba.to_be_bytes().repeat(19 * 7));
        let gray = Bitmap::filled(19, 7, PixelFormat::Gray8, rgba).unwrap();
        assert_eq!(gray, bmp.to_gray().unwrap());
    }
    assert_eq!(
        Bitmap::filled(4097, 4096, PixelFormat::Rgba8, 0xFFFF_FFFF)
            .unwrap_err()
            .status,
        Status::Limit
    );
}

#[test]
fn bitmap_png_and_bmp_roundtrip() {
    let mut bmp = Bitmap::filled(4, 3, PixelFormat::Rgba8, 0x1020_30FF).unwrap();
    let idx = (2 * bmp.stride + 4) as usize;
    bmp.pixels[idx..idx + 4].copy_from_slice(&[200, 100, 50, 128]);
    let png_bytes = bmp.encode_png().expect("png encode");
    let decoder = png::Decoder::new(std::io::Cursor::new(&png_bytes));
    let mut reader = decoder.read_info().expect("png header");
    let mut decoded = vec![0u8; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut decoded).expect("png frame");
    assert_eq!(info.width, 4);
    assert_eq!(info.height, 3);
    assert_eq!(&decoded[idx..idx + 4], &[200, 100, 50, 128]);

    let gray = bmp.to_gray().unwrap();
    assert_eq!(gray.channels, 1);
    let gray_png = gray.encode_png().unwrap();
    assert!(gray_png.starts_with(b"\x89PNG\r\n\x1a\n"));

    let raw_bmp = bmp.encode_bmp().unwrap();
    assert_eq!(&raw_bmp[0..2], b"BM");
    assert_eq!(raw_bmp.len(), 54 + 12 * 3);
    assert_eq!(blend_over_background([255, 0, 0, 128], 0xFFFF_FFFF)[0], 255);
}

#[test]
fn fixed_text_select_hit_words_reading_order_and_anchor() {
    let regions = vec![
        TextRegion {
            start: 0,
            end: 1,
            quad: [10.0, 100.0, 20.0, 100.0, 20.0, 110.0, 10.0, 110.0],
            flags: 0,
        },
        TextRegion {
            start: 1,
            end: 2,
            quad: [20.0, 100.0, 30.0, 100.0, 30.0, 110.0, 20.0, 110.0],
            flags: 0,
        },
        TextRegion {
            start: 2,
            end: 3,
            quad: [30.0, 100.0, 35.0, 100.0, 35.0, 110.0, 30.0, 110.0],
            flags: 0,
        },
        TextRegion {
            start: 3,
            end: 5,
            quad: [35.0, 100.0, 50.0, 100.0, 50.0, 110.0, 35.0, 110.0],
            flags: REGION_INVISIBLE,
        },
        TextRegion {
            start: 5,
            end: 6,
            quad: [60.0, 100.0, 70.0, 100.0, 70.0, 110.0, 60.0, 110.0],
            flags: REGION_VERTICAL,
        },
    ];
    let text = FixedText::new("Hi fiV".to_owned(), regions, Vec::new(), None).unwrap();
    let sel = text.select(1, 5, None).unwrap();
    assert_eq!(sel.len(), 3);
    assert_eq!(
        text.hit(15.0, 105.0, 0.0, REGION_INVISIBLE, None).unwrap(),
        Some(0)
    );
    assert_eq!(
        text.hit(40.0, 105.0, 0.0, REGION_INVISIBLE, None).unwrap(),
        None
    );
    assert_eq!(text.hit(40.0, 105.0, 0.0, 0, None).unwrap(), Some(3));

    let words = text.words();
    assert_eq!(words.len(), 3); // "Hi", "fi", "V"
    assert_eq!(&text.as_str()[words[0].start..words[0].end], "Hi");
    let order = text.reading_order(READING_BIDI).unwrap();
    assert_eq!(order.len(), 3);

    // Mapped controls and zero-width spaces are no words.
    let regions = (0..5).map(|i| TextRegion {
        start: [0, 1, 2, 3, 6][i],
        end: [1, 2, 3, 6, 7][i],
        quad: [0., 0., 5., 0., 5., 10., 0., 10.].map(f64::from),
        flags: 0,
    });
    let controls = "a\0\u{1}\u{200b}b".to_owned();
    let mapped = FixedText::new(controls, regions.collect(), Vec::new(), None).unwrap();
    let words: Vec<_> = mapped.words().iter().map(|w| (w.start, w.end)).collect();
    assert_eq!(words, [(0, 1), (6, 7)]);

    let anchor = FixedAnchor::create("page-1", &text, 3, 5).unwrap();
    let resolved = anchor.resolve("page-1", &text, None).unwrap();
    assert_eq!(resolved.state, AnchorState::Found);
    assert_eq!(resolved.range, Some((3, 5)));
    assert_eq!(
        anchor.resolve("page-2", &text, None).unwrap().state,
        AnchorState::Missing
    );

    let dup = FixedText::new("ab ab".to_owned(), Vec::new(), Vec::new(), None).unwrap();
    let ambig = FixedAnchor {
        start: 0,
        end: 2,
        page_id: "p1".to_owned(),
        exact: "ab".to_owned(),
        prefix: String::new(),
        suffix: String::new(),
    };
    assert_eq!(
        ambig.resolve("p1", &dup, None).unwrap().state,
        AnchorState::Ambiguous
    );
}
