// SPDX-License-Identifier: MIT

//! Standalone FTS5 full-text index mirroring `src/text_index.c` and `include/exr/textindex.h`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use exreader_core::error::{Control, Limits, Result, Stage, check_cancelled, poll_control};
use exreader_core::text::KmpMatcher;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::error::{argument, database, database_message, encoding, format_error, limit};

const APPLICATION_ID: i64 = 1_163_416_137;
const SCHEMA_VERSION: i64 = 1;
const ID_LIMIT: usize = 4096;
const QUERY_LIMIT: usize = 4096;

/// One literal substring hit returned by [`TextQuery::next_hit`] (`exr_text_hit`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextHit {
    /// Host source identifier supplied at indexing time.
    pub source: String,
    /// Host part identifier (empty string allowed).
    pub part: String,
    /// Complete indexed part text.
    pub text: String,
    /// Inclusive UTF-8 byte start offset.
    pub start: usize,
    /// Exclusive UTF-8 byte end offset.
    pub end: usize,
}

struct TextIndexInner {
    conn: Mutex<Connection>,
    busy: AtomicBool,
    query_active: AtomicBool,
}

impl TextIndexInner {
    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Optional derived full-text index handle (`exr_text_index`).
pub struct TextIndex {
    inner: Arc<TextIndexInner>,
}

impl TextIndex {
    /// Whether the linked SQLite build has FTS5 enabled (`exr_text_index_available`).
    #[must_use]
    pub fn available() -> bool {
        let Ok(conn) = Connection::open_in_memory() else {
            return false;
        };
        let Ok(mut statement) = conn.prepare("PRAGMA compile_options") else {
            return false;
        };
        let Ok(mut rows) = statement.query([]) else {
            return false;
        };
        while let Ok(Some(row)) = rows.next() {
            if let Ok(option) = row.get_ref(0)
                && let ValueRef::Text(bytes) = option
                && bytes == b"ENABLE_FTS5"
            {
                return true;
            }
        }
        false
    }

    /// Open or create a text index and enable WAL journaling (`exr_text_index_open`).
    pub fn open(path: &str) -> Result<Self> {
        if !Self::available() {
            return Err(format_error("Text index was disabled in this SDK build"));
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_FULL_MUTEX;
        let conn = Connection::open_with_flags(path, flags).map_err(database)?;
        conn.busy_timeout(Duration::from_millis(3000))
            .map_err(database)?;
        let _ = conn.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true);
        conn.execute_batch("PRAGMA foreign_keys=ON;PRAGMA trusted_schema=OFF;")
            .map_err(database)?;
        let app = scalar_i64(&conn, "PRAGMA application_id")?;
        let version = scalar_i64(&conn, "PRAGMA user_version")?;
        let has_index = scalar_i64(
            &conn,
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='index' AND \
             name='text_items_zero' AND tbl_name='text_items')",
        )? == 1;
        if app != APPLICATION_ID || version != SCHEMA_VERSION || !has_index {
            in_transaction(&conn, |conn| {
                let app = scalar_i64(conn, "PRAGMA application_id")?;
                let version = scalar_i64(conn, "PRAGMA user_version")?;
                let tables = scalar_i64(
                    conn,
                    "SELECT count(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'",
                )?;
                if app == 0 && version == 0 && tables == 0 {
                    conn.execute_batch(
                        "CREATE TABLE text_items(id INTEGER PRIMARY KEY,source TEXT NOT NULL,\
                         part TEXT NOT NULL,body TEXT NOT NULL,has_zero INTEGER NOT NULL \
                         CHECK(has_zero IN(0,1)),UNIQUE(source,part));\
                         CREATE VIRTUAL TABLE text_fts USING fts5(body,content='text_items',\
                         content_rowid='id',tokenize='trigram case_sensitive 1');\
                         PRAGMA application_id=1163416137;PRAGMA user_version=1;",
                    )
                    .map_err(database)?;
                } else if app != APPLICATION_ID || version != SCHEMA_VERSION {
                    return Err(database_message(
                        "Not an EXReader text index or unsupported schema",
                    ));
                }
                conn.execute_batch(
                    "CREATE INDEX IF NOT EXISTS text_items_zero ON text_items(id) WHERE has_zero=1",
                )
                .map_err(database)?;
                Ok(())
            })?;
        }
        conn.execute_batch("PRAGMA journal_mode=WAL;")
            .map_err(database)?;
        Ok(Self {
            inner: Arc::new(TextIndexInner {
                conn: Mutex::new(conn),
                busy: AtomicBool::new(false),
                query_active: AtomicBool::new(false),
            }),
        })
    }

