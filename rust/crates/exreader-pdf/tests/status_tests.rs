// SPDX-License-Identifier: MIT
//! Verify public status codes on malformed and protected repository fixtures.
use exreader_core::error::Status;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use std::path::{Path, PathBuf};
fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures")
}
fn open(name: &str, password: Option<&str>) -> exreader_core::error::Result<PdfDocument> {
    PdfDocument::open(
        fixtures().join(format!("{name}.pdf")),
        &PdfOpenOptions {
            password: password.map(str::to_owned),
            ..Default::default()
        },
        None,
    )
}
#[test]
fn invalid_objects_and_page_trees() {
    let mut tested = 0;
    for entry in std::fs::read_dir(fixtures()).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        let Some(name) = name.strip_suffix(".pdf") else {
            continue;
        };
        if !(name.starts_with("pdf-bad-") || name.starts_with("pdf-pages-bad-")) {
            continue;
        }
        let expected = match name {
            "pdf-bad-nesting"
            | "pdf-bad-string-depth"
            | "pdf-bad-integer"
            | "pdf-pages-bad-depth" => Status::Limit,
            _ => Status::Format,
        };
        let result = if name.starts_with("pdf-pages-bad-content-") {
            let doc = open(name, None).unwrap();
            assert_eq!(
                doc.load_text(0, None).unwrap_err().status,
                Status::Format,
                "{name}"
            );
            doc.render(0, 1., &RenderOptions::default(), None)
                .map(|_| ())
        } else {
            open(name, None).map(|_| ())
        };
        assert_eq!(result.unwrap_err().status, expected, "{name}");
        tested += 1;
    }
    assert!(tested >= 57);
}
#[test]
fn passwords_and_invalid_documents() {
    for (name, pw, status) in [
        ("unsupported-handler", "reader", Status::Unsupported),
        ("r6-bad-perms", "reader", Status::Format),
        ("r6", "\u{7}", Status::Encoding),
        ("r6", "\u{627}a\u{628}", Status::Encoding),
        ("r6", "\u{1f600}", Status::Encoding),
        ("r2", "incorrect", Status::Password),
        ("r3", "incorrect", Status::Password),
        ("r4", "incorrect", Status::Password),
        ("r5", "incorrect", Status::Password),
        ("r6", "incorrect", Status::Password),
    ] {
        let result = open(&format!("pdf-crypto/{name}"), Some(pw));
        assert_eq!(result.unwrap_err().status, status, "{name}");
    }
}
#[test]
fn lazy_errors_are_page_local() {
    let doc = open("pdf-crypto/r6-bad-padding", Some("reader")).unwrap();
    assert_eq!(doc.load_text(0, None).unwrap_err().status, Status::Format);
    for name in ["r2", "r3", "r4-objects", "r5", "r6"] {
        let doc = open(&format!("pdf-crypto/{name}"), Some("reader")).unwrap();
        assert_eq!(
            doc.load_text(1, None).unwrap_err().status,
            Status::Format,
            "{name}"
        );
        assert_eq!(
            doc.load_text(0, None).unwrap().as_bytes(),
            b"Secret text",
            "{name}"
        );
    }
}
#[test]
fn unicode_and_long_passwords() {
    let long = "x".repeat(140);
    for (name, password, owner) in [
        (
            "r6-unicode",
            "I\u{ad}X\u{2168}\u{aa}\u{a0}\u{1100}\u{1161}\u{11a8}\u{e9}",
            false,
        ),
        ("r6-unicode", "\u{627}\u{628}", true),
        ("r6-long", long.as_str(), false),
        ("r6-empty", "", false),
    ] {
        let doc = open(&format!("pdf-crypto/{name}"), Some(password))
            .unwrap_or_else(|e| panic!("{name} {e:?}"));
        assert_eq!(doc.security_info().owner_authenticated, owner);
        assert_eq!(doc.load_text(0, None).unwrap().as_bytes(), b"Secret text");
    }
}

#[cfg(feature = "crypto")]
#[test]
fn explicit_bad_policy_is_rejected_even_on_unsigned_fields() {
    let doc = open("pdf-crypto/r6-inspect", Some("reader")).unwrap();
    let policy = exreader_pdf::PdfTrustOptions {
        anchors: vec![0x30, 0],
        crls: vec![],
        time_utc: "20260501230047Z".into(),
    };
    assert_eq!(
        doc.verify_signature(0, Some(&policy), None)
            .unwrap_err()
            .status,
        Status::Argument
    );
    let report = doc.verify_signature(0, None, None).unwrap();
    assert_eq!(
        report.integrity.state,
        exreader_pdf::PdfSignatureState::Unsigned
    );
    assert_eq!(report.chain, exreader_pdf::PdfChainState::Unchecked);
    assert_eq!(
        report.revocation,
        exreader_pdf::PdfRevocationState::Unchecked
    );
}
