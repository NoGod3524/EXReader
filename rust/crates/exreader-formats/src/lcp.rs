// SPDX-License-Identifier: MIT

//! Readium LCP Basic Profile 1.0 authorized read-only EPUB resource decryption
//! mirroring `src/lcp.c`.
//!
//! Only the standard licensed recipient path is supported:
//! - `SHA-256(UTF-8 passphrase)` derives the user key.
//! - `key_check` is decrypted with AES-256-CBC and verified against license `id`.
//! - `content_key.encrypted_value` is decrypted to the 32-byte content key.
//! - Resources listed in `META-INF/encryption.xml` are decrypted on demand in
//!   memory without writing plaintext archives or temporary files.
//! - Passphrases, derived keys, and content keys are zeroized and never logged.
//!
//! RSA signature / certificate-chain / CRL checks and production profiles are
//! out of scope (production profiles return [`Status::DrmUnsupported`]).

use std::io::{Read, Seek};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use aes::Aes256;
use cipher::{BlockModeDecrypt, KeyIvInit};
use flate2::{Decompress, FlushDecompress, Status as FlateStatus};
use roxmltree::{Document as XmlDoc, Node, ParsingOptions};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};
use zip::ZipArchive;

use exreader_core::error::{Error, Result, Status};
use exreader_core::text::resolve_path;

const LCP_AES: &str = "http://www.w3.org/2001/04/xmlenc#aes256-cbc";
const LCP_SHA: &str = "http://www.w3.org/2001/04/xmlenc#sha256";
const LCP_BASIC: &str = "http://readium.org/lcp/basic-profile";
const LCP_KEY: &str = "http://readium.org/2014/01/lcp#EncryptedContentKey";
const LCP_SIG: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";
const LCP_MEMBER_LIMIT: usize = 32 * 1024 * 1024;
const LCP_LICENSE_LIMIT: u64 = 64 * 1024;
const LCP_ENCRYPTION_XML_LIMIT: u64 = 4 * 1024 * 1024;
const LCP_MAX_RESOURCES: usize = 10_000;
const LCP_MAX_PASSPHRASE: usize = 65_536;

const ENC_NS: &str = "http://www.w3.org/2001/04/xmlenc#";
const DS_NS: &str = "http://www.w3.org/2000/09/xmldsig#";
const COMP_NS: &str = "http://www.idpf.org/2016/encryption#compression";
const OCF_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:container";

#[derive(Debug, Clone)]
struct LcpResource {
    path: String,
    length: usize,
    method: u8,
    has_length: bool,
}

/// Decrypted in-memory LCP session context retaining only the content key and
/// sorted encrypted resource directory. Key bytes are zeroized on drop.
pub struct LcpContext {
    key: Zeroizing<[u8; 32]>,
    resources: Vec<LcpResource>,
}

impl std::fmt::Debug for LcpContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LcpContext")
            .field("resources", &self.resources.len())
            .finish_non_exhaustive()
    }
}

impl LcpContext {
    /// Return `true` when `path` is encrypted under the active LCP license.
    pub fn has_resource(&self, path: &str) -> bool {
        self.find_resource(path).is_some()
    }

    fn find_resource(&self, path: &str) -> Option<&LcpResource> {
        let idx = self
            .resources
            .binary_search_by(|r| r.path.as_str().cmp(path))
            .ok()?;
        self.resources.get(idx)
    }

