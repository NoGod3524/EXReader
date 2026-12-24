// SPDX-License-Identifier: MIT

//! Native SQLite bookshelf implementation mirroring `src/library.c`.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use exreader_core::anchor::Anchor;
use exreader_core::bitmap::Bitmap;
use exreader_core::document::Document;
use exreader_core::error::{
    Control, Error, Format, Limits, Result, Stage, Status, check_cancelled, poll_control,
};
use exreader_core::fixed::{
    AnchorState, FixedAnchor, FixedDocument, FixedPage, FixedText, PageAnnotation, RenderOptions,
    TileRect,
};
use exreader_core::source::ByteSource;
use exreader_core::text::is_utf8_boundary;
use exreader_fixed::{FixedDocumentKind, FixedFormat, open_fixed_memory};
use exreader_formats::open_memory as open_document_memory;
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params};

use crate::error::{
    argument, database, database_message, encoding, format_error, limit, unsupported,
};
use crate::schema::{
    APPLICATION_ID, AUDIO_SCHEMA, CREATE_SCHEMA, FIXED_SCHEMA, LOCATION_SCHEMA, PROGRESS_SCHEMA,
    SCHEMA_FINISH, SCHEMA_VERSION,
};
use crate::types::{
    AudioBookmark, AudioCheckpoint, Book, EpubInfo, EpubLocation, EpubNote, FixedNote,
    LibraryRelocation, Note, NoteRelocation,
};

const STREAM_MAX: u64 = 2 * 1024 * 1024 * 1024;
const RESULT_BUDGET: usize = Limits::MAX_TEXT;
const MAX_FIXED_NOTE_TEXT: usize = 1024 * 1024;
const MAX_AUDIO_ITEMS: usize = 100_000;

/// Stored fixed-layout document opened from the library (`exr_library_fixed`).
pub enum StoredFixed {
    /// Pure-Rust PDF reader.
    Pdf(Box<PdfDocument>),
    /// CBZ, legacy PPT, or PPTX reader.
    Other(Box<FixedDocumentKind>),
}

impl FixedDocument for StoredFixed {
    fn title(&self) -> &str {
        match self {
            Self::Pdf(doc) => doc.title(),
            Self::Other(doc) => doc.title(),
        }
    }

    fn page_count(&self) -> usize {
        match self {
            Self::Pdf(doc) => doc.page_count(),
            Self::Other(doc) => doc.page_count(),
        }
    }

    fn page_at(&self, page: usize) -> Result<FixedPage> {
        match self {
            Self::Pdf(doc) => doc.page_at(page),
            Self::Other(doc) => doc.page_at(page),
        }
    }

    fn render(
        &self,
        page: usize,
        scale: f64,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        match self {
            Self::Pdf(doc) => doc.render(page, scale, options, control),
            Self::Other(doc) => doc.render(page, scale, options, control),
        }
    }

    fn render_tile(
        &self,
        page: usize,
        scale: f64,
        tile: TileRect,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        match self {
            Self::Pdf(doc) => doc.render_tile(page, scale, tile, options, control),
            Self::Other(doc) => doc.render_tile(page, scale, tile, options, control),
        }
    }

    fn load_text(&self, page: usize, control: Option<&Control<'_>>) -> Result<FixedText> {
        match self {
            Self::Pdf(doc) => doc.load_text(page, control),
            Self::Other(doc) => doc.load_text(page, control),
        }
    }

    fn load_metadata(
        &self,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<exreader_core::text::MetadataEntry>> {
        match self {
            Self::Pdf(doc) => doc.load_metadata(control),
            Self::Other(doc) => doc.load_metadata(control),
        }
    }

    fn load_annotations(
        &self,
        page: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<PageAnnotation>> {
        match self {
            Self::Pdf(doc) => doc.load_annotations(page, control),
            Self::Other(doc) => doc.load_annotations(page, control),
        }
    }
}

struct LibraryInner {
    conn: Mutex<Connection>,
    generations: Mutex<std::collections::HashMap<i64, u64>>,
}

impl LibraryInner {
    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Native SQLite bookshelf handle (`exr_library`).
pub struct Library {
    inner: Arc<LibraryInner>,
}

/// Seekable handle over stored original bytes (`exr_source` from `exr_library_source`).
///
/// The source keeps the database connection alive after [`Library`] is dropped.
/// Metadata and progress writes through the owner keep it readable; deleting its
/// book through the owner permanently invalidates it, even if a later insert reuses
/// the row ID. Any commit through another connection invalidates it conservatively.
/// Reads outside the advertised size return zero.
pub struct StoredSource {
    inner: Arc<LibraryInner>,
    id: i64,
    size: u64,
    version: i64,
    generation: u64,
    valid: AtomicBool,
}

impl StoredSource {
    /// Advertised source byte length.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.size
    }

    /// Whether the advertised source length is zero (stored sources are non-empty).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    /// Whether this source has not been invalidated.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.valid.load(Ordering::Acquire)
    }
}

impl ByteSource for StoredSource {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let conn = self.inner.lock();
        if !self.valid.load(Ordering::Acquire)
            || offset > self.size
            || buffer.len() as u64 > self.size - offset
            || offset > 2_147_483_647u64
            || buffer.len() > 2_147_483_647usize
        {
            return Ok(0);
        }
        let current_generation = self
            .inner
            .generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&self.id)
            .copied()
            .unwrap_or(0);
        let Ok(version) = data_version(&conn) else {
            self.valid.store(false, Ordering::Release);
            return Ok(0);
        };
        if current_generation != self.generation || version != self.version {
            self.valid.store(false, Ordering::Release);
            return Ok(0);
        }
        let length = i64::try_from(buffer.len()).unwrap_or(i64::MAX);
        let start = i64::try_from(offset + 1).unwrap_or(i64::MAX);
        let bytes = conn.query_row(
            "SELECT substr(source,?1,?2) FROM books WHERE id=?3",
            params![start, length, self.id],
            |row| {
                Ok(match row.get_ref(0)? {
                    ValueRef::Blob(bytes) => Some(bytes.to_vec()),
                    _ => None,
                })
            },
        );
        let bytes = match bytes {
            Ok(Some(bytes)) if bytes.len() == buffer.len() => bytes,
            _ => {
                self.valid.store(false, Ordering::Release);
                return Ok(0);
            }
        };
        let Ok(version) = data_version(&conn) else {
            self.valid.store(false, Ordering::Release);
            return Ok(0);
        };
        if version != self.version {
            self.valid.store(false, Ordering::Release);
            return Ok(0);
        }
        buffer.copy_from_slice(&bytes);
        Ok(buffer.len())
    }
}

