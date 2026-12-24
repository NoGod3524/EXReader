// SPDX-License-Identifier: MIT

//! Native library regression tests using isolated temporary databases.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use exreader_core::anchor::Anchor;
use exreader_core::error::{Format, Status};
use exreader_core::fixed::{AnchorState, FixedDocument};
use exreader_core::source::ByteSource;
use exreader_formats::open_memory as open_document;
use exreader_library::{
    AudioBookmark, AudioCheckpoint, EpubLocation, EpubNote, FixedNote, Library, Note,
};
use rusqlite::Connection;

static NEXT: AtomicU64 = AtomicU64::new(1);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .canonicalize()
        .expect("repo root")
}

fn fixture(name: &str) -> Vec<u8> {
    fs::read(repo_root().join("tests").join("fixtures").join(name)).expect("fixture")
}

fn temp_dir(tag: &str) -> PathBuf {
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "exreader-library-test-{}-{}-{serial}",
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

#[track_caller]
fn assert_status<T>(result: Result<T, exreader_core::error::Error>, status: Status) {
    match result {
        Ok(_) => panic!("expected error status {status:?}"),
        Err(error) => assert_eq!(error.status, status, "unexpected error: {error}"),
    }
}

#[test]
fn schema_v7_foreign_future_and_migrations() {
    let dir = temp_dir("schema");
    let fresh = dir.join("fresh.sqlite");
    {
        let library = Library::open(fresh.to_str().unwrap()).expect("open fresh");
        let book = library
            .import(Format::Txt, b"Exact text", Some("First"))
            .expect("import");
        assert_eq!(book, 1);
        drop(library);
    }
    {
        let conn = raw(&fresh);
        let app: i64 = conn
            .query_row("PRAGMA application_id", [], |row| row.get(0))
            .unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(app, 1_163_416_131);
        assert_eq!(version, 7);
        for name in [
            "books",
            "notes",
            "fixed_notes",
            "audio_resume",
            "audio_marks",
            "book_progress",
            "epub_bounded_books",
            "epub_progress",
            "epub_notes",
            "books_progress_changed",
            "fixed_notes_book",
            "audio_marks_key",
            "notes_book",
            "epub_notes_book",
        ] {
            let count: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name=?1",
                    [name],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "missing schema object {name}");
        }
    }
    // Foreign and future schemas are rejected untouched.
    let foreign = dir.join("foreign.sqlite");
    {
        let conn = Connection::open(&foreign).unwrap();
        conn.execute_batch(
            "CREATE TABLE books(id INTEGER PRIMARY KEY);\
             PRAGMA application_id=42;PRAGMA user_version=7;",
        )
        .unwrap();
    }
    assert_status(Library::open(foreign.to_str().unwrap()), Status::Database);
    {
        let conn = raw(&foreign);
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 7);
    }
    let future = dir.join("future.sqlite");
    {
        let conn = Connection::open(&future).unwrap();
        conn.execute_batch(
            "CREATE TABLE books(id INTEGER PRIMARY KEY);\
             PRAGMA application_id=1163416131;PRAGMA user_version=8;",
        )
        .unwrap();
    }
    assert_status(Library::open(future.to_str().unwrap()), Status::Database);
    {
        let conn = raw(&future);
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 8);
        let count: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='epub_notes'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }
    let _ = fs::remove_dir_all(&dir);
}

fn legacy_schema(path: &Path, version: i32, conflict: bool) {
    let _ = fs::remove_file(path);
    let conn = raw(path);
    conn.execute_batch(
        "CREATE TABLE books(id INTEGER PRIMARY KEY,format INTEGER NOT NULL,title TEXT NOT NULL,author TEXT NOT NULL DEFAULT '',tags TEXT NOT NULL DEFAULT '',favorite INTEGER NOT NULL DEFAULT 0,status INTEGER NOT NULL DEFAULT 0,position INTEGER NOT NULL DEFAULT 0,text_size INTEGER NOT NULL,source BLOB NOT NULL,cover BLOB);\
         CREATE TABLE notes(id INTEGER PRIMARY KEY,book_id INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,start INTEGER NOT NULL CHECK(start>=0),end INTEGER NOT NULL CHECK(end>=start),text TEXT NOT NULL);CREATE INDEX notes_book ON notes(book_id);\
         INSERT INTO books VALUES(11,1,'Legacy title','Legacy author','old tags',1,2,5,21,x'4c6567616379206f726967696e616c20746578742e',x'636f766572');\
         INSERT INTO notes VALUES(17,11,1,4,'Legacy comment');PRAGMA application_id=1163416131;PRAGMA user_version=1;",
    )
    .unwrap();
    if version >= 2 {
        conn.execute_batch(
            "ALTER TABLE notes ADD COLUMN anchor_exact TEXT;ALTER TABLE notes ADD COLUMN anchor_prefix TEXT;ALTER TABLE notes ADD COLUMN anchor_suffix TEXT;ALTER TABLE notes ADD COLUMN anchor_chapter TEXT;",
        )
        .unwrap();
    }
    if version >= 3 {
        conn.execute_batch(
            "CREATE TABLE fixed_notes(id INTEGER PRIMARY KEY,book_id INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,page INTEGER NOT NULL,start INTEGER NOT NULL,end INTEGER NOT NULL,text TEXT NOT NULL,page_id TEXT NOT NULL,exact BLOB NOT NULL,prefix BLOB NOT NULL,suffix BLOB NOT NULL);CREATE INDEX fixed_notes_book ON fixed_notes(book_id,page,start);",
        )
        .unwrap();
    }
    if version >= 4 {
        conn.execute_batch(
            "CREATE TABLE audio_resume(audio_id TEXT PRIMARY KEY,track_id TEXT NOT NULL,offset BLOB NOT NULL,rate REAL NOT NULL);CREATE TABLE audio_marks(id INTEGER PRIMARY KEY,audio_id TEXT NOT NULL,track_id TEXT NOT NULL,offset BLOB NOT NULL,rate REAL NOT NULL,label TEXT NOT NULL);CREATE INDEX audio_marks_key ON audio_marks(audio_id,id);",
        )
        .unwrap();
    }
    if version >= 5 {
        conn.execute_batch(
            "CREATE TABLE book_progress(book_id INTEGER PRIMARY KEY REFERENCES books(id) ON DELETE CASCADE,position INTEGER NOT NULL,state INTEGER NOT NULL,prefix TEXT,suffix TEXT,chapter TEXT);\
             CREATE TRIGGER books_progress_changed AFTER UPDATE OF position ON books WHEN OLD.position<>NEW.position BEGIN DELETE FROM book_progress WHERE book_id=NEW.id;END;\
             INSERT INTO book_progress VALUES(11,5,1,'Legac','y original text.',NULL);",
        )
        .unwrap();
    }
    if version >= 6 {
        conn.execute_batch(
            "ALTER TABLE notes ADD COLUMN location_state INTEGER NOT NULL DEFAULT 1 CHECK(location_state BETWEEN 0 AND 3);",
        )
        .unwrap();
    }
    conn.execute_batch(&format!("PRAGMA user_version={version};"))
        .unwrap();
    if conflict {
        conn.execute_batch("CREATE TABLE epub_notes(conflict INTEGER);")
            .unwrap();
    }
}

