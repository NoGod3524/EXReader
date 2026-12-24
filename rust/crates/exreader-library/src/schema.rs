// SPDX-License-Identifier: MIT

//! Exact EXReader library schema v7 and migration SQL from `src/library.c`.

pub(crate) const APPLICATION_ID: i32 = 1_163_416_131;
pub(crate) const SCHEMA_VERSION: i32 = 7;

pub(crate) const FIXED_SCHEMA: &str = "CREATE TABLE fixed_notes(id INTEGER PRIMARY KEY,book_id INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,\
page INTEGER NOT NULL CHECK(page>=0),start INTEGER NOT NULL CHECK(start>=0),end INTEGER NOT NULL CHECK(end>=start),\
text TEXT NOT NULL,page_id TEXT NOT NULL,exact BLOB NOT NULL,prefix BLOB NOT NULL,suffix BLOB NOT NULL);\
CREATE INDEX fixed_notes_book ON fixed_notes(book_id,page,start);";

pub(crate) const AUDIO_SCHEMA: &str = "CREATE TABLE audio_resume(audio_id TEXT PRIMARY KEY,track_id TEXT NOT NULL,offset BLOB NOT NULL CHECK(typeof(offset)='blob' AND length(offset)=8),rate REAL NOT NULL CHECK(rate>0 AND rate<=16));\
CREATE TABLE audio_marks(id INTEGER PRIMARY KEY,audio_id TEXT NOT NULL,track_id TEXT NOT NULL,offset BLOB NOT NULL CHECK(typeof(offset)='blob' AND length(offset)=8),rate REAL NOT NULL CHECK(rate>0 AND rate<=16),label TEXT NOT NULL);\
CREATE INDEX audio_marks_key ON audio_marks(audio_id,id);";

pub(crate) const PROGRESS_SCHEMA: &str = "CREATE TABLE book_progress(book_id INTEGER PRIMARY KEY REFERENCES books(id) ON DELETE CASCADE,position INTEGER NOT NULL CHECK(position>=0),state INTEGER NOT NULL CHECK(state BETWEEN 0 AND 3),prefix TEXT,suffix TEXT,chapter TEXT);\
CREATE TRIGGER books_progress_changed AFTER UPDATE OF position ON books WHEN OLD.position<>NEW.position BEGIN DELETE FROM book_progress WHERE book_id=NEW.id;END;";

pub(crate) const LOCATION_SCHEMA: &str = "ALTER TABLE notes ADD COLUMN location_state INTEGER NOT NULL DEFAULT 1 CHECK(location_state BETWEEN 0 AND 3);";

pub(crate) const SCHEMA_FINISH: &str = "CREATE TABLE epub_bounded_books(book_id INTEGER PRIMARY KEY REFERENCES books(id) ON DELETE CASCADE);\
CREATE TABLE epub_progress(book_id INTEGER PRIMARY KEY REFERENCES books(id) ON DELETE CASCADE,\
part INTEGER NOT NULL CHECK(part>=0 AND part<10000),path TEXT NOT NULL,\
position INTEGER NOT NULL CHECK(position>=0),prefix TEXT,suffix TEXT,chapter TEXT);\
CREATE TABLE epub_notes(id INTEGER PRIMARY KEY,book_id INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,\
part INTEGER NOT NULL CHECK(part>=0 AND part<10000),path TEXT NOT NULL,\
start INTEGER NOT NULL CHECK(start>=0),end INTEGER NOT NULL CHECK(end>start),\
exact TEXT NOT NULL,prefix TEXT,suffix TEXT,chapter TEXT,text TEXT NOT NULL);\
CREATE INDEX epub_notes_book ON epub_notes(book_id,part,start,id);\
PRAGMA user_version=7;";

pub(crate) const CREATE_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS books(id INTEGER PRIMARY KEY,format INTEGER \
NOT NULL,title TEXT NOT NULL,author TEXT NOT NULL DEFAULT '',tags TEXT \
NOT NULL DEFAULT '',favorite INTEGER NOT NULL DEFAULT 0 CHECK(favorite \
IN(0,1)),status INTEGER NOT NULL DEFAULT 0 CHECK(status BETWEEN 0 AND \
2),position INTEGER NOT NULL DEFAULT 0 CHECK(position>=0 AND \
position<=text_size),text_size INTEGER NOT NULL,source BLOB NOT \
NULL,cover BLOB);\
CREATE TABLE IF NOT EXISTS notes(id INTEGER PRIMARY KEY,book_id INTEGER \
NOT NULL REFERENCES books(id) ON DELETE CASCADE,start INTEGER NOT NULL \
CHECK(start>=0),end INTEGER NOT NULL CHECK(end>=start),text TEXT NOT \
NULL,anchor_exact TEXT,anchor_prefix TEXT,anchor_suffix TEXT,\
anchor_chapter TEXT,location_state INTEGER NOT NULL DEFAULT 1 CHECK(location_state BETWEEN 0 AND 3));\
CREATE INDEX IF NOT EXISTS notes_book ON notes(book_id);PRAGMA \
application_id=1163416131;";
