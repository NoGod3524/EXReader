// SPDX-License-Identifier: MIT

//! Tests for incremental PDF edits, forms, XFA, OCG and signature verification.

use std::fs;
use std::path::{Path, PathBuf};

use exreader_core::fixed::FixedDocument;
use exreader_pdf::forms::{
    PDF_FORM_ACTIONS, PDF_FORM_UNSUPPORTED, PdfFieldKind, PdfFormChange, PdfFormFont,
    PdfFormWriteOptions, write_forms, write_forms_calculated, write_forms_extended,
};
use exreader_pdf::metadata_write::{PdfMetadataChange, metadata_write};
use exreader_pdf::signatures::{
    PdfChainState, PdfRevocationState, PdfSignatureState, PdfTrustOptions, read_signatures,
    verify_signature, verify_signature_with_policy,
};
use exreader_pdf::{
    PDF_XFA_HIDDEN, PDF_XFA_MULTILINE, PDF_XFA_READ_ONLY, PDF_XFA_REQUIRED, PdfDocument,
    PdfOpenOptions, PdfXfaCalculation, PdfXfaKind, read_forms, read_ocgs, read_xfa, write_xfa,
    write_xfa_calculated, xfa_layout_read,
};
use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .canonicalize()
        .expect("repo root")
}

fn fixtures_dir() -> PathBuf {
    repo_root().join("tests").join("fixtures")
}

fn b64_decode(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes() {
        if byte.is_ascii_whitespace() || byte == b'=' {
            continue;
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("invalid base64 byte"),
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    out
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn assemble(prefix: &[u8], suffix: &[u8], capacity: usize, signature: &[u8]) -> Vec<u8> {
    let mut pdf = prefix.to_vec();
    pdf.push(b'<');
    let hex = hex_encode(signature);
    pdf.extend_from_slice(hex.as_bytes());
    pdf.resize(pdf.len() + capacity * 2 - hex.len(), b'0');
    pdf.push(b'>');
    pdf.extend_from_slice(suffix);
    pdf
}

fn replace_bytes(data: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    let position = data
        .windows(needle.len())
        .position(|window| window == needle)
        .expect("needle found");
    let mut out = data[..position].to_vec();
    out.extend_from_slice(replacement);
    out.extend_from_slice(&data[position + needle.len()..]);
    out
}

#[test]
fn pdf_signature_cms_and_trust_vectors() {
    let fixture: Value = serde_json::from_slice(
        &fs::read(fixtures_dir().join("pdf-signature-cases.json")).expect("signature fixture"),
    )
    .expect("json");
    let prefix = fixture["prefix"]
        .as_str()
        .expect("prefix")
        .as_bytes()
        .to_vec();
    let suffix = fixture["suffix"]
        .as_str()
        .expect("suffix")
        .as_bytes()
        .to_vec();
    let capacity = fixture["capacity"].as_u64().expect("capacity") as usize;
    let cert_sha = fixture["certificateSha256"].as_str().expect("cert sha");
    let vectors: std::collections::HashMap<String, Vec<u8>> = fixture["signatures"]
        .as_object()
        .expect("signatures")
        .iter()
        .map(|(name, value)| (name.clone(), b64_decode(value.as_str().expect("base64"))))
        .collect();
    let raw = &vectors["sha256"];
    let pdf = assemble(&prefix, &suffix, capacity, raw);
    let unsigned = verify_signature(&pdf, 1, None).expect("unsigned verify");
    assert_eq!(unsigned.state, PdfSignatureState::Unsigned);
    assert!(!unsigned.has_certificate);
    let mut extended = pdf.clone();
    extended.push(b'\n');
    assert_eq!(
        verify_signature(&extended, 0, None)
            .expect("coverage")
            .state,
        PdfSignatureState::BadCoverage
    );
    let changed_range = replace_bytes(&pdf, b"/ByteRange [0", b"/ByteRange [1");
    assert_eq!(
        verify_signature(&changed_range, 0, None)
            .expect("range")
            .state,
        PdfSignatureState::BadCoverage
    );
    let missing_range = replace_bytes(&pdf, b"/ByteRange", b"/NotARange");
    assert_eq!(
        verify_signature(&missing_range, 0, None)
            .expect("range")
            .state,
        PdfSignatureState::BadCoverage
    );
    let unknown_filter = replace_bytes(&pdf, b"adbe.pkcs7.detached", b"adbe.pkcs7.unknown_");
    assert_eq!(
        verify_signature(&unknown_filter, 0, None)
            .expect("filter")
            .state,
        PdfSignatureState::Unsupported
    );
    let cades_prefix = replace_bytes(&prefix, b"adbe.pkcs7.detached", b"ETSI.CAdES.detached");
    for (name, signature) in &vectors {
        let left = if name == "cades" {
            cades_prefix.as_slice()
        } else {
            prefix.as_slice()
        };
        let complete = assemble(left, &suffix, capacity, signature);
        let check = verify_signature(&complete, 0, None).expect("verify valid");
        assert_eq!(check.state, PdfSignatureState::Valid, "{name}");
        let digest_bits = match name.as_str() {
            "sha384" => 384,
            "sha512" => 512,
            _ => 256,
        };
        assert_eq!(check.digest_bits, digest_bits, "{name}");
        assert_eq!(check.rsa_bits, 2048, "{name}");
        assert!(check.has_certificate, "{name}");
        assert_eq!(check.pss, name == "pss", "{name}");
        assert_eq!(hex_encode(&check.certificate_sha256), cert_sha, "{name}");
        let tampered = replace_bytes(&complete, b"0 0 1 rg", b"1 0 0 rg");
        let expected = if name == "direct" {
            PdfSignatureState::Invalid
        } else {
            PdfSignatureState::DigestMismatch
        };
        assert_eq!(
            verify_signature(&tampered, 0, None)
                .expect("tamper data")
                .state,
            expected,
            "{name}"
        );
        let mut corrupted = signature.clone();
        let last = corrupted.len() - 1;
        corrupted[last] ^= 1;
        let bad_sig = assemble(left, &suffix, capacity, &corrupted);
        assert_eq!(
            verify_signature(&bad_sig, 0, None).expect("bad sig").state,
            PdfSignatureState::Invalid,
            "{name}"
        );
        let mut extra = signature.clone();
        extra.push(1);
        let trailing = assemble(left, &suffix, capacity, &extra);
        assert_eq!(
            verify_signature(&trailing, 0, None)
                .expect("trailing")
                .state,
            PdfSignatureState::Malformed,
            "{name}"
        );
    }
    let cades_without_binding = assemble(&cades_prefix, &suffix, capacity, raw);
    assert_eq!(
        verify_signature(&cades_without_binding, 0, None)
            .expect("cades binding")
            .state,
        PdfSignatureState::Unsupported
    );
    assert_eq!(
        verify_signature(
            &assemble(&prefix, &suffix, capacity, &[0x30, 0x80, 0, 0]),
            0,
            None
        )
        .expect("malformed")
        .state,
        PdfSignatureState::Malformed
    );
    assert_eq!(
        verify_signature(&assemble(&prefix, &suffix, capacity, &raw[..24]), 0, None)
            .expect("truncated")
            .state,
        PdfSignatureState::Malformed
    );
    let version = [0x02, 0x01, 0x01, 0x31, 0x0f];
    assert_eq!(
        raw.windows(version.len()).filter(|w| *w == version).count(),
        1
    );
    let bad_version_zero = replace_bytes(raw, &version, &[0x02, 0x01, 0x00, 0x31, 0x0f]);
    assert_eq!(
        verify_signature(
            &assemble(&prefix, &suffix, capacity, &bad_version_zero),
            0,
            None
        )
        .expect("version 0")
        .state,
        PdfSignatureState::Malformed
    );
    let bad_version_three = replace_bytes(raw, &version, &[0x02, 0x01, 0x03, 0x31, 0x0f]);
    assert_eq!(
        verify_signature(
            &assemble(&prefix, &suffix, capacity, &bad_version_three),
            0,
            None
        )
        .expect("version 3")
        .state,
        PdfSignatureState::Unsupported
    );
    assert_eq!(
        verify_signature(
            &assemble(
                &prefix,
                &suffix,
                capacity,
                &[0x30, 0x84, 0xff, 0xff, 0xff, 0xff]
            ),
            0,
            None
        )
        .expect("oversize")
        .state,
        PdfSignatureState::Malformed
    );
    let content_type_oid = b"\x06\x09\x2a\x86\x48\x86\xf7\x0d\x01\x09\x03";
    assert_eq!(
        raw.windows(content_type_oid.len())
            .filter(|w| *w == content_type_oid)
            .count(),
        1
    );
    let changed_oid = replace_bytes(
        raw,
        content_type_oid,
        b"\x06\x09\x2a\x86\x48\x86\xf7\x0d\x01\x09\x04",
    );
    assert_eq!(
        verify_signature(&assemble(&prefix, &suffix, capacity, &changed_oid), 0, None)
            .expect("attribute oid")
            .state,
        PdfSignatureState::Malformed
    );
    let digest = {
        use sha2::Digest as _;
        let mut hasher = sha2::Sha256::new();
        hasher.update(&prefix);
        hasher.update(&suffix);
        hasher.finalize().to_vec()
    };
    let zero_digest = vec![0u8; digest.len()];
    let changed_digest = replace_bytes(raw, &digest, &zero_digest);
    assert_eq!(
        verify_signature(
            &assemble(&prefix, &suffix, capacity, &changed_digest),
            0,
            None
        )
        .expect("digest")
        .state,
        PdfSignatureState::DigestMismatch
    );
    let cert_id = hex_decode(cert_sha);
    let cades = &vectors["cades"];
    assert_eq!(
        cades
            .windows(cert_id.len())
            .filter(|w| *w == cert_id.as_slice())
            .count(),
        1
    );
    let changed_binding = replace_bytes(cades, &cert_id, &vec![0u8; cert_id.len()]);
    assert_eq!(
        verify_signature(
            &assemble(&cades_prefix, &suffix, capacity, &changed_binding),
            0,
            None
        )
        .expect("binding")
        .state,
        PdfSignatureState::Invalid
    );
    let salt = [0xa2, 0x03, 0x02, 0x01, 0x20];
    let pss = &vectors["pss"];
    assert_eq!(pss.windows(salt.len()).filter(|w| *w == salt).count(), 1);
    let changed_salt = replace_bytes(pss, &salt, &[0xa2, 0x03, 0x02, 0x01, 0x1f]);
    assert_eq!(
        verify_signature(
            &assemble(&prefix, &suffix, capacity, &changed_salt),
            0,
            None
        )
        .expect("pss salt")
        .state,
        PdfSignatureState::Invalid
    );
}

fn hex_decode(text: &str) -> Vec<u8> {
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let high = (pair[0] as char).to_digit(16).expect("hex") as u8;
            let low = (pair[1] as char).to_digit(16).expect("hex") as u8;
            (high << 4) | low
        })
        .collect()
}

type TrustSummary = (
    PdfSignatureState,
    u32,
    u32,
    u32,
    PdfChainState,
    u32,
    PdfRevocationState,
    String,
);

#[allow(clippy::too_many_arguments)]
fn trust_decision(
    fixture: &Value,
    material: &std::collections::HashMap<String, Vec<u8>>,
    key: &str,
    roots: &[&str],
    lists: &[&str],
    at: Option<&str>,
    change: bool,
    signature_tamper: bool,
) -> Option<TrustSummary> {
    let prefix_key = if key.starts_with("stamp") {
        "timestampPrefix"
    } else {
        "prefix"
    };
    let mut prefix = fixture[prefix_key].as_str()?.as_bytes().to_vec();
    if change {
        prefix = replace_bytes(&prefix, b"0 0 1 rg", b"1 0 0 rg");
    }
    let suffix = fixture["suffix"].as_str()?.as_bytes();
    let capacity = fixture["capacity"].as_u64()? as usize;
    let mut signature = b64_decode(fixture["signatures"][key].as_str()?);
    if signature_tamper {
        let last = signature.len() - 1;
        signature[last] ^= 1;
    }
    let pdf = assemble(&prefix, suffix, capacity, &signature);
    let policy = at.map(|time| {
        let mut anchors = Vec::new();
        for root in roots {
            anchors.extend_from_slice(&material[*root]);
        }
        let mut crls = Vec::new();
        for list in lists {
            crls.extend_from_slice(&material[*list]);
        }
        PdfTrustOptions {
            anchors,
            crls,
            time_utc: time.to_owned(),
        }
    });
    match verify_signature_with_policy(&pdf, 0, policy.as_ref(), None) {
        Ok(report) => Some((
            report.integrity.state,
            report.integrity.digest_bits,
            report.ec_bits,
            report.imprint_bits,
            report.chain,
            report.chain_length,
            report.revocation,
            report.timestamp_utc.unwrap_or_else(|| "-".to_owned()),
        )),
        Err(error) if error.status == exreader_core::error::Status::Argument => None,
        Err(error) => panic!("unexpected error: {error}"),
    }
}

#[test]
fn pdf_signature_trust_policy_vectors() {
    let fixture: Value = serde_json::from_slice(
        &fs::read(fixtures_dir().join("pdf-trust-cases.json")).expect("trust fixture"),
    )
    .expect("json");
    let material: std::collections::HashMap<String, Vec<u8>> = fixture["public"]
        .as_object()
        .expect("public")
        .iter()
        .map(|(name, value)| (name.clone(), b64_decode(value.as_str().expect("base64"))))
        .collect();
    let instant = Some("20261213000000Z");
    let valid = trust_decision(
        &fixture,
        &material,
        "document",
        &["root"],
        &["rootList", "issuerList"],
        instant,
        false,
        false,
    )
    .expect("decision");
    assert_eq!(valid.0, PdfSignatureState::Valid);
    assert_eq!(valid.1, 384);
    assert_eq!(valid.2, 384);
    assert_eq!(valid.3, 0);
    assert_eq!(valid.4, PdfChainState::Valid);
    assert_eq!(valid.5, 3);
    assert_eq!(valid.6, PdfRevocationState::Clear);
    assert_eq!(valid.7, "-");
    let other_root = trust_decision(
        &fixture,
        &material,
        "document",
        &["other", "root"],
        &["rootList", "issuerList"],
        instant,
        false,
        false,
    )
    .expect("other root");
    assert_eq!(other_root, valid);
    let integrity_only = trust_decision(
        &fixture,
        &material,
        "document",
        &["root"],
        &["rootList", "issuerList"],
        None,
        false,
        false,
    )
    .expect("integrity only");
    assert_eq!(integrity_only.4, PdfChainState::Unchecked);
    assert_eq!(integrity_only.6, PdfRevocationState::Unchecked);
    for (key, curve) in [("p256", 256), ("p521", 521)] {
        let report = trust_decision(
            &fixture,
            &material,
            key,
            &["root"],
            &["rootList", "issuerList"],
            instant,
            false,
            false,
        )
        .expect("curve");
        assert_eq!(report.0, PdfSignatureState::Valid, "{key}");
        assert_eq!(report.2, curve, "{key}");
        assert_eq!(report.4, PdfChainState::Valid, "{key}");
        assert_eq!(report.6, PdfRevocationState::Clear, "{key}");
    }
    let stamp = trust_decision(
        &fixture,
        &material,
        "stamp",
        &["root"],
        &["rootList", "issuerList"],
        Some("20261213000000Z"),
        false,
        false,
    )
    .expect("stamp");
    assert_eq!(stamp.0, PdfSignatureState::Valid);
    assert_eq!(stamp.1, 512);
    assert_eq!(stamp.2, 384);
    assert_eq!(stamp.3, 256);
    assert_eq!(stamp.4, PdfChainState::Valid);
    assert_eq!(stamp.5, 3);
    assert_eq!(stamp.6, PdfRevocationState::Clear);
    assert_eq!(stamp.7, "20260501230046.125Z");
    let stamp_revoked = trust_decision(
        &fixture,
        &material,
        "stamp",
        &["root"],
        &["rootList", "revokedTime"],
        Some("20261213000000Z"),
        false,
        false,
    )
    .expect("revoked time");
    assert_eq!(stamp_revoked.6, PdfRevocationState::Revoked);
    let stamp_equal = trust_decision(
        &fixture,
        &material,
        "stamp",
        &["root"],
        &["rootList", "issuerList"],
        Some("20260501230046Z"),
        false,
        false,
    )
    .expect("stamp equal");
    assert_eq!(stamp_equal.4, PdfChainState::Future);
    assert_eq!(stamp_equal.5, 3);
    assert_eq!(stamp_equal.6, PdfRevocationState::Unknown);
    let stamp_after = trust_decision(
        &fixture,
        &material,
        "stamp",
        &["root"],
        &["rootList", "issuerList"],
        Some("20260501230047Z"),
        false,
        false,
    )
    .expect("stamp after");
    assert_eq!(stamp_after.4, PdfChainState::Valid);
    assert_eq!(stamp_after.6, PdfRevocationState::Clear);
    for key in [
        "stampWeakUsage",
        "stampWrongUsage",
        "stampWrongCert",
        "stampExpired",
    ] {
        let report = trust_decision(
            &fixture,
            &material,
            key,
            &["root"],
            &["rootList", "issuerList"],
            Some("20261213000000Z"),
            false,
            false,
        )
        .expect("stamp invalid");
        assert_eq!(
            report.0,
            PdfSignatureState::Invalid,
            "{key}: invalid integrity"
        );
        assert_eq!(report.4, PdfChainState::Unchecked, "{key}");
        assert_eq!(report.6, PdfRevocationState::Unchecked, "{key}");
        assert_eq!(report.7, "-", "{key}");
    }
    for key in ["document", "stamp"] {
        let changed = trust_decision(
            &fixture,
            &material,
            key,
            &["root"],
            &["rootList", "issuerList"],
            Some("20261213000000Z"),
            true,
            false,
        )
        .expect("changed");
        assert_eq!(changed.0, PdfSignatureState::DigestMismatch, "{key}");
        assert_eq!(changed.4, PdfChainState::Unchecked, "{key}");
        let tampered = trust_decision(
            &fixture,
            &material,
            key,
            &["root"],
            &["rootList", "issuerList"],
            Some("20261213000000Z"),
            false,
            true,
        )
        .expect("tampered");
        assert_eq!(tampered.0, PdfSignatureState::Invalid, "{key}");
    }
    let untrusted = trust_decision(
        &fixture,
        &material,
        "document",
        &["other"],
        &["rootList", "issuerList"],
        instant,
        false,
        false,
    )
    .expect("untrusted");
    assert_eq!(untrusted.4, PdfChainState::Untrusted);
    assert_eq!(untrusted.6, PdfRevocationState::Unknown);
    let no_issuer = trust_decision(
        &fixture,
        &material,
        "noIssuer",
        &["root"],
        &["rootList", "issuerList"],
        instant,
        false,
        false,
    )
    .expect("no issuer");
    assert_eq!(no_issuer.4, PdfChainState::Untrusted);
    assert_eq!(no_issuer.6, PdfRevocationState::Unknown);
    let future_time = trust_decision(
        &fixture,
        &material,
        "document",
        &["root"],
        &["rootList", "issuerList"],
        Some("20310101000000Z"),
        false,
        false,
    )
    .expect("expired");
    assert_eq!(future_time.4, PdfChainState::Expired);
    assert_eq!(future_time.6, PdfRevocationState::Unknown);
    let past_time = trust_decision(
        &fixture,
        &material,
        "document",
        &["root"],
        &["rootList", "issuerList"],
        Some("20240229000000Z"),
        false,
        false,
    )
    .expect("future");
    assert_eq!(past_time.4, PdfChainState::Future);
    assert_eq!(past_time.6, PdfRevocationState::Unknown);
    let wrong_usage = trust_decision(
        &fixture,
        &material,
        "wrongUsage",
        &["root"],
        &["rootList", "issuerList"],
        instant,
        false,
        false,
    )
    .expect("wrong usage");
    assert_eq!(wrong_usage.4, PdfChainState::Usage);
    assert_eq!(wrong_usage.6, PdfRevocationState::Unknown);
    for root in [&[][..], &["leaf"][..], &["issuerList"][..]] {
        assert!(
            trust_decision(
                &fixture,
                &material,
                "document",
                root,
                &["rootList", "issuerList"],
                instant,
                false,
                false,
            )
            .is_none()
        );
    }
    for invalid in [
        "20260229000000Z",
        "20260431000000Z",
        "20260101240000Z",
        "20260101000000X",
    ] {
        assert!(
            trust_decision(
                &fixture,
                &material,
                "document",
                &["root"],
                &["rootList", "issuerList"],
                Some(invalid),
                false,
                false,
            )
            .is_none()
        );
    }
    let structural = read_signatures(
        &fs::read(fixtures_dir().join("pdf-reader-form.pdf")).expect("pdf"),
        None,
    )
    .expect("structural read");
    assert_eq!(structural.len(), 0);
}

fn build_pdf(objects: &[(u32, &str)]) -> Vec<u8> {
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let max_id = objects.iter().map(|(id, _)| *id).max().unwrap_or(0) as usize;
    let mut offsets = vec![0usize; max_id + 1];
    for (id, body) in objects {
        offsets[*id as usize] = pdf.len();
        pdf.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", max_id + 1).as_bytes());
    for offset in offsets.iter().skip(1) {
        if *offset == 0 {
            pdf.extend_from_slice(b"0000000000 00000 f \n");
        } else {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            max_id + 1
        )
        .as_bytes(),
    );
    pdf
}

const METADATA_PACKET: &str = concat!(
    "<?xpacket begin=\"\u{feff}\" id=\"metadata-test\"?>",
    "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><r:RDF xmlns:r=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" xmlns:d=\"http://purl.org/dc/elements/1.1/\" xmlns:t=\"http://purl.org/dc/terms/\" xmlns:v=\"urn:vendor:\" xmlns:q=\"urn:qualified:\">",
    "<!--keep-comment--><?vendor keep='yes'?>",
    "<r:Description r:about=\"\" d:title=\"old attribute title\" q:custom=\"A&#x9;B&#xA;C&#xD;D\">",
    "<d:title><r:Alt><r:li xml:lang=\"fr\">old French title</r:li><r:li xml:lang=\"x-default\">old XMP title</r:li></r:Alt></d:title>",
    "<t:title>old terms alias</t:title><d:creator><r:Seq><r:li>Original XMP author</r:li></r:Seq></d:creator>",
    "<d:description>Original XMP description</d:description>",
    "<v:complex r:parseType=\"Resource\"><v:child q:type=\"q:Class\">keep&lt;&amp;&#xD;tail</v:child></v:complex>",
    "<v:literal><![CDATA[A<B&C]]></v:literal><v:links><r:Bag><r:li r:resource=\"urn:item:1\"/></r:Bag></v:links>",
    "</r:Description></r:RDF></x:xmpmeta><?xpacket end='w'?>"
);

fn metadata_source(with_xmp: bool, hex: bool, catalog_extra: &str, info: &str) -> Vec<u8> {
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = [0usize; 6];
    let objects = [
        (
            1usize,
            format!(
                "<< /Type /Catalog /Pages 2 0 R /VendorRoot << /Keep (catalog untouched) >> {} {} >>",
                if with_xmp { "/Metadata 5 0 R" } else { "" },
                catalog_extra
            ),
        ),
        (2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned()),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 64 64] >>".to_owned(),
        ),
        (4, info.to_owned()),
    ];
    for (id, body) in objects {
        offsets[id] = pdf.len();
        pdf.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
    }
    if with_xmp {
        offsets[5] = pdf.len();
        let data = METADATA_PACKET.as_bytes();
        let filter = if hex { "/Filter /ASCIIHexDecode" } else { "" };
        pdf.extend_from_slice(
            format!(
                "5 0 obj\n<< /Type /Metadata /Subtype /XML {filter} /Length {} >>\nstream\n",
                if hex { data.len() * 2 + 1 } else { data.len() }
            )
            .as_bytes(),
        );
        if hex {
            for byte in data {
                pdf.extend_from_slice(format!("{byte:02X}").as_bytes());
            }
            pdf.push(b'>');
        } else {
            pdf.extend_from_slice(data);
        }
        pdf.extend_from_slice(b"\nendstream\nendobj\n");
    }
    let count = if with_xmp { 6 } else { 5 };
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {count}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets.iter().take(count).skip(1) {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {count} /Root 1 0 R /Info 4 0 R /ID [<0123FF> <ABCDEF>] >>\nstartxref\n{xref}\n%%EOF\n"
        )
        .as_bytes(),
    );
    pdf
}