    /// Atomically replace one indexed part (`exr_text_index_put`).
    pub fn put(
        &self,
        source: &str,
        part: &str,
        text: &[u8],
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        self.ensure_idle("Invalid or active text index write")?;
        validate_source(source)?;
        validate_part(part)?;
        if text.len() >= Limits::MAX_TEXT {
            return Err(limit("Indexed part exceeds 64 MiB-1"));
        }
        validate_utf8(text, control)?;
        self.change(source, Some(part), Some(text), false, control)
    }

    /// Atomically remove one part or every part of a source when `part` is `None`.
    pub fn remove(
        &self,
        source: &str,
        part: Option<&str>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        self.ensure_idle("Invalid or active text index write")?;
        validate_source(source)?;
        if let Some(part) = part {
            validate_part(part)?;
        }
        self.change(source, part, None, true, control)
    }

    /// Atomically replace all parts of a source from an iterator of `(part, text)` items.
    ///
    /// An empty iterator clears the source. Provider errors roll back the replacement;
    /// duplicate part IDs return [`Status::Argument`].
    pub fn replace<I>(&self, source: &str, parts: I, control: Option<&Control<'_>>) -> Result<()>
    where
        I: IntoIterator<Item = Result<(String, Vec<u8>)>>,
    {
        self.ensure_idle("Invalid or active text source replacement")?;
        validate_source(source)?;
        check_cancelled(control)?;
        self.write_guard(control)?;
        let conn = self.inner.lock();
        let result = in_transaction(&conn, |conn| {
            clear_parts(conn, source, None, true)?;
            let mut count = 0usize;
            let mut provider = parts.into_iter();
            loop {
                // Poll before invoking a potentially expensive host provider,
                // including the final call that reports EOF.
                poll_control(control, Stage::Read, count as u64, 0)?;
                let Some(item) = provider.next() else { break };
                let (part, text) = item?;
                if count == 100_000 || text.len() >= Limits::MAX_TEXT {
                    return Err(limit("Index source exceeds part/count limits"));
                }
                validate_part(&part)?;
                validate_utf8(&text, control)?;
                let has_zero = i64::from(text.contains(&0));
                let body =
                    std::str::from_utf8(&text).map_err(|_| encoding("Index text is not UTF-8"))?;
                conn.execute(
                    "INSERT INTO text_items(source,part,body,has_zero) VALUES(?1,?2,?3,?4)",
                    params![source, part, body, has_zero],
                )
                .map_err(|error| {
                    if is_unique_constraint(&error) {
                        argument("Index provider returned duplicate part IDs")
                    } else {
                        database(error)
                    }
                })?;
                conn.execute(
                    "INSERT INTO text_fts(rowid,body) SELECT id,body FROM text_items \
                         WHERE source=?1 AND part=?2",
                    params![source, part],
                )
                .map_err(database)?;
                count += 1;
            }
            poll_control(control, Stage::Read, count as u64, count as u64)?;
            check_cancelled(control)?;
            Ok(())
        });
        self.inner.busy.store(false, Ordering::Release);
        result
    }

    /// Start a literal substring query (`exr_text_index_query`).
    ///
    /// Only one live query may exist per index handle; drop it before writing.
    /// The returned query retains shared ownership of the index connection.
    pub fn query(
        &self,
        source: Option<&str>,
        query: &[u8],
        control: Option<&Control<'_>>,
    ) -> Result<TextQuery> {
        self.ensure_idle("Invalid or active text query")?;
        if query.is_empty() || query.len() > QUERY_LIMIT {
            return Err(if query.len() > QUERY_LIMIT {
                limit("Text query exceeds 4096 bytes")
            } else {
                argument("Invalid or active text query")
            });
        }
        if let Some(source) = source {
            validate_source(source)?;
        }
        let Ok(query_str) = std::str::from_utf8(query) else {
            return Err(encoding("Text query is not UTF-8"));
        };
        if self.inner.busy.swap(true, Ordering::AcqRel) {
            return Err(argument("Invalid or active text query"));
        }
        let result = (|| -> Result<TextQuery> {
            check_cancelled(control)?;
            if self.inner.query_active.swap(true, Ordering::AcqRel) {
                return Err(argument("Invalid or active text query"));
            }
            let matcher = KmpMatcher::new(query, control)?;
            let pattern = query.to_vec();
            let prefix: Vec<usize> = matcher.prefix.into_iter().map(|v| v as usize).collect();
            let scalar_count = query_str.chars().count();
            let trigram = scalar_count >= 3 && !query.contains(&0);
            let conn = self.inner.lock();
            let mut rows = Vec::new();
            {
                let (sql, bind): (&str, BindMode) = if trigram {
                    let mut phrase = String::with_capacity(query.len() + 2);
                    phrase.push('"');
                    for ch in query_str.chars() {
                        if ch == '"' {
                            phrase.push('"');
                        }
                        phrase.push(ch);
                    }
                    phrase.push('"');
                    let sql = if source.is_some() {
                        "SELECT i.source,i.part,i.body,i.has_zero,text_fts.rowid AS id \
                         FROM text_fts CROSS JOIN text_items AS i ON i.id=text_fts.rowid \
                         WHERE text_fts MATCH ?1 AND i.has_zero IS NOT 1 AND i.source=?2 \
                         UNION ALL SELECT source,part,body,has_zero,id FROM text_items \
                         INDEXED BY text_items_zero WHERE has_zero=1 AND source=?2 ORDER BY id"
                    } else {
                        "SELECT source,part,body,has_zero FROM text_items WHERE id IN(\
                         SELECT rowid FROM text_fts WHERE text_fts MATCH ?1 UNION ALL \
                         SELECT id FROM text_items WHERE has_zero=1) ORDER BY id"
                    };
                    (sql, BindMode::Fts(source.map(str::to_owned), phrase))
                } else {
                    let sql = if source.is_some() {
                        "SELECT source,part,body,has_zero FROM text_items WHERE source=?2 \
                         AND instr(CAST(body AS BLOB),CAST(?1 AS BLOB))>0 ORDER BY id"
                    } else {
                        "SELECT source,part,body,has_zero FROM text_items \
                         WHERE instr(CAST(body AS BLOB),CAST(?1 AS BLOB))>0 ORDER BY id"
                    };
                    (sql, BindMode::Raw(source.map(str::to_owned)))
                };
                let mut statement = conn.prepare(sql).map_err(database)?;
                let mut cursor = match bind {
                    BindMode::Fts(filter, phrase) => {
                        if let Some(filter) = &filter {
                            statement.query(params![phrase, filter]).map_err(database)?
                        } else {
                            statement.query(params![phrase]).map_err(database)?
                        }
                    }
                    BindMode::Raw(filter) => {
                        if let Some(filter) = &filter {
                            statement.query(params![query, filter]).map_err(database)?
                        } else {
                            statement.query(params![query]).map_err(database)?
                        }
                    }
                };
                while let Some(row) = cursor.next().map_err(database)? {
                    rows.push(TextRow {
                        source: match row.get_ref(0).map_err(database)? {
                            ValueRef::Text(bytes) => Some(bytes.to_vec()),
                            _ => None,
                        },
                        part: match row.get_ref(1).map_err(database)? {
                            ValueRef::Text(bytes) => Some(bytes.to_vec()),
                            _ => None,
                        },
                        body: match row.get_ref(2).map_err(database)? {
                            ValueRef::Text(bytes) => Some(bytes.to_vec()),
                            _ => None,
                        },
                        has_zero: match row.get_ref(3).map_err(database)? {
                            ValueRef::Integer(v) => Some(v),
                            _ => None,
                        },
                    });
                }
            }
            Ok(TextQuery {
                inner: Arc::clone(&self.inner),
                pattern,
                prefix,
                rows,
                row_index: 0,
                scan_at: 0,
                matched: 0,
                current: None,
                rows_started: 0,
                failed: false,
                eof: false,
            })
        })();
        if result.is_err() {
            self.inner.query_active.store(false, Ordering::Release);
        }
        self.inner.busy.store(false, Ordering::Release);
        result
    }

    fn write_guard(&self, control: Option<&Control<'_>>) -> Result<()> {
        if self.inner.query_active.load(Ordering::Acquire) {
            return Err(argument("Invalid or active text index write"));
        }
        if self.inner.busy.swap(true, Ordering::AcqRel) {
            return Err(argument("Invalid or active text index write"));
        }
        if let Err(error) = check_cancelled(control) {
            self.inner.busy.store(false, Ordering::Release);
            return Err(error);
        }
        Ok(())
    }

    fn ensure_idle(&self, message: &str) -> Result<()> {
        if self.inner.query_active.load(Ordering::Acquire)
            || self.inner.busy.load(Ordering::Acquire)
        {
            return Err(argument(message));
        }
        Ok(())
    }

    fn change(
        &self,
        source: &str,
        part: Option<&str>,
        text: Option<&[u8]>,
        remove: bool,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        self.write_guard(control)?;
        let conn = self.inner.lock();
        let result = in_transaction(&conn, |conn| {
            clear_parts(conn, source, part, remove)?;
            if !remove {
                let part = part.ok_or_else(|| argument("Invalid or active text index write"))?;
                let text = text.unwrap_or(&[]);
                let has_zero = i64::from(text.contains(&0));
                let body =
                    std::str::from_utf8(text).map_err(|_| encoding("Index text is not UTF-8"))?;
                conn.execute(
                    "INSERT INTO text_items(source,part,body,has_zero) VALUES(?1,?2,?3,?4) \
                         ON CONFLICT(source,part) DO UPDATE SET body=excluded.body,\
                         has_zero=excluded.has_zero",
                    params![source, part, body, has_zero],
                )
                .map_err(database)?;
                conn.execute(
                    "INSERT INTO text_fts(rowid,body) SELECT id,body FROM text_items \
                         WHERE source=?1 AND part=?2",
                    params![source, part],
                )
                .map_err(database)?;
            }
            check_cancelled(control)?;
            Ok(())
        });
        self.inner.busy.store(false, Ordering::Release);
        result
    }
}

enum BindMode {
    Fts(Option<String>, String),
    Raw(Option<String>),
}

struct TextRow {
    source: Option<Vec<u8>>,
    part: Option<Vec<u8>>,
    body: Option<Vec<u8>>,
    has_zero: Option<i64>,
}

/// Live literal substring query over one [`TextIndex`] (`exr_text_query`).
pub struct TextQuery {
    inner: Arc<TextIndexInner>,
    pattern: Vec<u8>,
    prefix: Vec<usize>,
    rows: Vec<TextRow>,
    row_index: usize,
    scan_at: usize,
    matched: usize,
    current: Option<CurrentRow>,
    rows_started: usize,
    failed: bool,
    eof: bool,
}

struct CurrentRow {
    source: String,
    part: String,
    text: String,
}

impl TextQuery {
    /// Return the next overlapping hit in row/insertion order, or `None` at EOF.
    ///
    /// Any error invalidates this query; drop it and start a new query to retry.
    pub fn next_hit(&mut self, control: Option<&Control<'_>>) -> Result<Option<TextHit>> {
        if self.failed || self.inner.busy.swap(true, Ordering::AcqRel) {
            return Err(argument("Invalid or failed/reentrant text query"));
        }
        if self.eof {
            self.inner.busy.store(false, Ordering::Release);
            return Ok(None);
        }
        let result = self.next_hit_inner(control);
        if result.is_err() {
            self.failed = true;
        }
        self.inner.busy.store(false, Ordering::Release);
        result
    }