#[test]
fn schema_migrations_preserve_legacy_data_and_rollback_conflicts() {
    let dir = temp_dir("migrate");
    for version in 1..=6 {
        let path = dir.join(format!("legacy-{version}.sqlite"));
        legacy_schema(&path, version, true);
        assert_status(Library::open(path.to_str().unwrap()), Status::Database);
        {
            let conn = raw(&path);
            let stored_version: i64 = conn
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            assert_eq!(stored_version, i64::from(version));
            let bounded: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name='epub_bounded_books'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(bounded, 0);
            if version == 1 {
                let cols: i64 = conn
                    .query_row(
                        "SELECT count(*) FROM pragma_table_info('notes') WHERE name='anchor_exact'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(cols, 0);
            }
            conn.execute_batch("DROP TABLE epub_notes;").unwrap();
        }
        let library = Library::open(path.to_str().unwrap()).expect("migrate");
        let books = library.books(None).unwrap();
        assert_eq!(books.len(), 1);
        assert_eq!(books[0].id, 11);
        assert_eq!(books[0].format, Format::Txt);
        assert_eq!(books[0].title, "Legacy title");
        assert_eq!(books[0].author, "Legacy author");
        assert_eq!(books[0].tags, "old tags");
        assert_eq!(books[0].favorite, 1);
        assert_eq!(books[0].status, 2);
        assert_eq!(books[0].position, 5);
        let notes = library.notes(11).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].id, 17);
        assert_eq!((notes[0].start, notes[0].end), (1, 4));
        assert_eq!(notes[0].text, "Legacy comment");
        let (progress, state) = library.progress_get(11).unwrap();
        assert_eq!(progress.start, Some(5));
        assert_eq!(progress.end, Some(5));
        if version >= 5 {
            assert_eq!(state, AnchorState::Found);
            assert_eq!(progress.prefix.as_deref(), Some("Legac"));
            assert_eq!(progress.suffix.as_deref(), Some("y original text."));
        } else {
            assert_eq!(state, AnchorState::Legacy);
            assert_eq!(progress.exact, None);
        }
        assert_eq!(library.blob(11, false).unwrap(), b"Legacy original text.");
        assert_eq!(library.blob(11, true).unwrap(), b"cover");
        let document = library.document(11).unwrap();
        assert_eq!(document.text(), "Legacy original text.");
        let info = library.epub_info_get(11);
        assert_status(info, Status::Format);
        drop(library);
        {
            let conn = raw(&path);
            let version_now: i64 = conn
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            assert_eq!(version_now, 7);
            let notes_table: i64 = conn
                .query_row("SELECT count(*) FROM epub_notes", [], |row| row.get(0))
                .unwrap();
            assert_eq!(notes_table, 0);
        }
        // Reopen is idempotent.
        let reopened = Library::open(path.to_str().unwrap()).unwrap();
        assert_eq!(reopened.books(None).unwrap().len(), 1);
        drop(reopened);
        let _ = fs::remove_file(&path);
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn import_unique_books_update_blob_cover_backup_delete() {
    let dir = temp_dir("import");
    let db = dir.join("library.sqlite");
    let library = Library::open(db.to_str().unwrap()).unwrap();
    let text = b"Exact text";
    let first = library.import(Format::Txt, text, Some("First")).unwrap();
    assert_eq!(first, 1);
    let books = library.books(Some("First")).unwrap();
    assert_eq!(books.len(), 1);
    assert_eq!(books[0].title, "First");
    assert_eq!(books[0].author, "");
    assert_eq!(books[0].tags, "");
    assert_eq!(books[0].format, Format::Txt);
    assert_eq!(books[0].position, 0);

    let (dup, created) = library
        .import_unique(Format::Txt, text, Some("Ignored title"))
        .unwrap();
    assert_eq!((dup, created), (first, false));
    let (dup2, created2) = library
        .import_unique(Format::Txt, b"Exact texT", None)
        .unwrap();
    assert_ne!(dup2, first);
    assert!(created2);
    let (dup3, created3) = library.import_unique(Format::Html, text, None).unwrap();
    assert_ne!(dup3, first);
    assert!(created3);
    let plain_dup = library
        .import(Format::Txt, text, Some("Duplicate allowed"))
        .unwrap();
    assert_ne!(plain_dup, first);
    let (again, created4) = library.import_unique(Format::Txt, text, None).unwrap();
    assert_eq!((again, created4), (first, false));
    assert_eq!(library.books(None).unwrap().len(), 4);
    assert_status(
        library.import_unique(Format::Custom, text, None),
        Status::Argument,
    );
    assert_status(
        library.import_unique(Format::Pdf, b"bad", None),
        Status::Format,
    );
    assert_eq!(library.books(None).unwrap().len(), 4);
    assert_eq!(library.books(Some("%_!")).unwrap().len(), 0);
    assert_status(library.books(Some(&"x".repeat(4097))), Status::Limit);

    // Cover, notes and progress survive a unique dedup hit.
    let note = Note {
        book_id: first,
        start: 0,
        end: 5,
        text: "Note".to_owned(),
        ..Note::default()
    };
    let note_id = library.note(&note).unwrap();
    library.cover(first, Some(b"cover")).unwrap();
    let doc = library.document(first).unwrap();
    let point = Anchor::create(&doc, 3, 3).unwrap();
    library.progress(first, &point).unwrap();
    let (again, created5) = library.import_unique(Format::Txt, text, None).unwrap();
    assert_eq!((again, created5), (first, false));
    let mut books = library.books(Some("First")).unwrap();
    assert_eq!(books.len(), 1);
    assert_eq!(books[0].position, 3);
    assert_eq!(library.blob(first, true).unwrap(), b"cover");
    let notes = library.notes(first).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].id, note_id);
    assert_eq!(notes[0].text, "Note");

    // Updating metadata can invalidate a stored selector when position changes.
    books[0].favorite = 1;
    books[0].status = 2;
    books[0].title = "First edited".to_owned();
    books[0].tags = "tag".to_owned();
    library.update(&books[0]).unwrap();
    let stored = library.books(Some("edited")).unwrap();
    assert_eq!(stored[0].favorite, 1);
    assert_eq!(stored[0].status, 2);
    assert_eq!(stored[0].tags, "tag");
    books[0].position = 10;
    library.update(&books[0]).unwrap();
    books[0].position = 6;
    library.update(&books[0]).unwrap();
    let (progress, state) = library.progress_get(first).unwrap();
    assert_eq!(state, AnchorState::Legacy);
    assert_eq!(progress.start, Some(6));
    books[0].position = 11;
    assert_status(library.update(&books[0]), Status::Argument);

    // Notes outside the stored extent fail.
    let bad_note = Note {
        book_id: first,
        start: 0,
        end: 99,
        text: "bad".to_owned(),
        ..Note::default()
    };
    assert_status(library.note(&bad_note), Status::Argument);

    // Cover size limit and missing book errors.
    assert_status(
        library.cover(first, Some(&vec![0u8; 8 * 1024 * 1024 + 1])),
        Status::Argument,
    );
    assert_status(library.cover(9999, Some(b"x")), Status::Argument);
    assert_status(library.blob(9999, false), Status::Argument);

    // Fixed PDF import, fixed progress, and extent compatibility.
    let pdf = fixture("pdf-public-text.pdf");
    let pdf_id = library.import(Format::Pdf, &pdf, None).unwrap();
    let fixed_books: Vec<_> = library
        .books(None)
        .unwrap()
        .into_iter()
        .filter(|book| book.id == pdf_id)
        .collect();
    assert_eq!(fixed_books.len(), 1);
    assert_eq!(fixed_books[0].format, Format::Pdf);
    let fixed = library.fixed(pdf_id, None, None).unwrap();
    let pages = fixed.page_count();
    assert!(pages >= 1);
    drop(fixed);
    library.fixed_progress(pdf_id, 0).unwrap();
    assert_status(library.fixed_progress(pdf_id, pages), Status::Argument);
    assert_status(library.fixed_progress(first, 0), Status::Argument);
    let mut fixed_books = fixed_books;
    fixed_books[0].position = pages;
    assert_status(library.update(&fixed_books[0]), Status::Argument);
    fixed_books[0].position = 0;
    fixed_books[0].favorite = 1;
    library.update(&fixed_books[0]).unwrap();

    // Backup preserves every category and unique dedup still works after reopen.
    let backup = dir.join("backup.sqlite");
    let backup_str = backup.to_str().unwrap();
    library.backup(backup_str).unwrap();
    assert_status(library.backup(backup_str), Status::Database);
    drop(library);
    let other = Library::open(backup_str).unwrap();
    assert_eq!(other.books(None).unwrap().len(), 5);
    let (id, created6) = other.import_unique(Format::Txt, text, None).unwrap();
    assert_eq!((id, created6), (first, false));
    assert_eq!(other.blob(pdf_id, false).unwrap(), pdf);
    library_checks(&other);
    drop(other);
    // Delete cascades notes and progress.
    let reopened = Library::open(db.to_str().unwrap()).unwrap();
    reopened.delete(first).unwrap();
    assert_eq!(reopened.notes(first).unwrap().len(), 0);
    assert_status(reopened.progress_get(first), Status::Argument);
    {
        let conn = raw(&db);
        let notes: i64 = conn
            .query_row(
                "SELECT count(*) FROM notes WHERE book_id=?1",
                [first],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(notes, 0);
    }
    let _ = fs::remove_dir_all(&dir);
}

