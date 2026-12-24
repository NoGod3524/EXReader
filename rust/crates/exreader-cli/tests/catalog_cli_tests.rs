// SPDX-License-Identifier: MIT

//! CLI integration tests for `opds`, `dictionary`, and privacy-aware LCP EPUB
//! password handling (`--password-stdin`, `--password-env`).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crc32fast::Hasher as Crc32;
use flate2::{Compress, Compression, FlushCompress};
use serde_json::Value;

const EXE: &str = env!("CARGO_BIN_EXE_exreader");
const TEST_PASS: &str = "LCP caf\u{00e9} \u{53e3}\u{4ee4}";

fn lcp_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/lcp")
        .join(format!("{name}.epub"))
}

fn build_dictzip(data: &[u8], chunk_len: usize) -> Vec<u8> {
    let mut comp = Compress::new(Compression::default(), false);
    let mut chunks = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let end = (pos + chunk_len).min(data.len());
        let mut out = vec![0u8; chunk_len + 64];
        let before_in = comp.total_in();
        let before_out = comp.total_out();
        let mut consumed = 0usize;
        while consumed < end - pos {
            let produced = (comp.total_out() - before_out) as usize;
            let _ = comp
                .compress(
                    &data[pos + consumed..end],
                    &mut out[produced..],
                    FlushCompress::None,
                )
                .unwrap();
            consumed = (comp.total_in() - before_in) as usize;
        }
        let produced = (comp.total_out() - before_out) as usize;
        let _ = comp
            .compress(&[], &mut out[produced..], FlushCompress::Full)
            .unwrap();
        out.truncate((comp.total_out() - before_out) as usize);
        chunks.push(out);
        pos = end;
    }
    let mut tail = vec![0u8; 64];
    let before_out = comp.total_out();
    let _ = comp
        .compress(&[], &mut tail, FlushCompress::Finish)
        .unwrap();
    tail.truncate((comp.total_out() - before_out) as usize);

    let mut table = Vec::new();
    table.extend_from_slice(&1u16.to_le_bytes());
    table.extend_from_slice(&(chunk_len as u16).to_le_bytes());
    table.extend_from_slice(&(chunks.len() as u16).to_le_bytes());
    for c in &chunks {
        table.extend_from_slice(&(c.len() as u16).to_le_bytes());
    }
    let mut extra = b"RA".to_vec();
    extra.extend_from_slice(&(table.len() as u16).to_le_bytes());
    extra.extend_from_slice(&table);
    let mut out = vec![0x1f, 0x8b, 0x08, 4, 0, 0, 0, 0, 0, 0];
    out.extend_from_slice(&(extra.len() as u16).to_le_bytes());
    out.extend_from_slice(&extra);
    for c in &chunks {
        out.extend_from_slice(c);
    }
    out.extend_from_slice(&tail);
    let mut crc = Crc32::new();
    crc.update(data);
    out.extend_from_slice(&crc.finalize().to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

#[test]
fn cli_opds_parse_search_and_resolve() {
    let tmp = std::env::temp_dir().join(format!("exr-opds-cli-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let feed = tmp.join("feed.xml");
    std::fs::write(
        &feed,
        r#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom">
<title>Catalog</title>
<link rel="next" href="next.xml"/>
<entry><title>Sample</title>
<link rel="http://opds-spec.org/acquisition" type="application/epub+zip" href="book.epub" length="42"/>
</entry></feed>"#,
    )
    .unwrap();
    let out = Command::new(EXE)
        .args([
            "opds",
            "parse",
            feed.to_str().unwrap(),
            "--base",
            "https://example.org/c/root.xml",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["title"], "Catalog");
    assert_eq!(v["next_url"], "https://example.org/c/next.xml");
    assert_eq!(
        v["entries"][0]["download_url"],
        "https://example.org/c/book.epub"
    );
    assert_eq!(v["entries"][0]["size"], 42);

    let out = Command::new(EXE)
        .args([
            "opds",
            "search-url",
            "https://example.org/s?q={searchTerms}&p={startPage?}",
            "a b",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["url"], "https://example.org/s?q=a%20b&p=");

    let out = Command::new(EXE)
        .args(["opds", "resolve", "http://a/b/c/d;p?q", "../g", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["url"], "http://a/b/g");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn cli_dictionary_info_and_query() {
    let tmp = std::env::temp_dir().join(format!("exr-dict-cli-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let def = b"n. greeting\nsecond line";
    let mut idx = Vec::new();
    idx.extend_from_slice(b"hello\0");
    idx.extend_from_slice(&0u32.to_be_bytes());
    idx.extend_from_slice(&(def.len() as u32).to_be_bytes());
    let ifo = format!(
        "StarDict's dict ifo file\nversion=3.0.0\nbookname=cli-dict\nwordcount=1\nidxfilesize={}\nsametypesequence=m\n",
        idx.len()
    );
    let ifo_path = tmp.join("sample.ifo");
    std::fs::write(&ifo_path, ifo).unwrap();
    std::fs::write(tmp.join("sample.idx"), idx).unwrap();
    std::fs::write(tmp.join("sample.dict.dz"), build_dictzip(def, 64)).unwrap();

    let out = Command::new(EXE)
        .args(["dictionary", "info", ifo_path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let info: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(info["bookname"], "cli-dict");
    assert_eq!(info["chunk_count"], 1);

    let out = Command::new(EXE)
        .args([
            "dictionary",
            "query",
            "HELLO",
            ifo_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let q: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(q["io"]["blocks_inflated"], 1);
    assert_eq!(q["results"][0]["word"], "hello");
    assert_eq!(q["results"][0]["match"], "folded");
    assert_eq!(q["results"][0]["pos"], "n.");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn cli_lcp_privacy_aware_password_handling() {
    let normal = lcp_fixture("normal");

    // Missing passphrase -> non-zero with EXR_DRM_PASSPHRASE_REQUIRED.
    let out = Command::new(EXE)
        .args(["info", normal.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("EXR_DRM_PASSPHRASE_REQUIRED"), "{stderr}");

    // Wrong passphrase via stdin must never be echoed in stdout or stderr.
    let secret = "never-log-this-secret-value";
    let mut child = Command::new(EXE)
        .args([
            "info",
            normal.to_str().unwrap(),
            "--password-stdin",
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(format!("{secret}\n").as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    assert!(!String::from_utf8_lossy(&out.stdout).contains(secret));
    assert!(!String::from_utf8_lossy(&out.stderr).contains(secret));
    assert!(String::from_utf8_lossy(&out.stderr).contains("EXR_DRM_PASSPHRASE_INCORRECT"));

    // Correct UTF-8 passphrase via --password-stdin succeeds.
    let mut child = Command::new(EXE)
        .args([
            "info",
            normal.to_str().unwrap(),
            "--password-stdin",
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(format!("{TEST_PASS}\n").as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let info: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(info["title"], "LCP fixture");

    // Correct passphrase via --password-env succeeds on text extraction.
    let out = Command::new(EXE)
        .args([
            "text",
            normal.to_str().unwrap(),
            "--password-env",
            "EXR_TEST_LCP_PASS",
        ])
        .env("EXR_TEST_LCP_PASS", TEST_PASS)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("Memory only"));
    assert!(!text.contains(TEST_PASS));

    // Expired license rejected even with correct passphrase.
    let out = Command::new(EXE)
        .args([
            "info",
            lcp_fixture("expired").to_str().unwrap(),
            "--password-env",
            "EXR_TEST_LCP_PASS",
        ])
        .env("EXR_TEST_LCP_PASS", TEST_PASS)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("EXR_DRM_LICENSE_EXPIRED"));

    // Unsupported ADEPT marker rejected explicitly.
    let out = Command::new(EXE)
        .args(["info", lcp_fixture("adept-marker").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("EXR_DRM_UNSUPPORTED"));
}