    /// Decrypt and (when `Method="8"`) raw-inflate one encrypted resource in memory.
    pub fn decode_resource(&self, path: &str, bytes: &mut Vec<u8>) -> Result<()> {
        let Some(res) = self.find_resource(path) else {
            return Ok(());
        };
        if !decrypt_xmlenc_aes256_cbc(&self.key, bytes) {
            bytes.zeroize();
            return Err(Error::new(
                Status::DrmLicenseInvalid,
                format!("Invalid LCP ciphertext or padding: {path}"),
            ));
        }
        if res.method == 0 {
            if res.has_length && bytes.len() != res.length {
                bytes.zeroize();
                return Err(Error::new(
                    Status::DrmLicenseInvalid,
                    format!("LCP OriginalLength mismatch: {path}"),
                ));
            }
            return Ok(());
        }
        let plain_cap = res.length.max(1);
        let mut plain = Zeroizing::new(vec![0u8; plain_cap]);
        let mut dec = Decompress::new(false);
        let rc = dec.decompress(bytes, &mut plain, FlushDecompress::Finish);
        let ok = matches!(rc, Ok(FlateStatus::StreamEnd))
            && dec.total_out() as usize == res.length
            && dec.total_in() as usize == bytes.len();
        bytes.zeroize();
        if !ok {
            return Err(Error::new(
                Status::DrmLicenseInvalid,
                format!("Invalid LCP deflate stream, allocation or OriginalLength: {path}"),
            ));
        }
        plain.truncate(res.length);
        bytes.clear();
        bytes.extend_from_slice(&plain);
        Ok(())
    }
}

/// Inspect an EPUB archive for DRM markers and open an LCP Basic Profile 1.0
/// session when a valid license and matching passphrase are present.
///
/// Returns `Ok(None)` for unencrypted EPUBs and font-obfuscated-only EPUBs.
pub fn open_lcp<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    passphrase: Option<&str>,
) -> Result<Option<Arc<LcpContext>>> {
    if zip.index_for_name("META-INF/rights.xml").is_some() {
        return Err(Error::new(
            Status::DrmUnsupported,
            "Adobe ADEPT is not supported; an authorized EPUB, license and user key are required",
        ));
    }
    let lcpl_idx = zip.index_for_name("META-INF/license.lcpl");
    let alias_idx = zip.index_for_name("META-INF/license.lcp.json");
    if lcpl_idx.is_some() && alias_idx.is_some() {
        return Err(Error::new(
            Status::DrmLicenseInvalid,
            "Ambiguous EPUB: two LCP licenses",
        ));
    }
    let license_idx = lcpl_idx.or(alias_idx);
    let enc_idx = zip.index_for_name("META-INF/encryption.xml");
    if license_idx.is_none() && enc_idx.is_none() {
        return Ok(None);
    }

    let key = if let Some(idx) = license_idx {
        let license_bytes = Zeroizing::new(extract_metadata(zip, idx, LCP_LICENSE_LIMIT)?);
        parse_and_unlock_license(&license_bytes, passphrase)?
    } else {
        Zeroizing::new([0u8; 32])
    };

    let Some(enc_idx) = enc_idx else {
        return Err(Error::new(
            Status::DrmLicenseInvalid,
            "Missing or encrypted LCP metadata",
        ));
    };
    let enc_bytes = extract_metadata(zip, enc_idx, LCP_ENCRYPTION_XML_LIMIT)?;
    let mut resources = parse_encryption_xml(&enc_bytes, zip, license_idx.is_some())?;
    if license_idx.is_some() && resources.is_empty() {
        return Err(Error::new(
            Status::DrmLicenseInvalid,
            "Invalid or empty LCP encryption directory",
        ));
    }
    if resources.len() > 1 {
        resources.sort_by(|a, b| a.path.cmp(&b.path));
        for pair in resources.windows(2) {
            if pair[0].path == pair[1].path {
                return Err(Error::new(
                    Status::DrmLicenseInvalid,
                    "Duplicate LCP encrypted resource",
                ));
            }
        }
    }
    if license_idx.is_none() && !resources.is_empty() {
        return Err(Error::new(
            Status::DrmLicenseInvalid,
            "LCP content key is referenced but META-INF/license.lcpl is missing",
        ));
    }
    if resources.is_empty() {
        return Ok(None);
    }
    Ok(Some(Arc::new(LcpContext { key, resources })))
}

