// SPDX-License-Identifier: MIT

//! Exercise the public stream-page route on the original SDK fixtures.

use std::path::Path;
use std::process::{Command, Output};

fn run(book: &str, arguments: &[&str]) -> Output {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures")
        .join(book);
    Command::new(env!("CARGO_BIN_EXE_exreader"))
        .arg("stream-page")
        .arg(file)
        .args(arguments)
        .output()
        .unwrap()
}

#[test]
fn reads_one_page_from_files_and_reports_the_actual_storage_mode() {
    for name in ["sample.epub", "sample.txt", "utf16.txt", "kf8-basic.azw3"] {
        let out = run(name, &["--window-bytes", "512", "--json"]);
        assert!(
            out.status.success(),
            "{name} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let page: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(page["page"], 0);
        assert_eq!(
            page["text"].as_str().unwrap().len() as u64,
            page["end"].as_u64().unwrap() - page["start"].as_u64().unwrap()
        );
        let stats = &page["stats"];
        if name == "kf8-basic.azw3" {
            assert!(stats["explicit_snapshot_bytes"].as_u64().unwrap() > 0);
        } else {
            assert_eq!(stats["explicit_snapshot_bytes"], 0);
            assert!(stats["index_bytes"].as_u64().unwrap() > 0);
        }
    }
}

#[test]
fn authored_navigation_and_input_errors() {
    let out = run("navigation-epub3.epub", &["--navigation"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let page: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(page["navigation"].as_array().unwrap().len(), 6);
    assert_eq!(page["navigation"][4]["role"], "page-list");
    for (name, args) in [
        ("navigation-missing.epub", vec!["--navigation"]),
        ("sample.epub", vec!["--window-bytes", "0"]),
        ("sample.epub", vec!["--part", "1000"]),
    ] {
        let result = run(name, &args);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("EXR_"));
    }
}
