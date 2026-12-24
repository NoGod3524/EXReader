// SPDX-License-Identifier: MIT

//! End-to-end CLI integration tests for `export`, `epub-metadata`, and `docx-edit`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_exreader")
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
}

fn run_json(args: &[&str]) -> Value {
    let out = Command::new(cli_bin()).args(args).output().expect("spawn");
    assert!(
        out.status.success(),
        "cli failed {args:?}: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("json stdout")
}

#[test]
fn cli_export_epub_metadata_and_docx_edit_workflows() {
    let tmp = std::env::temp_dir().join(format!("exreader_edit_cli_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let epub_in = fixtures_dir().join("sample.epub");
    let txt_out = tmp.join("sample.txt");
    let html_out = tmp.join("sample.html");
    let epub_out = tmp.join("sample-struct.epub");
    let bundle_out = tmp.join("sample-bundle.zip");

    let r = run_json(&[
        "export",
        epub_in.to_str().unwrap(),
        txt_out.to_str().unwrap(),
        "--format",
        "txt",
        "--json",
    ]);
    assert_eq!(r["reopened"], true);
    let _ = run_json(&[
        "export",
        epub_in.to_str().unwrap(),
        html_out.to_str().unwrap(),
        "--format",
        "html",
        "--json",
    ]);
    let _ = run_json(&[
        "export",
        epub_in.to_str().unwrap(),
        epub_out.to_str().unwrap(),
        "--format",
        "epub-structured",
        "--json",
    ]);
    let b = run_json(&[
        "export",
        epub_in.to_str().unwrap(),
        bundle_out.to_str().unwrap(),
        "--format",
        "html-bundle",
        "--json",
    ]);
    assert!(
        Path::new(b["entry_path"].as_str().unwrap())
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("xhtml"))
    );

    // Refuse overwriting input
    let same = Command::new(cli_bin())
        .args([
            "export",
            epub_in.to_str().unwrap(),
            epub_in.to_str().unwrap(),
            "--format",
            "epub",
        ])
        .output()
        .unwrap();
    assert!(!same.status.success());

    // EPUB metadata write
    let meta_out = tmp.join("meta.epub");
    let m = run_json(&[
        "epub-metadata",
        "write",
        epub_in.to_str().unwrap(),
        meta_out.to_str().unwrap(),
        "--set",
        "http://purl.org/dc/terms/title=CLI Updated Title",
        "--json",
    ]);
    assert_eq!(m["title"], "CLI Updated Title");
    assert_eq!(m["reopened"], true);

    // DOCX edit inspect, roundtrip, apply + verify-undo
    let docx_in = fixtures_dir().join("docx-edit").join("table.docx");
    let orig_bytes = fs::read(&docx_in).unwrap();
    let ins = run_json(&["docx-edit", "inspect", docx_in.to_str().unwrap(), "--json"]);
    assert_eq!(ins["tables"], 1);
    let rt_out = tmp.join("rt.docx");
    let rt = run_json(&[
        "docx-edit",
        "roundtrip",
        docx_in.to_str().unwrap(),
        rt_out.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(rt["reopened_blocks"], ins["block_count"]);

    let table_id = ins["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["kind"] == "table")
        .unwrap()["id"]
        .as_u64()
        .unwrap();
    let edited_out = tmp.join("edited.docx");
    let apply = run_json(&[
        "docx-edit",
        "apply",
        docx_in.to_str().unwrap(),
        edited_out.to_str().unwrap(),
        "--insert-paragraph",
        "Added by CLI",
        "--header",
        "CLI Header",
        "--footer",
        "CLI Footer",
        "--table-width",
        &format!("{table_id}=6400"),
        "--table-borders",
        &format!("{table_id}=double"),
        "--verify-undo",
        "--json",
    ]);
    assert_eq!(
        apply["summary"]["sections"][0]["header_default"],
        "CLI Header"
    );
    assert_eq!(
        apply["summary"]["sections"][0]["footer_default"],
        "CLI Footer"
    );
    assert_eq!(
        fs::read(&docx_in).unwrap(),
        orig_bytes,
        "input must stay untouched"
    );

    // Refuse overwriting input DOCX
    let overwrite = Command::new(cli_bin())
        .args([
            "docx-edit",
            "roundtrip",
            docx_in.to_str().unwrap(),
            docx_in.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!overwrite.status.success());

    let _ = fs::remove_dir_all(&tmp);
}