fn extract_metadata<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    index: usize,
    limit: u64,
) -> Result<Vec<u8>> {
    let mut entry = zip
        .by_index(index)
        .map_err(|_| Error::new(Status::DrmLicenseInvalid, "Cannot extract LCP metadata"))?;
    if entry.encrypted() {
        return Err(Error::new(
            Status::DrmLicenseInvalid,
            "Missing or encrypted LCP metadata",
        ));
    }
    if entry.size() > limit {
        return Err(Error::limit("LCP metadata exceeds limit"));
    }
    let mut out = Vec::with_capacity((entry.size() as usize).min(65_536));
    let n = entry
        .by_ref()
        .take(limit.saturating_add(1))
        .read_to_end(&mut out)
        .map_err(|_| Error::new(Status::DrmLicenseInvalid, "Cannot extract LCP metadata"))?;
    if n as u64 > limit {
        return Err(Error::limit("LCP metadata exceeds limit"));
    }
    Ok(out)
}

// ---- Bounded schema-directed JSON license parser ---------------------------

const J_ID: usize = 0;
const J_PROFILE: usize = 1;
const J_CONTENT_ALG: usize = 2;
const J_CONTENT_KEY: usize = 3;
const J_USER_ALG: usize = 4;
const J_CHECK: usize = 5;
const J_HINT: usize = 6;
const J_END: usize = 7;
const J_START: usize = 8;
const J_SIGNATURE: usize = 9;
const J_FIELDS: usize = 10;

struct JsonField {
    parent: u8,
    name: &'static str,
    child: u8,
    field: Option<usize>,
}

const JSON_FIELDS: &[JsonField] = &[
    JsonField {
        parent: 1,
        name: "id",
        child: 0,
        field: Some(J_ID),
    },
    JsonField {
        parent: 1,
        name: "encryption",
        child: 2,
        field: None,
    },
    JsonField {
        parent: 1,
        name: "rights",
        child: 5,
        field: None,
    },
    JsonField {
        parent: 1,
        name: "signature",
        child: 6,
        field: None,
    },
    JsonField {
        parent: 2,
        name: "profile",
        child: 0,
        field: Some(J_PROFILE),
    },
    JsonField {
        parent: 2,
        name: "content_key",
        child: 3,
        field: None,
    },
    JsonField {
        parent: 2,
        name: "user_key",
        child: 4,
        field: None,
    },
    JsonField {
        parent: 3,
        name: "algorithm",
        child: 0,
        field: Some(J_CONTENT_ALG),
    },
    JsonField {
        parent: 3,
        name: "encrypted_value",
        child: 0,
        field: Some(J_CONTENT_KEY),
    },
    JsonField {
        parent: 4,
        name: "algorithm",
        child: 0,
        field: Some(J_USER_ALG),
    },
    JsonField {
        parent: 4,
        name: "key_check",
        child: 0,
        field: Some(J_CHECK),
    },
    JsonField {
        parent: 4,
        name: "text_hint",
        child: 0,
        field: Some(J_HINT),
    },
    JsonField {
        parent: 5,
        name: "end",
        child: 0,
        field: Some(J_END),
    },
    JsonField {
        parent: 5,
        name: "start",
        child: 0,
        field: Some(J_START),
    },
    JsonField {
        parent: 6,
        name: "algorithm",
        child: 0,
        field: Some(J_SIGNATURE),
    },
];

struct JsonReader<'a> {
    bytes: &'a [u8],
    pos: usize,
    nodes: usize,
    values: [Option<String>; J_FIELDS],
}