impl Library {
    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.inner.lock()
    }

    /// Open or create an EXReader library, applying schema migrations to v7.
    pub fn open(path: &str) -> Result<Self> {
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
        if app == i64::from(APPLICATION_ID) && version == i64::from(SCHEMA_VERSION) {
            return Ok(Self {
                inner: Arc::new(LibraryInner {
                    conn: Mutex::new(conn),
                    generations: Mutex::new(std::collections::HashMap::new()),
                }),
            });
        }
        in_transaction(&conn, |conn| {
            let app = scalar_i64(conn, "PRAGMA application_id")?;
            let version = scalar_i64(conn, "PRAGMA user_version")?;
            let migration: Option<String> = if app == i64::from(APPLICATION_ID)
                && version == i64::from(SCHEMA_VERSION)
            {
                None
            } else if app == i64::from(APPLICATION_ID) && version == 1 {
                Some(format!(
                    "ALTER TABLE notes ADD COLUMN anchor_exact TEXT;\
                     ALTER TABLE notes ADD COLUMN anchor_prefix TEXT;\
                     ALTER TABLE notes ADD COLUMN anchor_suffix TEXT;\
                     ALTER TABLE notes ADD COLUMN anchor_chapter TEXT;\
                     {FIXED_SCHEMA}{AUDIO_SCHEMA}{PROGRESS_SCHEMA}{LOCATION_SCHEMA}{SCHEMA_FINISH}"
                ))
            } else if app == i64::from(APPLICATION_ID) && version == 2 {
                Some(format!(
                    "{FIXED_SCHEMA}{AUDIO_SCHEMA}{PROGRESS_SCHEMA}{LOCATION_SCHEMA}{SCHEMA_FINISH}"
                ))
            } else if app == i64::from(APPLICATION_ID) && version == 3 {
                Some(format!(
                    "{AUDIO_SCHEMA}{PROGRESS_SCHEMA}{LOCATION_SCHEMA}{SCHEMA_FINISH}"
                ))
            } else if app == i64::from(APPLICATION_ID) && version == 4 {
                Some(format!("{PROGRESS_SCHEMA}{LOCATION_SCHEMA}{SCHEMA_FINISH}"))
            } else if app == i64::from(APPLICATION_ID) && version == 5 {
                Some(format!(
                    "DROP TRIGGER books_progress_changed;\
                     ALTER TABLE book_progress RENAME TO book_progress_v5;\
                     {PROGRESS_SCHEMA}\
                     INSERT INTO book_progress SELECT * FROM book_progress_v5;\
                     DROP TABLE book_progress_v5;\
                     {LOCATION_SCHEMA}{SCHEMA_FINISH}"
                ))
            } else if app == i64::from(APPLICATION_ID) && version == 6 {
                Some(SCHEMA_FINISH.to_owned())
            } else if app == 0
                && version == 0
                && scalar_i64(
                    conn,
                    "SELECT count(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'",
                )? == 0
            {
                Some(format!(
                    "{CREATE_SCHEMA}{FIXED_SCHEMA}{AUDIO_SCHEMA}{PROGRESS_SCHEMA}{SCHEMA_FINISH}"
                ))
            } else {
                return Err(database_message(
                    "Not an EXReader library or unsupported schema version",
                ));
            };
            if let Some(sql) = migration {
                conn.execute_batch(&sql).map_err(database)?;
            }
            Ok(())
        })?;
        Ok(Self {
            inner: Arc::new(LibraryInner {
                conn: Mutex::new(conn),
                generations: Mutex::new(std::collections::HashMap::new()),
            }),
        })
    }

    /// Import original bytes (reflow or fixed formats) and its declared cover.
    pub fn import(&self, format: Format, data: &[u8], title: Option<&str>) -> Result<i64> {
        let conn = self.lock();
        import_memory(&conn, format, data, title)
    }

    /// Exact-byte deduplicating memory import; returns `(id, created)`.
    pub fn import_unique(
        &self,
        format: Format,
        data: &[u8],
        title: Option<&str>,
    ) -> Result<(i64, bool)> {
        if !valid_book_format(format) {
            return Err(argument("Invalid unique import arguments"));
        }
        if data.is_empty() {
            return Err(argument("Invalid unique import arguments"));
        }
        if data.len() as u64 > Limits::MAX_INPUT {
            return Err(limit("Unique import exceeds source byte limit"));
        }
        let conn = self.lock();
        in_transaction(&conn, |conn| {
            if let Some(id) = find_duplicate_bytes(conn, format, data)? {
                return Ok((id, false));
            }
            let id = import_memory(conn, format, data, title)?;
            Ok((id, true))
        })
    }

    /// Streaming source import (EPUB bounded mode or CBZ).
    pub fn import_source(
        &self,
        format: Format,
        source: &[u8],
        title: Option<&str>,
        control: Option<&Control<'_>>,
    ) -> Result<i64> {
        let conn = self.lock();
        stream_import(&conn, format, source, title, false, control).map(|(id, _)| id)
    }

    /// Exact-byte deduplicating streaming source import.
    pub fn import_source_unique(
        &self,
        format: Format,
        source: &[u8],
        title: Option<&str>,
        control: Option<&Control<'_>>,
    ) -> Result<(i64, bool)> {
        let conn = self.lock();
        stream_import(&conn, format, source, title, true, control)
    }

    /// Import from a file; supports PDF in addition to EPUB and CBZ.
    pub fn import_file(
        &self,
        format: Format,
        path: impl AsRef<Path>,
        title: Option<&str>,
        control: Option<&Control<'_>>,
    ) -> Result<i64> {
        let conn = self.lock();
        import_file_impl(&conn, format, path.as_ref(), title, false, control).map(|(id, _)| id)
    }

    /// Exact-byte deduplicating file import.
    pub fn import_file_unique(
        &self,
        format: Format,
        path: impl AsRef<Path>,
        title: Option<&str>,
        control: Option<&Control<'_>>,
    ) -> Result<(i64, bool)> {
        let conn = self.lock();
        import_file_impl(&conn, format, path.as_ref(), title, true, control)
    }

    /// Query books by title/author/tags (escaped substring matching), newest first.
    pub fn books(&self, query: Option<&str>) -> Result<Vec<Book>> {
        let conn = self.lock();
        books_conn(&conn, query)
    }

    /// Update mutable metadata and position of one book.
    pub fn update(&self, book: &Book) -> Result<()> {
        let conn = self.lock();
        if book.id <= 0
            || book.title.is_empty()
            || (book.favorite != 0 && book.favorite != 1)
            || !(0..=2).contains(&book.status)
        {
            return Err(argument("Invalid metadata or position"));
        }
        let position =
            i64::try_from(book.position).map_err(|_| argument("Invalid metadata or position"))?;
        let (format, bounded) = book_storage(&conn, book.id, true)?;
        if bounded && book.position != 0 {
            return Err(unsupported("Bounded EPUB position is chapter-local"));
        }
        let allow_extent = i64::from(book.position == 0 || !format.is_fixed());
        conn.execute(
            "UPDATE books SET title=?1,author=?2,tags=?3,favorite=?4,status=?5,position=?6 \
             WHERE id=?7 AND (?6<text_size OR (?8 AND ?6=text_size))",
            params![
                book.title,
                book.author,
                book.tags,
                book.favorite,
                book.status,
                position,
                book.id,
                allow_extent
            ],
        )
        .map_err(database)?;
        if conn.changes() == 0 {
            return Err(argument("Book missing or position outside its extent"));
        }
        Ok(())
    }

    /// Persist zero-based page progress for a fixed-layout book.
    pub fn fixed_progress(&self, book_id: i64, page: usize) -> Result<()> {
        if book_id <= 0 {
            return Err(argument("Invalid fixed page progress"));
        }
        let page = i64::try_from(page).map_err(|_| argument("Invalid fixed page progress"))?;
        let conn = self.lock();
        conn.execute(
            "UPDATE books SET position=?2 WHERE id=?1 AND format IN (8,9,10,11) \
             AND (?2<text_size OR (?2=0 AND text_size=0))",
            params![book_id, page],
        )
        .map_err(database)?;
        if conn.changes() == 0 {
            return Err(argument("Fixed book missing or page outside its extent"));
        }
        Ok(())
    }

    /// Read the stored original bytes or quick-access cover.
    pub fn blob(&self, id: i64, cover: bool) -> Result<Vec<u8>> {
        if id <= 0 {
            return Err(argument("Invalid blob arguments"));
        }
        let conn = self.lock();
        let sql = if cover {
            "SELECT cover FROM books WHERE id=?1"
        } else {
            "SELECT source FROM books WHERE id=?1"
        };
        let value = conn
            .query_row(sql, params![id], |row| {
                Ok(match row.get_ref(0)? {
                    ValueRef::Blob(bytes) | ValueRef::Text(bytes) => bytes.to_vec(),
                    ValueRef::Null | ValueRef::Integer(_) | ValueRef::Real(_) => Vec::new(),
                })
            })
            .optional()
            .map_err(database)?;
        let bytes = value.ok_or_else(|| argument("Book missing"))?;
        if bytes.len() as u64 > Limits::MAX_INPUT {
            return Err(limit("Stored blob exceeds limit"));
        }
        Ok(bytes)
    }

    /// Open a seekable source over stored original bytes (`exr_library_source`).
    ///
    /// The returned [`StoredSource`] implements [`exreader_core::source::ByteSource`]
    /// and keeps the database connection alive after this handle is dropped.
    pub fn source(&self, id: i64) -> Result<StoredSource> {
        if id <= 0 {
            return Err(argument("Invalid stored source lookup"));
        }
        let conn = self.lock();
        let version = data_version(&conn)?;
        let row = conn
            .query_row(
                "SELECT length(source),typeof(source) FROM books WHERE id=?1",
                params![id],
                |row| {
                    Ok((
                        ref_int(row.get_ref(0)?),
                        matches!(row.get_ref(1)?, ValueRef::Text(b"blob")),
                    ))
                },
            )
            .optional()
            .map_err(database)?;
        let Some((length, is_blob)) = row else {
            return Err(argument("Book missing"));
        };
        let length = length
            .filter(|value| *value > 0)
            .ok_or_else(|| database_message("Invalid stored source"))?;
        if !is_blob {
            return Err(database_message("Invalid stored source"));
        }
        if length > i64::from(i32::MAX) {
            return Err(limit("Stored source exceeds supported size"));
        }
        if data_version(&conn)? != version {
            return Err(database_message("Library changed while opening source"));
        }
        let generation = self
            .inner
            .generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&id)
            .copied()
            .unwrap_or(0);
        Ok(StoredSource {
            inner: Arc::clone(&self.inner),
            id,
            size: u64::try_from(length)
                .map_err(|_| limit("Stored source exceeds supported size"))?,
            version,
            generation,
            valid: AtomicBool::new(true),
        })
    }

    /// Replace the quick-access cover (at most 8 MiB).
    pub fn cover(&self, id: i64, data: Option<&[u8]>) -> Result<()> {
        if id <= 0 || data.is_some_and(|d| d.len() > 8 * 1024 * 1024) {
            return Err(argument("Invalid cover or cover exceeds 8 MiB"));
        }
        let conn = self.lock();
        let changed = match data {
            Some(bytes) => conn
                .execute("UPDATE books SET cover=?1 WHERE id=?2", params![bytes, id])
                .map_err(database)?,
            None => conn
                .execute("UPDATE books SET cover=NULL WHERE id=?2", params![id])
                .map_err(database)?,
        };
        if changed == 0 {
            return Err(argument("Book missing"));
        }
        Ok(())
    }

    /// Parse a stored reflow document (`exr_library_document`).
    pub fn document(&self, id: i64) -> Result<Document> {
        if id <= 0 {
            return Err(argument("Invalid document lookup"));
        }
        let conn = self.lock();
        document_conn(&conn, id)
    }

    /// Open the stored original as a fixed-page document (`exr_library_fixed`).
    pub fn fixed(
        &self,
        id: i64,
        options: Option<&PdfOpenOptions>,
        control: Option<&Control<'_>>,
    ) -> Result<StoredFixed> {
        if id <= 0 {
            return Err(argument("Invalid fixed document lookup"));
        }
        let conn = self.lock();
        let (format, source) = stored_format_source(&conn, id)?;
        if !format.is_fixed() {
            return Err(format_error("No built-in fixed reader for this format"));
        }
        open_fixed_bytes(format, source, options, control)
    }

    /// Streaming fixed reader entry point (CBZ and PDF originals).
    pub fn fixed_source(
        &self,
        id: i64,
        options: Option<&PdfOpenOptions>,
        control: Option<&Control<'_>>,
    ) -> Result<StoredFixed> {
        if id <= 0 {
            return Err(argument("Invalid fixed document lookup"));
        }
        let conn = self.lock();
        let (format, _) = book_storage(&conn, id, false)?;
        match format {
            Format::Cbz => {
                let source = stored_source(&conn, id)?;
                open_fixed_bytes(format, source, options, control)
            }
            Format::Pdf => {
                let (_, source) = stored_format_source(&conn, id)?;
                open_fixed_bytes(format, source, options, control)
            }
            _ => Err(unsupported(
                "Streaming fixed reading is available for CBZ and PDF originals",
            )),
        }
    }

    /// Query EPUB storage mode (`exr_library_epub_info_get`).
    pub fn epub_info_get(&self, id: i64) -> Result<EpubInfo> {
        if id <= 0 {
            return Err(argument("Invalid EPUB storage info query"));
        }
        let conn = self.lock();
        let (format, bounded) = book_storage(&conn, id, false)?;
        if format != Format::Epub {
            return Err(format_error("Book is not EPUB"));
        }
        Ok(EpubInfo {
            bounded_storage: bounded,
            global_extent_known: !bounded,
        })
    }

    /// Save a chapter-local EPUB reading progress point.
    pub fn epub_progress(&self, id: i64, location: &EpubLocation) -> Result<()> {
        if id <= 0 {
            return Err(argument("Invalid EPUB progress arguments"));
        }
        validate_epub_location(location, true)?;
        let conn = self.lock();
        in_transaction(&conn, |conn| {
            let (format, _) = book_storage(conn, id, false)?;
            if format != Format::Epub {
                return Err(format_error("Book is not EPUB"));
            }
            epub_route(conn, id, location.part, &location.path)?;
            let selector = &location.selector;
            conn.execute(
                "INSERT INTO epub_progress(book_id,part,path,position,prefix,suffix,chapter) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(book_id) DO UPDATE SET \
                 part=excluded.part,path=excluded.path,position=excluded.position,\
                 prefix=excluded.prefix,suffix=excluded.suffix,chapter=excluded.chapter",
                params![
                    id,
                    i64::try_from(location.part)
                        .map_err(|_| argument("Invalid EPUB progress arguments"))?,
                    location.path,
                    i64::try_from(selector.start.unwrap_or(0))
                        .map_err(|_| argument("Invalid chapter-local EPUB selector range"))?,
                    selector.prefix.as_deref(),
                    selector.suffix.as_deref(),
                    selector.chapter.as_deref()
                ],
            )
            .map_err(database)?;
            Ok(())
        })
    }

    /// Read stored chapter-local EPUB progress (`present == false` when absent).
    pub fn epub_progress_get(&self, id: i64) -> Result<(EpubLocation, bool)> {
        if id <= 0 {
            return Err(argument("Invalid EPUB progress query"));
        }
        let conn = self.lock();
        let (format, _) = book_storage(&conn, id, false)?;
        if format != Format::Epub {
            return Err(format_error("Book is not EPUB"));
        }
        let row = conn
            .query_row(
                "SELECT part,path,position,prefix,suffix,chapter FROM epub_progress WHERE book_id=?1",
                params![id],
                |row| {
                    Ok((
                        ref_int(row.get_ref(0)?),
                        row.get_ref(1)?.into(),
                        ref_int(row.get_ref(2)?),
                        row.get_ref(3)?.into(),
                        row.get_ref(4)?.into(),
                        row.get_ref(5)?.into(),
                    ))
                },
            )
            .optional()
            .map_err(database)?;
        let Some((part, path_value, position, prefix, suffix, chapter)) = row else {
            return Ok((EpubLocation::default(), false));
        };
        let part = part
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| database_message("Invalid stored EPUB position"))?;
        let position = position
            .and_then(|v| usize::try_from(v).ok())
            .filter(|_| true)
            .ok_or_else(|| database_message("Invalid stored EPUB position"))?;
        let column = |value: StoredCell, max: usize, nullable: bool| -> Result<Option<String>> {
            match value {
                StoredCell::Null if nullable => Ok(None),
                StoredCell::Text(bytes) => {
                    if bytes.len() > max || bytes.contains(&0) {
                        return Err(database_message("Invalid stored EPUB selector length"));
                    }
                    let text = std::str::from_utf8(&bytes)
                        .map_err(|_| database_message("Invalid stored EPUB selector UTF-8"))?;
                    Ok(Some(text.to_owned()))
                }
                _ => Err(database_message("Invalid stored EPUB selector type")),
            }
        };
        let path = column(path_value, 2046, false)?
            .ok_or_else(|| database_message("Invalid stored EPUB position"))?;
        let prefix = column(prefix, 128, true)?;
        let suffix = column(suffix, 128, true)?;
        let chapter = column(chapter, 2046, true)?;
        let location = EpubLocation {
            part,
            path,
            selector: Anchor {
                start: Some(position),
                end: Some(position),
                exact: Some(String::new()),
                prefix,
                suffix,
                chapter,
            },
        };
        if validate_epub_location(&location, true).is_err() {
            return Err(database_message(
                "Invalid stored chapter-local EPUB selector",
            ));
        }
        match epub_route(&conn, id, location.part, &location.path) {
            Ok(()) => Ok((location, true)),
            Err(error) if error.status == Status::Argument => Err(database_message(
                "Stored EPUB route differs from its package",
            )),
            Err(error) => Err(error),
        }
    }

    /// Create, update, or re-range a single-part EPUB note.
    pub fn epub_note(&self, input: &EpubNote) -> Result<i64> {
        if input.id < 0 || input.book_id <= 0 {
            return Err(argument("Invalid chapter-local EPUB note"));
        }
        validate_annotation_text(&input.text)?;
        let comment_only = input.location.selector.exact.is_none();
        if comment_only && input.id == 0 {
            return Err(argument("New EPUB note requires an explicit quote"));
        }
        if !comment_only {
            validate_epub_location(&input.location, false)?;
        }
        let conn = self.lock();
        in_transaction(&conn, |conn| {
            let (format, _) = book_storage(conn, input.book_id, false)?;
            if format != Format::Epub {
                return Err(format_error("Book is not EPUB"));
            }
            if comment_only {
                conn.execute(
                    "UPDATE epub_notes SET text=?1 WHERE id=?2 AND book_id=?3",
                    params![input.text, input.id, input.book_id],
                )
                .map_err(database)?;
            } else {
                epub_route(
                    conn,
                    input.book_id,
                    input.location.part,
                    &input.location.path,
                )?;
                let selector = &input.location.selector;
                let part = i64::try_from(input.location.part)
                    .map_err(|_| argument("Invalid chapter-local EPUB selector range"))?;
                let start = selector
                    .start
                    .and_then(|v| i64::try_from(v).ok())
                    .ok_or_else(|| argument("Invalid chapter-local EPUB selector range"))?;
                let end = selector
                    .end
                    .and_then(|v| i64::try_from(v).ok())
                    .ok_or_else(|| argument("Invalid chapter-local EPUB selector range"))?;
                let exact = selector.exact.as_deref().unwrap_or("");
                if input.id != 0 {
                    conn.execute(
                        "UPDATE epub_notes SET part=?2,path=?3,start=?4,end=?5,exact=?6,\
                         prefix=?7,suffix=?8,chapter=?9,text=?10 WHERE book_id=?1 AND id=?11",
                        params![
                            input.book_id,
                            part,
                            input.location.path,
                            start,
                            end,
                            exact,
                            selector.prefix.as_deref(),
                            selector.suffix.as_deref(),
                            selector.chapter.as_deref(),
                            input.text,
                            input.id
                        ],
                    )
                    .map_err(database)?;
                } else {
                    conn.execute(
                        "INSERT INTO epub_notes(book_id,part,path,start,end,exact,prefix,suffix,chapter,text)\
                         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                        params![
                            input.book_id,
                            part,
                            input.location.path,
                            start,
                            end,
                            exact,
                            selector.prefix.as_deref(),
                            selector.suffix.as_deref(),
                            selector.chapter.as_deref(),
                            input.text
                        ],
                    )
                    .map_err(database)?;
                }
            }
            if input.id != 0 && conn.changes() == 0 {
                return Err(argument("EPUB note missing from this book"));
            }
            let saved = if input.id != 0 {
                input.id
            } else {
                conn.last_insert_rowid()
            };
            if saved <= 0 {
                return Err(database_message("Invalid stored EPUB note ID"));
            }
            Ok(saved)
        })
    }

    /// List chapter-local EPUB notes ordered by part, start, id.
    pub fn epub_notes(&self, book_id: i64) -> Result<Vec<EpubNote>> {
        if book_id <= 0 {
            return Err(argument("Invalid EPUB notes query"));
        }
        let conn = self.lock();
        let (format, _) = book_storage(&conn, book_id, false)?;
        if format != Format::Epub {
            return Err(format_error("Book is not EPUB"));
        }
        let mut statement = conn
            .prepare(
                "SELECT id,book_id,part,path,start,end,exact,prefix,suffix,chapter,text \
                 FROM epub_notes WHERE book_id=?1 ORDER BY part,start,id",
            )
            .map_err(database)?;
        let rows = statement
            .query_map(params![book_id], |row| {
                Ok(StoredEpubNoteRow {
                    id: ref_int(row.get_ref(0)?),
                    book_id: ref_int(row.get_ref(1)?),
                    part: ref_int(row.get_ref(2)?),
                    path: row.get_ref(3)?.into(),
                    start: ref_int(row.get_ref(4)?),
                    end: ref_int(row.get_ref(5)?),
                    exact: row.get_ref(6)?.into(),
                    prefix: row.get_ref(7)?.into(),
                    suffix: row.get_ref(8)?.into(),
                    chapter: row.get_ref(9)?.into(),
                    text: row.get_ref(10)?.into(),
                })
            })
            .map_err(database)?;
        let mut document: Option<Document> = None;
        let mut notes = Vec::new();
        let mut total = 0usize;
        let column = |value: StoredCell, max: usize, nullable: bool| -> Result<Option<String>> {
            match value {
                StoredCell::Null if nullable => Ok(None),
                StoredCell::Text(bytes) => {
                    if bytes.len() > max || bytes.contains(&0) {
                        return Err(database_message("Invalid stored EPUB selector length"));
                    }
                    let text = std::str::from_utf8(&bytes)
                        .map_err(|_| database_message("Invalid stored EPUB selector UTF-8"))?;
                    Ok(Some(text.to_owned()))
                }
                _ => Err(database_message("Invalid stored EPUB selector type")),
            }
        };
        for row in rows {
            let row = row.map_err(database)?;
            let row_payload = 256
                + cell_len(&row.path)
                + cell_len(&row.exact)
                + cell_len(&row.prefix)
                + cell_len(&row.suffix)
                + cell_len(&row.chapter)
                + cell_len(&row.text);
            if notes.len() >= Limits::MAX_ITEMS || row_payload > RESULT_BUDGET - total {
                return Err(limit("EPUB notes exceed query budget"));
            }
            total += row_payload;
            let id = row
                .id
                .filter(|v| *v > 0)
                .ok_or_else(|| database_message("Invalid stored EPUB note range"))?;
            if row.book_id != Some(book_id) {
                return Err(database_message("Invalid stored EPUB note range"));
            }
            let part = row
                .part
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| database_message("Invalid stored EPUB note range"))?;
            let start = row
                .start
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| database_message("Invalid stored EPUB note range"))?;
            let end = row
                .end
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| database_message("Invalid stored EPUB note range"))?;
            let path = column(row.path, 2046, false)?
                .ok_or_else(|| database_message("Invalid stored EPUB note range"))?;
            let exact = column(row.exact, 65536, false)?
                .ok_or_else(|| database_message("Invalid stored EPUB note range"))?;
            let prefix = column(row.prefix, 128, true)?;
            let suffix = column(row.suffix, 128, true)?;
            let chapter = column(row.chapter, 2046, true)?;
            let text = column(row.text, Limits::MAX_TEXT, false)?
                .ok_or_else(|| database_message("Invalid stored EPUB note range"))?;
            let location = EpubLocation {
                part,
                path,
                selector: Anchor {
                    start: Some(start),
                    end: Some(end),
                    exact: Some(exact),
                    prefix,
                    suffix,
                    chapter,
                },
            };
            if validate_epub_location(&location, false).is_err() {
                return Err(database_message(
                    "Invalid stored EPUB note selector or route",
                ));
            }
            if document.is_none() {
                let source = stored_source(&conn, book_id)?;
                let parsed = open_document_memory(Format::Epub, &source)?;
                document = Some(parsed);
            }
            let doc = document.as_ref().unwrap();
            if location.part >= doc.chapters().len()
                || doc.chapters()[location.part].path != location.path
            {
                return Err(database_message(
                    "Invalid stored EPUB note selector or route",
                ));
            }
            notes.push(EpubNote {
                id,
                book_id,
                location,
                text,
            });
        }
        Ok(notes)
    }

    /// Remove one EPUB note by its own ID namespace.
    pub fn remove_epub_note(&self, id: i64) -> Result<()> {
        if id <= 0 {
            return Err(argument("Invalid EPUB note deletion"));
        }
        let conn = self.lock();
        conn.execute("DELETE FROM epub_notes WHERE id=?1", params![id])
            .map_err(database)?;
        if conn.changes() == 0 {
            return Err(argument("EPUB note missing"));
        }
        Ok(())
    }

    /// Save a reflow progress point selector atomically with its numeric offset.
    pub fn progress(&self, book_id: i64, point: &Anchor) -> Result<()> {
        if book_id <= 0 {
            return Err(argument(
                "Reading progress requires a finite point selector",
            ));
        }
        let Some(exact) = point.exact.as_deref() else {
            return Err(argument(
                "Reading progress requires a finite point selector",
            ));
        };
        let (Some(start), Some(end)) = (point.start, point.end) else {
            return Err(argument(
                "Reading progress requires a finite point selector",
            ));
        };
        if !exact.is_empty() || start != end || start == usize::MAX || i64::try_from(start).is_err()
        {
            return Err(argument(
                "Reading progress requires a finite point selector",
            ));
        }
        validate_anchor(point)?;
        let conn = self.lock();
        in_transaction(&conn, |conn| {
            require_global_storage(conn, book_id)?;
            let (format, extent) = conn
                .query_row(
                    "SELECT format,text_size FROM books WHERE id=?1",
                    params![book_id],
                    |row| Ok((ref_int(row.get_ref(0)?), ref_int(row.get_ref(1)?))),
                )
                .optional()
                .map_err(database)?
                .ok_or_else(|| argument("Book missing"))?;
            let format = format
                .and_then(format_from_i64)
                .ok_or_else(|| database_message("Invalid stored book format"))?;
            let extent = extent
                .and_then(|value| usize::try_from(value).ok())
                .filter(|v| *v <= Limits::MAX_TEXT)
                .ok_or_else(|| database_message("Invalid stored book extent"))?;
            if format.is_fixed() {
                return Err(format_error(
                    "Text progress selectors do not describe fixed-page positions",
                ));
            }
            if !valid_reflow_format(format) {
                return Err(database_message("Invalid stored book format"));
            }
            if start > extent {
                return Err(argument(
                    "Reading progress is outside the stored text extent",
                ));
            }
            let start = i64::try_from(start)
                .map_err(|_| argument("Reading progress is outside the stored text extent"))?;
            conn.execute(
                "UPDATE books SET position=?1 WHERE id=?2",
                params![start, book_id],
            )
            .map_err(database)?;
            store_progress(conn, book_id, point, AnchorState::Found)?;
            Ok(())
        })
    }

    /// Read reflow progress selector and state.
    pub fn progress_get(&self, book_id: i64) -> Result<(Anchor, AnchorState)> {
        if book_id <= 0 {
            return Err(argument("Invalid reading progress query"));
        }
        let conn = self.lock();
        progress_get_conn(&conn, book_id)
    }

    /// Remove a reflow selector while retaining its numeric position.
    pub fn clear_progress(&self, book_id: i64) -> Result<()> {
        if book_id <= 0 {
            return Err(argument("Invalid reading selector removal"));
        }
        let conn = self.lock();
        in_transaction(&conn, |conn| {
            require_global_storage(conn, book_id)?;
            conn.execute(
                "DELETE FROM book_progress WHERE book_id=?1",
                params![book_id],
            )
            .map_err(database)?;
            Ok(())
        })
    }

    /// Create, update, range, or comment-edit a reflow note.
    pub fn note(&self, input: &Note) -> Result<i64> {
        if input.id < 0
            || input.book_id <= 0
            || input.start > input.end
            || i64::try_from(input.end).is_err()
        {
            return Err(argument("Invalid annotation"));
        }
        require_global_storage(&self.lock(), input.book_id)?;
        validate_annotation_text(&input.text)?;
        if let Some(exact) = &input.anchor.exact {
            if input.anchor.start != Some(input.start)
                || input.anchor.end != Some(input.end)
                || exact.is_empty() && input.start != input.end
            {
                return Err(argument("Annotation selector and range differ"));
            }
            validate_anchor(&input.anchor)?;
        } else if input.anchor.prefix.is_some()
            || input.anchor.suffix.is_some()
            || input.anchor.chapter.is_some()
        {
            return Err(argument("Annotation selector and range differ"));
        }
        let conn = self.lock();
        in_transaction(&conn, |conn| library_note_conn(conn, input))
    }

    /// List reflow notes ordered by start offset then ID.
    pub fn notes(&self, book_id: i64) -> Result<Vec<Note>> {
        if book_id <= 0 {
            return Err(argument("Invalid annotation query"));
        }
        let conn = self.lock();
        require_global_storage(&conn, book_id)?;
        let mut statement = conn
            .prepare(
                "SELECT n.id,n.book_id,n.start,n.end,n.text,n.anchor_exact,n.anchor_prefix,\
                 n.anchor_suffix,n.anchor_chapter,b.text_size,n.location_state \
                 FROM notes n JOIN books b ON b.id=n.book_id WHERE n.book_id=?1 ORDER BY n.start,n.id",
            )
            .map_err(database)?;
        let rows = statement
            .query_map(params![book_id], stored_note_row)
            .map_err(database)?;
        let mut notes = Vec::new();
        for row in rows {
            let row = row.map_err(database)?;
            if notes.len() >= Limits::MAX_ITEMS {
                return Err(Error::new(Status::Memory, "Annotation allocation failed"));
            }
            notes.push(read_note(row)?);
        }
        Ok(notes)
    }

    /// Edit only a reflow note comment (works for unresolved selectors).
    pub fn note_text(&self, note_id: i64, text: &str) -> Result<()> {
        if note_id <= 0 {
            return Err(argument("Invalid note text update"));
        }
        validate_annotation_text(text)?;
        let conn = self.lock();
        conn.execute(
            "UPDATE notes SET text=?1 WHERE id=?2",
            params![text, note_id],
        )
        .map_err(database)?;
        if conn.changes() == 0 {
            return Err(argument("Note missing"));
        }
        Ok(())
    }

    /// Remove a reflow note.
    pub fn remove_note(&self, id: i64) -> Result<()> {
        if id <= 0 {
            return Err(argument("Invalid deletion"));
        }
        let conn = self.lock();
        conn.execute("DELETE FROM notes WHERE id=?1", params![id])
            .map_err(database)?;
        Ok(())
    }

    /// Create, update, or re-range a fixed-page note, capturing its selector from stored text.
    pub fn fixed_note(&self, input: &FixedNote, control: Option<&Control<'_>>) -> Result<i64> {
        if input.id < 0
            || input.book_id <= 0
            || input.start > input.end
            || input.end > Limits::MAX_TEXT
        {
            return Err(argument("Invalid fixed note input"));
        }
        if input.text.len() > MAX_FIXED_NOTE_TEXT {
            return Err(limit("Fixed note exceeds 1 MiB"));
        }
        if input.text.as_bytes().contains(&0) {
            return Err(encoding("Fixed note is not UTF-8"));
        }
        let (format, source, version) = {
            let conn = self.lock();
            let source = stored_source(&conn, input.book_id)?;
            let (format, _) = book_storage(&conn, input.book_id, false)?;
            let version = data_version(&conn)?;
            (format, source, version)
        };
        check_cancelled(control)?;
        let document = open_fixed_bytes(format, source, None, control)?;
        let pages = document.pages()?;
        let count = pages.len();
        if input.page >= count {
            return Err(argument("Fixed note page is out of range"));
        }
        let text = document.load_text(input.page, control)?;
        let mut anchor = FixedAnchor::create(&pages[input.page].id, &text, input.start, input.end)?;
        anchor.start = input.start;
        anchor.end = input.end;
        check_cancelled(control)?;
        let _ = anchor.page_id.len();
        let conn = self.lock();
        in_transaction(&conn, |conn| {
            if data_version(conn)? != version {
                return Err(database_message("Library changed while saving fixed note"));
            }
            let (current_format, _) = book_storage(conn, input.book_id, false)?;
            if current_format != format {
                return Err(database_message("Library changed while saving fixed note"));
            }
            let page =
                i64::try_from(input.page).map_err(|_| argument("Invalid fixed note input"))?;
            let start =
                i64::try_from(input.start).map_err(|_| argument("Invalid fixed note input"))?;
            let end = i64::try_from(input.end).map_err(|_| argument("Invalid fixed note input"))?;
            let exact = anchor.exact.as_bytes();
            let prefix = anchor.prefix.as_bytes();
            let suffix = anchor.suffix.as_bytes();
            if input.id != 0 {
                conn.execute(
                    "UPDATE fixed_notes SET page=?2,start=?3,end=?4,text=?5,page_id=?6,\
                     exact=?7,prefix=?8,suffix=?9 WHERE book_id=?1 AND id=?10",
                    params![
                        input.book_id,
                        page,
                        start,
                        end,
                        input.text,
                        anchor.page_id,
                        exact,
                        prefix,
                        suffix,
                        input.id
                    ],
                )
                .map_err(database)?;
            } else {
                conn.execute(
                    "INSERT INTO fixed_notes(book_id,page,start,end,text,page_id,exact,prefix,suffix)\
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                    params![
                        input.book_id,
                        page,
                        start,
                        end,
                        input.text,
                        anchor.page_id,
                        exact,
                        prefix,
                        suffix
                    ],
                )
                .map_err(database)?;
            }
            if input.id != 0 && conn.changes() == 0 {
                return Err(argument("Fixed note missing or belongs to another book"));
            }
            Ok(if input.id != 0 {
                input.id
            } else {
                conn.last_insert_rowid()
            })
        })
    }

    /// List fixed-page notes ordered by page, start, ID.
    pub fn fixed_notes(&self, book_id: i64) -> Result<Vec<FixedNote>> {
        if book_id <= 0 {
            return Err(argument("Invalid fixed note query"));
        }
        let conn = self.lock();
        let mut statement = conn
            .prepare(
                "SELECT n.id,n.book_id,n.page,n.start,n.end,n.text,n.page_id,n.exact,\
                 n.prefix,n.suffix,b.text_size,b.format FROM fixed_notes n \
                 JOIN books b ON b.id=n.book_id WHERE n.book_id=?1 ORDER BY n.page,n.start,n.id",
            )
            .map_err(database)?;
        let rows = statement
            .query_map(params![book_id], |row| {
                Ok(FixedNoteRow {
                    id: ref_int(row.get_ref(0)?),
                    book_id: ref_int(row.get_ref(1)?),
                    page: ref_int(row.get_ref(2)?),
                    start: ref_int(row.get_ref(3)?),
                    end: ref_int(row.get_ref(4)?),
                    text: row.get_ref(5)?.into(),
                    page_id: row.get_ref(6)?.into(),
                    exact: row.get_ref(7)?.into(),
                    prefix: row.get_ref(8)?.into(),
                    suffix: row.get_ref(9)?.into(),
                    pages: ref_int(row.get_ref(10)?),
                    format: ref_int(row.get_ref(11)?),
                })
            })
            .map_err(database)?;
        let mut notes = Vec::new();
        let mut total = 0usize;
        for row in rows {
            let row = row.map_err(database)?;
            if notes.len() >= 100_000 || total >= RESULT_BUDGET {
                return Err(limit("Fixed note query exceeds result budget"));
            }
            let (note, bytes) = read_fixed_note(row)?;
            if bytes > RESULT_BUDGET - total {
                return Err(limit("Fixed note query exceeds result byte budget"));
            }
            total += bytes;
            notes.push(note);
        }
        Ok(notes)
    }

    /// Remove a fixed-page note by ID.
    pub fn remove_fixed_note(&self, id: i64) -> Result<()> {
        if id <= 0 {
            return Err(argument("Invalid fixed note deletion"));
        }
        let conn = self.lock();
        conn.execute("DELETE FROM fixed_notes WHERE id=?1", params![id])
            .map_err(database)?;
        Ok(())
    }

    /// Persist or clear an audio resume checkpoint under a host-chosen key.
    pub fn audio_resume(&self, audio_id: &str, position: &AudioCheckpoint) -> Result<()> {
        validate_audio_key(audio_id)?;
        validate_checkpoint(position)?;
        let offset = position.offset_ms.to_le_bytes();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO audio_resume(audio_id,track_id,offset,rate) VALUES(?1,?2,?3,?4) \
             ON CONFLICT(audio_id) DO UPDATE SET track_id=excluded.track_id,\
             offset=excluded.offset,rate=excluded.rate",
            params![
                audio_id,
                position.track_id,
                offset.as_slice(),
                position.rate
            ],
        )
        .map_err(database)?;
        Ok(())
    }

    /// Read an audio resume checkpoint (`None` when absent).
    pub fn audio_resume_get(&self, audio_id: &str) -> Result<Option<AudioCheckpoint>> {
        validate_audio_key(audio_id)?;
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT track_id,offset,rate FROM audio_resume WHERE audio_id=?1",
                params![audio_id],
                |row| {
                    Ok((
                        row.get_ref(0)?.into(),
                        row.get_ref(1)?.into(),
                        rate_from_ref(row.get_ref(2)?),
                    ))
                },
            )
            .optional()
            .map_err(database)?;
        let Some((track, offset, rate)) = row else {
            return Ok(None);
        };
        let checkpoint = read_checkpoint_cells(track, offset, rate)?;
        Ok(Some(checkpoint))
    }

    /// Insert or update a labeled audio bookmark under an audio key.
    pub fn audio_bookmark(&self, audio_id: &str, bookmark: &AudioBookmark) -> Result<i64> {
        if bookmark.id < 0 {
            return Err(argument("Invalid audio bookmark input"));
        }
        validate_audio_key(audio_id)?;
        validate_audio_string(&bookmark.label, 65536, false)?;
        validate_checkpoint(&bookmark.position)?;
        let offset = bookmark.position.offset_ms.to_le_bytes();
        let conn = self.lock();
        if bookmark.id != 0 {
            conn.execute(
                "UPDATE audio_marks SET track_id=?2,offset=?3,rate=?4,label=?5 \
                 WHERE audio_id=?1 AND id=?6",
                params![
                    audio_id,
                    bookmark.position.track_id,
                    offset.as_slice(),
                    bookmark.position.rate,
                    bookmark.label,
                    bookmark.id
                ],
            )
            .map_err(database)?;
            if conn.changes() == 0 {
                return Err(argument(
                    "Audio bookmark missing or belongs to another audio key",
                ));
            }
            Ok(bookmark.id)
        } else {
            conn.execute(
                "INSERT INTO audio_marks(audio_id,track_id,offset,rate,label) VALUES(?1,?2,?3,?4,?5)",
                params![
                    audio_id,
                    bookmark.position.track_id,
                    offset.as_slice(),
                    bookmark.position.rate,
                    bookmark.label
                ],
            )
            .map_err(database)?;
            Ok(conn.last_insert_rowid())
        }
    }

    /// List audio bookmarks ordered by ID for one audio key.
    pub fn audio_bookmarks(&self, audio_id: &str) -> Result<Vec<AudioBookmark>> {
        validate_audio_key(audio_id)?;
        let conn = self.lock();
        let mut statement = conn
            .prepare(
                "SELECT id,track_id,offset,rate,label FROM audio_marks \
                 WHERE audio_id=?1 ORDER BY id",
            )
            .map_err(database)?;
        let rows = statement
            .query_map(params![audio_id], |row| {
                Ok((
                    ref_int(row.get_ref(0)?),
                    row.get_ref(1)?.into(),
                    row.get_ref(2)?.into(),
                    rate_from_ref(row.get_ref(3)?),
                    row.get_ref(4)?.into(),
                ))
            })
            .map_err(database)?;
        let mut marks = Vec::new();
        let mut total = 0usize;
        for row in rows {
            let (id, track, offset, rate, label) = row.map_err(database)?;
            if marks.len() >= MAX_AUDIO_ITEMS || total >= RESULT_BUDGET {
                return Err(limit("Audio bookmarks exceed result budget"));
            }
            let id = id
                .filter(|v| *v > 0)
                .ok_or_else(|| database_message("Invalid stored audio bookmark ID"))?;
            let position = read_checkpoint_cells(track, offset, rate)?;
            let label = read_text_cell(label, 65536)?
                .ok_or_else(|| database_message("Invalid stored audio bookmark label"))?;
            if validate_audio_string(&label, 65536, false).is_err() {
                return Err(database_message("Invalid stored audio bookmark label"));
            }
            let bytes = label.len() + position.track_id.len() + 2 + 64;
            if bytes > RESULT_BUDGET - total {
                return Err(limit("Audio bookmarks exceed result byte budget"));
            }
            total += bytes;
            marks.push(AudioBookmark {
                id,
                label,
                position,
            });
        }
        Ok(marks)
    }

    /// Remove one audio bookmark by ID.
    pub fn remove_audio_bookmark(&self, id: i64) -> Result<()> {
        if id <= 0 {
            return Err(argument("Invalid audio bookmark deletion"));
        }
        let conn = self.lock();
        conn.execute("DELETE FROM audio_marks WHERE id=?1", params![id])
            .map_err(database)?;
        Ok(())
    }

    /// Clear resume and all bookmarks for one audio key atomically.
    pub fn clear_audio(&self, audio_id: &str) -> Result<()> {
        validate_audio_key(audio_id)?;
        let conn = self.lock();
        in_transaction(&conn, |conn| {
            conn.execute(
                "DELETE FROM audio_resume WHERE audio_id=?1",
                params![audio_id],
            )
            .map_err(database)?;
            conn.execute(
                "DELETE FROM audio_marks WHERE audio_id=?1",
                params![audio_id],
            )
            .map_err(database)?;
            Ok(())
        })
    }

    /// Reparse stored reflow source and relocate progress and note selectors atomically.
    pub fn reanchor(
        &self,
        book_id: i64,
        fallback_position: usize,
        control: Option<&Control<'_>>,
    ) -> Result<LibraryRelocation> {
        if book_id <= 0 {
            return Err(argument("Invalid book reanchor arguments"));
        }
        check_cancelled(control)?;
        let conn = self.lock();
        in_transaction(&conn, |conn| {
            require_global_storage(conn, book_id)?;
            let (previous_size, previous_position) = conn
                .query_row(
                    "SELECT text_size,position FROM books WHERE id=?1",
                    params![book_id],
                    |row| Ok((ref_int(row.get_ref(0)?), ref_int(row.get_ref(1)?))),
                )
                .optional()
                .map_err(database)?
                .ok_or_else(|| argument("Book missing"))?;
            let previous_size = previous_size
                .and_then(|value| usize::try_from(value).ok())
                .filter(|v| *v <= Limits::MAX_TEXT)
                .ok_or_else(|| database_message("Invalid stored book extent"))?;
            let previous_position = previous_position
                .and_then(|value| usize::try_from(value).ok())
                .filter(|v| *v <= previous_size)
                .ok_or_else(|| database_message("Invalid stored book extent"))?;
            let (progress, _state) = progress_get_conn(conn, book_id)?;
            let document = document_conn(conn, book_id)?;
            let text = document.text();
            let text_size = text.len();
            if fallback_position > text_size
                || (fallback_position < text_size
                    && !is_utf8_boundary(text.as_bytes(), fallback_position))
            {
                return Err(argument("Fallback progress is not a valid UTF-8 boundary"));
            }
            let progress_match = progress.resolve(&document, control)?;
            let position = if progress_match.state == AnchorState::Found {
                progress_match
                    .range
                    .map_or(fallback_position, |(start, _)| start)
            } else {
                fallback_position
            };
            let mut statement = conn
                .prepare("SELECT id FROM notes WHERE book_id=?1 ORDER BY id")
                .map_err(database)?;
            let ids: Vec<i64> = statement
                .query_map(params![book_id], |row| row.get(0))
                .map_err(database)?
                .collect::<std::result::Result<_, _>>()
                .map_err(database)?;
            let max_notes = Limits::MAX_TEXT / std::mem::size_of::<NoteRelocation>();
            if ids.len() > max_notes {
                return Err(limit("Relocation report exceeds 64 MiB"));
            }
            let mut report = LibraryRelocation {
                previous_size,
                text_size,
                previous_position,
                position,
                progress: progress_match,
                notes: Vec::with_capacity(ids.len()),
            };
            let read_sql = "SELECT n.id,n.book_id,n.start,n.end,'',n.anchor_exact,n.anchor_prefix,\
                n.anchor_suffix,n.anchor_chapter,b.text_size,n.location_state FROM notes n \
                JOIN books b ON b.id=n.book_id WHERE n.book_id=?1 AND n.id=?2";
            for (i, id) in ids.iter().enumerate() {
                poll_control(control, Stage::Read, i as u64, ids.len() as u64)?;
                let row = conn
                    .query_row(read_sql, params![book_id, id], stored_note_row)
                    .map_err(database)?;
                let note = read_note(row)?;
                let previous_start = note.anchor.start.unwrap_or(usize::MAX);
                let previous_end = note.anchor.end.unwrap_or(usize::MAX);
                let note_match = note.anchor.resolve(&document, control)?;
                if note_match.state == AnchorState::Found {
                    let (start, end) = note_match.range.unwrap_or((0, 0));
                    let captured = Anchor::create(&document, start, end)?;
                    let start =
                        i64::try_from(start).map_err(|_| limit("Book exceeds supported extent"))?;
                    let end =
                        i64::try_from(end).map_err(|_| limit("Book exceeds supported extent"))?;
                    conn.execute(
                        "UPDATE notes SET start=?1,end=?2,anchor_exact=?3,anchor_prefix=?4,\
                         anchor_suffix=?5,anchor_chapter=?6,location_state=1 \
                         WHERE id=?7 AND book_id=?8",
                        params![
                            start,
                            end,
                            captured.exact.as_deref(),
                            captured.prefix.as_deref(),
                            captured.suffix.as_deref(),
                            captured.chapter.as_deref(),
                            id,
                            book_id
                        ],
                    )
                    .map_err(database)?;
                } else {
                    conn.execute(
                        "UPDATE notes SET location_state=?1 WHERE id=?2 AND book_id=?3",
                        params![anchor_state_value(note_match.state), id, book_id],
                    )
                    .map_err(database)?;
                }
                report.notes.push(NoteRelocation {
                    note_id: *id,
                    previous_start,
                    previous_end,
                    anchor_match: note_match,
                });
            }
            let text_size_db =
                i64::try_from(text_size).map_err(|_| limit("Book exceeds supported extent"))?;
            let position_db =
                i64::try_from(position).map_err(|_| limit("Book exceeds supported extent"))?;
            conn.execute(
                "UPDATE books SET text_size=?1,position=?2 WHERE id=?3",
                params![text_size_db, position_db, book_id],
            )
            .map_err(database)?;
            if report.progress.state == AnchorState::Found {
                let captured = Anchor::create(&document, position, position)?;
                store_progress(conn, book_id, &captured, AnchorState::Found)?;
            } else {
                store_progress(conn, book_id, &progress, report.progress.state)?;
            }
            poll_control(control, Stage::Read, ids.len() as u64, ids.len() as u64)?;
            Ok(report)
        })
    }

    /// Delete a book row; foreign-key cascades remove notes, progress, and EPUB metadata.
    pub fn delete(&self, id: i64) -> Result<()> {
        if id <= 0 {
            return Err(argument("Invalid deletion"));
        }
        let conn = self.lock();
        conn.execute("DELETE FROM books WHERE id=?1", params![id])
            .map_err(database)?;
        let mut generations = self
            .inner
            .generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = generations.entry(id).or_insert(0);
        *entry = entry.wrapping_add(1);
        Ok(())
    }

    /// Create a consistent SQLite backup at `path` using `VACUUM INTO`.
    pub fn backup(&self, path: &str) -> Result<()> {
        if path.is_empty() {
            return Err(argument("Invalid backup path"));
        }
        let conn = self.lock();
        conn.execute("VACUUM INTO ?1", params![path])
            .map_err(database)?;
        Ok(())
    }
}

