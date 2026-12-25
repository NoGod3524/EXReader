// SPDX-License-Identifier: MIT

//! End-to-end CLI tests for native library and full-text index commands.

use std::fs;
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

fn run(args: &[&str]) -> std::process::Output {
    Command::new(exreader_bin())
        .args(args)
        .output()
        .expect("run exreader")
}

fn run_ok(args: &[&str]) -> String {
    let output = run(args);
    assert!(
        output.status.success(),
        "args={args:?} stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf8 stdout")
}

fn temp_dir() -> PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
    let root = std::env::temp_dir();
    let pid = std::process::id();
    loop {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!("exreader-cli-library-test-{pid}-{id}"));
        match fs::create_dir(&path) {
            Ok(()) => return path,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => panic!("cannot create {}: {err}", path.display()),
        }
    }
}

#[test]
fn cli_library_end_to_end_and_error_contracts() {
    let dir = temp_dir();
    let db = dir.join("library.sqlite");
    let db = db.to_str().unwrap();
    let book_file = dir.join("book.txt");
    fs::write(&book_file, b"Exact text").unwrap();
    let book_path = book_file.to_str().unwrap();

    let imported: serde_json::Value = serde_json::from_str(&run_ok(&[
        "library", "import", db, book_path, "--title", "CLI Book", "--unique", "--json",
    ]))
    .unwrap();
    assert_eq!(imported["id"], 1);
    assert_eq!(imported["created"], true);
    assert_eq!(imported["format"], "TXT");
    let duplicate: serde_json::Value = serde_json::from_str(&run_ok(&[
        "library", "import", db, book_path, "--title", "Ignored", "--unique", "--json",
    ]))
    .unwrap();
    assert_eq!(duplicate["id"], 1);
    assert_eq!(duplicate["created"], false);

    let books: serde_json::Value =
        serde_json::from_str(&run_ok(&["library", "books", db, "--json"])).unwrap();
    let books = books.as_array().unwrap();
    assert_eq!(books.len(), 1);
    assert_eq!(books[0]["id"], 1);
    assert_eq!(books[0]["title"], "CLI Book");
    assert_eq!(books[0]["format"], "TXT");
    assert_eq!(books[0]["position"], 0);

    run_ok(&[
        "library",
        "update",
        db,
        "1",
        "--favorite",
        "1",
        "--status",
        "2",
        "--tags",
        "rust",
        "--author",
        "Author",
        "--position",
        "3",
    ]);
    let books: serde_json::Value = serde_json::from_str(&run_ok(&[
        "library", "books", db, "--query", "rust", "--json",
    ]))
    .unwrap();
    assert_eq!(books.as_array().unwrap().len(), 1);
    assert_eq!(books[0]["favorite"], 1);
    assert_eq!(books[0]["status"], 2);
    assert_eq!(books[0]["author"], "Author");
    assert_eq!(books[0]["position"], 3);

    // Progress set and get.
    run_ok(&[
        "library", "progress", db, "1", "--set", "4", "--prefix", "Hell", "--suffix", "o text",
    ]);
    let progress: serde_json::Value =
        serde_json::from_str(&run_ok(&["library", "progress", db, "1", "--json"])).unwrap();
    assert_eq!(progress["position"], 4);
    assert_eq!(progress["state"], "Found");
    assert_eq!(progress["prefix"], "Hell");
    assert_eq!(progress["suffix"], "o text");
    let out = run(&["library", "progress", db, "1", "--set", "999"]);
    assert!(!out.status.success());
    run_ok(&["library", "progress", db, "1", "--clear"]);
    let cleared: serde_json::Value =
        serde_json::from_str(&run_ok(&["library", "progress", db, "1", "--json"])).unwrap();
    assert_eq!(cleared["state"], "Legacy");
    assert_eq!(cleared["position"], 4);

    // Notes add/list/comment edit/remove.
    let added: serde_json::Value = serde_json::from_str(&run_ok(&[
        "library", "notes", db, "1", "--add", "0:5", "--text", "CLI note", "--json",
    ]))
    .unwrap();
    let note_id = added["id"].as_i64().unwrap();
    assert!(note_id > 0);
    let notes: serde_json::Value =
        serde_json::from_str(&run_ok(&["library", "notes", db, "1", "--json"])).unwrap();
    assert_eq!(notes.as_array().unwrap().len(), 1);
    assert_eq!(notes[0]["start"], 0);
    assert_eq!(notes[0]["end"], 5);
    assert_eq!(notes[0]["text"], "CLI note");
    assert_eq!(notes[0]["exact"], "Exact");
    let note_id_str = note_id.to_string();
    run_ok(&[
        "library",
        "notes",
        db,
        "1",
        "--update-id",
        &note_id_str,
        "--text",
        "Edited comment",
    ]);
    let notes: serde_json::Value =
        serde_json::from_str(&run_ok(&["library", "notes", db, "1", "--json"])).unwrap();
    assert_eq!(notes[0]["text"], "Edited comment");
    assert_eq!(notes[0]["exact"], "Exact");
    run_ok(&["library", "notes", db, "1", "--remove", &note_id_str]);
    let notes: serde_json::Value =
        serde_json::from_str(&run_ok(&["library", "notes", db, "1", "--json"])).unwrap();
    assert_eq!(notes.as_array().unwrap().len(), 0);

    // Blob output and cover replacement.
    let original_out = dir.join("original.bin");
    run_ok(&[
        "library",
        "blob",
        db,
        "1",
        "--output",
        original_out.to_str().unwrap(),
    ]);
    assert_eq!(fs::read(&original_out).unwrap(), b"Exact text");
    let cover_file = dir.join("cover.bin");
    fs::write(&cover_file, b"cover-bytes").unwrap();
    run_ok(&["library", "cover", db, "1", cover_file.to_str().unwrap()]);
    let cover_out = dir.join("cover-out.bin");
    run_ok(&[
        "library",
        "blob",
        db,
        "1",
        "--cover",
        "--output",
        cover_out.to_str().unwrap(),
    ]);
    assert_eq!(fs::read(&cover_out).unwrap(), b"cover-bytes");

    // Audio CLI round-trip.
    run_ok(&[
        "library",
        "audio-resume",
        db,
        "audio:book",
        "--track",
        "track-1",
        "--offset-ms",
        "1234",
        "--rate",
        "1.25",
    ]);
    let resume: serde_json::Value = serde_json::from_str(&run_ok(&[
        "library",
        "audio-resume-get",
        db,
        "audio:book",
        "--json",
    ]))
    .unwrap();
    assert_eq!(resume["found"], true);
    assert_eq!(resume["position"]["track_id"], "track-1");
    assert_eq!(resume["position"]["offset_ms"], 1234);
    let bookmark: serde_json::Value = serde_json::from_str(&run_ok(&[
        "library",
        "audio-bookmark",
        db,
        "audio:book",
        "--label",
        "Mark",
        "--track",
        "track-1",
        "--offset-ms",
        "42",
        "--json",
    ]))
    .unwrap();
    assert!(bookmark["id"].as_i64().unwrap() > 0);
    let marks: serde_json::Value = serde_json::from_str(&run_ok(&[
        "library",
        "audio-bookmarks",
        db,
        "audio:book",
        "--json",
    ]))
    .unwrap();
    assert_eq!(marks.as_array().unwrap().len(), 1);
    assert_eq!(marks[0]["label"], "Mark");

    // Fixed PDF import + fixed progress; backup round-trip; delete.
    let pdf = repo_root()
        .join("tests")
        .join("fixtures")
        .join("pdf-public-text.pdf");
    let imported_pdf: serde_json::Value = serde_json::from_str(&run_ok(&[
        "library",
        "import",
        db,
        pdf.to_str().unwrap(),
        "--unique",
        "--json",
    ]))
    .unwrap();
    let pdf_id = imported_pdf["id"].as_i64().unwrap();
    run_ok(&["library", "fixed-progress", db, &pdf_id.to_string(), "0"]);
    let bad_page = run(&["library", "fixed-progress", db, &pdf_id.to_string(), "5"]);
    assert!(!bad_page.status.success());
    let backup = dir.join("backup.sqlite");
    run_ok(&["library", "backup", db, backup.to_str().unwrap()]);
    let backup_books: serde_json::Value = serde_json::from_str(&run_ok(&[
        "library",
        "books",
        backup.to_str().unwrap(),
        "--json",
    ]))
    .unwrap();
    assert_eq!(backup_books.as_array().unwrap().len(), 2);
    run_ok(&["library", "delete", db, "1"]);
    let books: serde_json::Value =
        serde_json::from_str(&run_ok(&["library", "books", db, "--json"])).unwrap();
    assert_eq!(books.as_array().unwrap().len(), 1);
    assert_eq!(books[0]["id"], pdf_id);

    // Foreign / future schema rejection leaves the file untouched.
    let future = dir.join("future.sqlite");
    {
        let conn = rusqlite::Connection::open(&future).unwrap();
        conn.execute_batch(
            "CREATE TABLE books(id INTEGER);PRAGMA application_id=1163416131;PRAGMA user_version=8;",
        )
        .unwrap();
    }
    let rejected = run(&["library", "books", future.to_str().unwrap()]);
    assert!(!rejected.status.success());
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("Not an EXReader library or unsupported schema version"),
        "stderr={}",
        String::from_utf8_lossy(&rejected.stderr)
    );
    {
        let conn = rusqlite::Connection::open(&future).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 8);
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_sample_epub_import_keeps_exact_title_after_reopen() {
    let dir = temp_dir();
    let db = dir.join("library.sqlite");
    let db = db.to_str().unwrap();
    let epub = repo_root()
        .join("tests")
        .join("fixtures")
        .join("sample.epub");
    let imported: serde_json::Value = serde_json::from_str(&run_ok(&[
        "library",
        "import",
        db,
        epub.to_str().unwrap(),
        "--json",
    ]))
    .unwrap();
    assert_eq!(imported["id"], 1);
    assert_eq!(imported["format"], "EPUB");

    let books: serde_json::Value =
        serde_json::from_str(&run_ok(&["library", "books", db, "--json"])).unwrap();
    assert_eq!(books.as_array().unwrap().len(), 1);
    assert_eq!(books[0]["title"], "Native EPUB");
    assert_eq!(books[0]["author"], "");

    // A separate CLI invocation reopens the SQLite file and sees the same title.
    let reopened: serde_json::Value = serde_json::from_str(&run_ok(&[
        "library",
        "books",
        db,
        "--query",
        "Native EPUB",
        "--json",
    ]))
    .unwrap();
    let reopened = reopened.as_array().unwrap();
    assert_eq!(reopened.len(), 1);
    assert_eq!(reopened[0]["title"], "Native EPUB");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_text_index_end_to_end() {
    let dir = temp_dir();
    let db = dir.join("index.sqlite");
    let db = db.to_str().unwrap();
    let first = dir.join("first.txt");
    let second = dir.join("second.txt");
    fs::write(&first, b"banana").unwrap();
    fs::write(&second, b"banana bandana").unwrap();

    let info: serde_json::Value =
        serde_json::from_str(&run_ok(&["text-index", "info", "--json"])).unwrap();
    assert_eq!(info["available"], true);

    run_ok(&[
        "text-index",
        "put",
        db,
        "src",
        "p1",
        first.to_str().unwrap(),
    ]);
    let hits: serde_json::Value = serde_json::from_str(&run_ok(&[
        "text-index",
        "query",
        db,
        "ana",
        "--source",
        "src",
        "--json",
    ]))
    .unwrap();
    let hits = hits.as_array().unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0]["part"], "p1");
    assert_eq!(hits[0]["start"], 1);
    assert_eq!(hits[0]["end"], 4);
    assert_eq!(hits[1]["start"], 3);
    assert_eq!(hits[1]["end"], 6);

    // Replace and remove workflows.
    let replace_arg1 = format!("p1={}", first.to_str().unwrap());
    let replace_arg2 = format!("p2={}", second.to_str().unwrap());
    run_ok(&[
        "text-index",
        "replace",
        db,
        "src",
        &replace_arg1,
        &replace_arg2,
    ]);
    let hits: serde_json::Value =
        serde_json::from_str(&run_ok(&["text-index", "query", db, "ana", "--json"])).unwrap();
    assert_eq!(hits.as_array().unwrap().len(), 5);
    run_ok(&["text-index", "remove", db, "src", "--part", "p1"]);
    let hits: serde_json::Value =
        serde_json::from_str(&run_ok(&["text-index", "query", db, "ana", "--json"])).unwrap();
    assert_eq!(hits.as_array().unwrap().len(), 3);
    assert!(
        hits.as_array()
            .unwrap()
            .iter()
            .all(|hit| hit["part"] == "p2")
    );
    run_ok(&["text-index", "remove", db, "src"]);
    let hits: serde_json::Value =
        serde_json::from_str(&run_ok(&["text-index", "query", db, "ana", "--json"])).unwrap();
    assert_eq!(hits.as_array().unwrap().len(), 0);

    // Invalid query and future index schema are non-zero exits.
    let invalid = run(&["text-index", "query", db, ""]);
    assert!(!invalid.status.success());
    let future = dir.join("future-index.sqlite");
    {
        let conn = rusqlite::Connection::open(&future).unwrap();
        conn.execute_batch(
            "CREATE TABLE text_items(id INTEGER);PRAGMA application_id=1163416137;PRAGMA user_version=2;",
        )
        .unwrap();
    }
    let rejected = run(&["text-index", "query", future.to_str().unwrap(), "ana"]);
    assert!(!rejected.status.success());
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("Not an EXReader text index or unsupported schema"),
        "stderr={}",
        String::from_utf8_lossy(&rejected.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}
