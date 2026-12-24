// SPDX-License-Identifier: MIT

//! Native FTS5 full-text index regression tests using isolated temporary databases.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use exreader_core::error::{Control, Error, Limits, Status};
use exreader_library::{TextHit, TextIndex};
use rusqlite::Connection;

static NEXT: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "exreader-textindex-test-{}-{}-{serial}",
        tag,
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("temp dir");
    path
}

fn raw(path: &Path) -> Connection {
    Connection::open(path).expect("raw sqlite")
}

fn status<T>(result: Result<T, Error>) -> Status {
    match result {
        Ok(_) => panic!("expected error"),
        Err(error) => error.status,
    }
}

fn collect(query: &mut exreader_library::TextQuery) -> Vec<TextHit> {
    let mut hits = Vec::new();
    while let Some(hit) = query.next_hit(None).expect("next hit") {
        hits.push(hit);
    }
    assert!(query.next_hit(None).expect("eof").is_none());
    hits
}

#[test]
fn available_schema_reopen_and_foreign_rejection() {
    assert!(TextIndex::available(), "bundled SQLite must provide FTS5");
    let dir = temp_dir("schema");
    let db = dir.join("index.sqlite");
    {
        let index = TextIndex::open(db.to_str().unwrap()).unwrap();
        index.put("src", "p", b"banana", None).unwrap();
    }
    {
        let conn = raw(&db);
        let app: i64 = conn
            .query_row("PRAGMA application_id", [], |row| row.get(0))
            .unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(app, 1_163_416_137);
        assert_eq!(version, 1);
        for name in ["text_items", "text_fts", "text_items_zero"] {
            let count: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name=?1",
                    [name],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "missing {name}");
        }
        // Advisory index is recreated on existing schema 1 files.
        conn.execute_batch("DROP INDEX text_items_zero;").unwrap();
    }
    {
        let index = TextIndex::open(db.to_str().unwrap()).unwrap();
        let mut query = index.query(Some("src"), b"ana", None).unwrap();
        assert_eq!(collect(&mut query).len(), 2);
        drop(query);
    }
    {
        let conn = raw(&db);
        let count: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='text_items_zero'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }
    // Foreign and future schemas are rejected untouched.
    let foreign = dir.join("foreign.sqlite");
    {
        let conn = Connection::open(&foreign).unwrap();
        conn.execute_batch(
            "CREATE TABLE text_items(id INTEGER);PRAGMA application_id=7;PRAGMA user_version=1;",
        )
        .unwrap();
    }
    assert_eq!(
        status(TextIndex::open(foreign.to_str().unwrap())),
        Status::Database
    );
    let future = dir.join("future.sqlite");
    {
        let conn = Connection::open(&future).unwrap();
        conn.execute_batch(
            "CREATE TABLE text_items(id INTEGER);PRAGMA application_id=1163416137;PRAGMA user_version=2;",
        )
        .unwrap();
    }
    assert_eq!(
        status(TextIndex::open(future.to_str().unwrap())),
        Status::Database
    );
    {
        let conn = raw(&future);
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 2);
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn put_query_order_overlap_sources_and_live_guard() {
    let index = TextIndex::open(":memory:").unwrap();
    index.put("s1", "p1", b"banana", None).unwrap();
    index.put("s2", "p0", b"banana bandana", None).unwrap();
    index.put("s1", "p2", b"banana", None).unwrap();
    index.put("s1", "", b"empty part banana", None).unwrap();

    // Overlapping matches in insertion order, then UTF-8 byte range.
    let mut query = index.query(None, b"ana", None).unwrap();
    let hits = collect(&mut query);
    assert_eq!(hits.len(), 9);
    let first: Vec<_> = hits
        .iter()
        .map(|hit| (hit.source.as_str(), hit.part.as_str(), hit.start, hit.end))
        .collect();
    assert_eq!(
        &first[..5],
        &[
            ("s1", "p1", 1, 4),
            ("s1", "p1", 3, 6),
            ("s2", "p0", 1, 4),
            ("s2", "p0", 3, 6),
            ("s2", "p0", 11, 14),
        ]
    );
    assert_eq!(&first[5..7], &[("s1", "p2", 1, 4), ("s1", "p2", 3, 6)]);
    assert_eq!(first[7], ("s1", "", 12, 15));
    assert_eq!(first[8], ("s1", "", 14, 17));
    assert_eq!(hits[0].text, "banana");
    assert_eq!((hits[0].start, hits[0].end), (1, 4));
    // Dropping the query releases the handle for writing.
    drop(query);

    // Source filtering, 2-character (non-trigram) fallback, and trigram path.
    let mut query = index.query(Some("s2"), b"ana", None).unwrap();
    let hits = collect(&mut query);
    assert_eq!(hits.len(), 3);
    assert!(hits.iter().all(|hit| hit.source == "s2"));
    drop(query);
    let mut query = index.query(None, b"an", None).unwrap();
    let hits = collect(&mut query);
    assert_eq!(hits.len(), 10);
    drop(query);
    let mut query = index.query(None, b"band", None).unwrap();
    let hits = collect(&mut query);
    assert_eq!(hits.len(), 1);
    assert_eq!((hits[0].start, hits[0].end), (7, 11));
    drop(query);
    let mut query = index.query(Some("missing"), b"ana", None).unwrap();
    assert_eq!(collect(&mut query).len(), 0);
    drop(query);

    // Unicode byte offsets.
    index
        .put("uni", "p", "零一二三四五".as_bytes(), None)
        .unwrap();
    let mut query = index
        .query(Some("uni"), "一二三四".as_bytes(), None)
        .unwrap();
    let hits = collect(&mut query);
    assert_eq!(hits.len(), 1);
    assert_eq!((hits[0].start, hits[0].end), (3, 15));
    drop(query);

    // Active query blocks writes and additional queries until dropped.
    let mut query = index.query(None, b"ban", None).unwrap();
    assert_eq!(status(index.put("s1", "p3", b"x", None)), Status::Argument);
    assert_eq!(status(index.remove("s1", None, None)), Status::Argument);
    assert_eq!(
        status(index.query(None, b"x", None).map(|_| ())),
        Status::Argument
    );
    assert!(query.next_hit(None).unwrap().is_some());
    drop(query);
    index.put("s1", "p3", b"x", None).unwrap();

    // Validation errors.
    assert_eq!(status(index.put("", "p", b"x", None)), Status::Argument);
    assert_eq!(
        status(index.put("s1", &"p".repeat(4097), b"x", None)),
        Status::Limit
    );
    assert_eq!(
        status(index.put("s1", "p", b"\xff", None)),
        Status::Encoding
    );
    assert_eq!(
        status(index.query(None, b"", None).map(|_| ())),
        Status::Argument
    );
    assert_eq!(
        status(index.query(None, &vec![b'x'; 4097], None).map(|_| ())),
        Status::Limit
    );
    assert_eq!(
        status(index.query(None, b"\xff", None).map(|_| ())),
        Status::Encoding
    );
    assert_eq!(
        status(index.put("s1", "p", &vec![b'a'; Limits::MAX_TEXT], None)),
        Status::Limit
    );
}