#[derive(Clone)]
enum StoredCell {
    Null,
    Text(Vec<u8>),
    Other,
}

impl From<ValueRef<'_>> for StoredCell {
    fn from(value: ValueRef<'_>) -> Self {
        match value {
            ValueRef::Null => Self::Null,
            ValueRef::Text(bytes) => Self::Text(bytes.to_vec()),
            ValueRef::Blob(_) | ValueRef::Integer(_) | ValueRef::Real(_) => Self::Other,
        }
    }
}

impl From<ValueRef<'_>> for StoredBytes {
    fn from(value: ValueRef<'_>) -> Self {
        match value {
            ValueRef::Null => Self::Null,
            ValueRef::Blob(bytes) => Self::Blob(bytes.to_vec()),
            ValueRef::Text(_) | ValueRef::Integer(_) | ValueRef::Real(_) => Self::Other,
        }
    }
}

#[derive(Clone)]
enum StoredBytes {
    Null,
    Blob(Vec<u8>),
    Other,
}

fn cell_len(cell: &StoredCell) -> usize {
    match cell {
        StoredCell::Text(bytes) => bytes.len() + 1,
        StoredCell::Null | StoredCell::Other => 1,
    }
}

struct StoredEpubNoteRow {
    id: Option<i64>,
    book_id: Option<i64>,
    part: Option<i64>,
    path: StoredCell,
    start: Option<i64>,
    end: Option<i64>,
    exact: StoredCell,
    prefix: StoredCell,
    suffix: StoredCell,
    chapter: StoredCell,
    text: StoredCell,
}