fn metadata_value(entries: &[exreader_core::text::MetadataEntry], key: &str) -> Option<String> {
    entries
        .iter()
        .find(|entry| entry.key == key)
        .map(|entry| entry.value.clone())
}

#[test]
fn pdf_metadata_incremental_xmp_and_info_roundtrip() {
    const TITLE: &str = "http://purl.org/dc/terms/title";
    const AUTHOR: &str = "http://purl.org/dc/terms/creator";
    const DESCRIPTION: &str = "http://purl.org/dc/terms/description";
    const KEYWORDS: &str = "http://ns.adobe.com/pdf/1.3/Keywords";
    const TOOL: &str = "http://ns.adobe.com/xap/1.0/CreatorTool";
    const PRODUCER: &str = "http://ns.adobe.com/pdf/1.3/Producer";
    const CREATED: &str = "http://ns.adobe.com/xap/1.0/CreateDate";
    const MODIFIED: &str = "http://ns.adobe.com/xap/1.0/ModifyDate";
    let info = "<< /Title (Original Info title) /Author (Original Info author) /Subject (Original Info description) /Keywords (one,two) /Creator (Original tool) /Producer (Original producer) /CreationDate (D:20261017) /ModDate (D:20261018) /Vendor << /Flag true /Token <00FF> /Tiny .00000000025 >> >>";
    for (with_xmp, hex) in [(false, false), (true, false), (true, true)] {
        let input = metadata_source(with_xmp, hex, "", info);
        let changes = vec![
            PdfMetadataChange::set(TITLE, "New 中文 😀 < & \" title"),
            PdfMetadataChange::set(AUTHOR, "New author"),
            PdfMetadataChange::remove(DESCRIPTION),
            PdfMetadataChange::set(KEYWORDS, ""),
        ];
        let first = metadata_write(&input, &changes, None).expect("metadata write");
        assert!(first.starts_with(&input));
        assert!(first.len() > input.len());
        let doc = PdfDocument::open_memory(&first, &PdfOpenOptions::default(), None)
            .expect("reopen metadata");
        let entries = doc.load_metadata(None).expect("metadata");
        assert_eq!(
            metadata_value(&entries, TITLE).as_deref(),
            Some("New 中文 😀 < & \" title")
        );
        assert_eq!(
            metadata_value(&entries, AUTHOR).as_deref(),
            Some("New author")
        );
        assert_eq!(metadata_value(&entries, DESCRIPTION), None);
        assert_eq!(metadata_value(&entries, KEYWORDS).as_deref(), Some(""));
        assert_eq!(
            metadata_value(&entries, TOOL).as_deref(),
            Some("Original tool")
        );
        assert_eq!(
            metadata_value(&entries, PRODUCER).as_deref(),
            Some("Original producer")
        );
        assert_eq!(
            metadata_value(&entries, CREATED).as_deref(),
            Some("D:20261017")
        );
        assert_eq!(
            metadata_value(&entries, MODIFIED).as_deref(),
            Some("D:20261018")
        );
        if with_xmp {
            assert_eq!(
                metadata_value(&entries, "urn:qualified:custom").as_deref(),
                Some("A\tB\nC\rD")
            );
            assert_eq!(
                metadata_value(&entries, "urn:vendor:literal").as_deref(),
                Some("A<B&C")
            );
        }
        let revision = String::from_utf8_lossy(&first[input.len()..]);
        assert!(revision.contains("/Vendor"));
        assert!(revision.contains("/Tiny .00000000025"));
        assert!(revision.contains("0123FF"));
        if with_xmp {
            assert!(revision.contains("/VendorRoot"));
            assert!(revision.contains("<!--keep-comment-->"));
            assert!(revision.contains("<?vendor keep='yes'?>"));
            assert!(revision.contains("<v:complex r:parseType=\"Resource\"><v:child q:type=\"q:Class\">keep&lt;&amp;&#xD;tail</v:child></v:complex>"));
            assert!(revision.contains("<r:li r:resource=\"urn:item:1\"></r:li>"));
            assert!(revision.contains("xmlns:q=\"urn:qualified:\""));
            assert!(!revision.contains("old French title"));
            assert!(!revision.contains("old terms alias"));
            assert!(!revision.contains("old attribute title"));
        }
        let second = metadata_write(&first, &[PdfMetadataChange::remove(TITLE)], None)
            .expect("remove title");
        assert!(second.starts_with(&first));
        let doc2 =
            PdfDocument::open_memory(&second, &PdfOpenOptions::default(), None).expect("reopen 2");
        let entries2 = doc2.load_metadata(None).expect("metadata 2");
        assert_eq!(metadata_value(&entries2, TITLE), None);
        assert_eq!(
            metadata_value(&entries2, AUTHOR).as_deref(),
            Some("New author")
        );
        let third = metadata_write(&second, &[PdfMetadataChange::set(TITLE, "")], None)
            .expect("empty title");
        let doc3 =
            PdfDocument::open_memory(&third, &PdfOpenOptions::default(), None).expect("reopen 3");
        let entries3 = doc3.load_metadata(None).expect("metadata 3");
        assert_eq!(metadata_value(&entries3, TITLE).as_deref(), Some(""));
    }
    // Date normalization and validation.
    let valid = [
        ("D:2026", "D:2026", "2026"),
        ("2024-02", "D:202402", "2024-02"),
        ("D:20240229", "D:20240229", "2024-02-29"),
        (
            "D:202610171234-0400",
            "D:202610171234-04'00'",
            "2026-10-17T12:34-04:00",
        ),
        (
            "2026-10-17T12:34:56",
            "D:20261017123456",
            "2026-10-17T12:34:56",
        ),
        (
            "2026-10-17T12:34:56.000+05:30",
            "D:20261017123456+05'30'",
            "2026-10-17T12:34:56+05:30",
        ),
        (
            "D:20261017123456Z",
            "D:20261017123456Z",
            "2026-10-17T12:34:56Z",
        ),
    ];
    for (input_date, pdf_date, xmp_date) in valid {
        for with_xmp in [false, true] {
            let input = metadata_source(with_xmp, false, "", info);
            let out = metadata_write(&input, &[PdfMetadataChange::set(CREATED, input_date)], None)
                .expect("date write");
            let doc = PdfDocument::open_memory(&out, &PdfOpenOptions::default(), None)
                .expect("date reopen");
            let entries = doc.load_metadata(None).expect("date metadata");
            assert_eq!(
                metadata_value(&entries, CREATED).as_deref(),
                Some(if with_xmp { xmp_date } else { pdf_date })
            );
            assert_eq!(
                metadata_value(&entries, MODIFIED).as_deref(),
                Some("D:20261018")
            );
        }
    }
    let input = metadata_source(false, false, "", info);
    for bad in [
        "",
        "2026-02-29",
        "1900-02-29",
        "2024-13-01",
        "2026-10-17T12:34:60Z",
        "D:20261017123456-04'x0'",
        "not a date",
    ] {
        let error = metadata_write(&input, &[PdfMetadataChange::set(CREATED, bad)], None)
            .expect_err("invalid date");
        assert_eq!(
            error.status,
            exreader_core::error::Status::Argument,
            "{bad}"
        );
    }
    // Error paths.
    let unknown = metadata_write(
        &input,
        &[PdfMetadataChange::set("unknown:field", "x")],
        None,
    )
    .expect_err("unknown key");
    assert_eq!(unknown.status, exreader_core::error::Status::Argument);
    let duplicate = metadata_write(
        &input,
        &[
            PdfMetadataChange::set(TITLE, "a"),
            PdfMetadataChange::remove(TITLE),
        ],
        None,
    )
    .expect_err("duplicate");
    assert_eq!(duplicate.status, exreader_core::error::Status::Argument);
    let control = metadata_write(&input, &[PdfMetadataChange::set(TITLE, "bad\u{1}")], None)
        .expect_err("control");
    assert_eq!(control.status, exreader_core::error::Status::Encoding);
    let perms = metadata_source(false, false, "/Perms << /DocMDP 1 0 R >>", info);
    assert_eq!(
        metadata_write(&perms, &[PdfMetadataChange::set(TITLE, "x")], None)
            .expect_err("perms")
            .status,
        exreader_core::error::Status::Format
    );
    let xfa = metadata_source(false, false, "/AcroForm << /XFA (unsupported) >>", info);
    assert_eq!(
        metadata_write(&xfa, &[PdfMetadataChange::set(TITLE, "x")], None)
            .expect_err("xfa")
            .status,
        exreader_core::error::Status::Format
    );
    let bad_metadata = metadata_source(false, false, "", "[]");
    assert_eq!(
        metadata_write(&bad_metadata, &[PdfMetadataChange::set(TITLE, "x")], None)
            .expect_err("info array")
            .status,
        exreader_core::error::Status::Format
    );
    // UTF-16 XMP is decoded and serialized as UTF-8.
    let xml = "<RDF xmlns=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><Description><dc:title>UTF16 old</dc:title><dc:creator>UTF16 author</dc:creator></Description></RDF>";
    let mut utf16 = vec![0xfe, 0xff];
    for byte in xml.bytes() {
        utf16.push(0);
        utf16.push(byte);
    }
    // Replace catalog to add an XMP stream 5 with UTF-16 data.
    let mut utf_pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = [0usize; 6];
    let bodies = [
        (
            1usize,
            "<< /Type /Catalog /Pages 2 0 R /Metadata 5 0 R >>".to_owned(),
        ),
        (2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned()),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 64 64] >>".to_owned(),
        ),
        (4, info.to_owned()),
    ];
    for (id, body) in bodies {
        offsets[id] = utf_pdf.len();
        utf_pdf.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
    }
    offsets[5] = utf_pdf.len();
    utf_pdf.extend_from_slice(
        format!(
            "5 0 obj\n<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n",
            utf16.len()
        )
        .as_bytes(),
    );
    utf_pdf.extend_from_slice(&utf16);
    utf_pdf.extend_from_slice(b"\nendstream\nendobj\n");
    let xref = utf_pdf.len();
    utf_pdf.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets.iter().take(6).skip(1) {
        utf_pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    utf_pdf.extend_from_slice(
        format!("trailer\n<< /Size 6 /Root 1 0 R /Info 4 0 R >>\nstartxref\n{xref}\n%%EOF\n")
            .as_bytes(),
    );
    let out = metadata_write(
        &utf_pdf,
        &[PdfMetadataChange::set(TITLE, "unicode 中")],
        None,
    )
    .expect("utf16 xmp write");
    let doc =
        PdfDocument::open_memory(&out, &PdfOpenOptions::default(), None).expect("reopen utf16");
    let entries = doc.load_metadata(None).expect("utf16 metadata");
    assert_eq!(
        metadata_value(&entries, TITLE).as_deref(),
        Some("unicode 中")
    );
    assert_eq!(
        metadata_value(&entries, AUTHOR).as_deref(),
        Some("UTF16 author")
    );
}

