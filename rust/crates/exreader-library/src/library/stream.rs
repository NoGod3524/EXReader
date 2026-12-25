// SPDX-License-Identifier: MIT
//! Bounded imports and byte-exact deduplication using SQLite incremental BLOB I/O.
use super::{
    ImportSourceInfo, STREAM_MAX, format_to_i64, in_transaction, metadata_title_author,
    valid_book_format,
};
use crate::error::{argument, database, limit, unsupported};
use exreader_core::{
    error::{Control, Error, Format, Limits, Result, check_cancelled},
    fixed::FixedDocument,
    source::{ByteSource, FileSource, read_exact_at},
};
use exreader_fixed::CbzDocument;
use exreader_formats::epub::EpubIndex;
use exreader_pdf::{PdfOpenOptions, PdfSourceDocument, PdfSourceOptions};
use rusqlite::{Connection, params};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
const CHUNK: usize = 64 * 1024;
static SNAPSHOT_SEQ: AtomicU64 = AtomicU64::new(1);

struct Borrowed<'a>(&'a [u8]);
impl ByteSource for Borrowed<'_> {
    fn size(&self) -> u64 {
        self.0.len() as u64
    }
    fn read_at(&self, offset: u64, out: &mut [u8]) -> Result<usize> {
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        let bytes = self.0.get(start..).unwrap_or_default();
        let n = bytes.len().min(out.len());
        out[..n].copy_from_slice(&bytes[..n]);
        Ok(n)
    }
}

// A private disk-backed snapshot gives the parser and the database insert the
// same immutable O(1) seekable view even if the original file is replaced or
// modified by another process. Dropping closes and removes the temporary file.
struct Snapshot {
    file: Mutex<Option<File>>,
    path: PathBuf,
    size: u64,
}
impl Snapshot {
    fn capture(source: &dyn ByteSource, control: Option<&Control<'_>>) -> Result<Self> {
        check_cancelled(control)?;
        let size = source.size();
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let mut created = None;
        for _ in 0..1024 {
            let seq = SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("exr-snapshot-{pid}-{seq}.tmp"));
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => {
                    created = Some((file, path));
                    break;
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(Error::io(format!("Cannot create snapshot file: {err}"))),
            }
        }
        let (file, path) =
            created.ok_or_else(|| Error::io("Cannot allocate temporary snapshot file"))?;
        let snapshot = Self {
            file: Mutex::new(Some(file)),
            path,
            size,
        };
        let mut chunk = vec![0u8; CHUNK.min(usize::try_from(size).unwrap_or(CHUNK))];
        let mut at = 0u64;
        {
            let mut guard = snapshot
                .file
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let writer = guard
                .as_mut()
                .ok_or_else(|| Error::io("Snapshot file unavailable"))?;
            while at < size {
                let n = usize::try_from((size - at).min(CHUNK as u64)).unwrap_or(CHUNK);
                read_exact_at(source, at, &mut chunk[..n], control)?;
                check_cancelled(control)?;
                writer
                    .write_all(&chunk[..n])
                    .map_err(|err| Error::io(format!("Snapshot write failed: {err}")))?;
                at += n as u64;
            }
            writer
                .flush()
                .map_err(|err| Error::io(format!("Snapshot flush failed: {err}")))?;
        }
        check_cancelled(control)?;
        Ok(snapshot)
    }
}
impl Drop for Snapshot {
    fn drop(&mut self) {
        let mut guard = self
            .file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        drop(guard.take());
        let _ = std::fs::remove_file(&self.path);
    }
}
impl ByteSource for Snapshot {
    fn size(&self) -> u64 {
        self.size
    }
    fn read_at(&self, offset: u64, out: &mut [u8]) -> Result<usize> {
        if offset >= self.size || out.is_empty() {
            return Ok(0);
        }
        let max_len = usize::try_from((self.size - offset).min(out.len() as u64)).unwrap_or(0);
        if max_len == 0 {
            return Ok(0);
        }
        let mut guard = self
            .file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = guard
            .as_mut()
            .ok_or_else(|| Error::io("Snapshot file unavailable"))?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|err| Error::io(format!("Snapshot seek failed: {err}")))?;
        file.read(&mut out[..max_len])
            .map_err(|err| Error::io(format!("Snapshot read failed: {err}")))
    }
}

fn validate(format: Format, size: u64, file: bool) -> Result<()> {
    if !valid_book_format(format) || size == 0 {
        return Err(argument("Invalid streaming import arguments"));
    }
    if size > STREAM_MAX || size > i32::MAX as u64 {
        return Err(limit("Streaming import exceeds SQLite blob limit"));
    }
    if format == Format::Epub && size > Limits::MAX_INPUT {
        return Err(limit("EPUB exceeds 128 MiB"));
    }
    if !(matches!(format, Format::Cbz | Format::Epub) || file && format == Format::Pdf) {
        return Err(unsupported(
            "Source import supports EPUB/CBZ; use file import for PDF",
        ));
    }
    Ok(())
}