fn scalar_i64(conn: &Connection, sql: &str) -> Result<i64> {
    conn.query_row(sql, [], |row| row.get::<_, i64>(0))
        .optional()
        .map_err(database)?
        .ok_or_else(|| database_message("Cannot read SQLite pragma"))
}

fn data_version(conn: &Connection) -> Result<i64> {
    scalar_i64(conn, "PRAGMA data_version")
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

fn format_from_i64(value: i64) -> Option<Format> {
    match value {
        1 => Some(Format::Txt),
        2 => Some(Format::Html),
        3 => Some(Format::Fb2),
        4 => Some(Format::Epub),
        5 => Some(Format::Docx),
        6 => Some(Format::Rtf),
        7 => Some(Format::Mobi),
        8 => Some(Format::Pdf),
        9 => Some(Format::Cbz),
        10 => Some(Format::Ppt),
        11 => Some(Format::Pptx),
        _ => None,
    }
}

fn format_any_from_i64(value: i64) -> Option<Format> {
    if value == 0 {
        Some(Format::Custom)
    } else if value == 12 {
        Some(Format::EpubText)
    } else {
        format_from_i64(value)
    }
}

fn format_to_i64(format: Format) -> i64 {
    match format {
        Format::Custom => 0,
        Format::Txt => 1,
        Format::Html => 2,
        Format::Fb2 => 3,
        Format::Epub => 4,
        Format::Docx => 5,
        Format::Rtf => 6,
        Format::Mobi => 7,
        Format::Pdf => 8,
        Format::Cbz => 9,
        Format::Ppt => 10,
        Format::Pptx => 11,
        Format::EpubText => 12,
    }
}

fn valid_book_format(format: Format) -> bool {
    matches!(
        format,
        Format::Txt
            | Format::Html
            | Format::Fb2
            | Format::Epub
            | Format::Docx
            | Format::Rtf
            | Format::Mobi
            | Format::Pdf
            | Format::Cbz
            | Format::Ppt
            | Format::Pptx
    )
}

fn valid_reflow_format(format: Format) -> bool {
    matches!(
        format,
        Format::Txt
            | Format::Html
            | Format::Fb2
            | Format::Epub
            | Format::Docx
            | Format::Rtf
            | Format::Mobi
    )
}

fn ref_int(value: ValueRef<'_>) -> Option<i64> {
    match value {
        ValueRef::Integer(integer) => Some(integer),
        _ => None,
    }
}

fn stored_source(conn: &Connection, id: i64) -> Result<Vec<u8>> {
    let row = conn
        .query_row(
            "SELECT length(source),typeof(source),source FROM books WHERE id=?1",
            params![id],
            |row| {
                Ok((
                    ref_int(row.get_ref(0)?),
                    matches!(row.get_ref(1)?, ValueRef::Text(b"blob")),
                    match row.get_ref(2)? {
                        ValueRef::Blob(bytes) => Some(bytes.to_vec()),
                        _ => None,
                    },
                ))
            },
        )
        .optional()
        .map_err(database)?;
    let Some((length, is_blob, bytes)) = row else {
        return Err(argument("Book missing"));
    };
    let length = length
        .filter(|v| *v > 0)
        .ok_or_else(|| database_message("Invalid stored source"))?;
    if !is_blob {
        return Err(database_message("Invalid stored source"));
    }
    if length > i64::from(i32::MAX) {
        return Err(limit("Stored source exceeds supported size"));
    }
    let bytes = bytes.ok_or_else(|| database_message("Invalid stored source"))?;
    if bytes.is_empty() {
        return Err(database_message("Invalid stored source"));
    }
    Ok(bytes)
}

fn stored_format_source(conn: &Connection, id: i64) -> Result<(Format, Vec<u8>)> {
    let row = conn
        .query_row(
            "SELECT format,typeof(source),source FROM books WHERE id=?1",
            params![id],
            |row| {
                Ok((
                    ref_int(row.get_ref(0)?),
                    matches!(row.get_ref(1)?, ValueRef::Text(b"blob")),
                    match row.get_ref(2)? {
                        ValueRef::Blob(bytes) => Some(bytes.to_vec()),
                        _ => None,
                    },
                ))
            },
        )
        .optional()
        .map_err(database)?;
    let Some((format, is_blob, source)) = row else {
        return Err(argument("Book missing"));
    };
    if !is_blob {
        return Err(database_message("Invalid stored fixed document"));
    }
    let source = source.ok_or_else(|| database_message("Invalid stored fixed document"))?;
    let format = format
        .and_then(format_from_i64)
        .ok_or_else(|| database_message("Invalid stored fixed document"))?;
    Ok((format, source))
}

fn book_storage(conn: &Connection, id: i64, missing_ok: bool) -> Result<(Format, bool)> {
    let row = conn
        .query_row(
            "SELECT b.format,b.position,b.text_size,m.book_id FROM books b \
             LEFT JOIN epub_bounded_books m ON m.book_id=b.id WHERE b.id=?1",
            params![id],
            |row| {
                Ok((
                    ref_int(row.get_ref(0)?),
                    ref_int(row.get_ref(1)?),
                    ref_int(row.get_ref(2)?),
                    match row.get_ref(3)? {
                        ValueRef::Null => None,
                        ValueRef::Integer(value) => Some(value),
                        ValueRef::Real(_) | ValueRef::Text(_) | ValueRef::Blob(_) => Some(-1),
                    },
                ))
            },
        )
        .optional()
        .map_err(database)?;
    let Some((format, position, text_size, marker)) = row else {
        return if missing_ok {
            Ok((Format::Txt, false))
        } else {
            Err(argument("Book missing"))
        };
    };
    let format = format
        .and_then(format_from_i64)
        .ok_or_else(|| database_message("Invalid stored book format"))?;
    if let Some(marker_id) = marker {
        if marker_id != id || format != Format::Epub || position != Some(0) || text_size != Some(0)
        {
            return Err(database_message("Invalid bounded EPUB storage mode"));
        }
        return Ok((format, true));
    }
    Ok((format, false))
}

fn require_global_storage(conn: &Connection, id: i64) -> Result<()> {
    let (_, bounded) = book_storage(conn, id, true)?;
    if bounded {
        return Err(unsupported(
            "Bounded EPUB uses chapter-local progress and notes",
        ));
    }
    Ok(())
}

fn validate_annotation_text(text: &str) -> Result<()> {
    if text.len() > Limits::MAX_TEXT {
        return Err(limit("Annotation text exceeds 64 MiB"));
    }
    if text.as_bytes().contains(&0) {
        return Err(encoding("Annotation text is not UTF-8"));
    }
    Ok(())
}

fn validate_anchor(anchor: &Anchor) -> Result<()> {
    if anchor.exact.is_none()
        && (anchor.prefix.is_some() || anchor.suffix.is_some() || anchor.chapter.is_some())
    {
        return Err(argument("Invalid anchor selector"));
    }
    anchor.validate()
}

fn stored_anchor_valid(anchor: &Anchor) -> bool {
    if anchor.exact.is_none()
        && (anchor.prefix.is_some() || anchor.suffix.is_some() || anchor.chapter.is_some())
    {
        return false;
    }
    anchor.validate().is_ok()
}

fn read_text_cell(cell: StoredCell, max: usize) -> Result<Option<String>> {
    match cell {
        StoredCell::Null => Ok(None),
        StoredCell::Text(bytes) => {
            if bytes.len() > max || bytes.contains(&0) {
                return Err(database_message("Invalid stored annotation text"));
            }
            let text = std::str::from_utf8(&bytes)
                .map_err(|_| database_message("Invalid stored annotation UTF-8"))?;
            Ok(Some(text.to_owned()))
        }
        StoredCell::Other => Err(database_message("Invalid stored annotation text type")),
    }
}

fn read_note(row: StoredNoteRow) -> Result<Note> {
    let id = row
        .id
        .filter(|v| *v > 0)
        .ok_or_else(|| database_message("Invalid stored annotation range"))?;
    let book_id = row
        .book_id
        .filter(|v| *v > 0)
        .ok_or_else(|| database_message("Invalid stored annotation range"))?;
    let start = row
        .start
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| database_message("Invalid stored annotation range"))?;
    let end = row
        .end
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| database_message("Invalid stored annotation range"))?;
    let text_size = row
        .text_size
        .and_then(|v| usize::try_from(v).ok())
        .filter(|v| *v <= Limits::MAX_TEXT)
        .ok_or_else(|| database_message("Invalid stored annotation range"))?;
    let location = row
        .location
        .filter(|v| (0..=3).contains(v))
        .ok_or_else(|| database_message("Invalid stored annotation range"))?;
    if start > end || end > Limits::MAX_TEXT || (location == 1 && end > text_size) {
        return Err(database_message("Invalid stored annotation range"));
    }
    let decode = |cell: StoredCell, max: usize, nullable: bool| -> Result<Option<String>> {
        if matches!(cell, StoredCell::Null) && nullable {
            return Ok(None);
        }
        if matches!(cell, StoredCell::Null) {
            return Err(database_message("Invalid stored annotation text type"));
        }
        read_text_cell(cell, max)
    };
    let text = decode(row.text, Limits::MAX_TEXT, false)?
        .ok_or_else(|| database_message("Invalid stored annotation text type"))?;
    let exact = decode(row.exact, 65536, true)?;
    let prefix = decode(row.prefix, 128, true)?;
    let suffix = decode(row.suffix, 128, true)?;
    let chapter = decode(row.chapter, 2046, true)?;
    let anchor = Anchor {
        start: Some(start),
        end: Some(end),
        exact,
        prefix,
        suffix,
        chapter,
    };
    if !stored_anchor_valid(&anchor) {
        return Err(database_message("Invalid stored annotation selector"));
    }
    let (out_start, out_end) = if location == 1 {
        (start, end)
    } else {
        (usize::MAX, usize::MAX)
    };
    Ok(Note {
        id,
        book_id,
        start: out_start,
        end: out_end,
        text,
        anchor,
    })
}