#[test]
fn pdf_ocg_hierarchy_view_state_and_render_toggles() {
    let objects: Vec<(u32, &str)> = vec![
        (1, "<< /Type /Catalog /Pages 2 0 R /OCProperties 5 0 R >>"),
        (
            2,
            "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] /MediaBox [0 0 300 200] >>",
        ),
        (3, "<< /Type /Page /Parent 2 0 R >>"),
        (4, "<< /Type /Page /Parent 2 0 R >>"),
        (5, "<< /OCGs 6 0 R /D 7 0 R >>"),
        (
            6,
            "[10 0 R 11 0 R 12 0 R 13 0 R 14 0 R 10 0 R << /Type /OCG /Name (Direct) >>]",
        ),
        (
            7,
            "<< /BaseState /OFF /ON [10 0 R 11 0 R 12 0 R] /OFF 8 0 R /Locked [11 0 R 13 0 R] /Order [11 0 R 9 0 R [(Other) 13 0 R] 10 0 R] >>",
        ),
        (8, "[12 0 R]"),
        (9, "[(Details) 10 0 R [12 0 R]]"),
        (
            10,
            "<< /Type /OCG /Name <FEFF56FE5C42> /Intent [15 0 R /View] >>",
        ),
        (11, "<< /Type /OCG /Name (Plan) /Intent /Vi#65w >>"),
        (12, "<< /Type /OCG /Name 16 0 R >>"),
        (13, "<< /Type /OCG /Name (Caf\\351) /Intent [] >>"),
        (14, "<< /Type /OCG >>"),
        (15, "/Design"),
        (16, "<EFBBBF4D61726B73>"),
    ];
    let pdf = build_pdf(&objects);
    let items = read_ocgs(&pdf, None).expect("read ocg");
    assert_eq!(items.len(), 6);
    assert_eq!(items[0].object_number, 11);
    assert_eq!(items[0].parent, None);
    assert!(items[0].visible && items[0].locked);
    assert_eq!(items[0].name.as_deref(), Some("Plan"));
    assert_eq!(items[0].intent.as_deref(), Some("View"));
    assert_eq!(items[1].object_number, 10);
    assert_eq!(items[1].parent, Some(0));
    assert!(items[1].visible && !items[1].locked);
    assert_eq!(items[1].name.as_deref(), Some("图层"));
    assert_eq!(items[1].intent.as_deref(), Some("Design"));
    assert_eq!(items[2].object_number, 12);
    assert_eq!(items[2].parent, Some(1));
    assert!(!items[2].visible && !items[2].locked);
    assert_eq!(items[2].name.as_deref(), Some("Marks"));
    assert_eq!(items[2].intent, None);
    assert_eq!(items[3].object_number, 13);
    assert_eq!(items[3].parent, None);
    assert!(!items[3].visible && items[3].locked);
    assert_eq!(items[3].name.as_deref(), Some("Café"));
    assert_eq!(items[3].intent, None);
    assert_eq!(items[4].object_number, 14);
    assert_eq!(items[4].parent, None);
    assert!(!items[4].visible && !items[4].locked);
    assert_eq!(items[4].name, None);
    assert_eq!(items[5].object_number, 0);
    assert_eq!(items[5].parent, None);
    assert_eq!(items[5].name.as_deref(), Some("Direct"));

    // Cycle limit.
    let cyclic = build_pdf(&[
        (
            1,
            "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] /D << /Order 6 0 R >> >> >>",
        ),
        (2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>"),
        (3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>"),
        (5, "<< /Type /OCG /Name (Layer) >>"),
        (6, "[5 0 R [5 0 R]]"),
    ]);
    assert_eq!(
        read_ocgs(&cyclic, None).expect_err("cycle").status,
        exreader_core::error::Status::Limit
    );

    // View state with radio groups and OCMD visibility expression.
    let view_pdf = build_pdf(&[
        (
            1,
            "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R 7 0 R 8 0 R] /D << /BaseState /OFF /ON [5 0 R 8 0 R] /Locked [8 0 R] /RBGroups [9 0 R [7 0 R 8 0 R]] >> >> >>",
        ),
        (
            2,
            "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] /MediaBox [0 0 300 200] >>",
        ),
        (3, "<< /Type /Page /Parent 2 0 R >>"),
        (4, "<< /Type /Page /Parent 2 0 R /Annots [10 0 R 11 0 R] >>"),
        (5, "<< /Type /OCG /Name (Map) >>"),
        (6, "<< /Type /OCG /Name (Map) >>"),
        (7, "<< /Type /OCG /Name (Map) >>"),
        (8, "<< /Type /OCG /Name (Map) >>"),
        (9, "[5 0 R 6 0 R 7 0 R]"),
        (
            10,
            "<< /Subtype /Link /Rect [0 0 16 16] /NM (A) /OC 5 0 R >>",
        ),
        (
            11,
            "<< /Subtype /Link /Rect [16 0 32 16] /NM (B) /OC 12 0 R >>",
        ),
        (
            12,
            "<< /Type /OCMD /VE [/And 6 0 R [/Not 5 0 R]] /P /AllOn /OCGs 5 0 R >>",
        ),
    ]);
    let doc = PdfDocument::open_memory(&view_pdf, &PdfOpenOptions::default(), None)
        .expect("open ocg view");
    let items = doc.ocgs(None).expect("document ocgs");
    assert_eq!(items.len(), 4);
    assert!(items.iter().find(|i| i.object_number == 5).unwrap().visible);
    assert!(!items.iter().find(|i| i.object_number == 6).unwrap().visible);
    assert!(doc.layer_visibility(5).expect("get 5"));
    assert_eq!(
        doc.layer_visibility(90).expect_err("unknown").status,
        exreader_core::error::Status::Argument
    );
    let annots = doc.load_annotations(1, None).expect("annots initial");
    assert_eq!(annots.len(), 1);
    assert_eq!(annots[0].id, "A");
    doc.set_layer_visibility(6, 1, None).expect("show 6");
    assert!(!doc.layer_visibility(5).expect("get 5 hidden"));
    assert!(doc.layer_visibility(6).expect("get 6"));
    let annots = doc.load_annotations(1, None).expect("annots switched");
    assert_eq!(annots.len(), 1);
    assert_eq!(annots[0].id, "B");
    assert_eq!(
        doc.set_layer_visibility(7, 1, None)
            .expect_err("locked peer")
            .status,
        exreader_core::error::Status::Argument
    );
    doc.set_layer_visibility(6, 0, None).expect("hide 6");
    let annots = doc.load_annotations(1, None).expect("annots hidden");
    assert_eq!(annots.len(), 0);
    doc.set_layer_visibility(5, -1, None).expect("restore 5");
    assert!(doc.layer_visibility(5).expect("get restored"));
    let annots = doc.load_annotations(1, None).expect("annots restored");
    assert_eq!(annots.len(), 1);
    assert_eq!(annots[0].id, "A");

    // Rendering toggles optional-content page content.
    let content = "q 1 0 0 rg /OC /Layer BDC 8 8 40 40 re f EMC Q\n";
    let body = format!(
        "<< /Length {} >>\nstream\n{}endstream",
        content.len(),
        content
    );
    let render_pdf = build_pdf(&[
        (
            1,
            "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] /D << /BaseState /OFF >> >> >>",
        ),
        (2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>"),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 64 64] /Resources << /Properties << /Layer 5 0 R >> >> /Contents 4 0 R >>",
        ),
        (4, &body),
        (5, "<< /Type /OCG /Name (Red) >>"),
    ]);
    let doc = PdfDocument::open_memory(&render_pdf, &PdfOpenOptions::default(), None)
        .expect("open ocg render");
    let hidden = doc
        .render(
            0,
            1.0,
            &exreader_core::fixed::RenderOptions::default(),
            None,
        )
        .expect("render hidden");
    assert_eq!(hidden.pixel_rgba(20, 44).map(|p| p[0]), Some(255));
    assert_eq!(hidden.pixel_rgba(20, 44).map(|p| p[1]), Some(255));
    doc.set_layer_visibility(5, 1, None).expect("show layer");
    let shown = doc
        .render(
            0,
            1.0,
            &exreader_core::fixed::RenderOptions::default(),
            None,
        )
        .expect("render shown");
    let pixel = shown.pixel_rgba(20, 44).expect("red pixel");
    assert!(
        pixel[0] > 200 && pixel[1] < 80 && pixel[2] < 80,
        "{pixel:?}"
    );
    let tile = doc
        .render_tile(
            0,
            1.0,
            exreader_core::fixed::TileRect {
                x: 16,
                y: 40,
                width: 8,
                height: 8,
            },
            &exreader_core::fixed::RenderOptions::default(),
            None,
        )
        .expect("render tile shown");
    let pixel = tile.pixel_rgba(4, 4).expect("tile pixel");
    assert!(
        pixel[0] > 200 && pixel[1] < 80 && pixel[2] < 80,
        "{pixel:?}"
    );
}

fn form_fixture() -> Vec<u8> {
    let mut objects: Vec<(u32, String)> = vec![
        (
            1,
            "<< /Type /Catalog /Pages 2 0 R /AcroForm 5 0 R >>".to_owned(),
        ),
        (
            2,
            "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] /MediaBox [0 0 120 80] >>".to_owned(),
        ),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /Annots [100 0 R 21 0 R 44 0 R 48 0 R 50 0 R 51 0 R 52 0 R 53 0 R 54 0 R 55 0 R 60 0 R 61 0 R 62 0 R 63 0 R 64 0 R 65 0 R] >>".to_owned(),
        ),
        (
            4,
            "<< /Type /Page /Parent 2 0 R /Annots [101 0 R 102 0 R 103 0 R] >>".to_owned(),
        ),
        (
            5,
            "<< /Fields [6 0 R 44 0 R 46 0 R 48 0 R 50 0 R 51 0 R 52 0 R 53 0 R 54 0 R 55 0 R 60 0 R 61 0 R 62 0 R 63 0 R 64 0 R 65 0 R] /NeedAppearances true /DA (/Helv 10 Tf 0 g) /Q 1 >>".to_owned(),
        ),
        (
            6,
            "<< /T (person) /FT /Tx /Ff 0 /MaxLen 12 /V (inherited) /DV (default) /DA (/Helv 10 Tf 0 g) /Q 1 /Kids [20 0 R 21 0 R] >>".to_owned(),
        ),
        (
            7,
            "<< /Type /XObject /Subtype /Form /BBox [0 0 100 20] /Length 0 >>\nstream\nendstream".to_owned(),
        ),
        (
            20,
            "<< /Parent 6 0 R /T (text00) /Kids [100 0 R 101 0 R] >>".to_owned(),
        ),
        (
            21,
            "<< /Parent 6 0 R /T (text01) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] >>".to_owned(),
        ),
        (
            100,
            "<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [10 10 110 30] >>".to_owned(),
        ),
        (
            101,
            "<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [10 40 110 60] >>".to_owned(),
        ),
        (
            44,
            "<< /FT /Btn /T (check0) /Type /Annot /Subtype /Widget /Rect [10 35 30 55] /V /Off /AP << /N << /Off 7 0 R /Yes 7 0 R >> >> >>".to_owned(),
        ),
        (
            46,
            "<< /FT /Btn /Ff 32768 /T (radio0) /Kids [102 0 R 103 0 R] /V /Off >>".to_owned(),
        ),
        (
            102,
            "<< /Type /Annot /Subtype /Widget /Parent 46 0 R /Rect [10 40 110 60] /AP << /N << /Off 7 0 R /Blue 7 0 R >> >> >>".to_owned(),
        ),
        (
            103,
            "<< /Type /Annot /Subtype /Widget /Parent 46 0 R /Rect [10 40 110 60] /AP << /N << /Off 7 0 R /Red 7 0 R >> >> >>".to_owned(),
        ),
        (
            48,
            "<< /FT /Ch /T (choice0) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] /Opt [(A) [(B) (V)]] /V (A) >>".to_owned(),
        ),
        (
            50,
            "<< /FT /Ch /Ff 2097152 /T (choiceMulti) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] /Opt [(A) (B) (C)] /V [(A)] >>".to_owned(),
        ),
        (
            51,
            "<< /FT /Ch /Ff 131072 /T (combo) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] /Opt [(A) (B)] /V (A) >>".to_owned(),
        ),
        (
            52,
            "<< /FT /Ch /Ff 393216 /T (editable) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] /Opt [(A) (Alpha) (B)] /V (A) >>".to_owned(),
        ),
        (
            53,
            "<< /FT /Ch /T (clear) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] /Opt [(A) (B)] /V (A) >>".to_owned(),
        ),
        (
            54,
            "<< /FT /Sig /T (signature) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] >>".to_owned(),
        ),
        (
            55,
            "<< /FT /Btn /Ff 65536 /T (push) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] >>".to_owned(),
        ),
        (
            60,
            "<< /FT /Tx /Ff 4096 /T (notes) /Type /Annot /Subtype /Widget /Rect [10 10 50 70] >>".to_owned(),
        ),
        (
            61,
            "<< /FT /Tx /Ff 16777216 /MaxLen 5 /T (comb) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] >>".to_owned(),
        ),
        (
            62,
            "<< /FT /Tx /T (unicode) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] >>".to_owned(),
        ),
        (
            63,
            "<< /FT /Tx /Ff 1 /T (readonly) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] /V (locked) >>".to_owned(),
        ),
        (
            64,
            "<< /FT /Tx /Ff 2 /T (required) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] >>".to_owned(),
        ),
        (
            65,
            "<< /FT /Tx /T (rotated) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] /MK << /R 90 >> >>".to_owned(),
        ),
    ];
    let owned: Vec<(u32, &str)> = objects
        .iter_mut()
        .map(|(id, body)| (*id, body.as_str()))
        .collect();
    build_pdf(&owned)
}

fn form_value(fields: &[exreader_pdf::PdfFormField], name: &str) -> Vec<String> {
    fields
        .iter()
        .find(|field| field.name == name)
        .map(|field| field.values.clone())
        .unwrap_or_default()
}

#[test]
fn pdf_forms_read_write_extended_unicode_and_errors() {
    let input = form_fixture();
    let fields = read_forms(&input, None, None).expect("read forms");
    assert_eq!(fields.len(), 17);
    let text00 = fields
        .iter()
        .find(|f| f.name == "person.text00")
        .expect("text00");
    assert_eq!(text00.kind, PdfFieldKind::Text);
    assert_eq!(text00.max_length, 12);
    assert_eq!(text00.values, vec!["inherited"]);
    assert_eq!(text00.default_values, vec!["default"]);
    assert_eq!(text00.widgets.len(), 2);
    assert_eq!(text00.widgets[0].page, Some(0));
    assert_eq!(text00.widgets[1].page, Some(1));
    assert_eq!(text00.widgets[0].bounds, [10.0, 10.0, 110.0, 30.0]);
    let signature = fields.iter().find(|f| f.name == "signature").unwrap();
    assert_eq!(signature.kind, PdfFieldKind::Signature);
    assert_ne!(signature.issues & PDF_FORM_UNSUPPORTED, 0);
    let push = fields.iter().find(|f| f.name == "push").unwrap();
    assert_eq!(push.kind, PdfFieldKind::PushButton);
    let choice = fields.iter().find(|f| f.name == "choice0").unwrap();
    assert_eq!(choice.options.len(), 2);
    assert_eq!(choice.options[1].label, "V");
    assert_eq!(choice.options[1].value, "B");
    let radio = fields.iter().find(|f| f.name == "radio0").unwrap();
    assert_eq!(radio.widgets.len(), 2);
    assert_eq!(radio.widgets[0].on_state.as_deref(), Some("Blue"));
    assert_eq!(radio.widgets[1].on_state.as_deref(), Some("Red"));
    // No-change write returns an independent copy.
    let copy = write_forms(&input, &[], None, None).expect("noop write");
    assert_eq!(copy, input);

    let changes = vec![
        PdfFormChange::single("person.text01", "AVA"),
        PdfFormChange::single("check0", "Yes"),
        PdfFormChange::single("radio0", "Blue"),
        PdfFormChange::single("choice0", "B"),
        PdfFormChange {
            name: "choiceMulti".to_owned(),
            values: vec!["A".to_owned(), "B".to_owned()],
        },
        PdfFormChange::single("combo", "B"),
        PdfFormChange::single("editable", "Coast"),
        PdfFormChange::single("notes", "one two three"),
        PdfFormChange::single("comb", "AB"),
        PdfFormChange::single("person.text00", "ABC"),
    ];
    let written = write_forms_extended(&input, &changes, None, None).expect("write extended form");
    assert!(written.starts_with(&input));
    let revision = String::from_utf8_lossy(&written[input.len()..]);
    assert!(revision.contains("/NeedAppearances true"));
    assert!(revision.contains("q 1 0 0 1 "));
    assert!(revision.contains("cm\n"));
    let reopened = read_forms(&written, None, None).expect("reopen form");
    assert_eq!(form_value(&reopened, "person.text01"), vec!["AVA"]);
    assert_eq!(form_value(&reopened, "check0"), vec!["Yes"]);
    assert_eq!(form_value(&reopened, "radio0"), vec!["Blue"]);
    assert_eq!(form_value(&reopened, "choice0"), vec!["B"]);
    assert_eq!(form_value(&reopened, "choiceMulti"), vec!["A", "B"]);
    assert_eq!(form_value(&reopened, "combo"), vec!["B"]);
    assert_eq!(form_value(&reopened, "editable"), vec!["Coast"]);
    assert_eq!(form_value(&reopened, "clear"), vec!["A"]);
    assert_eq!(form_value(&reopened, "notes"), vec!["one two three"]);
    assert_eq!(form_value(&reopened, "comb"), vec!["AB"]);
    assert_eq!(form_value(&reopened, "person.text00"), vec!["ABC"]);
    // Radio appearance states are synchronized across both widgets.
    let doc = PdfDocument::open_memory(&written, &PdfOpenOptions::default(), None)
        .expect("reopen edited form");
    let bitmap = doc
        .render(
            0,
            1.0,
            &exreader_core::fixed::RenderOptions::default(),
            None,
        )
        .expect("render form page");
    let dark = (25..45)
        .flat_map(|y| (10..30).map(move |x| (x, y)))
        .filter(|&(x, y)| bitmap.pixel_rgba(x, y).is_some_and(|p| p[0] < 100))
        .count();
    assert!(dark > 0, "expected checkbox appearance ink");

    // Wrap row counts: 40pt wide widget wraps "one two three" into 3 rows.
    let wrap = write_forms_extended(
        &input,
        &[PdfFormChange::single("notes", "one two three")],
        None,
        None,
    )
    .expect("wrap write");
    let wrap_rev = String::from_utf8_lossy(&wrap[input.len()..]);
    assert_eq!(wrap_rev.matches("q 1 0 0 1 ").count(), 3);

    // Required / readonly / MaxLen / option / control validation.
    assert_eq!(
        write_forms_extended(&input, &[PdfFormChange::single("required", "")], None, None)
            .unwrap_err()
            .status,
        exreader_core::error::Status::Argument
    );
    assert_eq!(
        write_forms_extended(
            &input,
            &[PdfFormChange::single("readonly", "x")],
            None,
            None
        )
        .unwrap_err()
        .status,
        exreader_core::error::Status::Argument
    );
    assert_eq!(
        write_forms_extended(
            &input,
            &[PdfFormChange::single("person.text00", "abcdefghijklm")],
            None,
            None
        )
        .unwrap_err()
        .status,
        exreader_core::error::Status::Argument
    );
    assert_eq!(
        write_forms_extended(
            &input,
            &[PdfFormChange::single("choice0", "absent")],
            None,
            None
        )
        .unwrap_err()
        .status,
        exreader_core::error::Status::Argument
    );
    assert_eq!(
        write_forms_extended(
            &input,
            &[PdfFormChange::single("check0", "absent")],
            None,
            None
        )
        .unwrap_err()
        .status,
        exreader_core::error::Status::Argument
    );
    assert_eq!(
        write_forms_extended(
            &input,
            &[PdfFormChange::single("person.text00", "bad\u{1}")],
            None,
            None
        )
        .unwrap_err()
        .status,
        exreader_core::error::Status::Argument
    );
    assert_eq!(
        write_forms_extended(
            &input,
            &[
                PdfFormChange::single("person.text00", "A"),
                PdfFormChange::single("person.text00", "B"),
            ],
            None,
            None
        )
        .unwrap_err()
        .status,
        exreader_core::error::Status::Argument
    );
    assert_eq!(
        write_forms(&input, &[PdfFormChange::single("notes", "x")], None, None)
            .unwrap_err()
            .status,
        exreader_core::error::Status::Unsupported
    );
    assert_eq!(
        write_forms(&input, &[PdfFormChange::single("comb", "AB")], None, None)
            .unwrap_err()
            .status,
        exreader_core::error::Status::Unsupported
    );
    assert_eq!(
        write_forms(
            &input,
            &[PdfFormChange::single("editable", "x")],
            None,
            None
        )
        .unwrap_err()
        .status,
        exreader_core::error::Status::Unsupported
    );
    assert_eq!(
        write_forms(
            &input,
            &[PdfFormChange::single("signature", "A")],
            None,
            None
        )
        .unwrap_err()
        .status,
        exreader_core::error::Status::Unsupported
    );
    assert_eq!(
        write_forms(&input, &[PdfFormChange::single("push", "A")], None, None)
            .unwrap_err()
            .status,
        exreader_core::error::Status::Unsupported
    );
    assert_eq!(
        write_forms(&input, &[PdfFormChange::single("rotated", "A")], None, None)
            .unwrap_err()
            .status,
        exreader_core::error::Status::Unsupported
    );
    assert_eq!(
        write_forms(&input, &[PdfFormChange::single("missing", "A")], None, None)
            .unwrap_err()
            .status,
        exreader_core::error::Status::Argument
    );
    // Choice edit clears or selects known options.
    let edited_option = write_forms_extended(
        &input,
        &[PdfFormChange::single("editable", "B")],
        None,
        None,
    )
    .expect("editable option");
    let option_reopen = read_forms(&edited_option, None, None).expect("editable reopen");
    assert_eq!(form_value(&option_reopen, "editable"), vec!["B"]);
    let cleared_choice =
        write_forms_extended(&input, &[PdfFormChange::single("editable", "")], None, None);
    if let Ok(cleared) = cleared_choice {
        let reopened = read_forms(&cleared, None, None).expect("cleared reopen");
        assert_eq!(form_value(&reopened, "editable"), vec![""]);
    }
    // Action fields are rejected by base writes.
    let action_pdf = build_pdf(&[
        (
            1,
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>",
        ),
        (2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>"),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 80] /Annots [4 0 R] >>",
        ),
        (
            4,
            "<< /FT /Tx /T (f) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] /AA << /K << /S /JavaScript /JS (x) >> >> >>",
        ),
    ]);
    assert_eq!(
        write_forms(&action_pdf, &[PdfFormChange::single("f", "A")], None, None)
            .unwrap_err()
            .status,
        exreader_core::error::Status::Unsupported
    );
    // Permission constraints reject writes, but a zero-change copy still succeeds.
    let perms_pdf = build_pdf(&[
        (
            1,
            "<< /Type /Catalog /Pages 2 0 R /Perms << /DocMDP 5 0 R >> /AcroForm << /Fields [4 0 R] >> >>",
        ),
        (2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>"),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 80] /Annots [4 0 R] >>",
        ),
        (
            4,
            "<< /FT /Tx /T (f) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] >>",
        ),
        (5, "<< /Type /Sig >>"),
    ]);
    assert_eq!(
        write_forms(&perms_pdf, &[PdfFormChange::single("f", "A")], None, None)
            .unwrap_err()
            .status,
        exreader_core::error::Status::Format
    );
    assert_eq!(
        write_forms(&perms_pdf, &[], None, None).expect("noop perms"),
        perms_pdf
    );
    // Unicode outline appearance using a repository font fixture.
    let font = PdfFormFont::open(fixtures_dir().join("fonts").join("fallback.ttf"))
        .expect("open fallback font");
    let options = PdfFormWriteOptions {
        font: Some(font.clone()),
    };
    let unicode_value = "甲乙😀";
    let unicode_out = write_forms_extended(
        &input,
        &[PdfFormChange::single("unicode", unicode_value)],
        Some(&options),
        None,
    )
    .expect("unicode form write");
    let unicode_rev = String::from_utf8_lossy(&unicode_out[input.len()..]);
    assert!(unicode_rev.contains(" cm\n"));
    assert!(unicode_rev.contains("f\n"));
    let reopened = read_forms(&unicode_out, None, None).expect("unicode reopen");
    assert_eq!(form_value(&reopened, "unicode"), vec![unicode_value]);
    let doc = PdfDocument::open_memory(&unicode_out, &PdfOpenOptions::default(), None)
        .expect("open unicode form");
    let bitmap = doc
        .render(
            0,
            1.0,
            &exreader_core::fixed::RenderOptions::default(),
            None,
        )
        .expect("render unicode form");
    let ink = bitmap
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[0] < 200)
        .count();
    assert!(ink > 0);
    assert_eq!(
        write_forms(
            &input,
            &[PdfFormChange::single("unicode", "中")],
            Some(&options),
            None
        )
        .unwrap_err()
        .status,
        exreader_core::error::Status::Unsupported
    );
    assert_eq!(
        write_forms(
            &input,
            &[PdfFormChange::single("unicode", "A \u{05d0}")],
            Some(&options),
            None
        )
        .unwrap_err()
        .status,
        exreader_core::error::Status::Unsupported
    );
    let bitmap_font =
        PdfFormFont::open(fixtures_dir().join("fonts").join("cbdt.ttf")).expect("open bitmap font");
    let bitmap_options = PdfFormWriteOptions {
        font: Some(bitmap_font),
    };
    assert_eq!(
        write_forms(
            &input,
            &[PdfFormChange::single("unicode", "A")],
            Some(&bitmap_options),
            None
        )
        .unwrap_err()
        .status,
        exreader_core::error::Status::Unsupported
    );
    // Cancellation.
    let cancelled = std::sync::atomic::AtomicBool::new(true);
    let cancel_cb = || cancelled.load(std::sync::atomic::Ordering::Relaxed);
    let control = exreader_core::error::Control::with_cancel(&cancel_cb);
    assert_eq!(
        write_forms(
            &input,
            &[PdfFormChange::single("person.text01", "A")],
            None,
            Some(&control)
        )
        .unwrap_err()
        .status,
        exreader_core::error::Status::Cancelled
    );
    let _ = PDF_FORM_ACTIONS;
}