#[test]
fn nul_rows_fts_union_and_short_query_instr_path() {
    let index = TextIndex::open(":memory:").unwrap();
    index.put("a", "plain", b"banana", None).unwrap();
    index.put("a", "nul", b"a\0banana\0ana", None).unwrap();
    index.put("b", "plain", b"banana", None).unwrap();
    // Trigram query includes the has_zero row via the scoped union.
    let mut query = index.query(None, b"ana", None).unwrap();
    let hits = collect(&mut query);
    let parts: Vec<_> = hits.iter().map(|hit| hit.part.as_str()).collect();
    assert_eq!(
        parts,
        vec!["plain", "plain", "nul", "nul", "nul", "plain", "plain"]
    );
    drop(query);
    let mut query = index.query(Some("a"), b"ana", None).unwrap();
    let hits = collect(&mut query);
    assert_eq!(hits.len(), 5);
    assert_eq!(
        &hits[0..2]
            .iter()
            .map(|h| h.part.as_str())
            .collect::<Vec<_>>(),
        &["plain", "plain"]
    );
    assert_eq!(
        &hits[2..5]
            .iter()
            .map(|h| (h.start, h.end))
            .collect::<Vec<_>>(),
        &[(3, 6), (5, 8), (9, 12)]
    );
    drop(query);
    // Query containing NUL takes the raw instr path and preserves NUL bytes.
    let mut query = index.query(Some("a"), b"a\0b", None).unwrap();
    let hits = collect(&mut query);
    assert_eq!(hits.len(), 1);
    assert_eq!((hits[0].start, hits[0].end), (0, 3));
    assert_eq!(hits[0].text.as_bytes(), b"a\0banana\0ana");
    drop(query);
    let mut query = index.query(Some("a"), b"\0ana", None).unwrap();
    let hits = collect(&mut query);
    assert_eq!(hits.len(), 1);
    assert_eq!((hits[0].start, hits[0].end), (8, 12));
    drop(query);
}