struct StoredNoteRow {
    id: Option<i64>,
    book_id: Option<i64>,
    start: Option<i64>,
    end: Option<i64>,
    text: StoredCell,
    exact: StoredCell,
    prefix: StoredCell,
    suffix: StoredCell,
    chapter: StoredCell,
    text_size: Option<i64>,
    location: Option<i64>,
}

fn stored_note_row(row: &Row<'_>) -> rusqlite::Result<StoredNoteRow> {
    Ok(StoredNoteRow {
        id: ref_int(row.get_ref(0)?),
        book_id: ref_int(row.get_ref(1)?),
        start: ref_int(row.get_ref(2)?),
        end: ref_int(row.get_ref(3)?),
        text: row.get_ref(4)?.into(),
        exact: row.get_ref(5)?.into(),
        prefix: row.get_ref(6)?.into(),
        suffix: row.get_ref(7)?.into(),
        chapter: row.get_ref(8)?.into(),
        text_size: ref_int(row.get_ref(9)?),
        location: ref_int(row.get_ref(10)?),
    })
}

fn anchor_state_value(state: AnchorState) -> i64 {
    match state {
        AnchorState::Missing => 0,
        AnchorState::Found => 1,
        AnchorState::Ambiguous => 2,
        AnchorState::Legacy => 3,
    }
}