fn stream_body(dict_extra: &str, data: &str) -> String {
    let extra = if dict_extra.is_empty() {
        String::new()
    } else {
        format!(" {dict_extra}")
    };
    format!(
        "<< /Length {}{extra} >>\nstream\n{data}\nendstream",
        data.len()
    )
}

fn calculator_pdf(op: &str, order: &str, source: &str, trailing: &str, extra: &str) -> Vec<u8> {
    let script =
        format!(" AFSimple_Calculate(\"{op}\", new Array(\"{source}\", \"cost\"));\n{trailing}");
    calculator_script(&script, order, extra)
}

fn calculator_script(script: &str, order: &str, extra: &str) -> Vec<u8> {
    let stream = stream_body("", script);
    let objects = vec![
        (
            1,
            "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>".to_owned(),
        ),
        (2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned()),
        (
            3,
            "<< /Type /Page /MediaBox [0 0 400 100] /Parent 2 0 R /Annots [5 0 R 6 0 R 7 0 R 8 0 R] >>".to_owned(),
        ),
        (
            4,
            format!(
                "<< /Fields [5 0 R 6 0 R 7 0 R 8 0 R] /CO [{order}] {extra} >>"
            ),
        ),
        (
            5,
            "<< /T (quantity) /FT /Tx /V (3) /Subtype /Widget /Rect [5 5 90 35] /AA << /V << /S /JavaScript /JS (AFRange_Validate\\(true,0,true,100\\);) >> >> >>".to_owned(),
        ),
        (
            6,
            "<< /T (cost) /FT /Tx /V (2.5) /Subtype /Widget /Rect [105 5 190 35] >>".to_owned(),
        ),
        (
            7,
            "<< /T (total) /FT /Tx /Ff 1 /V (0) /Subtype /Widget /Rect [205 5 290 35] /AA << /C << /S /JavaScript /JS 9 0 R >> >> >>".to_owned(),
        ),
        (
            8,
            "<< /T (invoice) /FT /Tx /V (0) /Subtype /Widget /Rect [305 5 390 35] /AA << /C << /S /JavaScript /JS (AFSimple_Calculate\\('SUM',['total','cost']\\);) >> >> >>".to_owned(),
        ),
        (9, stream),
    ];
    let refs: Vec<(u32, &str)> = objects
        .iter()
        .map(|(id, body)| (*id, body.as_str()))
        .collect();
    build_pdf(&refs)
}