    fn next_hit_inner(&mut self, control: Option<&Control<'_>>) -> Result<Option<TextHit>> {
        check_cancelled(control)?;
        loop {
            if self.current.is_none() {
                if self.row_index >= self.rows.len() {
                    self.eof = true;
                    return Ok(None);
                }
                let row = &self.rows[self.row_index];
                let source = decode_row_text(
                    row.source.as_deref(),
                    true,
                    4096,
                    true,
                    "Invalid indexed row lengths/IDs",
                )?;
                let part = decode_row_text(
                    row.part.as_deref(),
                    false,
                    4096,
                    true,
                    "Invalid indexed row lengths/IDs",
                )?;
                let text = decode_row_text(
                    row.body.as_deref(),
                    false,
                    Limits::MAX_TEXT - 1,
                    false,
                    "Invalid indexed row lengths/IDs",
                )?;
                let contains_nul = text.as_bytes().contains(&0);
                if row.has_zero != Some(i64::from(contains_nul)) {
                    return Err(database_message("Invalid indexed NUL marker"));
                }
                self.rows_started += 1;
                poll_control(control, Stage::Read, self.rows_started as u64, 0)?;
                self.scan_at = 0;
                self.matched = 0;
                self.current = Some(CurrentRow { source, part, text });
            }
            let current = self.current.as_ref().unwrap();
            let bytes = current.text.as_bytes();
            while self.scan_at < bytes.len() {
                let byte = bytes[self.scan_at];
                self.scan_at += 1;
                if self.scan_at.is_multiple_of(4096) {
                    check_cancelled(control)?;
                }
                while self.matched > 0 && byte != self.pattern[self.matched] {
                    self.matched = self.prefix[self.matched - 1];
                }
                if byte == self.pattern[self.matched] {
                    self.matched += 1;
                }
                if self.matched == self.pattern.len() {
                    let end = self.scan_at;
                    let start = end - self.pattern.len();
                    self.matched = self.prefix[self.matched - 1];
                    return Ok(Some(TextHit {
                        source: current.source.clone(),
                        part: current.part.clone(),
                        text: current.text.clone(),
                        start,
                        end,
                    }));
                }
            }
            self.current = None;
            self.row_index += 1;
        }
    }
}

impl Drop for TextQuery {
    fn drop(&mut self) {
        self.inner.query_active.store(false, Ordering::Release);
    }
}

fn decode_row_text(
    bytes: Option<&[u8]>,
    required_nonempty: bool,
    maximum: usize,
    reject_nul: bool,
    message: &str,
) -> Result<String> {
    let bytes = bytes.ok_or_else(|| database_message("Invalid indexed row types"))?;
    if bytes.len() > maximum
        || (required_nonempty && bytes.is_empty())
        || (reject_nul && bytes.contains(&0))
    {
        return Err(database_message(message));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| database_message("Invalid indexed UTF-8"))?;
    Ok(text.to_owned())
}

fn scalar_i64(conn: &Connection, sql: &str) -> Result<i64> {
    conn.query_row(sql, [], |row| row.get::<_, i64>(0))
        .optional()
        .map_err(database)?
        .ok_or_else(|| database_message("Cannot read SQLite pragma"))
}

fn in_transaction<T>(
    conn: &Connection,
    operation: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    conn.execute_batch("BEGIN IMMEDIATE").map_err(database)?;
    match operation(conn) {
        Ok(value) => match conn.execute_batch("COMMIT") {
            Ok(()) => Ok(value),
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(database(error))
            }
        },
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

fn is_unique_constraint(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(failure, _)
            if failure.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
    )
}

fn validate_source(source: &str) -> Result<()> {
    if source.is_empty() || source.len() > ID_LIMIT || source.as_bytes().contains(&0) {
        return Err(if source.len() > ID_LIMIT {
            limit("Index ID exceeds 4096 bytes")
        } else {
            argument("Missing index source/part ID")
        });
    }
    Ok(())
}

fn validate_part(part: &str) -> Result<()> {
    if part.len() > ID_LIMIT || part.as_bytes().contains(&0) {
        return Err(if part.len() > ID_LIMIT {
            limit("Index ID exceeds 4096 bytes")
        } else {
            argument("Missing index source/part ID")
        });
    }
    Ok(())
}

fn validate_utf8(text: &[u8], control: Option<&Control<'_>>) -> Result<()> {
    let mut checked = 0usize;
    let mut next_check = 0usize;
    let mut at = 0usize;
    while at < text.len() {
        if at >= next_check {
            check_cancelled(control)?;
            next_check = at + 4096;
        }
        let byte = text[at];
        let width = if byte < 0x80 {
            1
        } else if byte & 0xe0 == 0xc0 {
            2
        } else if byte & 0xf0 == 0xe0 {
            3
        } else if byte & 0xf8 == 0xf0 {
            4
        } else {
            return Err(encoding("Index text is not UTF-8"));
        };
        if at + width > text.len() {
            return Err(encoding("Index text is not UTF-8"));
        }
        let piece = &text[at..at + width];
        if std::str::from_utf8(piece).is_err() {
            return Err(encoding("Index text is not UTF-8"));
        }
        at += width;
        checked += width;
    }
    let _ = checked;
    check_cancelled(control)?;
    Ok(())
}

fn clear_parts(conn: &Connection, source: &str, part: Option<&str>, remove: bool) -> Result<()> {
    if let Some(part) = part {
        conn.execute(
            "INSERT INTO text_fts(text_fts,rowid,body) SELECT 'delete',id,body \
             FROM text_items WHERE source=?1 AND part=?2",
            params![source, part],
        )
        .map_err(database)?;
        if remove {
            conn.execute(
                "DELETE FROM text_items WHERE source=?1 AND part=?2",
                params![source, part],
            )
            .map_err(database)?;
        }
    } else {
        conn.execute(
            "INSERT INTO text_fts(text_fts,rowid,body) SELECT 'delete',id,body \
             FROM text_items WHERE source=?1",
            params![source],
        )
        .map_err(database)?;
        if remove {
            conn.execute("DELETE FROM text_items WHERE source=?1", params![source])
                .map_err(database)?;
        }
    }
    Ok(())
}