fn anchor_state_from_value(value: i64) -> Option<AnchorState> {
    match value {
        0 => Some(AnchorState::Missing),
        1 => Some(AnchorState::Found),
        2 => Some(AnchorState::Ambiguous),
        3 => Some(AnchorState::Legacy),
        _ => None,
    }
}

fn store_progress(
    conn: &Connection,
    book_id: i64,
    point: &Anchor,
    state: AnchorState,
) -> Result<()> {
    let position = point
        .start
        .and_then(|v| i64::try_from(v).ok())
        .ok_or_else(|| argument("Reading progress requires a finite point selector"))?;
    conn.execute(
        "INSERT INTO book_progress(book_id,position,state,prefix,suffix,chapter) \
         VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(book_id) DO UPDATE SET \
         position=excluded.position,state=excluded.state,prefix=excluded.prefix,\
         suffix=excluded.suffix,chapter=excluded.chapter",
        params![
            book_id,
            position,
            anchor_state_value(state),
            point.prefix.as_deref(),
            point.suffix.as_deref(),
            point.chapter.as_deref()
        ],
    )
    .map_err(database)?;
    Ok(())
}

fn progress_get_conn(conn: &Connection, book_id: i64) -> Result<(Anchor, AnchorState)> {
    require_global_storage(conn, book_id)?;
    let row = conn
        .query_row(
            "SELECT b.format,b.position,b.text_size,p.book_id,p.position,p.state,p.prefix,\
             p.suffix,p.chapter FROM books b LEFT JOIN book_progress p ON p.book_id=b.id \
             WHERE b.id=?1",
            params![book_id],
            |row| {
                Ok((
                    ref_int(row.get_ref(0)?),
                    ref_int(row.get_ref(1)?),
                    ref_int(row.get_ref(2)?),
                    ref_int(row.get_ref(3)?),
                    ref_int(row.get_ref(4)?),
                    ref_int(row.get_ref(5)?),
                    row.get_ref(6)?.into(),
                    row.get_ref(7)?.into(),
                    row.get_ref(8)?.into(),
                ))
            },
        )
        .optional()
        .map_err(database)?
        .ok_or_else(|| argument("Book missing"))?;
    let (format, position, extent, progress_book, progress_pos, state, prefix, suffix, chapter) =
        row;
    let format = format
        .and_then(format_from_i64)
        .ok_or_else(|| database_message("Invalid stored book format"))?;
    let position = position
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| database_message("Invalid stored reading position"))?;
    let extent = extent
        .and_then(|v| usize::try_from(v).ok())
        .filter(|v| *v <= Limits::MAX_TEXT)
        .ok_or_else(|| database_message("Invalid stored reading position"))?;
    if position > extent {
        return Err(database_message("Invalid stored reading position"));
    }
    if format.is_fixed() {
        return Err(format_error("Fixed-page progress uses page positions"));
    }
    if !valid_reflow_format(format) {
        return Err(database_message("Invalid stored book format"));
    }
    if progress_book.is_none() {
        return Ok((
            Anchor {
                start: Some(position),
                end: Some(position),
                ..Anchor::default()
            },
            AnchorState::Legacy,
        ));
    }
    let state = state
        .and_then(anchor_state_from_value)
        .ok_or_else(|| database_message("Invalid stored reading selector"))?;
    if progress_book != Some(book_id) {
        return Err(database_message("Invalid stored reading selector"));
    }
    let start = progress_pos
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| database_message("Invalid stored reading selector"))?;
    let exact = if state == AnchorState::Legacy {
        None
    } else {
        Some(String::new())
    };
    let decode_nullable = |cell: StoredCell, max: usize| -> Result<Option<String>> {
        if matches!(cell, StoredCell::Null) {
            return Ok(None);
        }
        read_text_cell(cell, max)
    };
    let prefix = decode_nullable(prefix, 128)?;
    let suffix = decode_nullable(suffix, 128)?;
    let chapter = decode_nullable(chapter, 2046)?;
    let anchor = Anchor {
        start: Some(start),
        end: Some(start),
        exact,
        prefix,
        suffix,
        chapter,
    };
    let valid = stored_anchor_valid(&anchor)
        && !(state == AnchorState::Legacy
            && (anchor.prefix.is_some() || anchor.suffix.is_some() || anchor.chapter.is_some()))
        && !(state == AnchorState::Found && (start != position || start > extent));
    if !valid {
        return Err(database_message("Inconsistent stored reading selector"));
    }
    Ok((anchor, state))
}

fn document_conn(conn: &Connection, id: i64) -> Result<Document> {
    let row = conn
        .query_row(
            "SELECT format,source FROM books WHERE id=?1",
            params![id],
            |row| {
                Ok((
                    ref_int(row.get_ref(0)?),
                    match row.get_ref(1)? {
                        ValueRef::Blob(bytes) | ValueRef::Text(bytes) => bytes.to_vec(),
                        ValueRef::Null | ValueRef::Integer(_) | ValueRef::Real(_) => Vec::new(),
                    },
                ))
            },
        )
        .optional()
        .map_err(database)?;
    let Some((format, bytes)) = row else {
        return Err(argument("Book missing"));
    };
    let format = format
        .and_then(format_any_from_i64)
        .ok_or_else(|| format_error("Invalid document format"))?;
    open_document_memory(format, &bytes)
}