#[test]
fn replace_remove_rollback_and_cancellation() {
    let index = TextIndex::open(":memory:").unwrap();
    index.put("s", "old1", b"old alpha", None).unwrap();
    index.put("s", "old2", b"old beta", None).unwrap();
    index.put("keep", "p", b"keep alpha", None).unwrap();

    // Replace swaps the entire source atomically.
    index
        .replace(
            "s",
            vec![
                Ok(("n1".to_owned(), b"new gamma".to_vec())),
                Ok(("n2".to_owned(), b"new delta".to_vec())),
            ],
            None,
        )
        .unwrap();
    let mut query = index.query(Some("s"), b"old", None).unwrap();
    assert_eq!(collect(&mut query).len(), 0);
    drop(query);
    let mut query = index.query(Some("s"), b"new", None).unwrap();
    let hits = collect(&mut query);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].part, "n1");
    assert_eq!(hits[1].part, "n2");
    drop(query);
    let mut query = index.query(Some("keep"), b"alpha", None).unwrap();
    assert_eq!(collect(&mut query).len(), 1);
    drop(query);

    // Duplicate part IDs fail and roll back the previous replacement.
    let duplicate = index
        .replace(
            "s",
            vec![
                Ok(("dup".to_owned(), b"first".to_vec())),
                Ok(("dup".to_owned(), b"second".to_vec())),
            ],
            None,
        )
        .unwrap_err();
    assert_eq!(duplicate.status, Status::Argument);
    assert_eq!(
        duplicate.message,
        "Index provider returned duplicate part IDs"
    );
    let mut query = index.query(Some("s"), b"new", None).unwrap();
    assert_eq!(collect(&mut query).len(), 2);
    drop(query);

    // Provider errors propagate and roll back.
    let provider_error = index
        .replace(
            "s",
            vec![
                Ok(("partial".to_owned(), b"partial text".to_vec())),
                Err(Error::argument("provider boom")),
            ],
            None,
        )
        .unwrap_err();
    assert_eq!(provider_error.status, Status::Argument);
    assert_eq!(provider_error.message, "provider boom");
    let mut query = index.query(Some("s"), b"partial", None).unwrap();
    assert_eq!(collect(&mut query).len(), 0);
    drop(query);
    let mut query = index.query(Some("s"), b"new", None).unwrap();
    assert_eq!(collect(&mut query).len(), 2);
    drop(query);

    // Oversized or invalid provider parts roll back.
    assert_eq!(
        status(index.replace(
            "s",
            vec![Ok(("bad".to_owned(), vec![b'a'; Limits::MAX_TEXT]))],
            None
        )),
        Status::Limit
    );
    assert_eq!(
        status(index.replace("s", vec![Ok(("bad".to_owned(), b"\xff".to_vec()))], None)),
        Status::Encoding
    );
    let mut query = index.query(Some("s"), b"new", None).unwrap();
    assert_eq!(collect(&mut query).len(), 2);
    drop(query);

    // Empty sequence clears the source.
    index
        .replace(
            "s",
            std::iter::empty::<Result<(String, Vec<u8>), Error>>(),
            None,
        )
        .unwrap();
    let mut query = index.query(Some("s"), b"new", None).unwrap();
    assert_eq!(collect(&mut query).len(), 0);
    drop(query);
    assert_eq!(
        status(index.replace(
            "",
            std::iter::empty::<Result<(String, Vec<u8>), Error>>(),
            None
        )),
        Status::Argument
    );

    // Remove part leaves other parts and other sources; remove source clears all.
    index.put("s", "p1", b"same one", None).unwrap();
    index.put("s", "p2", b"same two", None).unwrap();
    index.remove("s", Some("p1"), None).unwrap();
    let mut query = index.query(Some("s"), b"same", None).unwrap();
    let hits = collect(&mut query);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].part, "p2");
    drop(query);
    index.remove("s", None, None).unwrap();
    let mut query = index.query(Some("s"), b"same", None).unwrap();
    assert_eq!(collect(&mut query).len(), 0);
    drop(query);
    let mut query = index.query(Some("keep"), b"keep", None).unwrap();
    assert_eq!(collect(&mut query).len(), 1);
    drop(query);

    // Cancellation discards writes and invalidates active queries.
    let cancelled = || true;
    let control = Control::with_cancel(&cancelled);
    assert_eq!(
        status(index.put("s", "cancel", b"never", Some(&control))),
        Status::Cancelled
    );
    assert_eq!(
        status(index.query(None, b"never", Some(&control)).map(|_| ())),
        Status::Cancelled
    );
    assert_eq!(
        status(index.replace(
            "s",
            vec![Ok(("x".to_owned(), b"never".to_vec()))],
            Some(&control)
        )),
        Status::Cancelled
    );
    let mut query = index.query(Some("s"), b"never", None).unwrap();
    assert_eq!(
        query.next_hit(Some(&control)).unwrap_err().status,
        Status::Cancelled
    );
    assert_eq!(query.next_hit(None).unwrap_err().status, Status::Argument);
    drop(query);
    let mut query = index.query(Some("s"), b"never", None).unwrap();
    assert_eq!(collect(&mut query).len(), 0);
}