#[test]
fn pdf_form_event_expression_obeys_calculation_order_and_limits() {
    use exreader_core::error::Status;
    let changes = [PdfFormChange::single("quantity", "4")];
    let evaluate = |script: &str| {
        let pdf = calculator_script(script, "7 0 R 8 0 R", "");
        write_forms_calculated(&pdf, &changes, None, None)
    };
    for (expression, total, invoice) in [
        (
            "this.getField('quantity').value * this.getField(\"cost\").value",
            "10",
            "12.5",
        ),
        (
            "Math.round(Number(this.getField('cost').value) * (4 + 1))",
            "13",
            "15.5",
        ),
        (
            "Math.max(-1, Math.min(4, 9), Math.abs(-3)) + 3 * 2",
            "10",
            "12.5",
        ),
        ("20 / 5 / 2 - Math.round(-2.5)", "4", "6.5"),
    ] {
        let output = evaluate(&format!("event.value = {expression};")).unwrap();
        let fields = read_forms(&output, None, None).unwrap();
        assert_eq!(fields[2].values, [total]);
        assert_eq!(fields[3].values, [invoice]);
    }
    for (script, expected) in [
        ("event.value = this.getField('total').value", Status::Format),
        (
            "event.value = this.getField('missing').value",
            Status::Format,
        ),
        ("event.value = 1 / 0;", Status::Argument),
        ("event.value = 1; event.value = 2;", Status::Unsupported),
        (
            "event.value = this.getField('cost').value++;",
            Status::Unsupported,
        ),
        ("event.value = app.alert('x');", Status::Unsupported),
        ("event.value = Math.random();", Status::Unsupported),
        ("event.value = 1000000000 * 1000000000;", Status::Limit),
    ] {
        assert_eq!(evaluate(script).unwrap_err().status, expected, "{script}");
    }
    for body in [
        format!("{}1{}", "(".repeat(40), ")".repeat(40)),
        "1+".repeat(4096) + "1",
    ] {
        assert_eq!(
            evaluate(&format!("event.value={body}")).unwrap_err().status,
            Status::Limit
        );
    }
}