fn open_fixed_bytes(
    format: Format,
    bytes: Vec<u8>,
    options: Option<&PdfOpenOptions>,
    control: Option<&Control<'_>>,
) -> Result<StoredFixed> {
    let default_options = PdfOpenOptions::default();
    let pdf_options = options.unwrap_or(&default_options);
    match format {
        Format::Pdf => {
            PdfDocument::open_bytes_with_title(bytes, String::new(), pdf_options, control)
                .map(|document| StoredFixed::Pdf(Box::new(document)))
        }
        Format::Cbz | Format::Ppt | Format::Pptx => {
            let fixed_format = if format == Format::Cbz {
                FixedFormat::Cbz
            } else if format == Format::Ppt {
                FixedFormat::Ppt
            } else {
                FixedFormat::Pptx
            };
            open_fixed_memory(fixed_format, &bytes, "", control)
                .map(|document| StoredFixed::Other(Box::new(document)))
        }
        _ => Err(format_error("No built-in fixed reader for this format")),
    }
}

struct ImportSourceInfo {
    title: String,
    author: String,
    extent: usize,
    cover: Option<Vec<u8>>,
}

fn metadata_title_author(
    entries: &[exreader_core::text::MetadataEntry],
    mut title: String,
) -> (String, String) {
    let mut author = String::new();
    for entry in entries {
        if entry.key == "http://purl.org/dc/terms/title"
            && title.is_empty()
            && !entry.value.is_empty()
        {
            title.clone_from(&entry.value);
        }
        if entry.key == "http://purl.org/dc/terms/creator" && !entry.value.is_empty() {
            if !author.is_empty() {
                author.push_str("; ");
            }
            author.push_str(&entry.value);
        }
    }
    (title, author)
}

fn import_analyze(
    format: Format,
    data: &[u8],
    control: Option<&Control<'_>>,
) -> Result<ImportSourceInfo> {
    if format.is_fixed() {
        let document = open_fixed_bytes(format, data.to_vec(), None, control)?;
        let extent = document.page_count();
        let entries = document.load_metadata(control)?;
        let base_title = if matches!(format, Format::Ppt | Format::Pptx) {
            document.title().to_owned()
        } else {
            String::new()
        };
        let (title, author) = metadata_title_author(&entries, base_title);
        return Ok(ImportSourceInfo {
            title,
            author,
            extent,
            cover: None,
        });
    }
    let document = open_document_memory(format, data)?;
    let extent = document.text().len();
    let mut cover = None;
    for (index, resource) in document.resources().iter().enumerate() {
        if resource
            .properties
            .split_whitespace()
            .any(|token| token == "cover-image")
        {
            let bytes = document.resource_bytes(index)?;
            if bytes.len() <= 8 * 1024 * 1024 {
                cover = Some(bytes);
            }
            break;
        }
    }
    Ok(ImportSourceInfo {
        title: document.title().to_owned(),
        author: String::new(),
        extent,
        cover,
    })
}

fn import_memory(
    conn: &Connection,
    format: Format,
    data: &[u8],
    title: Option<&str>,
) -> Result<i64> {
    if !valid_book_format(format) {
        return Err(argument("Invalid import arguments"));
    }
    if data.len() as u64 > Limits::MAX_INPUT {
        return Err(limit("In-memory import exceeds 128 MiB"));
    }
    if data.is_empty() {
        return Err(argument("Invalid document bytes"));
    }
    let info = import_analyze(format, data, None)?;
    let chosen = title
        .filter(|t| !t.is_empty())
        .or_else(|| (!info.title.is_empty()).then_some(info.title.as_str()))
        .unwrap_or("Untitled");
    conn.execute(
        "INSERT INTO books(format,title,text_size,source,cover,author) VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            format_to_i64(format),
            chosen,
            i64::try_from(info.extent).map_err(|_| limit("Input extent exceeds supported size"))?,
            data,
            info.cover.as_deref(),
            info.author
        ],
    )
    .map_err(database)?;
    Ok(conn.last_insert_rowid())
}