fn library_checks(library: &Library) {
    assert_status(library.delete(0), Status::Argument);
}

#[test]
fn notes_progress_and_reanchor_relocation() {
    let dir = temp_dir("reanchor");
    let db = dir.join("library.sqlite");
    let library = Library::open(db.to_str().unwrap()).unwrap();
    let text = b"Hello world, hello again.";
    let book = library.import(Format::Txt, text, Some("Book")).unwrap();
    let (progress, state) = library.progress_get(book).unwrap();
    assert_eq!(state, AnchorState::Legacy);
    assert_eq!(progress.start, Some(0));
    let document = library.document(book).unwrap();
    assert_eq!(document.text(), "Hello world, hello again.");

    // Progress point and stored anchor round-trip.
    let point = Anchor::create(&document, 5, 5).unwrap();
    library.progress(book, &point).unwrap();
    let (stored, state) = library.progress_get(book).unwrap();
    assert_eq!(state, AnchorState::Found);
    assert_eq!(stored.start, Some(5));
    assert_eq!(stored.end, Some(5));
    assert_eq!(stored.exact.as_deref(), Some(""));
    assert_eq!(stored.prefix.as_deref(), Some("Hello"));
    assert_eq!(stored.suffix.as_deref(), Some(" world, hello again."));
    assert_status(
        library.progress(
            book,
            &Anchor {
                start: Some(1),
                end: Some(2),
                exact: Some(String::new()),
                ..Anchor::default()
            },
        ),
        Status::Argument,
    );
    assert_status(
        library.progress(
            book,
            &Anchor {
                start: Some(usize::MAX),
                end: Some(usize::MAX),
                exact: Some(String::new()),
                ..Anchor::default()
            },
        ),
        Status::Argument,
    );

    // Notes capture selectors from stored text; comment-only update preserves selector.
    let world_id = library
        .note(&Note {
            book_id: book,
            start: 6,
            end: 11,
            text: "Quote".to_owned(),
            ..Note::default()
        })
        .unwrap();
    let mut notes = library.notes(book).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].anchor.exact.as_deref(), Some("world"));
    assert_eq!(notes[0].anchor.prefix.as_deref(), Some("Hello "));
    assert_eq!(notes[0].anchor.suffix.as_deref(), Some(", hello again."));
    let mut update = notes[0].clone();
    update.text = "Quote edited".to_owned();
    update.anchor = Anchor {
        start: Some(6),
        end: Some(11),
        ..Anchor::default()
    };
    assert_eq!(library.note(&update).unwrap(), world_id);
    notes = library.notes(book).unwrap();
    assert_eq!(notes[0].text, "Quote edited");
    assert_eq!(notes[0].anchor.exact.as_deref(), Some("world"));
    // Explicit replacement selector must match the range.
    let mut mismatch = notes[0].clone();
    mismatch.anchor = Anchor {
        start: Some(0),
        end: Some(5),
        exact: Some("world".to_owned()),
        ..Anchor::default()
    };
    assert_status(library.note(&mismatch), Status::Argument);
    // Selector-driven re-range with explicit anchor.
    let mut reranged = notes[0].clone();
    reranged.start = 0;
    reranged.end = 5;
    reranged.anchor = Anchor {
        start: Some(0),
        end: Some(5),
        exact: Some("Hello".to_owned()),
        prefix: Some(String::new()),
        suffix: Some(" world, hello again.".to_owned()),
        chapter: None,
    };
    assert_eq!(library.note(&reranged).unwrap(), world_id);
    // Restore world note for relocation below.
    let mut restored = library.notes(book).unwrap().remove(0);
    restored.start = 6;
    restored.end = 11;
    restored.anchor = Anchor {
        start: Some(6),
        end: Some(11),
        exact: Some("world".to_owned()),
        prefix: Some("Hello ".to_owned()),
        suffix: Some(", hello again.".to_owned()),
        chapter: None,
    };
    library.note(&restored).unwrap();
    let again_id = library
        .note(&Note {
            book_id: book,
            start: 19,
            end: 24,
            text: "Again".to_owned(),
            ..Note::default()
        })
        .unwrap();
    assert_ne!(again_id, world_id);
    library.note_text(again_id, "Again edited").unwrap();
    assert_status(library.note_text(9999, "x"), Status::Argument);
    assert_status(
        library.note(&Note {
            book_id: book,
            id: world_id,
            start: 0,
            end: 5,
            text: "missing".to_owned(),
            anchor: Anchor {
                start: Some(6),
                end: Some(11),
                exact: Some("world".to_owned()),
                ..Anchor::default()
            },
        }),
        Status::Argument,
    );
    // A fixed-book note request on a reflow book fails with Format.
    assert_status(
        library.fixed_note(
            &FixedNote {
                book_id: book,
                start: 0,
                end: 5,
                text: "x".to_owned(),
                ..FixedNote::default()
            },
            None,
        ),
        Status::Format,
    );

    // Give the world note portable context that survives the source edit.
    let mut world = library.notes(book).unwrap().remove(0);
    world.id = world_id;
    world.start = 6;
    world.end = 11;
    world.anchor = Anchor {
        start: Some(6),
        end: Some(11),
        exact: Some("world".to_owned()),
        prefix: None,
        suffix: Some(", hello".to_owned()),
        chapter: None,
    };
    assert_eq!(library.note(&world).unwrap(), world_id);

    // Save point progress at 0 then modify stored source from another connection.
    let zero = Anchor::create(&document, 8, 8).unwrap();
    library.progress(book, &zero).unwrap();
    let refreshed = "Hello brave world, hello there.";
    {
        let conn = raw(&db);
        conn.execute(
            "UPDATE books SET source=?1 WHERE id=?2",
            rusqlite::params![refreshed.as_bytes(), book],
        )
        .unwrap();
    }
    let report = library.reanchor(book, 2, None).unwrap();
    assert_eq!(report.previous_size, 25);
    assert_eq!(report.text_size, refreshed.len());
    assert_eq!(report.previous_position, 8);
    assert_eq!(report.position, 2);
    assert_eq!(report.progress.state, AnchorState::Missing);
    assert_eq!(report.notes.len(), 2);
    assert_eq!(report.notes[0].note_id, world_id);
    assert_eq!(report.notes[0].previous_start, 6);
    assert_eq!(report.notes[0].previous_end, 11);
    assert_eq!(report.notes[0].anchor_match.state, AnchorState::Found);
    assert_eq!(report.notes[0].anchor_match.range, Some((12, 17)));
    assert_eq!(report.notes[1].note_id, again_id);
    assert_eq!(report.notes[1].previous_start, 19);
    assert_eq!(report.notes[1].anchor_match.state, AnchorState::Missing);
    let books = library.books(None).unwrap();
    assert_eq!(books[0].position, 2);
    let stored_notes = library.notes(book).unwrap();
    assert_eq!((stored_notes[0].start, stored_notes[0].end), (12, 17));
    assert_eq!(stored_notes[0].anchor.exact.as_deref(), Some("world"));
    assert_eq!(
        stored_notes[0].anchor.suffix.as_deref(),
        Some(", hello there.")
    );
    assert_eq!(stored_notes[1].start, usize::MAX);
    assert_eq!(stored_notes[1].end, usize::MAX);
    assert_eq!(stored_notes[1].anchor.start, Some(19));
    assert_eq!(stored_notes[1].anchor.end, Some(24));
    assert_eq!(stored_notes[1].text, "Again edited");
    library.note_text(again_id, "Still editable").unwrap();
    let (progress, state) = library.progress_get(book).unwrap();
    assert_eq!(state, AnchorState::Missing);
    assert_eq!(progress.start, Some(8));
    library.clear_progress(book).unwrap();
    let (cleared, state) = library.progress_get(book).unwrap();
    assert_eq!(state, AnchorState::Legacy);
    assert_eq!(cleared.start, Some(2));
    assert_status(library.reanchor(book, 9999, None), Status::Argument);
    // Second reanchor recaptures the surviving note and leaves the missing one unresolved.
    let second = library.reanchor(book, 1, None).unwrap();
    assert_eq!(second.position, 1);
    assert_eq!(second.notes[0].anchor_match.state, AnchorState::Found);
    assert_eq!(second.notes[0].anchor_match.range, Some((12, 17)));
    assert_eq!(second.notes[1].anchor_match.state, AnchorState::Missing);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn epub_bounded_storage_progress_notes_and_dedup() {
    let dir = temp_dir("epub");
    let bytes = fixture("sample.epub");
    let path = dir.join("sample.epub");
    fs::write(&path, &bytes).unwrap();
    let document = open_document(Format::Epub, &bytes).unwrap();
    let chapter = &document.chapters()[0];
    let chapter_path = chapter.path.clone();
    let chapter_count = document.chapters().len();
    let library = Library::open(":memory:").unwrap();

    // Memory import keeps global extent and whole-book progress/notes.
    let legacy = library
        .import(Format::Epub, &bytes, Some("Legacy EPUB"))
        .unwrap();
    let info = library.epub_info_get(legacy).unwrap();
    assert!(!info.bounded_storage);
    assert!(info.global_extent_known);
    let point_anchor = Anchor::create(&document, 0, 0).unwrap();
    library.progress(legacy, &point_anchor).unwrap();
    let note_id = library
        .note(&Note {
            book_id: legacy,
            start: 0,
            end: 1.min(document.text().chars().next().map_or(0, char::len_utf8)),
            text: "Keep old note".to_owned(),
            ..Note::default()
        })
        .unwrap();
    assert!(note_id > 0);
    drop(library);
    let library = Library::open(":memory:").unwrap();

    // Streaming EPUB enters bounded mode, and unique dedup keeps that mode.
    let (bounded, created) = library
        .import_source_unique(Format::Epub, &bytes, Some("Bounded EPUB"), None)
        .unwrap();
    assert!(created);
    let bounded_info = library.epub_info_get(bounded).unwrap();
    assert!(bounded_info.bounded_storage);
    assert!(!bounded_info.global_extent_known);
    let (again, created2) = library.import_unique(Format::Epub, &bytes, None).unwrap();
    assert_eq!((again, created2), (bounded, false));
    assert!(library.epub_info_get(again).unwrap().bounded_storage);
    let (again2, created3) = library
        .import_file_unique(Format::Epub, &path, Some("Ignored"), None)
        .unwrap();
    assert_eq!((again2, created3), (bounded, false));
    let plain_file = library
        .import_file(Format::Epub, &path, Some("Plain file"), None)
        .unwrap();
    assert_ne!(plain_file, bounded);
    assert!(library.epub_info_get(plain_file).unwrap().bounded_storage);
    let plain_source = library
        .import_source(Format::Epub, &bytes, Some("Plain source"), None)
        .unwrap();
    assert_ne!(plain_source, plain_file);
    assert!(library.epub_info_get(plain_source).unwrap().bounded_storage);
    let memory_book = library
        .import(Format::Epub, &bytes, Some("Memory global"))
        .unwrap();
    assert_ne!(memory_book, bounded);
    assert!(!library.epub_info_get(memory_book).unwrap().bounded_storage);
    let bounded_books = library.books(None).unwrap();
    let bounded_book = bounded_books
        .iter()
        .find(|book| book.id == bounded)
        .unwrap();
    assert_eq!(bounded_book.position, 0);
    assert_eq!(
        library.blob(bounded, false).unwrap(),
        bytes,
        "bounded source bytes preserved"
    );

    // Bounded books reject legacy whole-book progress and notes.
    let unsupported = library.progress(bounded, &point_anchor);
    assert_status(unsupported, Status::Unsupported);
    assert_status(library.progress_get(bounded), Status::Unsupported);
    assert_status(library.clear_progress(bounded), Status::Unsupported);
    assert_status(library.notes(bounded), Status::Unsupported);
    assert_status(library.reanchor(bounded, 0, None), Status::Unsupported);
    assert_status(
        library.note(&Note {
            book_id: bounded,
            start: 0,
            end: 1,
            text: "x".to_owned(),
            ..Note::default()
        }),
        Status::Unsupported,
    );
    let _ = chapter_count;

    // Chapter-local progress validates part/path against the stored package.
    let point = EpubLocation {
        part: 0,
        path: chapter_path.clone(),
        selector: Anchor {
            start: Some(0),
            end: Some(0),
            exact: Some(String::new()),
            ..Anchor::default()
        },
    };
    library.epub_progress(bounded, &point).unwrap();
    let (stored, present) = library.epub_progress_get(bounded).unwrap();
    assert!(present);
    assert_eq!(stored.part, 0);
    assert_eq!(stored.path, chapter_path);
    assert_eq!(stored.selector.start, Some(0));
    assert_eq!(stored.selector.end, Some(0));
    assert_eq!(stored.selector.exact.as_deref(), Some(""));
    let bad_location = EpubLocation {
        part: 99,
        path: chapter_path.clone(),
        selector: point.selector.clone(),
    };
    assert_status(
        library.epub_progress(bounded, &bad_location),
        Status::Argument,
    );
    let (still, present2) = library.epub_progress_get(bounded).unwrap();
    assert!(present2);
    assert_eq!(still, stored);
    let bad_path = EpubLocation {
        part: 0,
        path: "wrong.xhtml".to_owned(),
        selector: point.selector.clone(),
    };
    assert_status(library.epub_progress(bounded, &bad_path), Status::Argument);
    let note_quote = EpubLocation {
        part: 0,
        path: chapter_path.clone(),
        selector: Anchor {
            start: Some(0),
            end: Some(5),
            exact: Some("quote".to_owned()),
            ..Anchor::default()
        },
    };
    let note = EpubNote {
        id: 0,
        book_id: bounded,
        location: note_quote.clone(),
        text: "Chapter note".to_owned(),
    };
    let note_id = library.epub_note(&note).unwrap();
    assert!(note_id > 0);
    let notes = library.epub_notes(bounded).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].location, note_quote);
    assert_eq!(notes[0].text, "Chapter note");
    // Comment-only update ignores supplied part/path/range inputs.
    let comment_update = EpubNote {
        id: note_id,
        book_id: bounded,
        location: EpubLocation {
            part: 999,
            path: "ignored".to_owned(),
            selector: Anchor::default(),
        },
        text: "Edited".to_owned(),
    };
    assert_eq!(library.epub_note(&comment_update).unwrap(), note_id);
    let notes = library.epub_notes(bounded).unwrap();
    assert_eq!(notes[0].text, "Edited");
    assert_eq!(notes[0].location, note_quote);
    // Updates must match both note ID and book ID.
    let mut other_book = EpubNote {
        book_id: memory_book,
        ..note.clone()
    };
    other_book.id = 0;
    assert!(library.epub_note(&other_book).unwrap() > 0);
    let wrong_book_update = EpubNote {
        id: note_id,
        book_id: memory_book,
        location: note_quote.clone(),
        text: "Wrong".to_owned(),
    };
    assert_status(library.epub_note(&wrong_book_update), Status::Argument);
    // New notes require explicit nonempty quotes; invalid point/range combinations fail.
    let mut no_quote = note.clone();
    no_quote.location.selector = Anchor::default();
    assert_status(library.epub_note(&no_quote), Status::Argument);
    let mut bad_point = note.clone();
    bad_point.id = 0;
    bad_point.location.selector = point.selector.clone();
    assert_status(library.epub_note(&bad_point), Status::Argument);
    library.remove_epub_note(note_id).unwrap();
    assert_status(library.remove_epub_note(note_id), Status::Argument);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sample_epub_import_preserves_exact_title_across_reopen() {
    let dir = temp_dir("epub-title");
    let bytes = fixture("sample.epub");
    let epub_path = dir.join("sample.epub");
    fs::write(&epub_path, &bytes).expect("write sample epub");
    let db = dir.join("library.sqlite");
    let db_path = db.to_str().expect("db path");

    let document = open_document(Format::Epub, &bytes).expect("open sample.epub");
    assert_eq!(document.title(), "Native EPUB");
    let memory_id;
    let source_id;
    let file_id;
    {
        let library = Library::open(db_path).expect("open temp library");
        memory_id = library
            .import(Format::Epub, &bytes, None)
            .expect("import memory epub");
        source_id = library
            .import_source(Format::Epub, &bytes, None, None)
            .expect("import streaming epub");
        file_id = library
            .import_file(Format::Epub, &epub_path, None, None)
            .expect("import file epub");
        for book in library.books(None).expect("list books") {
            assert_eq!(book.title, "Native EPUB");
            assert_eq!(book.author, "");
            assert!(
                [memory_id, source_id, file_id].contains(&book.id),
                "unexpected book id {}",
                book.id
            );
        }
        assert_eq!(library.books(Some("Native EPUB")).unwrap().len(), 3);
        assert_eq!(
            library.books(Some("Native EPUBNative EPUB")).unwrap().len(),
            0
        );
    }

    let reopened = Library::open(db_path).expect("reopen temp library");
    let books = reopened.books(None).expect("list reopened books");
    assert_eq!(books.len(), 3);
    for book in books {
        assert_eq!(book.title, "Native EPUB");
        assert_eq!(book.author, "");
        let stored = reopened.document(book.id).expect("open stored epub");
        assert_eq!(stored.title(), "Native EPUB");
    }
    drop(reopened);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fixed_notes_and_fixed_storage_modes() {
    let pdf = fixture("pdf-public-text.pdf");
    let library = Library::open(":memory:").unwrap();
    let book = library
        .import(Format::Pdf, &pdf, Some("Fixed PDF"))
        .unwrap();
    let fixed = library.fixed(book, None, None).unwrap();
    let pages = fixed.page_count();
    assert!(pages >= 1);
    let snapshot = fixed.load_text(0, None).unwrap();
    assert_ne!(snapshot.as_bytes().len(), 0);
    let document_fixed = library.fixed_source(book, None, None).unwrap();
    assert_eq!(document_fixed.page_count(), pages);
    let page_id = fixed.page_at(0).unwrap().id;
    drop(fixed);
    drop(document_fixed);

    let mut note = FixedNote {
        book_id: book,
        page: 0,
        start: 0,
        end: 1,
        text: "Fixed comment".to_owned(),
        ..FixedNote::default()
    };
    let id = library.fixed_note(&note, None).unwrap();
    assert!(id > 0);
    let notes = library.fixed_notes(book).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].id, id);
    assert_eq!(notes[0].page, 0);
    assert_eq!(notes[0].start, 0);
    assert_eq!(notes[0].end, 1);
    assert_eq!(notes[0].text, "Fixed comment");
    assert_eq!(notes[0].anchor.page_id, page_id);
    assert_eq!(notes[0].anchor.exact.as_bytes(), &snapshot.as_bytes()[0..1]);
    note.id = id;
    note.text = "Fixed edited".to_owned();
    assert_eq!(library.fixed_note(&note, None).unwrap(), id);
    assert_eq!(library.fixed_notes(book).unwrap()[0].text, "Fixed edited");
    assert_status(
        library.fixed_note(
            &FixedNote {
                id,
                book_id: book + 100,
                ..note.clone()
            },
            None,
        ),
        Status::Argument,
    );
    let mut bad_page = note.clone();
    bad_page.id = 0;
    bad_page.page = 9;
    assert_status(library.fixed_note(&bad_page, None), Status::Argument);
    let mut bad_text = note.clone();
    bad_text.id = 0;
    bad_text.text = "x".repeat(1024 * 1024 + 1);
    assert_status(library.fixed_note(&bad_text, None), Status::Limit);

    // Fixed formats use page progress; reflow selector APIs reject them.
    library.fixed_progress(book, 0).unwrap();
    assert_status(library.fixed_progress(book, pages), Status::Argument);
    assert_status(
        library.progress(
            book,
            &Anchor {
                start: Some(0),
                end: Some(0),
                exact: Some(String::new()),
                ..Anchor::default()
            },
        ),
        Status::Format,
    );
    assert_status(library.progress_get(book), Status::Format);
    assert_eq!(library.notes(book).unwrap().len(), 0);
    library.remove_fixed_note(id).unwrap();
    assert_status(library.remove_fixed_note(0), Status::Argument);
    assert_eq!(library.fixed_notes(book).unwrap().len(), 0);

    // Fixed notes require a fixed book and stored source; non-fixed book fails with Format.
    let text_book = library.import(Format::Txt, b"hello", None).unwrap();
    assert_status(
        library.fixed_note(
            &FixedNote {
                book_id: text_book,
                start: 0,
                end: 1,
                text: "x".to_owned(),
                ..FixedNote::default()
            },
            None,
        ),
        Status::Format,
    );
    assert_status(library.fixed(text_book, None, None), Status::Format);

    // CBZ supports fixed notes too.
    let cbz = fixture("comic.cbz");
    let cbz_book = library.import(Format::Cbz, &cbz, None).unwrap();
    let cbz_fixed = library.fixed(cbz_book, None, None).unwrap();
    assert!(cbz_fixed.page_count() >= 1);
    drop(cbz_fixed);
    let cbz_id = library
        .fixed_note(
            &FixedNote {
                book_id: cbz_book,
                page: 0,
                start: 0,
                end: 0,
                text: "Image page".to_owned(),
                ..FixedNote::default()
            },
            None,
        )
        .unwrap();
    assert!(cbz_id > 0);
    // PPT/PPTX reject the streaming fixed reader.
    let ppt = fixture("ppt-text/hello.ppt");
    let ppt_book = library.import(Format::Ppt, &ppt, None).unwrap();
    assert_status(
        library.fixed_source(ppt_book, None, None).map(|_| ()),
        Status::Unsupported,
    );
    assert!(library.fixed(ppt_book, None, None).unwrap().page_count() >= 1);
}

