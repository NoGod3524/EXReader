// SPDX-License-Identifier: MIT

//! Integration tests mirroring `tests/test_lcp.c` against the 23 checked-in
//! synthetic Basic Profile 1.0 vectors under `tests/fixtures/lcp/`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use exreader_core::error::Status;
use exreader_core::source::{ByteSource, MemorySource};
use exreader_formats::{
    open_with_passphrase, parse_epub, parse_epub_source_with_passphrase, parse_epub_with_passphrase,
};

const TEST_PASS: &str = "LCP caf\u{00e9} \u{53e3}\u{4ee4}";

fn lcp_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/lcp")
}

fn read_fixture(name: &str) -> Vec<u8> {
    std::fs::read(lcp_dir().join(format!("{name}.epub")))
        .unwrap_or_else(|e| panic!("missing fixture {name}.epub: {e}"))
}

fn assert_equal_to_clear(name: &str, pass: &str) {
    let enc = open_with_passphrase(lcp_dir().join(format!("{name}.epub")), Some(pass))
        .unwrap_or_else(|e| panic!("{name} failed to open: {e}"));
    let clear = parse_epub(&read_fixture("clear")).expect("clear.epub");

    assert_eq!(enc.chapters().len(), clear.chapters().len());
    assert_eq!(enc.text(), clear.text());
    assert_eq!(enc.resources().len(), clear.resources().len());
    assert_ne!(enc.navigation(), []);

    let mut compared_bytes = 0usize;
    for (idx, (er, cr)) in enc
        .resources()
        .iter()
        .zip(clear.resources().iter())
        .enumerate()
    {
        assert_eq!(er.path, cr.path);
        let eb = enc.resource_bytes(idx).expect("decrypt resource");
        let cb = clear.resource_bytes(idx).expect("clear resource");
        assert_eq!(eb, cb, "resource mismatch for {}", er.path);
        compared_bytes += eb.len();
    }
    assert!(compared_bytes > 0);
}

#[test]
fn lcp_normal_and_alias_match_clear_resources() {
    assert_equal_to_clear("normal", TEST_PASS);
    assert_equal_to_clear("alias", TEST_PASS);
}

#[test]
fn lcp_credentials_and_clear_epub() {
    let normal = read_fixture("normal");
    let err = parse_epub(&normal).unwrap_err();
    assert_eq!(err.status, Status::DrmPassphraseRequired);
    assert!(err.message.contains("LCP passphrase required"));

    for wrong in ["wrong", ""] {
        let err = parse_epub_with_passphrase(&normal, Some(wrong)).unwrap_err();
        assert_eq!(err.status, Status::DrmPassphraseIncorrect);
        assert_ne!(err.message, "");
        assert!(!err.message.contains(wrong) || wrong.is_empty());
    }

    // Clear EPUB ignores supplied passphrase.
    let clear = parse_epub_with_passphrase(&read_fixture("clear"), Some("ignored")).unwrap();
    assert_ne!(clear.chapters(), []);
}

#[test]
fn lcp_license_validity_dates() {
    let err = parse_epub_with_passphrase(&read_fixture("expired"), Some(TEST_PASS)).unwrap_err();
    assert_eq!(err.status, Status::DrmLicenseExpired);
    assert!(err.message.contains("2001-02-03T04:05:06Z"));

    let err =
        parse_epub_with_passphrase(&read_fixture("expired-offset"), Some(TEST_PASS)).unwrap_err();
    assert_eq!(err.status, Status::DrmLicenseExpired);
    assert!(err.message.contains("+05:30"));

    let err = parse_epub_with_passphrase(&read_fixture("future"), Some(TEST_PASS)).unwrap_err();
    assert_eq!(err.status, Status::DrmLicenseInvalid);
    assert!(err.message.contains("not valid before"));
}

#[test]
fn lcp_unsupported_profiles_and_markers() {
    for name in [
        "profile",
        "kdf",
        "cipher",
        "resource-algorithm",
        "compression",
        "adept-marker",
    ] {
        let err = parse_epub_with_passphrase(&read_fixture(name), Some(TEST_PASS)).unwrap_err();
        assert_eq!(err.status, Status::DrmUnsupported, "fixture {name}: {err}");
    }
}

#[test]
fn lcp_malformed_licenses_and_lazy_resource_errors() {
    for name in [
        "bad-date",
        "bad-base64",
        "duplicate",
        "json-depth",
        "json-trailing",
        "unsafe-path",
        "missing-license",
        "bad-xml",
    ] {
        let err = parse_epub_with_passphrase(&read_fixture(name), Some(TEST_PASS)).unwrap_err();
        assert_eq!(
            err.status,
            Status::DrmLicenseInvalid,
            "fixture {name}: {err}"
        );
    }

    let err = parse_epub_with_passphrase(&read_fixture("oversize"), Some(TEST_PASS)).unwrap_err();
    assert_eq!(err.status, Status::Limit);

    let err = parse_epub_with_passphrase(&read_fixture("truncated"), Some(TEST_PASS)).unwrap_err();
    assert_eq!(err.status, Status::DrmLicenseInvalid);

    // length.epub opens cleanly (chapter one is valid) and fails lazily on empty.css (index 3).
    let doc = parse_epub_with_passphrase(&read_fixture("length"), Some(TEST_PASS)).unwrap();
    let err = doc.resource_bytes(3).unwrap_err();
    assert_eq!(err.status, Status::DrmLicenseInvalid);
}

struct ShortReadSource {
    inner: MemorySource,
    max_step: usize,
    calls: AtomicU64,
}

impl ByteSource for ShortReadSource {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> exreader_core::error::Result<usize> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let cap = buf.len().min(self.max_step);
        self.inner.read_at(offset, &mut buf[..cap])
    }
}

#[test]
fn lcp_source_short_reads_and_memory_lifetime() {
    let mut normal = read_fixture("normal");
    let clear = parse_epub(&read_fixture("clear")).unwrap();
    let src = Arc::new(ShortReadSource {
        inner: MemorySource::from_vec(normal.clone()),
        max_step: 17,
        calls: AtomicU64::new(0),
    });

    let err = parse_epub_source_with_passphrase(src.clone(), Some("wrong")).unwrap_err();
    assert_eq!(err.status, Status::DrmPassphraseIncorrect);

    let doc = parse_epub_source_with_passphrase(src.clone(), Some(TEST_PASS)).unwrap();
    assert!(src.calls.load(Ordering::Relaxed) > 0);
    assert_eq!(
        doc.resource_bytes(1).unwrap(),
        clear.resource_bytes(1).unwrap()
    );

    // Zeroing caller buffer after memory open does not affect retained decryption loader.
    let mem_doc = parse_epub_with_passphrase(&normal, Some(TEST_PASS)).unwrap();
    normal.fill(0);
    assert_eq!(
        mem_doc.resource_bytes(2).unwrap(),
        clear.resource_bytes(2).unwrap()
    );
}