#[test]
fn query_outlives_close_and_corrupt_rows_invalidate() {
    let dir = temp_dir("lifetime");
    let db = dir.join("index.sqlite");
    let index = TextIndex::open(db.to_str().unwrap()).unwrap();
    index.put("s", "good", b"banana", None).unwrap();
    index.put("s", "bad", b"anx", None).unwrap();
    index.put("s", "nul", b"a\0b", None).unwrap();
    let mut query = index.query(Some("s"), b"a", None).unwrap();
    drop(index);
    // Query retains the connection after the index handle is dropped.
    let first = query.next_hit(None).unwrap().unwrap();
    assert_eq!(first.part, "good");
    drop(query);

    // Corrupt stored rows are reported as Database and poison the query.
    {
        let conn = raw(&db);
        conn.execute_batch("UPDATE text_items SET body=CAST(x'616eff' AS TEXT) WHERE part='bad';")
            .unwrap();
    }
    let index = TextIndex::open(db.to_str().unwrap()).unwrap();
    let mut query = index.query(Some("s"), b"an", None).unwrap();
    assert_eq!(query.next_hit(None).unwrap().unwrap().part, "good");
    assert_eq!(query.next_hit(None).unwrap().unwrap().part, "good");
    let error = query.next_hit(None).unwrap_err();
    assert_eq!(error.status, Status::Database);
    assert_eq!(query.next_hit(None).unwrap_err().status, Status::Argument);
    drop(query);
    {
        let conn = raw(&db);
        conn.execute_batch(
            "UPDATE text_items SET body='anx' WHERE part='bad';\
             UPDATE text_items SET has_zero=0 WHERE part='nul';",
        )
        .unwrap();
    }
    let mut query = index.query(Some("s"), b"an", None).unwrap();
    assert_eq!(query.next_hit(None).unwrap().unwrap().part, "good");
    assert_eq!(query.next_hit(None).unwrap().unwrap().part, "good");
    assert_eq!(query.next_hit(None).unwrap().unwrap().part, "bad");
    drop(query);
    // The has_zero marker is inconsistent with the stored NUL body.
    let mut query = index.query(Some("s"), b"a\0b", None).unwrap();
    let error = query.next_hit(None).unwrap_err();
    assert_eq!(error.status, Status::Database);
    assert_eq!(error.message, "Invalid indexed NUL marker");
    drop(query);
    let _ = fs::remove_dir_all(&dir);
}