#[test]
fn audio_records_and_storage_validation() {
    let dir = temp_dir("audio");
    let db = dir.join("library.sqlite");
    let backup = dir.join("backup.sqlite");
    let library = Library::open(db.to_str().unwrap()).unwrap();
    assert!(library.audio_resume_get("host:book").unwrap().is_none());
    let mut checkpoint = AudioCheckpoint {
        track_id: "track-1".to_owned(),
        offset_ms: u64::MAX,
        rate: 1.5,
    };
    library.audio_resume("host:book", &checkpoint).unwrap();
    let stored = library.audio_resume_get("host:book").unwrap().unwrap();
    assert_eq!(stored.track_id, "track-1");
    assert_eq!(stored.offset_ms, u64::MAX);
    assert!((stored.rate - 1.5).abs() < f64::EPSILON);
    checkpoint.offset_ms = 500;
    library.audio_resume("host:book", &checkpoint).unwrap();
    assert_eq!(
        library
            .audio_resume_get("host:book")
            .unwrap()
            .unwrap()
            .offset_ms,
        500
    );
    assert_eq!(library.audio_resume_get("missing").unwrap(), None);

    let mut mark = AudioBookmark {
        id: 0,
        label: "First".to_owned(),
        position: checkpoint.clone(),
    };
    let first = library.audio_bookmark("host:book", &mark).unwrap();
    assert!(first > 0);
    mark.id = first;
    mark.label = "Edited".to_owned();
    assert_eq!(library.audio_bookmark("host:book", &mark).unwrap(), first);
    assert_status(library.audio_bookmark("other", &mark), Status::Argument);
    let second = library
        .audio_bookmark(
            "host:book",
            &AudioBookmark {
                id: 0,
                label: "Second".to_owned(),
                position: AudioCheckpoint {
                    track_id: "track-1".to_owned(),
                    offset_ms: u64::MAX,
                    rate: 1.0,
                },
            },
        )
        .unwrap();
    library
        .audio_bookmark(
            "other",
            &AudioBookmark {
                id: 0,
                label: "Other key".to_owned(),
                position: checkpoint.clone(),
            },
        )
        .unwrap();
    let marks = library.audio_bookmarks("host:book").unwrap();
    assert_eq!(marks.len(), 2);
    assert_eq!(marks[0].label, "Edited");
    assert_eq!(marks[1].id, second);
    assert_eq!(marks[1].position.offset_ms, u64::MAX);
    assert_eq!(library.audio_bookmarks("other").unwrap().len(), 1);
    assert_status(
        library.audio_resume(
            "host:book",
            &AudioCheckpoint {
                rate: f64::NAN,
                ..checkpoint.clone()
            },
        ),
        Status::Argument,
    );
    assert_status(
        library.audio_resume(
            "host:book",
            &AudioCheckpoint {
                rate: 0.0,
                ..checkpoint.clone()
            },
        ),
        Status::Argument,
    );
    assert_status(
        library.audio_resume(
            "host:book",
            &AudioCheckpoint {
                rate: 17.0,
                ..checkpoint.clone()
            },
        ),
        Status::Argument,
    );
    assert_status(library.audio_resume("", &checkpoint), Status::Argument);
    assert_status(
        library.audio_resume(
            "host:book",
            &AudioCheckpoint {
                track_id: String::new(),
                ..checkpoint.clone()
            },
        ),
        Status::Argument,
    );
    assert_status(
        library.audio_bookmark(
            "host:book",
            &AudioBookmark {
                id: -1,
                ..mark.clone()
            },
        ),
        Status::Argument,
    );
    assert_status(library.remove_audio_bookmark(0), Status::Argument);

    // Corrupt stored rows are rejected as Database without panicking.
    {
        let conn = raw(&db);
        conn.execute_batch(
            "PRAGMA ignore_check_constraints=ON;UPDATE audio_resume SET offset=x'01' WHERE audio_id='host:book';",
        )
        .unwrap();
    }
    assert_status(library.audio_resume_get("host:book"), Status::Database);
    library.audio_resume("host:book", &checkpoint).unwrap();
    {
        let conn = raw(&db);
        conn.execute(
            "UPDATE audio_resume SET track_id=CAST(x'ff' AS TEXT) WHERE audio_id=?1",
            ["host:book"],
        )
        .unwrap();
    }
    assert_status(library.audio_resume_get("host:book"), Status::Database);
    library.audio_resume("host:book", &checkpoint).unwrap();
    {
        let conn = raw(&db);
        conn.execute(
            "UPDATE audio_marks SET label=CAST(x'ff' AS TEXT) WHERE label='Second'",
            [],
        )
        .unwrap();
    }
    assert_status(library.audio_bookmarks("host:book"), Status::Database);
    {
        let conn = raw(&db);
        conn.execute_batch(
            "UPDATE audio_marks SET label='Second' WHERE audio_id='host:book' AND label<>'Edited';",
        )
        .unwrap();
    }
    library.remove_audio_bookmark(first).unwrap();
    assert_eq!(library.audio_bookmarks("host:book").unwrap().len(), 1);
    library.clear_audio("host:book").unwrap();
    assert_eq!(library.audio_resume_get("host:book").unwrap(), None);
    assert_eq!(library.audio_bookmarks("host:book").unwrap().len(), 0);
    assert_eq!(library.audio_bookmarks("other").unwrap().len(), 1);

    library.audio_resume("host:book", &checkpoint).unwrap();
    library.backup(backup.to_str().unwrap()).unwrap();
    let other = Library::open(backup.to_str().unwrap()).unwrap();
    assert_eq!(
        other
            .audio_resume_get("host:book")
            .unwrap()
            .unwrap()
            .offset_ms,
        500
    );
    drop(other);
    drop(library);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stored_source_lifetime_invalidation_and_seek() {
    let dir = temp_dir("source");
    let db = dir.join("library.sqlite");
    let library = Library::open(db.to_str().unwrap()).unwrap();
    let id = library.import(Format::Txt, b"Exact text", None).unwrap();
    let source = library.source(id).unwrap();
    assert_eq!(source.len(), 10);
    assert_eq!(source.size(), 10);
    let mut buffer = [0u8; 5];
    assert_eq!(source.read_at(0, &mut buffer).unwrap(), 5);
    assert_eq!(&buffer, b"Exact");
    let mut tail = [0u8; 4];
    assert_eq!(source.read_at(6, &mut tail).unwrap(), 4);
    assert_eq!(&tail, b"text");
    assert_eq!(source.read_at(6, &mut tail).unwrap(), 4);
    // Reads outside the advertised size return zero without invalidating.
    assert_eq!(source.read_at(6, &mut buffer).unwrap(), 0);
    let mut full = [0u8; 6];
    assert_eq!(source.read_at(6, &mut full).unwrap(), 0);
    assert_eq!(source.read_at(11, &mut buffer).unwrap(), 0);
    assert_eq!(source.read_at(0, &mut []).unwrap(), 0);
    assert!(source.is_valid());

    // Metadata/progress writes through the owner preserve readability.
    library.cover(id, Some(b"cover")).unwrap();
    let mut book = library.books(None).unwrap().remove(0);
    book.tags = "tag".to_owned();
    library.update(&book).unwrap();
    let doc = library.document(id).unwrap();
    library
        .progress(id, &Anchor::create(&doc, 2, 2).unwrap())
        .unwrap();
    let mut buffer = [0u8; 10];
    assert_eq!(source.read_at(0, &mut buffer).unwrap(), 10);
    assert_eq!(&buffer, b"Exact text");
    assert!(source.is_valid());

    // Deleting invalidates existing sources permanently, even if the row ID is reused.
    library.delete(id).unwrap();
    assert_eq!(source.read_at(0, &mut buffer).unwrap(), 0);
    assert!(!source.is_valid());
    let reused = library
        .import(Format::Txt, b"Replacement", Some("New"))
        .unwrap();
    assert_eq!(reused, id);
    assert_eq!(source.read_at(0, &mut buffer).unwrap(), 0);
    assert!(!source.is_valid());
    let fresh = library.source(reused).unwrap();
    let mut buffer = [0u8; 11];
    assert_eq!(fresh.read_at(0, &mut buffer).unwrap(), 11);
    assert_eq!(&buffer, b"Replacement");
    // The source keeps the connection alive after the library handle is dropped.
    drop(library);
    assert_eq!(fresh.read_at(0, &mut buffer).unwrap(), 11);
    assert_eq!(&buffer, b"Replacement");
    drop(fresh);

    // A commit through another connection conservatively invalidates sources.
    let reopened = Library::open(db.to_str().unwrap()).unwrap();
    let source = reopened.source(reused).unwrap();
    {
        let conn = raw(&db);
        conn.execute("UPDATE books SET title='external' WHERE id=?1", [reused])
            .unwrap();
    }
    assert_eq!(source.read_at(0, &mut buffer).unwrap(), 0);
    assert!(!source.is_valid());
    // Opening a new source after the external commit works again.
    let fresh_after = reopened.source(reused).unwrap();
    assert_eq!(fresh_after.read_at(0, &mut buffer).unwrap(), 11);
    // Error contracts.
    assert_status(reopened.source(0), Status::Argument);
    assert_status(reopened.source(9999), Status::Argument);
    let _ = fs::remove_dir_all(&dir);
}