#[test]
fn pdf_form_calculations_ranges_and_errors() {
    let order = "7 0 R 8 0 R";
    let ops = ["SUM", "AVG", "PRD", "MIN", "MAX"];
    let results = ["6.5", "3.25", "10", "2.5", "4"];
    let invoices = ["9", "5.75", "12.5", "5", "6.5"];
    for i in 0..5 {
        let pdf = calculator_pdf(ops[i], order, "quantity", "", "");
        let changes = [
            PdfFormChange::single("quantity", "4"),
            PdfFormChange::single("cost", "2.5"),
        ];
        let output = write_forms_calculated(&pdf, &changes, None, None)
            .unwrap_or_else(|error| panic!("{}: {error}", ops[i]));
        assert!(output.starts_with(&pdf));
        let revision = String::from_utf8_lossy(&output[pdf.len()..]);
        assert!(revision.contains("/AP << /N "));
        if results[i] == "10" {
            assert!(revision.contains("<3130> Tj ET"));
        }
        let fields = read_forms(&output, None, None).expect("reopen calculated");
        assert_eq!(fields.len(), 4);
        assert_eq!(fields[0].values, vec!["4"]);
        assert_eq!(fields[1].values, vec!["2.5"]);
        assert_eq!(fields[2].values, vec![results[i]]);
        assert_eq!(fields[3].values, vec![invoices[i]]);
        assert_eq!(fields[2].flags, 1);
        assert_ne!(fields[2].issues & PDF_FORM_ACTIONS, 0);
    }
    let sum = calculator_pdf("SUM", order, "quantity", "", "");
    let cases = [
        ("0.1", "0.2", "0.3", "0.5"),
        ("0", "-0.0000005", "0", "0"),
        ("100", "2", "102", "104"),
    ];
    for (quantity, cost, total, invoice) in cases {
        let changes = [
            PdfFormChange::single("quantity", quantity),
            PdfFormChange::single("cost", cost),
        ];
        let output = write_forms_calculated(&sum, &changes, None, None).expect("calc case");
        let fields = read_forms(&output, None, None).expect("calc read");
        assert_eq!(fields[2].values, vec![total]);
        assert_eq!(fields[3].values, vec![invoice]);
    }
    for (quantity, cost) in [("101", "1"), ("-1", "1"), ("1", "no number")] {
        let changes = [
            PdfFormChange::single("quantity", quantity),
            PdfFormChange::single("cost", cost),
        ];
        assert_eq!(
            write_forms_calculated(&sum, &changes, None, None)
                .expect_err("range error")
                .status,
            exreader_core::error::Status::Argument
        );
    }
    let single = [PdfFormChange::single("quantity", "5")];
    assert_eq!(
        write_forms(&sum, &single, None, None)
            .expect_err("actions base")
            .status,
        exreader_core::error::Status::Unsupported
    );
    let cancelled = std::sync::atomic::AtomicBool::new(true);
    let cb = || cancelled.load(std::sync::atomic::Ordering::Relaxed);
    let control = exreader_core::error::Control::with_cancel(&cb);
    assert_eq!(
        write_forms_calculated(&sum, &single, None, Some(&control))
            .expect_err("cancel")
            .status,
        exreader_core::error::Status::Cancelled
    );
    for target in ["invoice", "total"] {
        assert_eq!(
            write_forms_calculated(&sum, &[PdfFormChange::single(target, "5")], None, None)
                .expect_err("readonly target")
                .status,
            exreader_core::error::Status::Argument
        );
    }
    for bad_order in ["", "7 0 R", "8 0 R 7 0 R", "7 0 R 7 0 R", "5 0 R 8 0 R"] {
        let bad = calculator_pdf("PRD", bad_order, "quantity", "", "");
        let changes = [
            PdfFormChange::single("quantity", "4"),
            PdfFormChange::single("cost", "2"),
        ];
        assert_eq!(
            write_forms_calculated(&bad, &changes, None, None)
                .expect_err("order")
                .status,
            exreader_core::error::Status::Format,
            "{bad_order}"
        );
    }
    for (op, source, trailing, extra, expected) in [
        ("SUM", "total", "", "", exreader_core::error::Status::Format),
        (
            "SUM",
            "missing",
            "",
            "",
            exreader_core::error::Status::Format,
        ),
        (
            "SUM",
            "quantity",
            "event.value=7;",
            "",
            exreader_core::error::Status::Unsupported,
        ),
        (
            "DIV",
            "quantity",
            "",
            "",
            exreader_core::error::Status::Unsupported,
        ),
        (
            "SUM",
            "quantity",
            "",
            "/SigFlags 3",
            exreader_core::error::Status::Unsupported,
        ),
    ] {
        let bad = calculator_pdf(op, order, source, trailing, extra);
        let changes = [
            PdfFormChange::single("quantity", "4"),
            PdfFormChange::single("cost", "2"),
        ];
        assert_eq!(
            write_forms_calculated(&bad, &changes, None, None)
                .expect_err("script")
                .status,
            expected,
            "{op}/{source}/{trailing}"
        );
    }
}

const DATASET_START: &str =
    "<xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data>";
const DATASET_END: &str = "</xfa:data></xfa:datasets>";
const DATASET_RECORD: &str = "<order><item><amount>4&amp;6</amount></item><item><amount currency='USD' /></item><heading xfa:dataNode='dataGroup'/><a.b>Note</a.b><flag>yes<!--keep--></flag></order>";

fn datasets_xml(record: &str) -> String {
    format!("{DATASET_START}{record}{DATASET_END}")
}

fn xdp_xml(record: &str) -> String {
    format!(
        "<xdp:xdp xmlns:xdp='http://ns.adobe.com/xdp/'><template keep='yes'/>{DATASET_START}{record}{DATASET_END}</xdp:xdp>"
    )
}

fn datasets_pdf(xml: &str, array: u32, catalog_extra: &str) -> Vec<u8> {
    let catalog = if array == 0 {
        format!("<< /Type /Catalog /Pages 2 0 R /AcroForm << /XFA 5 0 R >> {catalog_extra} >>")
    } else {
        format!("<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R {catalog_extra} >>")
    };
    let mut objects: Vec<(u32, String)> = vec![
        (1, catalog),
        (2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned()),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 140 50] /Annots [8 0 R] >>".to_owned(),
        ),
        (
            5,
            stream_body("/Type /EmbeddedFile /Extension (preserve)", xml),
        ),
    ];
    if array != 0 {
        let fields = if array >= 3 { "7 0 R" } else { "" };
        let duplicate = if array == 2 { " (datasets) 5 0 R" } else { "" };
        objects.push((
            4,
            format!("<< /Fields [{fields}] /XFA [(template) 6 0 R (datasets) 5 0 R{duplicate}] >>"),
        ));
        objects.push((6, stream_body("", "<template/>")));
    }
    if array >= 3 {
        objects.push((7, "<< /T (order[0]) /Kids [8 0 R] >>".to_owned()));
        objects.push((
            8,
            format!(
                "<< /Parent 7 0 R /T (amount[0]) /FT /Tx /Subtype /Widget /Rect [10 10 130 40] /V ({}) /Ff {} >>",
                if array == 4 { "old" } else { "12" },
                i32::from(array == 5)
            ),
        ));
    } else {
        objects.push((8, "<< /Subtype /Text /Rect [0 0 1 1] >>".to_owned()));
    }
    let refs: Vec<(u32, &str)> = objects
        .iter()
        .map(|(id, body)| (*id, body.as_str()))
        .collect();
    build_pdf(&refs)
}

#[test]
fn pdf_xfa_datasets_hybrid_validation_and_limits() {
    let first = "order[0].item[0].amount[0]";
    let second = "order[0].item[1].amount[0]";
    let value = "42 & <ok> \r\n中";
    for combined in [false, true] {
        let xml = if combined {
            xdp_xml(DATASET_RECORD)
        } else {
            datasets_xml(DATASET_RECORD)
        };
        let array = u32::from(!combined);
        let pdf = datasets_pdf(&xml, array, "");
        let items = read_xfa(&pdf, None).expect("xfa read");
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].key, first);
        assert_eq!(items[0].value, "4&6");
        assert_eq!(items[1].key, second);
        assert_eq!(items[1].value, "");
        assert_eq!(items[2].key, "order[0].a\\.b[0]");
        assert_eq!(items[3].value, "yes");
        let edits = [
            PdfFormChange::single(second, value),
            PdfFormChange::single(first, ""),
        ];
        let out = write_xfa(&pdf, &edits, None, None).expect("xfa write");
        assert!(out.starts_with(&pdf));
        let added = String::from_utf8_lossy(&out[pdf.len()..]);
        assert!(added.contains("<amount currency='USD' >42 &amp; &lt;ok&gt;"));
        assert!(added.contains("<flag>yes<!--keep--></flag>"));
        if combined {
            assert!(added.contains("<template keep='yes'/>"));
        } else {
            assert!(added.contains("6 0 R"));
        }
        assert!(added.contains("/Extension"));
        let reread = read_xfa(&out, None).expect("xfa reread");
        assert_eq!(reread.len(), 4);
        assert_eq!(reread[0].value, "");
        assert_eq!(reread[1].value, value);
        assert_eq!(
            write_xfa(
                &pdf,
                &[PdfFormChange::single("order[0].item[2].amount[0]", "new")],
                None,
                None
            )
            .expect_err("missing")
            .status,
            exreader_core::error::Status::Argument
        );
        assert_eq!(
            write_xfa(
                &pdf,
                &[PdfFormChange::single("order[0].flag[0]", "new")],
                None,
                None
            )
            .expect_err("opaque")
            .status,
            exreader_core::error::Status::Unsupported
        );
        let cancelled = std::sync::atomic::AtomicBool::new(true);
        let cb = || cancelled.load(std::sync::atomic::Ordering::Relaxed);
        let control = exreader_core::error::Control::with_cancel(&cb);
        assert_eq!(
            read_xfa(&pdf, Some(&control)).expect_err("cancel").status,
            exreader_core::error::Status::Cancelled
        );
        assert_eq!(
            write_xfa(&pdf, &[edits[0].clone(), edits[0].clone()], None, None)
                .expect_err("duplicate")
                .status,
            exreader_core::error::Status::Argument
        );
    }
    // Malformed, duplicate and deep dataset packets.
    let bad_dtd = datasets_pdf(
        &format!("<!DOCTYPE a>{DATASET_START}{DATASET_RECORD}{DATASET_END}"),
        1,
        "",
    );
    assert_eq!(
        read_xfa(&bad_dtd, None).expect_err("dtd").status,
        exreader_core::error::Status::Format
    );
    let bad_xml = datasets_pdf(&format!("{DATASET_START}<a></b>{DATASET_END}"), 1, "");
    assert_eq!(
        read_xfa(&bad_xml, None).expect_err("xml").status,
        exreader_core::error::Status::Format
    );
    let duplicate = datasets_pdf(&datasets_xml(DATASET_RECORD), 2, "");
    assert_eq!(
        read_xfa(&duplicate, None).expect_err("dup").status,
        exreader_core::error::Status::Format
    );
    let signed_xml = datasets_xml(
        "<order><flag xmlns:dsig=\"http://www.w3.org/2000/09/xmldsig#\"><dsig:Signature/></flag></order>",
    );
    let signed = datasets_pdf(&signed_xml, 1, "");
    assert_eq!(
        read_xfa(&signed, None).expect_err("signed xml").status,
        exreader_core::error::Status::Unsupported
    );
    assert_eq!(
        write_xfa(&signed, &[PdfFormChange::single(first, "new")], None, None)
            .expect_err("signed write")
            .status,
        exreader_core::error::Status::Unsupported
    );
    let mut deep = DATASET_START.to_owned();
    for _ in 0..64 {
        deep.push_str("<g>");
    }
    for _ in 0..64 {
        deep.push_str("</g>");
    }
    deep.push_str(DATASET_END);
    let deep_pdf = datasets_pdf(&deep, 1, "");
    assert_eq!(
        read_xfa(&deep_pdf, None).expect_err("deep").status,
        exreader_core::error::Status::Limit
    );
    let perms = datasets_pdf(
        &datasets_xml(DATASET_RECORD),
        1,
        "/Perms << /DocMDP 9 0 R >>",
    );
    assert_eq!(
        write_xfa(&perms, &[PdfFormChange::single(first, "new")], None, None)
            .expect_err("perms")
            .status,
        exreader_core::error::Status::Format
    );
    // Hybrid AcroForm widget synchronization.
    let hybrid_xml = datasets_xml("<order><amount>12</amount></order>");
    let hybrid = datasets_pdf(&hybrid_xml, 3, "");
    let name = "order[0].amount[0]";
    let edit = [PdfFormChange::single(name, "17")];
    assert_eq!(
        write_forms_extended(&hybrid, &edit, None, None)
            .expect_err("base refuses xfa")
            .status,
        exreader_core::error::Status::Unsupported
    );
    let out = write_xfa(&hybrid, &edit, None, None).expect("hybrid write");
    let fields = read_forms(&out, None, None).expect("hybrid fields");
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].values, vec!["17"]);
    assert!(String::from_utf8_lossy(&out).contains("<3137> Tj ET"));
    let items = read_xfa(&out, None).expect("hybrid xfa");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].key, name);
    assert_eq!(items[0].value, "17");
    let mismatched = datasets_pdf(&hybrid_xml, 4, "");
    assert_eq!(
        write_xfa(&mismatched, &edit, None, None)
            .expect_err("mismatch")
            .status,
        exreader_core::error::Status::Unsupported
    );
    let readonly = datasets_pdf(&hybrid_xml, 5, "");
    assert_eq!(
        write_xfa(&readonly, &edit, None, None)
            .expect_err("readonly")
            .status,
        exreader_core::error::Status::Argument
    );
}

const INVOICE_DATA: &str = concat!(
    "<xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data><order>",
    "<row><qty>2</qty><price>1.50</price><line>0</line></row>",
    "<row><qty>3</qty><price>4.50</price><line>0</line></row>",
    "<sum>0</sum><note>test</note><paid>N</paid></order></xfa:data></xfa:datasets>"
);