fn find_duplicate_bytes(conn: &Connection, format: Format, data: &[u8]) -> Result<Option<i64>> {
    let mut statement = conn
        .prepare("SELECT id FROM books WHERE format=?1 AND length(source)=?2 ORDER BY id")
        .map_err(database)?;
    let length = i64::try_from(data.len()).map_err(|_| limit("Input exceeds source byte limit"))?;
    let mut rows = statement
        .query(params![format_to_i64(format), length])
        .map_err(database)?;
    while let Some(row) = rows.next().map_err(database)? {
        let id = row.get::<_, i64>(0).map_err(database)?;
        if id <= 0 {
            return Err(database_message("Invalid duplicate book ID"));
        }
        let stored: Option<Vec<u8>> = conn
            .query_row("SELECT source FROM books WHERE id=?1", params![id], |row| {
                Ok(match row.get_ref(0)? {
                    ValueRef::Blob(bytes) => Some(bytes.to_vec()),
                    _ => None,
                })
            })
            .optional()
            .map_err(database)?
            .flatten();
        if stored.as_deref() == Some(data) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

fn stream_import(
    conn: &Connection,
    format: Format,
    source: &[u8],
    title: Option<&str>,
    unique: bool,
    control: Option<&Control<'_>>,
) -> Result<(i64, bool)> {
    if !valid_book_format(format) {
        return Err(argument("Invalid streaming import arguments"));
    }
    if source.is_empty() {
        return Err(argument("Invalid streaming import arguments"));
    }
    if source.len() as u64 > STREAM_MAX {
        return Err(limit("Streaming import exceeds the 2 GiB blob-I/O limit"));
    }
    if !matches!(format, Format::Epub | Format::Cbz) {
        return Err(unsupported(
            "Source import supports EPUB/CBZ; use file import for PDF",
        ));
    }
    check_cancelled(control)?;
    let info = stream_analyze(format, source, control)?;
    check_cancelled(control)?;
    in_transaction(conn, |conn| {
        if unique && let Some(id) = find_duplicate_bytes(conn, format, source)? {
            check_cancelled(control)?;
            return Ok((id, false));
        }
        let chosen = title
            .filter(|t| !t.is_empty())
            .or_else(|| (!info.title.is_empty()).then_some(info.title.as_str()))
            .unwrap_or("Untitled");
        for _chunk in source.chunks(64 * 1024) {
            check_cancelled(control)?;
        }
        conn.execute(
            "INSERT INTO books(format,title,text_size,source,cover,author) VALUES(?1,?2,?3,?4,NULL,?5)",
            params![
                format_to_i64(format),
                chosen,
                i64::try_from(info.extent)
                    .map_err(|_| limit("Input extent exceeds supported size"))?,
                source,
                info.author
            ],
        )
        .map_err(database)?;
        let id = conn.last_insert_rowid();
        if format == Format::Epub {
            conn.execute(
                "INSERT INTO epub_bounded_books(book_id) VALUES(?1)",
                params![id],
            )
            .map_err(database)?;
        }
        check_cancelled(control)?;
        Ok((id, true))
    })
}

fn stream_analyze(
    format: Format,
    source: &[u8],
    control: Option<&Control<'_>>,
) -> Result<ImportSourceInfo> {
    if format == Format::Epub {
        let document = open_document_memory(Format::Epub, source)?;
        let title = document.title();
        if title.len() > 65536 {
            return Err(limit("EPUB title exceeds 64 KiB"));
        }
        check_cancelled(control)?;
        return Ok(ImportSourceInfo {
            title: if title.is_empty() {
                "Untitled".to_owned()
            } else {
                title.to_owned()
            },
            author: String::new(),
            extent: 0,
            cover: None,
        });
    }
    let document = open_fixed_bytes(Format::Cbz, source.to_vec(), None, control)?;
    let extent = document.page_count();
    let entries = document.load_metadata(control)?;
    let (title, author) = metadata_title_author(&entries, String::new());
    Ok(ImportSourceInfo {
        title,
        author,
        extent,
        cover: None,
    })
}

fn import_file_impl(
    conn: &Connection,
    format: Format,
    path: &Path,
    title: Option<&str>,
    unique: bool,
    control: Option<&Control<'_>>,
) -> Result<(i64, bool)> {
    if !valid_book_format(format) {
        return Err(argument("Invalid streaming file import arguments"));
    }
    if format == Format::Pdf {
        let metadata = fs::metadata(path)
            .map_err(|error| Error::new(Status::Io, format!("Cannot read source file: {error}")))?;
        if metadata.len() > STREAM_MAX {
            return Err(limit("Streaming import exceeds the 2 GiB blob-I/O limit"));
        }
        let bytes = fs::read(path)
            .map_err(|error| Error::new(Status::Io, format!("Cannot read source file: {error}")))?;
        return stream_pdf_import(conn, &bytes, title, unique, control);
    }
    let maximum = if format == Format::Epub {
        Limits::MAX_INPUT
    } else {
        STREAM_MAX
    };
    let metadata = fs::metadata(path)
        .map_err(|error| Error::new(Status::Io, format!("Cannot read source file: {error}")))?;
    if metadata.len() > maximum {
        return Err(limit("Input exceeds source byte limit"));
    }
    let bytes = fs::read(path)
        .map_err(|error| Error::new(Status::Io, format!("Cannot read source file: {error}")))?;
    if bytes.is_empty() {
        return Err(Error::new(Status::Io, "Streaming source ended early"));
    }
    stream_import(conn, format, &bytes, title, unique, control)
}

fn stream_pdf_import(
    conn: &Connection,
    bytes: &[u8],
    title: Option<&str>,
    unique: bool,
    control: Option<&Control<'_>>,
) -> Result<(i64, bool)> {
    if bytes.len() as u64 > STREAM_MAX {
        return Err(limit("Streaming import exceeds the 2 GiB blob-I/O limit"));
    }
    let default_options = PdfOpenOptions::default();
    let document = PdfDocument::open_memory(bytes, &default_options, control)?;
    let extent = document.page_count();
    let entries = document.load_metadata(control)?;
    let (parsed_title, author) = metadata_title_author(&entries, String::new());
    let chosen = title
        .filter(|t| !t.is_empty())
        .or_else(|| (!parsed_title.is_empty()).then_some(parsed_title.as_str()))
        .unwrap_or("Untitled");
    in_transaction(conn, |conn| {
        if unique && let Some(id) = find_duplicate_bytes(conn, Format::Pdf, bytes)? {
            return Ok((id, false));
        }
        let extent =
            i64::try_from(extent).map_err(|_| limit("Input extent exceeds supported size"))?;
        conn.execute(
            "INSERT INTO books(format,title,text_size,source,cover,author) VALUES(?1,?2,?3,?4,NULL,?5)",
            params![8, chosen, extent, bytes, author],
        )
        .map_err(database)?;
        Ok((conn.last_insert_rowid(), true))
    })
}

fn books_conn(conn: &Connection, query: Option<&str>) -> Result<Vec<Book>> {
    let query = query.unwrap_or("");
    if query.len() > 4096 {
        return Err(limit("Search query too long"));
    }
    let mut pattern = String::with_capacity(query.len() + 2);
    pattern.push('%');
    for ch in query.chars() {
        if matches!(ch, '%' | '_' | '!') {
            pattern.push('!');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    let mut statement = conn
        .prepare(
            "SELECT id,format,title,author,tags,favorite,status,position,text_size \
             FROM books WHERE title LIKE ?1 ESCAPE '!' OR author LIKE ?1 \
             ESCAPE '!' OR tags LIKE ?1 ESCAPE '!' ORDER BY id DESC",
        )
        .map_err(database)?;
    let rows = statement
        .query_map(params![pattern], |row| {
            Ok((
                ref_int(row.get_ref(0)?),
                ref_int(row.get_ref(1)?),
                row.get_ref(2)?.into(),
                row.get_ref(3)?.into(),
                row.get_ref(4)?.into(),
                ref_int(row.get_ref(5)?),
                ref_int(row.get_ref(6)?),
                ref_int(row.get_ref(7)?),
                ref_int(row.get_ref(8)?),
            ))
        })
        .map_err(database)?;
    let mut books = Vec::new();
    for row in rows {
        let (id, format, title, author, tags, favorite, status, position, text_size) =
            row.map_err(database)?;
        let id = id.ok_or_else(|| database_message("Invalid stored book ID"))?;
        let format = format
            .and_then(format_from_i64)
            .ok_or_else(|| database_message("Invalid stored book format"))?;
        let title = read_text_cell(title, Limits::MAX_TEXT)?
            .ok_or_else(|| database_message("Invalid stored book title"))?;
        let author = read_text_cell(author, Limits::MAX_TEXT)?
            .ok_or_else(|| database_message("Invalid stored book author"))?;
        let tags = read_text_cell(tags, Limits::MAX_TEXT)?
            .ok_or_else(|| database_message("Invalid stored book tags"))?;
        let favorite = favorite.ok_or_else(|| database_message("Invalid stored book metadata"))?;
        let status = status.ok_or_else(|| database_message("Invalid stored book metadata"))?;
        let position = position
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| database_message("Invalid stored book position"))?;
        let text_size = text_size
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| database_message("Invalid stored book extent"))?;
        let position = if format.is_fixed() && position != 0 && position == text_size {
            position - 1
        } else {
            position
        };
        books.push(Book {
            id,
            format,
            title,
            author,
            tags,
            favorite: i32::try_from(favorite).unwrap_or(0),
            status: i32::try_from(status).unwrap_or(0),
            position,
        });
    }
    Ok(books)
}

fn library_note_conn(conn: &Connection, input: &Note) -> Result<i64> {
    require_global_storage(conn, input.book_id)?;
    let (text_size, format) = conn
        .query_row(
            "SELECT text_size,format FROM books WHERE id=?1",
            params![input.book_id],
            |row| Ok((ref_int(row.get_ref(0)?), ref_int(row.get_ref(1)?))),
        )
        .optional()
        .map_err(database)?
        .ok_or_else(|| argument("Book missing"))?;
    let format = format
        .and_then(format_from_i64)
        .ok_or_else(|| database_message("Invalid stored book format"))?;
    if format.is_fixed() {
        return Err(format_error("Use fixed-page notes for this book"));
    }
    let text_size = text_size
        .and_then(|value| usize::try_from(value).ok())
        .filter(|v| *v <= Limits::MAX_TEXT)
        .ok_or_else(|| database_message("Invalid stored book text size"))?;
    if input.end > text_size {
        return Err(argument("Annotation is outside its book"));
    }
    let mut preserve = false;
    if input.id > 0 {
        let row = conn
            .query_row(
                "SELECT n.id,n.book_id,n.start,n.end,n.text,n.anchor_exact,n.anchor_prefix,\
                 n.anchor_suffix,n.anchor_chapter,b.text_size,n.location_state FROM notes n \
                 JOIN books b ON b.id=n.book_id WHERE n.book_id=?1 AND n.id=?2",
                params![input.book_id, input.id],
                stored_note_row,
            )
            .optional()
            .map_err(database)?
            .ok_or_else(|| argument("Annotation missing from book"))?;
        let previous = read_note(row)?;
        preserve = input.anchor.exact.is_none()
            && previous.start == input.start
            && previous.end == input.end;
    }
    let captured;
    let anchor = if preserve {
        None
    } else if let Some(exact) = &input.anchor.exact {
        if input.anchor.start != Some(input.start) || input.anchor.end != Some(input.end) {
            return Err(argument("Annotation selector and range differ"));
        }
        if exact.is_empty() && input.start != input.end {
            return Err(argument("Annotation selector and range differ"));
        }
        validate_anchor(&input.anchor)?;
        Some(&input.anchor)
    } else {
        let document = document_conn(conn, input.book_id)?;
        captured = Anchor::create(&document, input.start, input.end)?;
        Some(&captured)
    };
    if preserve {
        conn.execute(
            "UPDATE notes SET text=?1 WHERE book_id=?2 AND id=?3",
            params![input.text, input.book_id, input.id],
        )
        .map_err(database)?;
    } else {
        let anchor = anchor.unwrap();
        let start = i64::try_from(input.start).map_err(|_| argument("Invalid annotation"))?;
        let end = i64::try_from(input.end).map_err(|_| argument("Invalid annotation"))?;
        if input.id > 0 {
            conn.execute(
                "UPDATE notes SET start=?1,end=?2,text=?3,anchor_exact=?6,\
                 anchor_prefix=?7,anchor_suffix=?8,anchor_chapter=?9,location_state=1 \
                 WHERE book_id=?4 AND id=?5",
                params![
                    start,
                    end,
                    input.text,
                    input.book_id,
                    input.id,
                    anchor.exact.as_deref(),
                    anchor.prefix.as_deref(),
                    anchor.suffix.as_deref(),
                    anchor.chapter.as_deref()
                ],
            )
            .map_err(database)?;
        } else {
            conn.execute(
                "INSERT INTO notes(start,end,text,book_id,anchor_exact,anchor_prefix,\
                 anchor_suffix,anchor_chapter) VALUES(?1,?2,?3,?4,?6,?7,?8,?9)",
                params![
                    start,
                    end,
                    input.text,
                    input.book_id,
                    input.id,
                    anchor.exact.as_deref(),
                    anchor.prefix.as_deref(),
                    anchor.suffix.as_deref(),
                    anchor.chapter.as_deref()
                ],
            )
            .map_err(database)?;
        }
    }
    if conn.changes() == 0 {
        return Err(argument("Annotation missing from book"));
    }
    Ok(if input.id > 0 {
        input.id
    } else {
        conn.last_insert_rowid()
    })
}

fn validate_epub_location(location: &EpubLocation, point: bool) -> Result<()> {
    let Some(exact) = location.selector.exact.as_deref() else {
        return Err(argument("Invalid chapter-local EPUB selector range"));
    };
    let (Some(start), Some(end)) = (location.selector.start, location.selector.end) else {
        return Err(argument("Invalid chapter-local EPUB selector range"));
    };
    if location.part >= 10_000
        || start > end
        || end == usize::MAX
        || i64::try_from(end).is_err()
        || (point && (!exact.is_empty() || start != end))
        || (!point && (exact.is_empty() || start == end))
    {
        return Err(argument("Invalid chapter-local EPUB selector range"));
    }
    if location.path.len() > 2046 {
        return Err(limit("EPUB part path exceeds its size limit"));
    }
    if location.path.is_empty() {
        return Err(argument("Missing EPUB part path"));
    }
    if location.path.as_bytes().contains(&0) {
        return Err(encoding("EPUB part path is not UTF-8"));
    }
    validate_anchor(&location.selector)?;
    if location
        .selector
        .chapter
        .as_deref()
        .is_some_and(|chapter| chapter != location.path)
    {
        return Err(argument("EPUB selector chapter differs from its part path"));
    }
    Ok(())
}

fn epub_route(conn: &Connection, id: i64, part: usize, path: &str) -> Result<()> {
    let source = stored_source(conn, id)?;
    let document = open_document_memory(Format::Epub, &source)?;
    if part >= document.chapters().len() || document.chapters()[part].path != path {
        return Err(argument("EPUB part and path do not match its package"));
    }
    Ok(())
}

fn rate_from_ref(value: ValueRef<'_>) -> Option<f64> {
    match value {
        ValueRef::Real(rate) => Some(rate),
        ValueRef::Integer(rate) => Some(rate as f64),
        _ => None,
    }
}

fn read_checkpoint_cells(
    track: StoredCell,
    offset: StoredBytes,
    rate: Option<f64>,
) -> Result<AudioCheckpoint> {
    let track_id = match track {
        StoredCell::Text(bytes) => {
            if bytes.len() > 65536 || bytes.contains(&0) {
                return Err(database_message(
                    "Invalid stored audio checkpoint value size",
                ));
            }
            String::from_utf8(bytes)
                .map_err(|_| database_message("Invalid stored audio checkpoint"))?
        }
        StoredCell::Null | StoredCell::Other => {
            return Err(database_message("Invalid stored audio checkpoint types"));
        }
    };
    let offset_bytes = match offset {
        StoredBytes::Blob(bytes) if bytes.len() == 8 => bytes,
        _ => return Err(database_message("Invalid stored audio checkpoint types")),
    };
    let offset_ms = u64::from_le_bytes(
        offset_bytes
            .try_into()
            .map_err(|_| database_message("Invalid stored audio checkpoint types"))?,
    );
    let rate = rate.ok_or_else(|| database_message("Invalid stored audio checkpoint types"))?;
    let checkpoint = AudioCheckpoint {
        track_id,
        offset_ms,
        rate,
    };
    if validate_checkpoint(&checkpoint).is_err() {
        return Err(database_message("Invalid stored audio checkpoint"));
    }
    Ok(checkpoint)
}

fn validate_audio_string(value: &str, maximum: usize, required: bool) -> Result<()> {
    if required && value.is_empty() {
        return Err(argument("Missing audio persistence identifier"));
    }
    if value.len() > maximum {
        return Err(limit("Audio persistence string exceeds budget"));
    }
    if value.as_bytes().contains(&0) {
        return Err(encoding("Audio persistence string is not UTF-8"));
    }
    Ok(())
}

fn validate_audio_key(key: &str) -> Result<()> {
    validate_audio_string(key, 4096, true)
}

fn validate_checkpoint(checkpoint: &AudioCheckpoint) -> Result<()> {
    if !checkpoint.rate.is_finite() || checkpoint.rate <= 0.0 || checkpoint.rate > 16.0 {
        return Err(argument("Invalid audio checkpoint rate"));
    }
    validate_audio_string(&checkpoint.track_id, 65536, true)
}

struct FixedNoteRow {
    id: Option<i64>,
    book_id: Option<i64>,
    page: Option<i64>,
    start: Option<i64>,
    end: Option<i64>,
    text: StoredCell,
    page_id: StoredCell,
    exact: StoredBytes,
    prefix: StoredBytes,
    suffix: StoredBytes,
    pages: Option<i64>,
    format: Option<i64>,
}

fn fixed_cell_text(cell: StoredCell, maximum: usize) -> Result<String> {
    match cell {
        StoredCell::Text(bytes) => {
            if bytes.len() > maximum || bytes.contains(&0) {
                return Err(database_message("Invalid stored fixed note value size"));
            }
            String::from_utf8(bytes)
                .map_err(|_| database_message("Invalid stored fixed note selector"))
        }
        StoredCell::Null | StoredCell::Other => {
            Err(database_message("Invalid stored fixed note value type"))
        }
    }
}

fn fixed_cell_blob(cell: StoredBytes, maximum: usize) -> Result<String> {
    match cell {
        StoredBytes::Blob(bytes) => {
            if bytes.len() > maximum {
                return Err(database_message("Invalid stored fixed note value size"));
            }
            String::from_utf8(bytes)
                .map_err(|_| database_message("Invalid stored fixed note selector"))
        }
        StoredBytes::Null | StoredBytes::Other => {
            Err(database_message("Invalid stored fixed note value type"))
        }
    }
}

fn read_fixed_note(row: FixedNoteRow) -> Result<(FixedNote, usize)> {
    let id = row
        .id
        .filter(|v| *v > 0)
        .ok_or_else(|| database_message("Invalid stored fixed note range/book"))?;
    let book_id = row
        .book_id
        .filter(|v| *v > 0)
        .ok_or_else(|| database_message("Invalid stored fixed note range/book"))?;
    let page = row
        .page
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| database_message("Invalid stored fixed note range/book"))?;
    let start = row
        .start
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| database_message("Invalid stored fixed note range/book"))?;
    let end = row
        .end
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| database_message("Invalid stored fixed note range/book"))?;
    let pages = row
        .pages
        .and_then(|v| usize::try_from(v).ok())
        .filter(|v| *v > 0 && *v <= 10_000)
        .ok_or_else(|| database_message("Invalid stored fixed note range/book"))?;
    let format = row
        .format
        .and_then(format_from_i64)
        .filter(|format| format.is_fixed())
        .ok_or_else(|| database_message("Invalid stored fixed note range/book"))?;
    let _ = format;
    if page >= pages || start > end || end > Limits::MAX_TEXT {
        return Err(database_message("Invalid stored fixed note range/book"));
    }
    let text = fixed_cell_text(row.text, MAX_FIXED_NOTE_TEXT)?;
    let page_id = fixed_cell_text(row.page_id, 65536)?;
    let exact = fixed_cell_blob(row.exact, 65536)?;
    let prefix = fixed_cell_blob(row.prefix, 128)?;
    let suffix = fixed_cell_blob(row.suffix, 128)?;
    let anchor = FixedAnchor {
        start,
        end,
        page_id,
        exact,
        prefix,
        suffix,
    };
    if anchor.validate().is_err() {
        return Err(database_message("Invalid stored fixed note selector"));
    }
    let bytes = 64
        + text.len()
        + anchor.page_id.len()
        + anchor.exact.len()
        + anchor.prefix.len()
        + anchor.suffix.len()
        + 5;
    Ok((
        FixedNote {
            id,
            book_id,
            page,
            start,
            end,
            text,
            anchor,
        },
        bytes,
    ))
}