impl<'a> JsonReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            nodes: 0,
            values: Default::default(),
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\r' | b'\n' | b'\t')
        {
            self.pos += 1;
        }
    }

    fn take(&mut self, ch: u8) -> bool {
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&ch) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        if self.bytes.len() - self.pos < 4 {
            return None;
        }
        let mut val = 0u32;
        for _ in 0..4 {
            let b = self.bytes[self.pos];
            self.pos += 1;
            let d = match b {
                b'0'..=b'9' => u32::from(b - b'0'),
                b'a'..=b'f' => u32::from(b - b'a') + 10,
                b'A'..=b'F' => u32::from(b - b'A') + 10,
                _ => return None,
            };
            val = (val << 4) | d;
        }
        Some(val)
    }

    fn string(&mut self) -> Option<String> {
        if !self.take(b'"') {
            return None;
        }
        let mut out = Vec::new();
        let mut closed = false;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                closed = true;
                break;
            }
            if b < 32 {
                return None;
            }
            if b == b'\\' {
                let esc = *self.bytes.get(self.pos)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push(b'"'),
                    b'\\' => out.push(b'\\'),
                    b'/' => out.push(b'/'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0c),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'u' => {
                        let mut cp = self.hex4()?;
                        if (0xd800..=0xdbff).contains(&cp) {
                            if self.bytes.len() - self.pos < 6
                                || self.bytes[self.pos] != b'\\'
                                || self.bytes[self.pos + 1] != b'u'
                            {
                                return None;
                            }
                            self.pos += 2;
                            let low = self.hex4()?;
                            if !(0xdc00..=0xdfff).contains(&low) {
                                return None;
                            }
                            cp = 0x10000 + ((cp - 0xd800) << 10) + (low - 0xdc00);
                        }
                        if cp == 0 {
                            return None;
                        }
                        let ch = char::from_u32(cp)?;
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                    }
                    _ => return None,
                }
            } else {
                out.push(b);
            }
        }
        if !closed {
            return None;
        }
        String::from_utf8(out).ok()
    }

    fn value(&mut self, context: u8, depth: usize) -> bool {
        self.nodes += 1;
        if depth > 32 || self.nodes > 8192 {
            return false;
        }
        self.skip_ws();
        let Some(&b) = self.bytes.get(self.pos) else {
            return false;
        };
        if context != 0 && b != b'{' {
            return false;
        }
        if self.take(b'{') {
            if self.take(b'}') {
                return true;
            }
            let mut seen = 0u32;
            loop {
                let Some(key) = self.string() else {
                    return false;
                };
                let mut child = 0u8;
                let mut field = None;
                for (k, spec) in JSON_FIELDS.iter().enumerate() {
                    if spec.parent == context && spec.name == key {
                        if (seen & (1u32 << k)) != 0 {
                            return false;
                        }
                        seen |= 1u32 << k;
                        child = spec.child;
                        field = spec.field;
                        break;
                    }
                }
                if !self.take(b':') {
                    return false;
                }
                if let Some(slot) = field {
                    let Some(val) = self.string() else {
                        return false;
                    };
                    self.values[slot] = Some(val);
                } else if !self.value(child, depth + 1) {
                    return false;
                }
                if self.take(b'}') {
                    return true;
                }
                if !self.take(b',') {
                    return false;
                }
            }
        }
        if self.take(b'[') {
            if self.take(b']') {
                return true;
            }
            loop {
                if !self.value(0, depth + 1) {
                    return false;
                }
                if self.take(b']') {
                    return true;
                }
                if !self.take(b',') {
                    return false;
                }
            }
        }
        if b == b'"' {
            return self.string().is_some();
        }
        if b == b'-' || b.is_ascii_digit() {
            if self.bytes[self.pos] == b'-' {
                self.pos += 1;
            }
            if !self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                return false;
            }
            if self.bytes[self.pos] == b'0' {
                self.pos += 1;
            } else {
                while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                    self.pos += 1;
                }
            }
            if self.bytes.get(self.pos) == Some(&b'.') {
                self.pos += 1;
                if !self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                    return false;
                }
                while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                    self.pos += 1;
                }
            }
            if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
                self.pos += 1;
                if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
                if !self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                    return false;
                }
                while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                    self.pos += 1;
                }
            }
            return true;
        }
        for literal in [b"true".as_slice(), b"false".as_slice(), b"null".as_slice()] {
            if self.bytes[self.pos..].starts_with(literal) {
                self.pos += literal.len();
                return true;
            }
        }
        false
    }
}