fn invoice_pdf(script: &str, extra: &str) -> Vec<u8> {
    let template = format!(
        "<template xmlns='http://www.xfa.org/schema/xfa-template/3.3/'>\
<subform name='order' layout='tb' w='3in'><pageSet><pageArea name='sheet'>\
<contentArea w='3in' h='48pt'/><field name='heading' x='4pt' y='1pt' w='12pt' h='2pt'>\
<bind match='none'/><event activity='ready' ref='$layout'><script contentType='application/x-javascript'>\
this.rawValue = xfa.layout.page(this);</script></event></field></pageArea></pageSet>\
<subform name='row' layout='row' h='24pt'><occur min='1' max='-1'/>\
<field name='qty' w='36pt' h='24pt'><ui><numericEdit/></ui><validate nullTest='error'/>\
<caption><value><text>Quantity</text></value></caption></field>\
<field name='price' w='1in' h='24pt'><ui><numericEdit/></ui></field>\
<field name='line' w='108pt' h='24pt'><ui><numericEdit/></ui>\
<calculate><script contentType='application/x-javascript'>this.rawValue = qty.rawValue * price.rawValue;\
</script></calculate></field></subform>\
<field name='sum' w='216pt' h='24pt'><ui><numericEdit/></ui><calculate><script>{script}</script></calculate></field>\
<field name='memo' w='216pt' h='24pt'><bind match='dataRef' ref='$record.note'/>\
<ui><textEdit multiLine='1'/></ui><value><text maxChars='4'/></value></field>\
<field name='paid' w='24pt' h='24pt'><ui><checkButton/></ui><items><text>Y</text><text>N</text></items></field>\
{extra}</subform></template>"
    );
    let refs = vec![
        (
            1,
            "<< /Type /Catalog /Pages 2 0 R /NeedsRendering true /AcroForm 4 0 R >>",
        ),
        (2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>"),
        (3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 216 48] >>"),
        (
            4,
            "<< /Fields [] /XFA [(template) 5 0 R (datasets) 6 0 R] >>",
        ),
    ];
    let mut objects: Vec<(u32, String)> = refs
        .into_iter()
        .map(|(id, body)| (id, body.to_owned()))
        .collect();
    objects.push((5, stream_body("", &template)));
    objects.push((6, stream_body("", INVOICE_DATA)));
    let refs: Vec<(u32, &str)> = objects
        .iter()
        .map(|(id, body)| (*id, body.as_str()))
        .collect();
    build_pdf(&refs)
}

#[test]
fn pdf_xfa_layout_preview_calculated_and_formula_states() {
    let qty = "order[0].row[1].qty[0]";
    let paid = "order[0].paid[0]";
    let note = "order[0].note[0]";
    let pdf = invoice_pdf(
        "Sum(row[*].line)",
        "<field name='internal' presence='hidden'><bind match='none'/></field>",
    );
    let fields = xfa_layout_read(&pdf, None).expect("layout read");
    assert_eq!(fields.len(), 13);
    assert_eq!(fields[0].caption.as_deref(), Some("Quantity"));
    assert_ne!(fields[0].flags & PDF_XFA_REQUIRED, 0);
    assert_eq!(fields[0].kind, PdfXfaKind::Numeric);
    assert_eq!(fields[3].path.as_deref(), Some(qty));
    assert_eq!(fields[3].bounds[1], 24.0);
    assert_eq!(fields[5].bounds[0], 108.0);
    assert_eq!(fields[5].value.as_deref(), Some("13.5"));
    assert_eq!(fields[6].page, 1);
    assert_eq!(fields[6].bounds[1], 0.0);
    assert_eq!(fields[6].value.as_deref(), Some("16.5"));
    assert_eq!(fields[6].calculation, PdfXfaCalculation::Computed);
    assert_ne!(fields[6].flags & PDF_XFA_READ_ONLY, 0);
    assert_eq!(fields[7].max_length, 4);
    assert_ne!(fields[7].flags & PDF_XFA_MULTILINE, 0);
    assert_eq!(fields[7].path.as_deref(), Some(note));
    assert_eq!(fields[8].page, 2);
    assert_eq!(fields[8].on_value.as_deref(), Some("Y"));
    assert_eq!(fields[8].off_value.as_deref(), Some("N"));
    assert_eq!(fields[9].path, None);
    assert_ne!(fields[9].flags & PDF_XFA_HIDDEN, 0);
    assert_eq!(fields[12].page, 2);
    assert_eq!(
        fields[12].template_path.as_deref(),
        Some("order[0].#pageSet[0].sheet[2].heading[0]")
    );
    assert_eq!(fields[10].value.as_deref(), Some("1"));
    assert_eq!(fields[12].value.as_deref(), Some("3"));
    let doc =
        PdfDocument::open_memory(&pdf, &PdfOpenOptions::default(), None).expect("open invoice");
    let preview = [
        PdfFormChange::single(qty, "6"),
        PdfFormChange::single("order[0].memo[0]", "6"),
    ];
    let previewed = doc.xfa_preview(&preview, None).expect("preview");
    assert_eq!(previewed[6].value.as_deref(), Some("30"));
    assert_eq!(previewed[7].value.as_deref(), Some("6"));
    let plain = doc.xfa_layout(None).expect("document layout");
    assert_eq!(plain[6].value.as_deref(), Some("16.5"));
    assert_eq!(plain[7].value.as_deref(), Some("test"));
    assert_eq!(
        doc.xfa_preview(&[preview[0].clone(), preview[0].clone()], None)
            .expect_err("ambiguous preview")
            .status,
        exreader_core::error::Status::Argument
    );
    for (path, value) in [
        (qty, ""),
        (qty, "x"),
        (note, "12345"),
        (paid, "X"),
        ("order[0].sum[0]", "0"),
        ("absent[0]", "test"),
    ] {
        assert_eq!(
            write_xfa_calculated(&pdf, &[PdfFormChange::single(path, value)], None, None)
                .expect_err("rejected")
                .status,
            exreader_core::error::Status::Argument,
            "{path}={value}"
        );
    }
    let updates = [
        PdfFormChange::single(qty, "4"),
        PdfFormChange::single(paid, "Y"),
    ];
    let out = write_xfa_calculated(&pdf, &updates, None, None).expect("calculated write");
    assert!(out.starts_with(&pdf));
    let values = read_xfa(&out, None).expect("calculated reread");
    assert_eq!(values.len(), 9);
    assert_eq!(values[2].value, "3");
    assert_eq!(values[5].value, "18");
    assert_eq!(values[6].value, "21");
    assert_eq!(values[8].value, "Y");
    let cancelled = std::sync::atomic::AtomicBool::new(true);
    let cb = || cancelled.load(std::sync::atomic::Ordering::Relaxed);
    let control = exreader_core::error::Control::with_cancel(&cb);
    assert_eq!(
        xfa_layout_read(&pdf, Some(&control))
            .expect_err("cancel")
            .status,
        exreader_core::error::Status::Cancelled
    );
    let invalid = [
        "sum + 1",
        "Missing + 1",
        "1 / 0",
        "Unknown(2)",
        "1; unexpected()",
    ];
    let states = [
        PdfXfaCalculation::Unresolved,
        PdfXfaCalculation::Unresolved,
        PdfXfaCalculation::Invalid,
        PdfXfaCalculation::Unsupported,
        PdfXfaCalculation::Unsupported,
    ];
    for (index, script) in invalid.iter().enumerate() {
        let bad = invoice_pdf(script, "");
        let fields = xfa_layout_read(&bad, None).expect("invalid script layout");
        assert_eq!(fields[6].calculation, states[index], "{script}");
        assert_eq!(fields[6].value.as_deref(), Some("0"));
        assert_eq!(
            write_xfa_calculated(&bad, &[PdfFormChange::single(qty, "5")], None, None)
                .expect_err("invalid script write")
                .status,
            exreader_core::error::Status::Unsupported
        );
    }
    // Missing data node selects the alternative input.
    let select_script = concat!(
        "var a=this.parent.dataNode.nodes.namedItem('unset');",
        "var b=this.parent.dataNode.nodes.namedItem('paid');",
        "var output; if(a!=null){output=a.value;}else{output=b.value;}"
    );
    let select_extra = format!(
        "<field name='alias'><bind match='dataRef' ref='$record.note'/>\
<calculate><script contentType='application/x-javascript'>{select_script}</script></calculate></field>"
    );
    let selected = invoice_pdf("Max(row[*].line)+Min(row[*].line)", &select_extra);
    let fields = xfa_layout_read(&selected, None).expect("select layout");
    assert_eq!(fields[6].value.as_deref(), Some("16.5"));
    assert_eq!(fields[9].calculation, PdfXfaCalculation::Computed);
    assert_eq!(fields[9].value.as_deref(), Some("N"));
    // Unresolved selection and rounding.
    let missing_script = concat!(
        "var a=this.parent.dataNode.nodes.namedItem('left');",
        "var b=this.parent.dataNode.nodes.namedItem('right');",
        "var result; if(a!=null){result=a.value;}else{result=b.value;}"
    );
    let missing_extra = format!(
        "<field name='alias'><bind match='dataRef' ref='$record.note'/>\
<calculate><script contentType='application/x-javascript'>{missing_script}</script></calculate></field>"
    );
    let missing_pdf = invoice_pdf("Abs(-2)+Round(1.25,1)", &missing_extra);
    let fields = xfa_layout_read(&missing_pdf, None).expect("round layout");
    assert_eq!(fields[6].value.as_deref(), Some("3.3"));
    assert_eq!(fields[9].calculation, PdfXfaCalculation::Unresolved);
    assert_eq!(fields[9].value.as_deref(), Some("test"));
    assert_eq!(
        write_xfa_calculated(&missing_pdf, &[PdfFormChange::single(qty, "6")], None, None)
            .expect_err("unresolved write")
            .status,
        exreader_core::error::Status::Unsupported
    );
    // JavaScript ordinal using this.parent.index.
    let ordinal_extra = "<field name='ordinal'><calculate><script contentType='application/x-javascript'>\
// number the current record\nthis.parent.instanceManager.count; this.parent.index+1;\
</script></calculate></field>";
    let ordinal = invoice_pdf("Sum(row[*].line)", ordinal_extra);
    let fields = xfa_layout_read(&ordinal, None).expect("ordinal layout");
    assert_eq!(fields[9].calculation, PdfXfaCalculation::Computed);
    assert_eq!(fields[9].value.as_deref(), Some("1"));
}

#[test]
fn pdf_encrypted_authenticated_snapshots_and_security_info() {
    let crypto_dir = fixtures_dir().join("pdf-crypto");
    let inspect = fs::read(crypto_dir.join("r6-inspect.pdf")).expect("r6-inspect");
    // Raw APIs retain the unauthenticated rejection contract.
    assert_eq!(
        read_ocgs(&inspect, None).expect_err("ocg").status,
        exreader_core::error::Status::Format
    );
    assert_eq!(
        read_forms(&inspect, None, None).expect_err("forms").status,
        exreader_core::error::Status::Format
    );
    assert_eq!(
        read_xfa(&inspect, None).expect_err("xfa").status,
        exreader_core::error::Status::Format
    );
    assert_eq!(
        verify_signature(&inspect, 0, None)
            .expect_err("signature")
            .status,
        exreader_core::error::Status::Format
    );
    assert_eq!(
        write_forms(
            &inspect,
            &[PdfFormChange::single("note[0]", "A")],
            None,
            None
        )
        .expect_err("write")
        .status,
        exreader_core::error::Status::Format
    );
    let no_password = PdfDocument::open_memory(&inspect, &PdfOpenOptions::default(), None)
        .expect_err("password required");
    assert_eq!(no_password.status, exreader_core::error::Status::Password);

    let options = PdfOpenOptions {
        password: Some("reader".to_owned()),
        ..PdfOpenOptions::default()
    };
    let doc = PdfDocument::open_memory(&inspect, &options, None).expect("user open");
    let info = doc.security_info();
    assert!(info.encrypted);
    assert_eq!(info.revision, 6);
    assert_eq!(info.key_bits, 256);
    assert!(!info.owner_authenticated);
    assert_eq!(info.permissions, 0xffff_fffc);
    let stop = std::sync::atomic::AtomicBool::new(true);
    let cb = || stop.load(std::sync::atomic::Ordering::Relaxed);
    let control = exreader_core::error::Control::with_cancel(&cb);
    assert_eq!(
        doc.ocgs(Some(&control)).expect_err("ocg cancel").status,
        exreader_core::error::Status::Cancelled
    );
    stop.store(false, std::sync::atomic::Ordering::Relaxed);
    let layers = doc.ocgs(None).expect("layers");
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].name.as_deref(), Some("Diagram"));
    assert!(!layers[0].visible);
    doc.set_layer_visibility(layers[0].object_number, 1, None)
        .expect("show diagram");
    assert!(
        doc.layer_visibility(layers[0].object_number)
            .expect("visible")
    );
    let fields = doc.forms(None, None).expect("forms");
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0].values, vec!["Blue"]);
    assert_eq!(fields[0].widgets.len(), 1);
    assert_eq!(fields[0].widgets[0].page, Some(0));
    assert_eq!(fields[0].name, "note[0]");
    let xfa = doc.xfa(None).expect("xfa");
    assert_eq!(xfa.len(), 1);
    assert_eq!(xfa[0].key, "note[0]");
    assert_eq!(xfa[0].value, "Blue");
    let signatures = doc.signatures(None).expect("signatures");
    assert_eq!(signatures.len(), 1);
    assert_eq!(signatures[0].field_name, "Approval");
    assert!(!signatures[0].has_value);
    assert_eq!(
        doc.verify_signature(1, None, None)
            .expect_err("index")
            .status,
        exreader_core::error::Status::Argument
    );
    let decision = doc
        .verify_signature(0, None, None)
        .expect("unsigned decision");
    assert_eq!(
        decision.integrity.state,
        exreader_pdf::signatures::PdfSignatureState::Unsigned
    );
    let outline = doc.outlines(None).expect("outline");
    assert_eq!(outline.len(), 1);
    assert_eq!(outline[0].title.as_deref(), Some("Contents"));
    assert_eq!(outline[0].page, Some(0));
    let bitmap = doc
        .render(
            0,
            1.0,
            &exreader_core::fixed::RenderOptions::default(),
            None,
        )
        .expect("render encrypted");
    assert!(bitmap.width > 0 && bitmap.height > 0);
    // Owner role remains distinguishable.
    let owner_options = PdfOpenOptions {
        password: Some("owner".to_owned()),
        ..PdfOpenOptions::default()
    };
    let owner = PdfDocument::open_memory(&inspect, &owner_options, None).expect("owner open");
    assert!(owner.security_info().owner_authenticated);
    assert!(owner.security_info().can_print());
    assert!(owner.security_info().can_fill_forms());
    assert_eq!(owner.forms(None, None).expect("owner forms").len(), 2);
    // Standard encrypted fixtures cover R2/R3/R4/R5/R6, user and owner role.
    for (name, revision, key_bits) in [
        ("r2", 2, 40),
        ("r3", 3, 128),
        ("r4", 4, 128),
        ("r5", 5, 256),
        ("r6", 6, 256),
    ] {
        let bytes = fs::read(crypto_dir.join(format!("{name}.pdf"))).expect("fixture");
        for (password, owner_role) in [("reader", false), ("owner", true)] {
            let options = PdfOpenOptions {
                password: Some(password.to_owned()),
                ..PdfOpenOptions::default()
            };
            let doc = PdfDocument::open_memory(&bytes, &options, None)
                .unwrap_or_else(|error| panic!("{name}/{owner_role}: {error}"));
            let info = doc.security_info();
            assert!(info.encrypted, "{name}");
            assert_eq!(info.revision, revision, "{name}");
            assert_eq!(info.key_bits, key_bits, "{name}");
            assert_eq!(info.owner_authenticated, owner_role, "{name}");
            assert_eq!(info.permissions, 0xffff_f0c4, "{name}");
            assert!(info.metadata_encrypted, "{name}");
            assert!(doc.page_count() == 2, "{name}");
            let text = doc.load_text(0, None).expect("encrypted text");
            assert_eq!(text.as_str(), "Secret text", "{name}");
            let metadata = doc.load_metadata(None).expect("encrypted metadata");
            assert_eq!(
                metadata_value(&metadata, "http://purl.org/dc/terms/title").as_deref(),
                Some("Private title")
            );
            let annotations = doc.load_annotations(0, None).expect("encrypted annots");
            assert_eq!(annotations.len(), 1, "{name}");
            assert_eq!(annotations[0].kind, "Text");
            let bitmap = doc
                .render(
                    0,
                    1.0,
                    &exreader_core::fixed::RenderOptions::default(),
                    None,
                )
                .expect("encrypted render");
            let green = bitmap
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0] == 0 && p[1] == 255 && p[2] == 0)
                .count();
            assert!(green >= 80, "{name}");
        }
    }
}

