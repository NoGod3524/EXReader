// SPDX-License-Identifier: MIT

//! Regression tests mirroring `tests/test_sevenz.c` against repository fixtures.

use std::path::{Path, PathBuf};

use exreader_core::error::{Control, Error, Status};
use exreader_formats::sevenz::{SevenZArchive, SevenZOptions};

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("sevenz")
}

fn open(name: &str) -> SevenZArchive {
    SevenZArchive::open(fixture_dir().join(format!("{name}.7z"))).expect(name)
}

fn open_memory(name: &str, options: SevenZOptions) -> exreader_core::error::Result<SevenZArchive> {
    let bytes = std::fs::read(fixture_dir().join(format!("{name}.7z"))).expect("read fixture");
    SevenZArchive::open_memory_with_options(&bytes, options)
}

const TEXT: &[u8] = b"The quick brown fox jumps over the lazy reader.\n";

fn expected_data() -> Vec<u8> {
    let prefix = TEXT.len() * 257;
    let mut out = Vec::with_capacity(prefix + 256 * 8);
    for i in 0..prefix {
        out.push(TEXT[i % TEXT.len()]);
    }
    for i in 0..(256 * 8) {
        out.push((i % 256) as u8);
    }
    out
}

#[test]
fn codecs_and_properties_roundtrip_all_members() {
    let expected = expected_data();
    for name in ["codecs", "properties"] {
        let archive = open(name);
        let entries = archive.entries();
        assert_eq!(entries.len(), if name == "codecs" { 5 } else { 6 });
        for index in 0..entries.len() {
            let data = archive.extract(index, None).expect("extract");
            assert_eq!(data, expected, "{name}[{index}]");
        }
    }
}

#[test]
fn nested_empty_and_reference_lzma_archives() {
    let archive = open("nested");
    let entries = archive.entries();
    assert_eq!(entries.len(), 5);
    assert!(entries[0].is_directory && entries[1].is_directory && entries[4].is_directory);
    assert_eq!(entries[2].path, "漫画/卷一/page.txt");
    assert_eq!(
        archive.extract(2, None).expect("nested"),
        b"Nested chapter text.\n"
    );
    assert_eq!(archive.extract(3, None).expect("empty",), b"");

    let empty = open("empty");
    assert_eq!(empty.entries().len(), 2);
    assert!(empty.entries()[1].is_directory);
    assert_eq!(empty.entries()[0].size, 0);
    assert_eq!(empty.extract(0, None).expect("empty file"), b"");

    for name in ["7zip-lzma", "7zip-lzma2"] {
        let archive = open(name);
        let entries = archive.entries();
        assert_eq!(entries.len(), 2);
        for (index, entry) in entries.iter().enumerate() {
            let expected: &[u8] = if entry.path == "first.txt" {
                b"Reference first file.\n"
            } else {
                b"Reference nested file.\n"
            };
            assert_eq!(archive.extract(index, None).expect("extract"), expected);
        }
    }
}

#[test]
fn rejects_unsafe_or_unsupported_archives() {
    let cases = [
        ("traversal", Status::Format),
        ("backslash", Status::Format),
        ("nested-traversal", Status::Format),
        ("absolute", Status::Format),
        ("drive", Status::Format),
        ("ads", Status::Format),
        ("dot", Status::Format),
        ("oversized-count", Status::Limit),
        ("truncated-name", Status::Format),
        ("invalid-utf16", Status::Encoding),
        ("unsupported", Status::Unsupported),
    ];
    for (name, expected) in cases {
        let err: Error = open_memory(name, SevenZOptions::default()).expect_err(name);
        assert_eq!(err.status, expected, "{name}: {}", err.message);
    }
}

#[test]
fn enforces_unpack_and_header_limits() {
    let mut options = SevenZOptions {
        max_unpack_size: 1024,
        ..SevenZOptions::default()
    };
    let archive = open_memory("lzma2-solid", options).expect("open within header limit");
    let err = archive
        .extract(1, None)
        .expect_err("solid block exceeds unpack limit");
    assert_eq!(err.status, Status::Limit);

    options.max_header_size = 8;
    let err = open_memory("lzma2-solid", options).expect_err("header limit");
    assert_eq!(err.status, Status::Limit);

    let bytes = std::fs::read(fixture_dir().join("lzma2-solid.7z")).expect("fixture");
    for len in 0..bytes.len() {
        if len == 0 {
            continue;
        }
        assert!(
            SevenZArchive::open_memory(&bytes[..len]).is_err(),
            "truncated at {len}"
        );
    }
}

#[test]
fn body_corruption_is_lazy_and_crc_reported() {
    let mut bytes = std::fs::read(fixture_dir().join("lzma2-solid.7z")).expect("fixture");
    bytes[32] ^= 128;
    let archive = SevenZArchive::open_memory(&bytes).expect("listing does not read body");
    let err = archive.extract(0, None).expect_err("body corruption");
    assert_eq!(err.status, Status::Format);

    let mut bytes = std::fs::read(fixture_dir().join("lzma2-solid.7z")).expect("fixture");
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    let err = SevenZArchive::open_memory(&bytes).expect_err("header CRC");
    assert_eq!(err.status, Status::Format);
}

#[test]
fn extraction_returns_fresh_data_and_honors_cancellation() {
    let archive = open("lzma2-solid");
    let expected = b"Single requested file.\n";
    let mut first = archive.extract(1, None).expect("extract");
    assert_eq!(first, expected);
    first[0] = b'X';
    assert_eq!(archive.extract(1, None).expect("extract again"), expected);
    assert_eq!(
        archive
            .extract_by_path("second.txt", None)
            .expect("by path"),
        expected
    );

    let cancelled = || true;
    let control = Control::with_cancel(&cancelled);
    let err = archive.extract(0, Some(&control)).expect_err("cancelled");
    assert_eq!(err.status, Status::Cancelled);

    let err = archive.extract(2, None).expect_err("out of range");
    assert_eq!(err.status, Status::Argument);
    assert_eq!(archive.entries()[0].path, "first.txt");
    assert_eq!(archive.entries()[1].path, "second.txt");
}