fn parse_and_unlock_license(bytes: &[u8], passphrase: Option<&str>) -> Result<Zeroizing<[u8; 32]>> {
    let malformed = || {
        Error::new(
            Status::DrmLicenseInvalid,
            "Malformed LCP license, validity dates, or encrypted key",
        )
    };

    let mut reader = JsonReader::new(bytes);
    if !reader.value(1, 0) {
        return Err(malformed());
    }
    reader.skip_ws();
    if reader.pos != bytes.len() {
        return Err(malformed());
    }
    let vals = &reader.values;
    let id = vals[J_ID]
        .as_deref()
        .filter(|s| !s.is_empty() && s.len() <= 1024)
        .ok_or_else(malformed)?;
    let profile = vals[J_PROFILE].as_deref().ok_or_else(malformed)?;
    let content_alg = vals[J_CONTENT_ALG].as_deref().ok_or_else(malformed)?;
    let content_key_b64 = vals[J_CONTENT_KEY].as_deref().ok_or_else(malformed)?;
    let user_alg = vals[J_USER_ALG].as_deref().ok_or_else(malformed)?;
    let key_check_b64 = vals[J_CHECK].as_deref().ok_or_else(malformed)?;
    let sig_alg = vals[J_SIGNATURE].as_deref();

    if profile != LCP_BASIC
        || content_alg != LCP_AES
        || user_alg != LCP_SHA
        || sig_alg.is_some_and(|s| s != LCP_SIG)
    {
        return Err(Error::new(
            Status::DrmUnsupported,
            format!(
                "Unsupported LCP profile or algorithm: {}",
                truncate_utf8(profile, 100)
            ),
        ));
    }

    let start = vals[J_START]
        .as_deref()
        .map(|s| parse_rfc3339(s).ok_or_else(malformed))
        .transpose()?;
    let end = vals[J_END]
        .as_deref()
        .map(|s| parse_rfc3339(s).ok_or_else(malformed))
        .transpose()?;
    if let (Some(s), Some(e)) = (start, end)
        && e < s
    {
        return Err(malformed());
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::io("Cannot read clock for LCP license validity"))?
        .as_secs_f64();
    if let (Some(end_ts), Some(end_str)) = (end, vals[J_END].as_deref())
        && now >= end_ts
    {
        return Err(Error::new(
            Status::DrmLicenseExpired,
            format!("LCP license expired at {}", truncate_utf8(end_str, 100)),
        ));
    }
    if let (Some(start_ts), Some(start_str)) = (start, vals[J_START].as_deref())
        && now < start_ts
    {
        return Err(Error::new(
            Status::DrmLicenseInvalid,
            format!(
                "LCP license is not valid before {}",
                truncate_utf8(start_str, 100)
            ),
        ));
    }

    let Some(pass) = passphrase else {
        let hint = vals[J_HINT].as_deref().unwrap_or("");
        return Err(Error::new(
            Status::DrmPassphraseRequired,
            format!("LCP passphrase required. {}", truncate_utf8(hint, 180)),
        ));
    };
    if pass.len() > LCP_MAX_PASSPHRASE {
        return Err(Error::limit("LCP passphrase exceeds 64 KiB"));
    }

    let digest = Sha256::digest(pass.as_bytes());
    let mut user_key = Zeroizing::new([0u8; 32]);
    user_key.copy_from_slice(&digest);

    let mut check = Zeroizing::new(base64_decode_strict(key_check_b64).ok_or_else(malformed)?);
    if check.len() < 32 || !check.len().is_multiple_of(16) {
        return Err(malformed());
    }
    if !decrypt_xmlenc_aes256_cbc(&user_key, &mut check) || !ct_eq(&check, id.as_bytes()) {
        return Err(Error::new(
            Status::DrmPassphraseIncorrect,
            "Incorrect LCP passphrase (license key_check mismatch)",
        ));
    }

    let mut content = Zeroizing::new(base64_decode_strict(content_key_b64).ok_or_else(malformed)?);
    if !decrypt_xmlenc_aes256_cbc(&user_key, &mut content) || content.len() != 32 {
        return Err(malformed());
    }
    let mut key = Zeroizing::new([0u8; 32]);
    key.copy_from_slice(&content);
    Ok(key)
}