/// Lay out a dynamic form whose rendering flag is an indirect object.
fn dynamic_layout(
    template: &str,
    data: &str,
) -> exreader_core::error::Result<Vec<exreader_pdf::PdfXfaField>> {
    let template = stream_body(
        "",
        &format!(
            "<template xmlns='http://www.xfa.org/schema/xfa-template/3.3/'>{template}</template>"
        ),
    );
    let data = stream_body("", &datasets_xml(data));
    let pdf = build_pdf(&[
        (
            1,
            "<< /Type /Catalog /Pages 2 0 R /NeedsRendering 7 0 R /AcroForm 4 0 R >>",
        ),
        (2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>"),
        (3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >>"),
        (
            4,
            "<< /Fields [] /XFA [(template) 5 0 R (datasets) 6 0 R] >>",
        ),
        (5, &template),
        (6, &data),
        (7, "true"),
    ]);
    xfa_layout_read(&pdf, None)
}

#[test]
fn pdf_xfa_layout_flows_table_columns_and_wrapped_lines() {
    let field = |name: &str, size: &str| format!("<field name='{name}' {size} h='10pt'/>");
    // The content area also applies after the medium. A bare 1 is an inch.
    let template = format!(
        "<subform name='form' layout='tb' w='180pt'><pageSet><pageArea name='sheet'>\
<medium short='200pt' long='300pt'/><contentArea x='10pt' y='20pt' w='180pt' h='100pt'/>\
<contentArea x='1pt' y='1pt' w='9pt' h='9pt'/>\
<field name='folio' w='9pt' h='9pt'><event activity='ready' ref='$layout'>\
<script contentType='application/x-javascript'>this.rawValue = xfa.layout.pageCount();</script>\
</event></field></pageArea></pageSet>\
<subform name='grid' layout='table' columnWidths='30pt 50pt 1'>\
<subform name='row' layout='row'>{}{}{}</subform></subform>\
<subform name='flow' layout='lr-tb' w='180pt'>{}{}{}{}</subform>\
<subform name='rest' layout='tb'>{}</subform></subform>",
        field("a", ""),
        field("b", ""),
        field("c", ""),
        field("d", "w='80pt'"),
        field("e", "w='80pt'"),
        field("f", "w='80pt'"),
        field("g", "w='80pt'"),
        "<field name='tall' w='80pt' h='75pt'/>"
    );
    let fields = dynamic_layout(&template, "<form/>").expect("flow layout");
    let boxes: Vec<_> = fields.iter().map(|f| (f.page, f.bounds)).collect();
    assert_eq!(
        boxes,
        [
            (0, [10., 20., 30., 10.]),
            (0, [40., 20., 50., 10.]),
            (0, [90., 20., 72., 10.]),
            (0, [10., 30., 80., 10.]),
            (0, [90., 30., 80., 10.]),
            (0, [10., 40., 80., 10.]),
            (0, [90., 40., 80., 10.]),
            // 30 points are taken, so the last field starts a new page.
            (1, [10., 20., 80., 75.]),
            (0, [0., 0., 9., 9.]),
            (1, [0., 0., 9., 9.]),
        ]
    );
    assert_eq!(fields[8].value.as_deref(), Some("2"));
}

#[test]
fn pdf_xfa_layout_binds_below_the_declared_group() {
    let template = "<subform name='form' layout='tb' w='100pt'>\
<subform name='missing' layout='tb'><field name='title' h='10pt'/></subform>\
<subform name='group' layout='tb'>\
<field name='v' h='10pt'><bind match='dataRef' ref='$.item'/></field>\
<field name='w' h='10pt'><bind match='dataRef' ref='item'/></field>\
<field name='x' h='10pt'><bind match='dataRef' ref='$record.title'/></field></subform>\
<subform name='title' layout='tb'><keep intact='pageArea'/>\
<field name='v' h='10pt'><value><text>plain</text></value></field></subform></subform>";
    let data = "<form><title>outer</title><group><item>7</item></group></form>";
    let fields = dynamic_layout(template, data).expect("bound layout");
    let values: Vec<_> = fields
        .iter()
        .map(|f| (f.path.as_deref(), f.value.as_deref().unwrap_or_default()))
        .collect();
    assert_eq!(
        values,
        [
            // A group absent from the data cannot expose its parent's values.
            (None, ""),
            (Some("form[0].group[0].item[0]"), "7"),
            (Some("form[0].group[0].item[0]"), "7"),
            (Some("form[0].title[0]"), "outer"),
            (None, "plain"),
        ]
    );
}

#[test]
fn pdf_xfa_calculations_search_every_enclosing_scope() {
    let number = |name: &str, script: &str| {
        format!("<field name='{name}' w='9pt' h='9pt'><ui><numericEdit/></ui>{script}</field>")
    };
    let calc = |mime: &str, script: &str| {
        format!("<calculate><script contentType='{mime}'>{script}</script></calculate>")
    };
    let formula = "application/x-formcalc";
    let javascript = "application/x-javascript";
    let template = format!(
        "<subform name='form' layout='tb'>{}{}<subform name='a'><subform name='b'>{}{}{}{}{}\
</subform></subform></subform>",
        number("rate", ""),
        number("_unit", ""),
        number("outer", &calc(formula, "rate * 2")),
        number("under", &calc(formula, "_unit + Sum(_unit[*], rate)")),
        number(
            "script",
            &calc(javascript, "rate.rawValue * _unit.rawValue")
        ),
        number("dollar", &calc(javascript, "$.outer.rawValue")),
        number("absent", &calc(formula, "$data.form.a.rate")),
    );
    let data = "<form><rate>3</rate><_unit>4</_unit><a><b><absent>0</absent></b></a></form>";
    let fields = dynamic_layout(&template, data).expect("scoped layout");
    let results: Vec<_> = fields[2..]
        .iter()
        .map(|f| (f.calculation, f.value.as_deref().unwrap_or_default()))
        .collect();
    assert_eq!(
        results,
        [
            (PdfXfaCalculation::Computed, "6"),
            (PdfXfaCalculation::Computed, "11"),
            (PdfXfaCalculation::Computed, "12"),
            (PdfXfaCalculation::Unsupported, ""),
            (PdfXfaCalculation::Unresolved, "0"),
        ]
    );
}

#[test]
fn pdf_xfa_template_limits_follow_the_element_tree() {
    use exreader_core::error::Status;
    let field = "<field name='a' w='9pt' h='9pt'><value><text>one<b>two</b>\
<![CDATA[<!ENTITY]]></text></value></field>";
    // More nodes than the dataset budget, but few enough template elements.
    let large = format!(
        "<subform name='form' layout='tb'><extras>{}</extras>{field}</subform>",
        "<b/>\n".repeat(40_000)
    );
    let fields = dynamic_layout(&large, "<form/>").expect("large template");
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].value.as_deref(), Some("one<!ENTITY"));
    let status = |template: &str| dynamic_layout(template, "<form/>").unwrap_err().status;
    let nested = |n: usize| format!("{}{field}{}", "<subform>".repeat(n), "</subform>".repeat(n));
    assert_eq!(status(&nested(64)), Status::Limit);
    assert_eq!(dynamic_layout(&nested(40), "<form/>").unwrap().len(), 1);
    assert_eq!(status(&"<b/>".repeat(524_288)), Status::Limit);
    assert_eq!(status("<subform>"), Status::Format);
}

#[test]
fn pdf_xfa_layout_aligns_unique_hybrid_widgets_with_page_geometry() {
    let template = "<template xmlns='http://www.xfa.org/schema/xfa-template/3.3/'>\
<subform name='form' layout='position' w='200pt' h='100pt'>\
<field name='amount' x='1pt' y='1pt' w='10pt' h='10pt'/>\
<field name='second' x='2pt' y='2pt' w='10pt' h='10pt'/></subform></template>";
    let datasets = datasets_xml("<form><amount>12</amount><second>34</second></form>");
    let objects: Vec<(u32, String)> = vec![
        (
            1,
            "<< /Type /Catalog /Pages 2 0 R /AcroForm 5 0 R >>".to_owned(),
        ),
        (2, "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>".to_owned()),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /UserUnit 2 /Annots [8 0 R] >>".to_owned(),
        ),
        (
            4,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /CropBox [10 20 110 70] /Rotate 90 /UserUnit 0.5 /Annots [10 0 R] >>".to_owned(),
        ),
        (
            5,
            "<< /Fields [7 0 R] /XFA [(template) 11 0 R (datasets) 12 0 R] >>".to_owned(),
        ),
        (
            7,
            "<< /T (form[0]) /Kids [8 0 R 10 0 R] >>".to_owned(),
        ),
        (
            8,
            "<< /T (amount[0]) /Parent 7 0 R /FT /Tx /Subtype /Widget /Rect [10 20 60 40] /P 3 0 R >>".to_owned(),
        ),
        (
            10,
            "<< /T (second[0]) /Parent 7 0 R /FT /Tx /Subtype /Widget /Rect [20 30 80 60] /P 4 0 R >>".to_owned(),
        ),
        (11, stream_body("", template)),
        (12, stream_body("", &datasets)),
    ];
    let refs: Vec<(u32, &str)> = objects
        .iter()
        .map(|(id, body)| (*id, body.as_str()))
        .collect();
    let pdf = build_pdf(&refs);
    let fields = xfa_layout_read(&pdf, None).expect("hybrid layout");
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0].page, 0);
    assert_eq!(fields[0].bounds, [20.0, 120.0, 100.0, 40.0]);
    assert_ne!(fields[0].flags & exreader_pdf::PDF_XFA_WIDGET, 0);
    assert_eq!(fields[0].flags & exreader_pdf::PDF_XFA_APPROXIMATE, 0);
    assert_eq!(fields[1].page, 1);
    assert_eq!(fields[1].bounds, [5.0, 5.0, 15.0, 30.0]);
    assert_ne!(fields[1].flags & exreader_pdf::PDF_XFA_WIDGET, 0);
}