pub(super) fn stream_import(
    conn: &Connection,
    format: Format,
    bytes: &[u8],
    title: Option<&str>,
    unique: bool,
    control: Option<&Control<'_>>,
) -> Result<(i64, bool)> {
    validate(format, bytes.len() as u64, false)?;
    let snapshot: Arc<dyn ByteSource> = Arc::new(Snapshot::capture(&Borrowed(bytes), control)?);
    stream_seekable(conn, format, &snapshot, title, unique, control, false)
}
pub(super) fn import_file_impl(
    conn: &Connection,
    format: Format,
    path: &Path,
    title: Option<&str>,
    unique: bool,
    control: Option<&Control<'_>>,
) -> Result<(i64, bool)> {
    validate(format, 1, true)?;
    let file = FileSource::open_with_limit(path, STREAM_MAX)?;
    if file.size() == 0 {
        return Err(Error::io("Streaming source ended early"));
    }
    validate(format, file.size(), true)?;
    let source: Arc<dyn ByteSource> = if format == Format::Pdf {
        Arc::new(Snapshot::capture(&file, control)?)
    } else {
        Arc::new(file)
    };
    stream_seekable(conn, format, &source, title, unique, control, true)
}

fn metadata(
    format: Format,
    source: Arc<dyn ByteSource>,
    control: Option<&Control<'_>>,
) -> Result<ImportSourceInfo> {
    check_cancelled(control)?;
    if format == Format::Epub {
        let index = EpubIndex::open_source(source, None)?;
        let title = index.document().title();
        if title.len() > 65536 {
            return Err(limit("EPUB title exceeds 64 KiB"));
        }
        return Ok(ImportSourceInfo {
            title: title.to_owned(),
            author: String::new(),
            extent: 0,
            cover: None,
        });
    }
    let doc: Box<dyn FixedDocument> = if format == Format::Pdf {
        Box::new(PdfSourceDocument::open(
            source,
            "",
            &PdfOpenOptions::default(),
            PdfSourceOptions::default(),
            control,
        )?)
    } else {
        Box::new(CbzDocument::open_source(source, "", control)?)
    };
    let (title, author) = metadata_title_author(&doc.load_metadata(control)?, String::new());
    Ok(ImportSourceInfo {
        title,
        author,
        extent: doc.page_count(),
        cover: None,
    })
}

fn transfer(
    conn: &Connection,
    table: &str,
    id: i64,
    source: &dyn ByteSource,
    compare: bool,
    control: Option<&Control<'_>>,
) -> Result<bool> {
    let mut blob = conn
        .blob_open("main", table, "source", id, compare)
        .map_err(database)?;
    let size = blob.len();
    if size as u64 != source.size() {
        return Err(Error::io("Source length changed during import"));
    }
    let mut chunk = vec![0u8; CHUNK.min(size)];
    let mut previous = if compare {
        vec![0u8; chunk.len()]
    } else {
        Vec::new()
    };
    for start in (0..size).step_by(CHUNK) {
        let n = CHUNK.min(size - start);
        read_exact_at(source, start as u64, &mut chunk[..n], control)?;
        check_cancelled(control)?;
        if compare {
            blob.read_at_exact(&mut previous[..n], start)
                .map_err(database)?;
            if previous[..n] != chunk[..n] {
                return Ok(false);
            }
        } else {
            blob.write_at(&chunk[..n], start).map_err(database)?;
        }
    }
    blob.close().map_err(database)?;
    check_cancelled(control)?;
    Ok(true)
}
pub(super) fn stream_seekable(
    conn: &Connection,
    format: Format,
    source: &Arc<dyn ByteSource>,
    title: Option<&str>,
    unique: bool,
    control: Option<&Control<'_>>,
    file: bool,
) -> Result<(i64, bool)> {
    let size = source.size();
    validate(format, size, file)?;
    let info = metadata(format, Arc::clone(source), control)?;
    check_cancelled(control)?;
    in_transaction(conn, |conn| {
        let code = format_to_i64(format);
        if unique {
            let mut query = conn
                .prepare("SELECT id FROM books WHERE format=?1 AND length(source)=?2 ORDER BY id")
                .map_err(database)?;
            let mut rows = query
                .query(params![code, size.cast_signed()])
                .map_err(database)?;
            while let Some(row) = rows.next().map_err(database)? {
                let id = row.get(0).map_err(database)?;
                if transfer(conn, "books", id, source.as_ref(), true, control)? {
                    return Ok((id, false));
                }
            }
        }
        let chosen = title
            .filter(|s| !s.is_empty())
            .or_else(|| (!info.title.is_empty()).then_some(info.title.as_str()))
            .unwrap_or("Untitled");
        let extent =
            i64::try_from(info.extent).map_err(|_| limit("Input extent exceeds supported size"))?;
        conn.execute(
            "INSERT INTO books(format,title,text_size,source,cover,author) VALUES(?1,?2,?3,zeroblob(?4),NULL,?5)",
            params![code, chosen, extent, size.cast_signed(), info.author],
        )
        .map_err(database)?;
        let id = conn.last_insert_rowid();
        transfer(conn, "books", id, source.as_ref(), false, control)?;
        if format == Format::Epub {
            conn.execute("INSERT INTO epub_bounded_books(book_id) VALUES(?1)", [id])
                .map_err(database)?;
        }
        check_cancelled(control)?;
        Ok((id, true))
    })
}