fn decrypt_xmlenc_aes256_cbc(key: &[u8; 32], data: &mut Vec<u8>) -> bool {
    if data.len() < 32 || !data.len().is_multiple_of(16) {
        return false;
    }
    let mut iv = Zeroizing::new([0u8; 16]);
    iv.copy_from_slice(&data[..16]);
    let ct = &mut data[16..];
    let mut dec = cbc::Decryptor::<Aes256>::new(key.into(), (&*iv).into());
    let (blocks, _) = ct.as_chunks_mut::<16>();
    for block in blocks {
        dec.decrypt_block(block.into());
    }
    let pad = usize::from(ct[ct.len() - 1]);
    if pad == 0 || pad > 16 || pad > ct.len() {
        ct.zeroize();
        return false;
    }
    let plain_len = ct.len() - pad;
    data.copy_within(16..16 + plain_len, 0);
    data[plain_len..].zeroize();
    data.truncate(plain_len);
    true
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn base64_decode_strict(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    let mut i = 0usize;
    while i < bytes.len() {
        let b0 = bytes[i];
        let b1 = bytes[i + 1];
        let b2 = bytes[i + 2];
        let b3 = bytes[i + 3];
        let v0 = b64_val(b0)?;
        let v1 = b64_val(b1)?;
        let is_last = i + 4 == bytes.len();
        if b2 == b'=' {
            if !is_last || b3 != b'=' || (v1 & 0x0f) != 0 {
                return None;
            }
            out.push((v0 << 2) | (v1 >> 4));
        } else if b3 == b'=' {
            if !is_last {
                return None;
            }
            let v2 = b64_val(b2)?;
            if (v2 & 0x03) != 0 {
                return None;
            }
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
        } else {
            let v2 = b64_val(b2)?;
            let v3 = b64_val(b3)?;
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
            out.push((v2 << 6) | v3);
        }
        i += 4;
    }
    Some(out)
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn parse_rfc3339(s: &str) -> Option<f64> {
    const MONTHS: [i32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let b = s.as_bytes();
    let mut pos = 0usize;
    let take_digits = |p: &mut usize, count: usize| -> Option<i32> {
        if b.len() < *p + count {
            return None;
        }
        let mut val = 0i32;
        for _ in 0..count {
            let ch = b[*p];
            if !ch.is_ascii_digit() {
                return None;
            }
            val = val * 10 + i32::from(ch - b'0');
            *p += 1;
        }
        Some(val)
    };
    let take_byte = |p: &mut usize, want: u8| -> Option<()> {
        if b.get(*p) == Some(&want) {
            *p += 1;
            Some(())
        } else {
            None
        }
    };

    let year = take_digits(&mut pos, 4)?;
    take_byte(&mut pos, b'-')?;
    let month = take_digits(&mut pos, 2)?;
    take_byte(&mut pos, b'-')?;
    let day = take_digits(&mut pos, 2)?;
    if !matches!(b.get(pos), Some(b'T' | b't')) {
        return None;
    }
    pos += 1;
    let hour = take_digits(&mut pos, 2)?;
    take_byte(&mut pos, b':')?;
    let minute = take_digits(&mut pos, 2)?;
    take_byte(&mut pos, b':')?;
    let second = take_digits(&mut pos, 2)?;

    let is_leap = |y: i32| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    if year < 1 || !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let max_day = MONTHS[(month - 1) as usize] + i32::from(month == 2 && is_leap(year));
    if day < 1 || day > max_day {
        return None;
    }

    let mut fraction = 0.0f64;
    if b.get(pos) == Some(&b'.') {
        pos += 1;
        if !b.get(pos).is_some_and(u8::is_ascii_digit) {
            return None;
        }
        let mut scale = 0.1f64;
        while let Some(&d) = b.get(pos).filter(|c| c.is_ascii_digit()) {
            fraction += f64::from(d - b'0') * scale;
            scale *= 0.1;
            pos += 1;
        }
    }

    let mut offset_secs = 0i64;
    if matches!(b.get(pos), Some(b'Z' | b'z')) {
        pos += 1;
    } else {
        let sign = match b.get(pos)? {
            b'+' => 1i64,
            b'-' => -1i64,
            _ => return None,
        };
        pos += 1;
        let oh = take_digits(&mut pos, 2)?;
        take_byte(&mut pos, b':')?;
        let om = take_digits(&mut pos, 2)?;
        if oh > 23 || om > 59 {
            return None;
        }
        offset_secs = sign * (i64::from(oh) * 3600 + i64::from(om) * 60);
    }
    if pos != b.len() {
        return None;
    }

    let y = i64::from(year - 1);
    let mut days = y * 365 + y / 4 - y / 100 + y / 400 - 719_162;
    for m in 1..month {
        days += i64::from(MONTHS[(m - 1) as usize] + i32::from(m == 2 && is_leap(year)));
    }
    days += i64::from(day - 1);
    Some(
        (days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
            - offset_secs) as f64
            + fraction,
    )
}

fn parse_encryption_xml<R: Read + Seek>(
    bytes: &[u8],
    zip: &ZipArchive<R>,
    licensed: bool,
) -> Result<Vec<LcpResource>> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        Error::new(
            Status::DrmLicenseInvalid,
            "Invalid UTF-8 in META-INF/encryption.xml",
        )
    })?;
    if text.contains("<!DOCTYPE") || text.contains("<!ENTITY") {
        return Err(Error::new(
            Status::DrmLicenseInvalid,
            "DTD is not allowed in LCP encryption metadata",
        ));
    }
    let doc = XmlDoc::parse_with_options(
        text,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 100_000,
            ..ParsingOptions::default()
        },
    )
    .map_err(|_| {
        Error::new(
            Status::DrmLicenseInvalid,
            "Invalid or empty LCP encryption directory",
        )
    })?;
    let root = doc.root_element();
    if licensed
        && (root.tag_name().namespace() != Some(OCF_NS) || root.tag_name().name() != "encryption")
    {
        return Err(Error::new(
            Status::DrmLicenseInvalid,
            "Invalid EPUB encryption XML root",
        ));
    }

    let mut resources = Vec::new();
    walk_encryption_node(root, 1, false, zip, &mut resources)?;
    Ok(resources)
}

