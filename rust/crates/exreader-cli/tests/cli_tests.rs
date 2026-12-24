// SPDX-License-Identifier: MIT

//! End-to-end tests for the `exreader` CLI binary.

use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .canonicalize()
        .expect("repo root")
}

fn exreader_bin() -> &'static str {
    env!("CARGO_BIN_EXE_exreader")
}

#[test]
fn cli_info_text_search_links_hit_and_render() {
    let root = repo_root();
    let shs = root.join("showcase").join("samples").join("shs.pdf");
    let links_pdf = root
        .join("tests")
        .join("fixtures")
        .join("pdf-reader-links.pdf");
    let text_pdf = root
        .join("tests")
        .join("fixtures")
        .join("pdf-public-text.pdf");

    // info --json
    let out = Command::new(exreader_bin())
        .args(["info", shs.to_str().unwrap(), "--json"])
        .output()
        .expect("run info");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let info: serde_json::Value = serde_json::from_slice(&out.stdout).expect("info json");
    assert_eq!(info["page_count"], 36);
    assert_eq!(info["format"], "PDF");

    // text --page 0 --words --json
    let out = Command::new(exreader_bin())
        .args([
            "text",
            shs.to_str().unwrap(),
            "--page",
            "0",
            "--words",
            "--json",
        ])
        .output()
        .expect("run text");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text_json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("text json");
    let regions = text_json[0]["regions"].as_array().unwrap();
    assert_ne!(regions.len(), 0);

    // search --ignore-case --normalize --json
    let out = Command::new(exreader_bin())
        .args([
            "search",
            shs.to_str().unwrap(),
            "fips",
            "--ignore-case",
            "--normalize",
            "--json",
        ])
        .output()
        .expect("run search");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let hits: serde_json::Value = serde_json::from_slice(&out.stdout).expect("search json");
    assert_eq!(hits.as_array().unwrap().len(), 1);

    // links --json
    let out = Command::new(exreader_bin())
        .args(["links", links_pdf.to_str().unwrap(), "--json"])
        .output()
        .expect("run links");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let annots: serde_json::Value = serde_json::from_slice(&out.stdout).expect("links json");
    assert_eq!(annots.as_array().unwrap().len(), 4);
    assert_eq!(annots[0]["link_uri"], "https://example.org/");
    assert_eq!(annots[2]["link_page"], 0);

    // hit --json
    let out = Command::new(exreader_bin())
        .args([
            "hit",
            text_pdf.to_str().unwrap(),
            "0",
            "211",
            "630",
            "--json",
        ])
        .output()
        .expect("run hit");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let hit_json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("hit json");
    assert_eq!(hit_json["found"], true);

    // render PNG + tile PNG
    let tmp = std::env::temp_dir().join("exreader_cli_test");
    std::fs::create_dir_all(&tmp).expect("mkdir");
    let full_png = tmp.join("shs_p0.png");
    let tile_png = tmp.join("shs_p0_tile.png");

    let out = Command::new(exreader_bin())
        .args([
            "render",
            shs.to_str().unwrap(),
            full_png.to_str().unwrap(),
            "--page",
            "0",
            "--width",
            "320",
        ])
        .output()
        .expect("run render");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(&full_png).expect("read png");
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    let out = Command::new(exreader_bin())
        .args([
            "render",
            shs.to_str().unwrap(),
            tile_png.to_str().unwrap(),
            "--page",
            "0",
            "--scale",
            "0.5",
            "--tile",
            "0,0,64,64",
        ])
        .output()
        .expect("run render tile");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let tile_bytes = std::fs::read(&tile_png).expect("read tile png");
    assert!(tile_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    let _ = std::fs::remove_file(&full_png);
    let _ = std::fs::remove_file(&tile_png);
    let _ = std::fs::remove_dir(&tmp);
}
