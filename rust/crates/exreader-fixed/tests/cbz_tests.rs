// SPDX-License-Identifier: MIT

//! Regression tests mirroring `tests/test_cbz.c` and `tests/test_cbz_formats.c`.

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use exreader_core::error::{Control, Status};
use exreader_core::fixed::{FixedDocument, RenderOptions, TileRect};
use exreader_fixed::cbz::CbzDocument;
use exreader_reflow::decode_image_page;
use flate2::Compression;
use flate2::write::DeflateEncoder;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .canonicalize()
        .expect("repo root")
}

fn fixtures() -> PathBuf {
    repo_root().join("tests").join("fixtures")
}

fn read_fixture(rel: &str) -> Vec<u8> {
    std::fs::read(fixtures().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut out);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for &(name, data) in entries {
            writer.start_file(name, options).expect("zip start");
            writer.write_all(data).expect("zip write");
        }
        writer.finish().expect("zip finish");
    }
    out.into_inner()
}

fn raw_stored_zip(entries: &[(&[u8], &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32fast::hash(data);
        let size = data.len() as u32;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name);
    }
    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

struct RawEntry<'a> {
    name: &'a [u8],
    method: u16,
    crc: u32,
    usize: u32,
    data: &'a [u8],
}

fn raw_zip(entries: &[RawEntry<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for entry in entries {
        let offset = out.len() as u32;
        let csize = entry.data.len() as u32;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&entry.method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&entry.crc.to_le_bytes());
        out.extend_from_slice(&csize.to_le_bytes());
        out.extend_from_slice(&entry.usize.to_le_bytes());
        out.extend_from_slice(&(entry.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(entry.name);
        out.extend_from_slice(entry.data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&entry.method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&entry.crc.to_le_bytes());
        central.extend_from_slice(&csize.to_le_bytes());
        central.extend_from_slice(&entry.usize.to_le_bytes());
        central.extend_from_slice(&(entry.name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(entry.name);
    }
    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn deflate_raw(data: &[u8]) -> Vec<u8> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(data).expect("deflate");
    encoder.finish().expect("deflate finish")
}

fn stretch_jpeg(jpeg: &[u8], segments_before: usize) -> Vec<u8> {
    let mut sof = 2usize;
    while sof + 4 < jpeg.len() && jpeg[sof] == 0xff && jpeg[sof + 1] != 0xc0 {
        sof += 2 + 256 * usize::from(jpeg[sof + 2]) + usize::from(jpeg[sof + 3]);
    }
    assert_eq!(jpeg[sof], 0xff);
    assert_eq!(jpeg[sof + 1], 0xc0);
    let sof_end = sof + 2 + 256 * usize::from(jpeg[sof + 2]) + usize::from(jpeg[sof + 3]);
    assert!(sof_end < jpeg.len());
    let mut out = Vec::with_capacity(jpeg.len() + 1024 * 1024);
    out.extend_from_slice(&jpeg[..sof]);
    let segment_header: [u8; 24] = [
        0xff, 0xe1, 0xff, 0xfe, b'E', b'x', b'i', b'f', 0, 0, b'I', b'I', 0x2a, 0, 8, 0, 0, 0, 0,
        0, 0, 0, 0, 0,
    ];
    let mut random = 7u32;
    for i in 0..16usize {
        if i == segments_before {
            out.extend_from_slice(&jpeg[sof..sof_end]);
        }
        let start = out.len();
        out.resize(start + 65_536, 0);
        out[start..start + 24].copy_from_slice(&segment_header);
        if i == 0 {
            for k in 24..65_536 {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                out[start + k] = (random >> 24) as u8;
            }
        }
    }
    out.extend_from_slice(&jpeg[sof_end..]);
    out
}

#[test]
fn comic_fixture_pages_metadata_and_pixels() {
    let path = fixtures().join("comic.cbz");
    let doc = CbzDocument::open_path(&path).expect("open comic.cbz");
    assert_eq!(doc.page_count(), 4);
    let pages = doc.pages().expect("pages");
    assert_eq!(pages[0].id, "pages/1.PNG");
    assert_eq!(pages[2].id, "pages/10.png");
    assert_eq!(doc.title(), "SDK Comic");
    assert!(pages[0].geometry.y_down);
    assert_eq!(pages[0].geometry.unit_scale, 1.0);
    assert_eq!(pages[0].geometry.bounds, [0.0, 0.0, 2.0, 2.0]);

    let bitmap = doc
        .render(0, 1.0, &RenderOptions::default(), None)
        .expect("render page 0");
    assert_eq!((bitmap.width, bitmap.height, bitmap.channels), (2, 2, 4));
    assert_eq!(&bitmap.pixels[0..4], &[255, 0, 0, 255]);
    assert_eq!(&bitmap.pixels[4..8], &[0, 255, 0, 255]);

    let text = doc.load_text(0, None).expect("text");
    assert!(text.as_bytes().is_empty(), "image format text layer");
    let metadata = doc.load_metadata(None).expect("metadata");
    assert_eq!(metadata.len(), 2);
    assert_eq!(metadata[0].value, "SDK Comic");
    assert_eq!(metadata[1].value, "EXReader");
    assert_eq!(doc.load_annotations(0, None).expect("annots").len(), 0);

    let err = doc
        .render(4, 1.0, &RenderOptions::default(), None)
        .expect_err("out of range");
    assert_eq!(err.status, Status::Argument);
}

#[test]
fn cropped_comic_panels_preserve_full_page_pixels() {
    let doc = CbzDocument::open_path(fixtures().join("comic.cbz")).unwrap();
    for scale in [1.0, 1.75, 2.5] {
        let options = RenderOptions::default();
        let page = doc.render(0, scale, &options, None).unwrap();
        let rect = TileRect {
            x: 1,
            y: 0,
            width: page.width - 1,
            height: page.height,
        };
        let crop = doc.render_tile(0, scale, rect, &options, None).unwrap();
        for y in 0..crop.height {
            for x in 0..crop.width {
                assert_eq!(
                    crop.pixel_rgba(x, y),
                    page.pixel_rgba(x + 1, y),
                    "scale {scale} at {x},{y}"
                );
            }
        }
    }
}

#[test]
fn natural_sort_metadata_and_render_scaling() {
    let png = read_fixture("images/png/solid.png");
    let jpeg = read_fixture("pdf-images/baseline.jpg");
    let info = "<ComicInfo><Title>Comic &amp; 中文</Title><Writer>Writer</Writer><Summary>Example</Summary><Custom>X</Custom></ComicInfo>";
    let archive = zip_bytes(&[
        ("Chapter/10.png", &png),
        ("Chapter/2.png", &png),
        ("Chapter/1.png", &png),
        ("Chapter/01.PNG", &png),
        ("cover.JPEG", &jpeg),
        ("__MACOSX/._page.png", b"junk"),
        ("notes.txt", b"text"),
        ("ComicInfo.xml", info.as_bytes()),
    ]);
    let doc = CbzDocument::open_memory(&archive).expect("open memory");
    assert_eq!(doc.title(), "Comic & 中文");
    let pages = doc.pages().expect("pages");
    let ids: Vec<&str> = pages.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "Chapter/01.PNG",
            "Chapter/1.png",
            "Chapter/2.png",
            "Chapter/10.png",
            "cover.JPEG"
        ]
    );
    assert_eq!(pages[0].geometry.bounds[2], 4.0);
    let jpeg_dims = decode_image_page(&jpeg, 0).expect("decode jpeg");
    assert_eq!(pages[4].geometry.bounds[2], f64::from(jpeg_dims.width));

    let rendered = doc
        .render(0, 1.0, &RenderOptions::default(), None)
        .expect("render png");
    let decoded = decode_image_page(&png, 0).expect("decode png");
    assert_eq!(rendered.pixels, decoded.pixels);
    let rendered_jpg = doc
        .render(4, 1.0, &RenderOptions::default(), None)
        .expect("render jpg");
    let decoded_jpg = decode_image_page(&jpeg, 0).expect("decode jpeg");
    assert_eq!(rendered_jpg.pixels, decoded_jpg.pixels);

    let half = doc
        .render(0, 0.5, &RenderOptions::default(), None)
        .expect("half");
    assert_eq!((half.width, half.height), (2, 2));

    let metadata = doc.load_metadata(None).expect("metadata");
    assert_eq!(metadata.len(), 4);
    assert_eq!(metadata[1].value, "Writer");
    assert_eq!(metadata[2].key, "http://purl.org/dc/terms/description");
    assert_eq!(metadata[3].key, "urn:comicinfo:Custom");
}

#[test]
fn cancellation_and_file_open() {
    let archive = std::fs::read(fixtures().join("comic.cbz")).expect("comic");
    let cancelled = || true;
    let control = Control::with_cancel(&cancelled);
    let err = CbzDocument::open_memory_with_title(&archive, "", Some(&control))
        .expect_err("open cancelled");
    assert_eq!(err.status, Status::Cancelled);

    let doc = CbzDocument::open_memory(&archive).expect("open");
    let err = doc
        .render(0, 1.0, &RenderOptions::default(), Some(&control))
        .expect_err("render cancelled");
    assert_eq!(err.status, Status::Cancelled);
}

#[test]
fn rejects_unsafe_names_and_invalid_archives() {
    let png = read_fixture("images/png/solid.png");
    let invalid = |name: &str, data: &[u8], expected: Status| {
        let archive = zip_bytes(&[(name, data)]);
        let err = CbzDocument::open_memory(&archive).expect_err(name);
        assert_eq!(err.status, expected, "{name}: {}", err.message);
    };
    invalid("empty.txt", b"", Status::Format);
    invalid("page.webp", b"bad", Status::Format);
    invalid("folder\\page.png", &png, Status::Format);
    invalid("page.png", b"bad", Status::Format);
    let bytes = raw_stored_zip(&[(b"page\xff.png", &png)]);
    let err = CbzDocument::open_memory(&bytes).expect_err("non utf8");
    assert_eq!(err.status, Status::Encoding, "{}", err.message);

    for unsafe_name in [
        "../evil.png",
        "dir/../evil.png",
        "./page.png",
        "dir/./page.png",
    ] {
        let archive = zip_bytes(&[("page.png", &png), (unsafe_name, &png)]);
        let err = CbzDocument::open_memory(&archive).expect_err(unsafe_name);
        assert_eq!(err.status, Status::Format);
        assert!(err.message.contains("Unsafe"), "{}", err.message);
    }
    for bad_info in [
        "<ComicInfo>",
        "<!DOCTYPE ComicInfo [<!ENTITY e SYSTEM 'file:///never-read'>]><ComicInfo><Title>&e;</Title></ComicInfo>",
        "<Wrong/>",
    ] {
        let archive = zip_bytes(&[("page.png", &png), ("ComicInfo.xml", bad_info.as_bytes())]);
        let err = CbzDocument::open_memory(&archive).expect_err("bad ComicInfo");
        assert_eq!(err.status, Status::Format);
    }
    let duplicate = raw_stored_zip(&[(b"page.png", &png), (b"page.png", &png)]);
    let err = CbzDocument::open_memory(&duplicate).expect_err("duplicate");
    assert_eq!(err.status, Status::Format);
    let duplicate_info = zip_bytes(&[
        ("page.png", &png),
        ("ComicInfo.xml", b"<ComicInfo/>"),
        ("comicinfo.xml", b"<ComicInfo/>"),
    ]);
    assert_eq!(
        CbzDocument::open_memory(&duplicate_info)
            .expect_err("duplicate info")
            .status,
        Status::Format
    );
    let leading_collision = zip_bytes(&[("/a.png", &png), ("a.png", &png)]);
    assert_eq!(
        CbzDocument::open_memory(&leading_collision)
            .expect_err("leading slash collision")
            .status,
        Status::Format
    );
    let leading_ok = zip_bytes(&[("/a.png", &png)]);
    let doc = CbzDocument::open_memory(&leading_ok).expect("leading slash tolerated");
    assert_eq!(doc.pages().expect("pages")[0].id, "/a.png");
}

#[test]
fn format_matrix_frame_expansion() {
    let png = read_fixture("images/png/solid.png");
    let checker = read_fixture("images/png/checker.png");
    let gif = read_fixture("images/gif/animation.gif");
    let webp = read_fixture("images/webp/solid.webp");
    let bmp = read_fixture("images/bmp/solid.bmp");
    let tif = read_fixture("images/tiff/animation.tif");
    let avif = read_fixture("images/avif/solid.avif");
    let cover = read_fixture("pdf-images/baseline.jpg");
    let info = b"<ComicInfo><Title>Formats</Title><Writer>WP12a</Writer></ComicInfo>";
    let archive = zip_bytes(&[
        ("Chapter/1.png", &png),
        ("Chapter/2.gif", &gif),
        ("Chapter/3.webp", &webp),
        ("Chapter/4.bmp", &bmp),
        ("Chapter/5.tif", &tif),
        ("Chapter/6.avif", &avif),
        ("Chapter/10.png", &checker),
        ("cover.JPEG", &cover),
        ("ComicInfo.xml", info),
    ]);
    let doc = CbzDocument::open_memory(&archive).expect("open formats");
    assert_eq!(doc.title(), "Formats");
    let pages = doc.pages().expect("pages");
    assert_eq!(pages.len(), 14);
    let expected = [
        ("Chapter/1.png", 4, 4),
        ("Chapter/2.gif", 8, 8),
        ("Chapter/2.gif#1", 8, 8),
        ("Chapter/2.gif#2", 8, 8),
        ("Chapter/2.gif#3", 8, 8),
        ("Chapter/3.webp", 4, 4),
        ("Chapter/4.bmp", 4, 4),
        ("Chapter/5.tif", 8, 8),
        ("Chapter/5.tif#1", 8, 8),
        ("Chapter/5.tif#2", 8, 8),
        ("Chapter/5.tif#3", 8, 8),
        ("Chapter/6.avif", 4, 4),
        ("Chapter/10.png", 16, 16),
    ];
    for (page, &(id, w, h)) in pages.iter().zip(expected.iter()) {
        assert_eq!(page.id, id);
        assert_eq!(page.geometry.bounds[2], f64::from(w));
        assert_eq!(page.geometry.bounds[3], f64::from(h));
    }
    let cover_dims = decode_image_page(&cover, 0).expect("decode cover");
    assert_eq!(pages[13].geometry.bounds[2], f64::from(cover_dims.width));
    for (index, &(_, w, h)) in expected.iter().enumerate() {
        let bitmap = doc
            .render(index, 1.0, &RenderOptions::default(), None)
            .unwrap_or_else(|e| panic!("render {index}: {e}"));
        assert_eq!((bitmap.width, bitmap.height, bitmap.channels), (w, h, 4));
    }
    let a = doc
        .render(1, 1.0, &RenderOptions::default(), None)
        .expect("frame 1");
    let b = doc
        .render(2, 1.0, &RenderOptions::default(), None)
        .expect("frame 2");
    assert_ne!(a.pixels, b.pixels, "animated GIF frames must differ");

    // Animated AVIF expands to four distinct frames as well.
    let avif_anim = read_fixture("images/avif/animation.avif");
    let anim_archive = zip_bytes(&[("page.avif", &avif_anim)]);
    let anim_doc = CbzDocument::open_memory(&anim_archive).expect("open avif animation");
    let anim_pages = anim_doc.pages().expect("pages");
    assert_eq!(anim_pages.len(), 4);
    assert_eq!(anim_pages[1].id, "page.avif#1");
    let f1 = anim_doc
        .render(1, 1.0, &RenderOptions::default(), None)
        .expect("avif f1");
    let f2 = anim_doc
        .render(2, 1.0, &RenderOptions::default(), None)
        .expect("avif f2");
    assert_ne!(f1.pixels, f2.pixels);
    assert_eq!((f1.width, f1.height), (8, 8));

    let bad_avif = zip_bytes(&[("page.avif", b"bad")]);
    assert_eq!(
        CbzDocument::open_memory(&bad_avif)
            .expect_err("damaged avif")
            .status,
        Status::Format
    );
}

#[test]
fn tiff_directories_and_large_fixture_limits() {
    let huge = read_fixture("images/png/huge.png");
    let archive = zip_bytes(&[("page.png", &huge)]);
    assert_eq!(
        CbzDocument::open_memory(&archive)
            .expect_err("huge image")
            .status,
        Status::Limit
    );

    // 4096 single-row TIFF directories of varying width, one padding megabyte at the end.
    let mut tiff: Vec<u8> = Vec::new();
    tiff.extend_from_slice(b"II*\0");
    let mut link = tiff.len();
    tiff.extend_from_slice(&0u32.to_le_bytes());
    for i in 0..4096u32 {
        if i == 4095 {
            tiff.extend(std::iter::repeat_n(0u8, 4096 * 256));
        }
        let width = 1 + (i % 5);
        let pixels = tiff.len();
        tiff.extend(std::iter::repeat_n(128u8, width as usize));
        if tiff.len() % 2 == 1 {
            tiff.push(0);
        }
        let next_ifd = tiff.len() as u32;
        tiff[link..link + 4].copy_from_slice(&next_ifd.to_le_bytes());
        tiff.extend_from_slice(&8u16.to_le_bytes());
        let entries: [(u16, u16, u32, u32); 8] = [
            (256, 3, 1, width),
            (257, 3, 1, 1),
            (258, 3, 1, 8),
            (259, 3, 1, 1),
            (262, 3, 1, 1),
            (273, 4, 1, pixels as u32),
            (278, 3, 1, 1),
            (279, 4, 1, width),
        ];
        for (tag, typ, count, value) in entries {
            tiff.extend_from_slice(&tag.to_le_bytes());
            tiff.extend_from_slice(&typ.to_le_bytes());
            tiff.extend_from_slice(&count.to_le_bytes());
            tiff.extend_from_slice(&value.to_le_bytes());
        }
        link = tiff.len();
        tiff.extend_from_slice(&0u32.to_le_bytes());
    }
    let archive = zip_bytes(&[("pages.tif", &tiff)]);
    let doc = CbzDocument::open_memory(&archive).expect("4096 tiff dirs");
    let pages = doc.pages().expect("pages");
    assert_eq!(pages.len(), 4096);
    for (i, page) in pages.iter().enumerate() {
        let expected_id = if i == 0 {
            "pages.tif".to_owned()
        } else {
            format!("pages.tif#{i}")
        };
        assert_eq!(page.id, expected_id);
        assert_eq!(page.geometry.bounds[2], f64::from(1 + (i as u32 % 5)));
        assert_eq!(page.geometry.bounds[3], 1.0);
    }
    let last = doc
        .render(3, 1.0, &RenderOptions::default(), None)
        .expect("render tiff frame");
    assert_eq!((last.width, last.height), (4, 1));
}

#[test]
fn gif_late_frames_after_one_megabyte_comment() {
    let source = read_fixture("images/gif/animation.gif");
    let gct = 3 * (2usize << (source[10] & 7));
    let at = 13 + gct;
    assert!(at < source.len());
    let pad = 1024 * 1024usize;
    let mut page = Vec::with_capacity(source.len() + pad + 3);
    page.extend_from_slice(&source[..at]);
    page.extend_from_slice(&[0x21, 0xfe]);
    let mut remaining = pad;
    while remaining >= 256 {
        page.push(255);
        page.extend(std::iter::repeat_n(b'x', 255));
        remaining -= 255;
    }
    while remaining > 0 {
        let n = remaining.min(255);
        page.push(n as u8);
        page.extend(std::iter::repeat_n(b'x', n));
        remaining -= n;
    }
    page.push(0);
    page.extend_from_slice(&source[at..]);
    let archive = zip_bytes(&[("page.gif", &page)]);
    let doc = CbzDocument::open_memory(&archive).expect("late gif frames");
    assert_eq!(doc.page_count(), 4);
    let rendered = doc
        .render(3, 1.0, &RenderOptions::default(), None)
        .expect("render last gif frame");
    assert_eq!((rendered.width, rendered.height), (8, 8));
}

#[test]
fn header_budgets_for_stretched_jpeg() {
    let jpeg = read_fixture("pdf-images/baseline.jpg");
    // 15 APP1 segments push SOF near 1 MiB: 96 pages fit the 96 MiB budget.
    let large = stretch_jpeg(&jpeg, 15);
    let compressed = deflate_raw(&large);
    let crc = crc32fast::hash(&large);
    let make = |count: usize| {
        let names: Vec<String> = (0..count).map(|i| format!("{i}.jpg")).collect();
        let entries: Vec<RawEntry<'_>> = names
            .iter()
            .map(|name| RawEntry {
                name: name.as_bytes(),
                method: 8,
                crc,
                usize: large.len() as u32,
                data: &compressed,
            })
            .collect();
        raw_zip(&entries)
    };
    let ok_archive = make(96);
    let doc = CbzDocument::open_memory(&ok_archive).expect("96 pages fit budget");
    assert_eq!(doc.page_count(), 96);
    assert_eq!(doc.pages().expect("pages")[95].id, "95.jpg");

    let over_archive = make(97);
    let err = CbzDocument::open_memory(&over_archive).expect_err("97 pages exceed budget");
    assert_eq!(err.status, Status::Limit);
    assert!(err.message.contains("96 MiB"), "{}", err.message);

    // 16 segments put SOF beyond the 1 MiB PNG/JPEG/BMP header ceiling.
    let beyond = stretch_jpeg(&jpeg, 16);
    let compressed = deflate_raw(&beyond);
    let archive = raw_zip(&[RawEntry {
        name: b"page.jpg",
        method: 8,
        crc: crc32fast::hash(&beyond),
        usize: beyond.len() as u32,
        data: &compressed,
    }]);
    let err = CbzDocument::open_memory(&archive).expect_err("header exceeds 1 MiB");
    assert_eq!(err.status, Status::Limit);
    assert!(err.message.contains("1 MiB"), "{}", err.message);
}

#[test]
fn aliased_central_entries_rejected_and_stored_pages_expand() {
    let gif = read_fixture("images/gif/expansion.gif");
    // Two central-directory names sharing one local record.
    let mut z = Vec::new();
    let crc = crc32fast::hash(&gif);
    let size = gif.len() as u32;
    z.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    z.extend_from_slice(&20u16.to_le_bytes());
    z.extend_from_slice(&0u16.to_le_bytes());
    z.extend_from_slice(&0u16.to_le_bytes());
    z.extend_from_slice(&0u16.to_le_bytes());
    z.extend_from_slice(&0u16.to_le_bytes());
    z.extend_from_slice(&crc.to_le_bytes());
    z.extend_from_slice(&size.to_le_bytes());
    z.extend_from_slice(&size.to_le_bytes());
    z.extend_from_slice(&5u16.to_le_bytes());
    z.extend_from_slice(&0u16.to_le_bytes());
    z.extend_from_slice(b"a.gif");
    z.extend_from_slice(&gif);
    let cd_start = z.len();
    for name in ["p0.gif", "p1.gif"] {
        z.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        z.extend_from_slice(&20u16.to_le_bytes());
        z.extend_from_slice(&20u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&crc.to_le_bytes());
        z.extend_from_slice(&size.to_le_bytes());
        z.extend_from_slice(&size.to_le_bytes());
        z.extend_from_slice(&6u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(name.as_bytes());
    }
    let cd_size = (z.len() - cd_start) as u32;
    z.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    z.extend_from_slice(&0u16.to_le_bytes());
    z.extend_from_slice(&0u16.to_le_bytes());
    z.extend_from_slice(&2u16.to_le_bytes());
    z.extend_from_slice(&2u16.to_le_bytes());
    z.extend_from_slice(&cd_size.to_le_bytes());
    z.extend_from_slice(&(cd_start as u32).to_le_bytes());
    z.extend_from_slice(&0u16.to_le_bytes());
    let err = CbzDocument::open_memory(&z).expect_err("aliased members");
    assert_eq!(err.status, Status::Limit);

    // 120 stored expansion GIFs expand to 480 pages within the header budget.
    let names: Vec<String> = (0..120).map(|i| format!("{i:03}.gif")).collect();
    let entries: Vec<RawEntry<'_>> = names
        .iter()
        .map(|name| RawEntry {
            name: name.as_bytes(),
            method: 0,
            crc,
            usize: size,
            data: &gif,
        })
        .collect();
    let archive = raw_zip(&entries);
    let doc = CbzDocument::open_memory(&archive).expect("stored pages");
    assert_eq!(doc.page_count(), 480);
    assert_eq!(doc.pages().expect("pages")[479].id, "119.gif#3");
}

#[test]
fn lazy_crc_validation_and_other_pages_remain_renderable() {
    let png = read_fixture("images/png/solid.png");
    let mut archive = raw_stored_zip(&[(b"1.png", &png), (b"2.png", &png)]);
    // Corrupt one byte in the second stored member's data without fixing CRC.
    let start = archive
        .windows(png.len())
        .rposition(|w| w == png.as_slice())
        .expect("second member");
    archive[start + png.len() - 1] ^= 1;
    let doc = CbzDocument::open_memory(&archive).expect("header-only open succeeds");
    assert_eq!(doc.page_count(), 2);
    let good = doc
        .render(0, 1.0, &RenderOptions::default(), None)
        .expect("page 0");
    assert_eq!((good.width, good.height), (4, 4));
    let err = doc
        .render(1, 1.0, &RenderOptions::default(), None)
        .expect_err("corrupt page");
    assert_eq!(err.status, Status::Format);
    assert!(err.message.contains("CRC"), "{}", err.message);
}