fn walk_encryption_node<R: Read + Seek>(
    node: Node<'_, '_>,
    depth: usize,
    in_entry: bool,
    zip: &ZipArchive<R>,
    resources: &mut Vec<LcpResource>,
) -> Result<()> {
    if depth > 32 {
        return Err(Error::limit("LCP encryption XML is too deep"));
    }
    let ns = node.tag_name().namespace();
    let local = node.tag_name().name();
    if ns == Some(ENC_NS) && local == "EncryptedData" {
        if in_entry {
            return Err(Error::new(
                Status::DrmLicenseInvalid,
                "Nested LCP EncryptedData",
            ));
        }
        let mut seen = 0u8;
        let mut obfuscated = false;
        let mut path: Option<String> = None;
        let mut method = 0u8;
        let mut length = 0usize;
        let mut has_length = false;
        walk_encrypted_entry(
            node,
            depth,
            zip,
            &mut seen,
            &mut obfuscated,
            &mut path,
            &mut method,
            &mut length,
            &mut has_length,
        )?;
        if (seen & 5) != 5 || (!obfuscated && (seen & 2) == 0) {
            return Err(Error::new(
                Status::DrmLicenseInvalid,
                "Incomplete LCP encryption entry",
            ));
        }
        if !obfuscated {
            if resources.len() >= LCP_MAX_RESOURCES {
                return Err(Error::limit("LCP encryption directory exceeds limit"));
            }
            if let Some(p) = path {
                resources.push(LcpResource {
                    path: p,
                    length,
                    method,
                    has_length,
                });
            }
        }
        return Ok(());
    }
    for child in node.children().filter(Node::is_element) {
        walk_encryption_node(child, depth + 1, in_entry, zip, resources)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn walk_encrypted_entry<R: Read + Seek>(
    node: Node<'_, '_>,
    depth: usize,
    zip: &ZipArchive<R>,
    seen: &mut u8,
    obfuscated: &mut bool,
    path: &mut Option<String>,
    method: &mut u8,
    length: &mut usize,
    has_length: &mut bool,
) -> Result<()> {
    for child in node.children().filter(Node::is_element) {
        let cdepth = depth + 1;
        if cdepth > 32 {
            return Err(Error::limit("LCP encryption XML is too deep"));
        }
        let ns = child.tag_name().namespace();
        let local = child.tag_name().name();
        let mut bit = 0u8;
        if ns == Some(ENC_NS) && local == "EncryptedData" {
            return Err(Error::new(
                Status::DrmLicenseInvalid,
                "Nested LCP EncryptedData",
            ));
        } else if ns == Some(ENC_NS) && local == "EncryptionMethod" {
            bit = 1;
            let alg = child.attribute("Algorithm").unwrap_or("");
            *obfuscated = matches!(
                alg,
                "http://www.idpf.org/2008/embedding" | "http://ns.adobe.com/pdf/enc#RC"
            );
            if alg.is_empty() || (!*obfuscated && alg != LCP_AES) {
                return Err(Error::new(
                    Status::DrmUnsupported,
                    "Unsupported EPUB resource encryption algorithm (Adobe ADEPT is not supported)",
                ));
            }
        } else if ns == Some(DS_NS) && local == "RetrievalMethod" {
            bit = 2;
            let ty = child.attribute("Type");
            let uri = child.attribute("URI");
            if ty != Some(LCP_KEY)
                || !matches!(
                    uri,
                    Some(
                        "license.lcpl#/encryption/content_key"
                            | "license.lcp.json#/encryption/content_key"
                    )
                )
            {
                return Err(Error::new(
                    Status::DrmUnsupported,
                    "Unsupported LCP content key reference",
                ));
            }
        } else if ns == Some(ENC_NS) && local == "CipherReference" {
            bit = 4;
            let Some(uri) = child.attribute("URI") else {
                return Err(Error::new(
                    Status::DrmLicenseInvalid,
                    "LCP encrypted resource path is unsafe or missing",
                ));
            };
            if uri.contains('#') || uri.contains('?') {
                return Err(Error::new(
                    Status::DrmLicenseInvalid,
                    "LCP encrypted resource path is unsafe or missing",
                ));
            }
            let Some(resolved) = resolve_path("", uri) else {
                return Err(Error::new(
                    Status::DrmLicenseInvalid,
                    "LCP encrypted resource path is unsafe or missing",
                ));
            };
            if resolved.is_empty()
                || resolved.starts_with("META-INF/")
                || resolved == "mimetype"
                || zip.index_for_name(&resolved).is_none()
            {
                return Err(Error::new(
                    Status::DrmLicenseInvalid,
                    "LCP encrypted resource path is unsafe or missing",
                ));
            }
            if (*seen & bit) == 0 {
                *path = Some(resolved);
            }
        } else if ns == Some(COMP_NS) && local == "Compression" {
            bit = 8;
            match child.attribute("Method") {
                Some("0") => *method = 0,
                Some("8") => *method = 8,
                _ => {
                    return Err(Error::new(
                        Status::DrmUnsupported,
                        "Unsupported LCP resource compression method",
                    ));
                }
            }
            let Some(orig_len) = child.attribute("OriginalLength").and_then(parse_member_len)
            else {
                return Err(Error::limit("Invalid LCP OriginalLength or exceeds 32 MiB"));
            };
            *length = orig_len;
            *has_length = true;
        }
        if bit != 0 {
            if (*seen & bit) != 0 {
                return Err(Error::new(
                    Status::DrmLicenseInvalid,
                    "Duplicate LCP encryption property",
                ));
            }
            *seen |= bit;
        }
        walk_encrypted_entry(
            child, cdepth, zip, seen, obfuscated, path, method, length, has_length,
        )?;
    }
    Ok(())
}

fn parse_member_len(s: &str) -> Option<usize> {
    if s.is_empty() {
        return None;
    }
    let mut val = 0usize;
    for b in s.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add(usize::from(b - b'0'))?;
        if val > LCP_MEMBER_LIMIT {
            return None;
        }
    }
    Some(val)
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
