// SPDX-License-Identifier: MIT

//! Bounded CBZ comic archive reader mirroring `src/cbz.c`.
//!
//! - natural page ordering (numeric runs compared by value, then case, then
//!   original bytes, then frame index);
//! - ComicInfo.xml metadata mapping (Dublin Core terms and `urn:comicinfo:*`);
//! - multi-frame GIF/WebP/TIFF/AVIF expansion with `name#n` frame IDs;
//! - 10,000 members/pages, 32 MiB encoded page, 4,096 frames, 96 MiB header
//!   probe budget, and 1 MiB PNG/JPEG/BMP header ceiling;
//! - traversal/leading-slash normalization, duplicate member detection, and
//!   lazy CRC validation when pages are painted.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;

use exreader_core::bitmap::Bitmap;
use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use exreader_core::fixed::{
    FixedDocument, FixedPage, FixedText, PageAnnotation, RenderOptions, TileRect,
};
use exreader_core::source::{ByteSource, FileSource, MemorySource, read_exact_at};
use exreader_core::text::{MetadataEntry, canonical_path};
use exreader_core::viewport::{PageGeometry, Viewport};
use exreader_formats::xml::{decode_xml_bytes, parse_xml};
use exreader_reflow::graphics::{
    Canvas, CanvasConfig, ImageLayer, MASK_ALPHA, decode_image_page, image_page_sizes,
};
use zip::{CompressionMethod, ZipArchive};

/// Maximum archive members and expanded pages accepted (`src/cbz.c`).
pub const MAX_CBZ_MEMBERS: usize = 10_000;
/// Maximum expanded pages after frame expansion.
pub const MAX_CBZ_PAGES: usize = 10_000;
/// Maximum encoded member size accepted for an image page (32 MiB).
pub const MAX_CBZ_ENCODED_PAGE: u64 = 32 * 1024 * 1024;
/// Maximum deflated member compressed size (64 MiB).
pub const MAX_CBZ_COMPRESSED_PAGE: u64 = 64 * 1024 * 1024;
/// Maximum frames expanded from one image member.
pub const MAX_CBZ_FRAMES: usize = 4_096;
/// Cumulative decoded header bytes budget while listing pages (96 MiB).
pub const CBZ_HEADER_BUDGET: usize = 96 * 1024 * 1024;
/// Header probe ceiling for PNG/JPEG/BMP pages (1 MiB).
pub const CBZ_CORE_HEADER_LIMIT: usize = 1024 * 1024;
/// Maximum ComicInfo.xml size (1 MiB).
pub const MAX_COMIC_INFO_BYTES: u64 = 1024 * 1024;
/// Maximum `ComicInfo` fields.
pub const MAX_COMIC_INFO_FIELDS: usize = 128;
/// Maximum single `ComicInfo` value bytes.
pub const MAX_COMIC_INFO_FIELD_BYTES: usize = 65_536;

#[derive(Debug, Clone)]
struct CbzPage {
    id: String,
    member_name: String,
    member_index: usize,
    frame: usize,
    width: u32,
    height: u32,
}

/// Opened CBZ comic archive implementing [`FixedDocument`].
#[derive(Debug, Clone)]
pub struct CbzDocument {
    title: String,
    pages: Vec<CbzPage>,
    metadata: Vec<MetadataEntry>,
    backing: Backing,
}

#[derive(Clone)]
struct Backing(Arc<dyn ByteSource>);
impl std::fmt::Debug for Backing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Backing").field(&self.0.size()).finish()
    }
}

// zip can wrap or discard a lower-level I/O error while looking for a footer.
// Retain the first source error separately so cancellation and I/O survive.
struct RangeReader<'a> {
    source: &'a dyn ByteSource,
    position: u64,
    control: Option<&'a Control<'a>>,
    failure: &'a RefCell<Option<Error>>,
}
impl Read for RangeReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = self
            .source
            .size()
            .saturating_sub(self.position)
            .min(65536)
            .min(out.len() as u64) as usize;
        if n == 0 {
            return Ok(0);
        }
        if self.failure.borrow().is_some() {
            return Err(std::io::Error::other("Source unavailable"));
        }
        if let Err(e) = read_exact_at(self.source, self.position, &mut out[..n], self.control) {
            *self.failure.borrow_mut() = Some(e);
            return Err(std::io::Error::other("CBZ source read failed"));
        }
        self.position += n as u64;
        Ok(n)
    }
}
impl Seek for RangeReader<'_> {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        self.position = match from {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.position.checked_add_signed(n),
            SeekFrom::End(n) => self.source.size().checked_add_signed(n),
        }
        .ok_or_else(|| std::io::Error::other("CBZ seek overflow"))?;
        Ok(self.position)
    }
}
impl Backing {
    fn with_archive<T>(
        &self,
        control: Option<&Control<'_>>,
        f: impl FnOnce(ZipArchive<RangeReader<'_>>) -> Result<T>,
    ) -> Result<T> {
        let failure = RefCell::new(None);
        let reader = RangeReader {
            source: self.0.as_ref(),
            position: 0,
            control,
            failure: &failure,
        };
        let result = ZipArchive::new(reader)
            .map_err(|err| Error::format(format!("Invalid CBZ ZIP archive: {err}")))
            .and_then(f);
        if let Some(err) = failure.into_inner() {
            return Err(err);
        }
        check_cancelled(control)?;
        result
    }
}

fn lower_ascii(c: u8) -> u8 {
    if c.is_ascii_uppercase() { c + 32 } else { c }
}

fn compare_page_names(a: &str, b: &str, frame_a: usize, frame_b: usize) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut ai = 0usize;
    let mut bi = 0usize;
    while ai < ab.len() && bi < bb.len() {
        if ab[ai].is_ascii_digit() && bb[bi].is_ascii_digit() {
            while ai < ab.len() && ab[ai] == b'0' {
                ai += 1;
            }
            while bi < bb.len() && bb[bi] == b'0' {
                bi += 1;
            }
            let a_start = ai;
            let b_start = bi;
            while ai < ab.len() && ab[ai].is_ascii_digit() {
                ai += 1;
            }
            while bi < bb.len() && bb[bi].is_ascii_digit() {
                bi += 1;
            }
            let an = ai - a_start;
            let bn = bi - b_start;
            if an != bn {
                return an.cmp(&bn);
            }
            match ab[a_start..ai].cmp(&bb[b_start..bi]) {
                Ordering::Equal => {}
                other => return other,
            }
        } else {
            let x = lower_ascii(ab[ai]);
            let y = lower_ascii(bb[bi]);
            if x != y {
                return x.cmp(&y);
            }
            ai += 1;
            bi += 1;
        }
    }
    if ai < ab.len() || bi < bb.len() {
        return if ai < ab.len() {
            Ordering::Greater
        } else {
            Ordering::Less
        };
    }
    match a.cmp(b) {
        Ordering::Equal => frame_a.cmp(&frame_b),
        other => other,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrefixKind {
    Png,
    Jpeg,
    Bmp,
    Gif,
    Webp,
    Tiff,
    Ftyp,
    Unknown,
}

fn prefix_kind(buf: &[u8]) -> PrefixKind {
    if buf.len() >= 8 && buf[..8] == [137, 80, 78, 71, 13, 10, 26, 10] {
        return PrefixKind::Png;
    }
    if buf.len() >= 3 && buf[0] == 0xff && buf[1] == 0xd8 && buf[2] == 0xff {
        return PrefixKind::Jpeg;
    }
    if buf.len() >= 2 && &buf[..2] == b"BM" {
        return PrefixKind::Bmp;
    }
    if buf.len() >= 6 && (&buf[..6] == b"GIF87a" || &buf[..6] == b"GIF89a") {
        return PrefixKind::Gif;
    }
    if buf.len() >= 4 && &buf[..4] == b"RIFF" {
        return PrefixKind::Webp;
    }
    if buf.len() >= 4 && (buf[..4] == [b'I', b'I', 42, 0] || buf[..4] == [b'M', b'M', 0, 42]) {
        return PrefixKind::Tiff;
    }
    if buf.len() >= 8 && &buf[4..8] == b"ftyp" {
        return PrefixKind::Ftyp;
    }
    PrefixKind::Unknown
}

fn validate_image_dims(width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 {
        return Err(Error::format("Image has zero dimension"));
    }
    if width > exreader_reflow::MAX_IMAGE_DIM || height > exreader_reflow::MAX_IMAGE_DIM {
        return Err(Error::limit("Animated/multi-page image exceeds 4096 pages"));
    }
    if u64::from(width) * u64::from(height) > exreader_reflow::MAX_IMAGE_PIXELS {
        return Err(Error::limit(
            "Image exceeds 16 million pixels or 8192 dimensions",
        ));
    }
    Ok(())
}

enum ProbeOutcome {
    Done(Vec<(u32, u32)>),
    NeedMore,
}

fn parse_png_header(buf: &[u8]) -> Result<ProbeOutcome> {
    if buf.len() < 24 {
        return Ok(ProbeOutcome::NeedMore);
    }
    if &buf[12..16] != b"IHDR" {
        return Err(Error::format("Unsupported or damaged image header"));
    }
    let len = u32::from_be_bytes(buf[8..12].try_into().expect("4"));
    if len != 13 {
        return Err(Error::format("Unsupported or damaged image header"));
    }
    let w = u32::from_be_bytes(buf[16..20].try_into().expect("4"));
    let h = u32::from_be_bytes(buf[20..24].try_into().expect("4"));
    validate_image_dims(w, h)?;
    Ok(ProbeOutcome::Done(vec![(w, h)]))
}

fn parse_jpeg_header(buf: &[u8]) -> Result<ProbeOutcome> {
    let mut at = 2usize;
    let mut markers = 0usize;
    loop {
        if at >= buf.len() {
            return Ok(ProbeOutcome::NeedMore);
        }
        if buf[at] != 0xff {
            return Err(Error::format("Unsupported or damaged image header"));
        }
        while at < buf.len() && buf[at] == 0xff {
            at += 1;
        }
        if at >= buf.len() {
            return Ok(ProbeOutcome::NeedMore);
        }
        let marker = buf[at];
        at += 1;
        markers += 1;
        if markers > 4096 {
            return Err(Error::format("Unsupported or damaged image header"));
        }
        if marker == 0xd8 || marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        if marker == 0xd9 || marker == 0xda {
            return Err(Error::format("Unsupported or damaged image header"));
        }
        if at + 2 > buf.len() {
            return Ok(ProbeOutcome::NeedMore);
        }
        let len = (usize::from(buf[at]) << 8) | usize::from(buf[at + 1]);
        if len < 2 {
            return Err(Error::format("Unsupported or damaged image header"));
        }
        let is_sof = matches!(
            marker,
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf
        );
        if is_sof {
            if len < 7 {
                return Err(Error::format("Unsupported or damaged image header"));
            }
            if at + len > buf.len() {
                return Ok(ProbeOutcome::NeedMore);
            }
            let h = u32::from(u16::from_be_bytes([buf[at + 3], buf[at + 4]]));
            let w = u32::from(u16::from_be_bytes([buf[at + 5], buf[at + 6]]));
            validate_image_dims(w, h)?;
            return Ok(ProbeOutcome::Done(vec![(w, h)]));
        }
        if at + len > buf.len() {
            return Ok(ProbeOutcome::NeedMore);
        }
        at += len;
    }
}

fn parse_bmp_header(buf: &[u8]) -> Result<ProbeOutcome> {
    if buf.len() < 26 {
        return Ok(ProbeOutcome::NeedMore);
    }
    let dib = u32::from_le_bytes(buf[14..18].try_into().expect("4"));
    let (w, h) = if dib == 12 {
        let w = u32::from(u16::from_le_bytes([buf[18], buf[19]]));
        let h = u32::from(u16::from_le_bytes([buf[20], buf[21]]));
        (i64::from(w), i64::from(h))
    } else if dib >= 40 {
        let w = i32::from_le_bytes(buf[18..22].try_into().expect("4"));
        let h = i32::from_le_bytes(buf[22..26].try_into().expect("4"));
        let w = i64::from(w).checked_abs();
        let h = i64::from(h).checked_abs();
        match (w, h) {
            (Some(w), Some(h)) => (w, h),
            _ => return Err(Error::format("Unsupported or damaged image header")),
        }
    } else {
        return Err(Error::format("Unsupported or damaged image header"));
    };
    if w <= 0 || h <= 0 || w > i64::from(u32::MAX) || h > i64::from(u32::MAX) {
        return Err(Error::format("Unsupported or damaged image header"));
    }
    validate_image_dims(w as u32, h as u32)?;
    Ok(ProbeOutcome::Done(vec![(w as u32, h as u32)]))
}

fn probe_prefix(buf: &[u8], complete: bool) -> Result<ProbeOutcome> {
    let kind = prefix_kind(buf);
    match kind {
        PrefixKind::Png => parse_png_header(buf),
        PrefixKind::Jpeg => parse_jpeg_header(buf),
        PrefixKind::Bmp => parse_bmp_header(buf),
        PrefixKind::Gif | PrefixKind::Webp | PrefixKind::Tiff | PrefixKind::Ftyp => {
            if !complete {
                return Ok(ProbeOutcome::NeedMore);
            }
            if kind == PrefixKind::Webp && (buf.len() < 12 || &buf[8..12] != b"WEBP") {
                return Err(Error::format("Unsupported or damaged image header"));
            }
            let sizes = image_page_sizes(buf)?;
            if sizes.is_empty() {
                return Err(Error::format("Unsupported or damaged image header"));
            }
            Ok(ProbeOutcome::Done(sizes))
        }
        PrefixKind::Unknown => {
            if !complete && buf.len() < 16 {
                return Ok(ProbeOutcome::NeedMore);
            }
            Err(Error::format("Unsupported or damaged image header"))
        }
    }
}

fn map_zip_read_error(err: &std::io::Error) -> Error {
    let message = err.to_string();
    if message.contains("checksum") || message.contains("Checksum") || message.contains("CRC") {
        Error::format("Invalid CBZ member CRC")
    } else {
        Error::format(format!("Invalid CBZ member data: {message}"))
    }
}

fn read_exact_len(
    reader: &mut dyn Read,
    target: usize,
    buf: &mut Vec<u8>,
    control: Option<&Control<'_>>,
    limit: u64,
) -> Result<()> {
    if target as u64 > limit {
        return Err(Error::limit("CBZ member exceeds byte limit"));
    }
    buf.reserve(target.saturating_sub(buf.len()));
    let mut scratch = vec![0u8; 64 * 1024];
    while buf.len() < target {
        check_cancelled(control)?;
        let want = (target - buf.len()).min(scratch.len());
        let n = reader
            .read(&mut scratch[..want])
            .map_err(|err| map_zip_read_error(&err))?;
        if n == 0 {
            return Err(Error::format("Truncated CBZ stored member"));
        }
        buf.extend_from_slice(&scratch[..n]);
    }
    Ok(())
}

fn is_image_name(name: &str) -> bool {
    let Some(dot) = name.rfind('.') else {
        return false;
    };
    matches!(
        name[dot..].to_ascii_lowercase().as_str(),
        ".png" | ".jpg" | ".jpeg" | ".gif" | ".webp" | ".bmp" | ".avif" | ".tif" | ".tiff"
    )
}

fn probe_member(
    reader: &mut dyn Read,
    total_size: usize,
    work: &mut usize,
    control: Option<&Control<'_>>,
) -> Result<Vec<(u32, u32)>> {
    let mut buf = Vec::new();
    let mut target = 4096usize;
    let mut previous = 0usize;
    loop {
        let remaining = CBZ_HEADER_BUDGET.saturating_sub(*work);
        if remaining == 0 {
            return Err(Error::limit("CBZ image headers exceed 96 MiB work budget"));
        }
        if target > total_size {
            target = total_size;
        }
        if target.saturating_sub(previous) > remaining {
            target = previous + remaining;
        }
        if target <= previous {
            if previous >= total_size {
                return Err(Error::format("Unsupported or damaged image header"));
            }
            return Err(Error::limit("CBZ image headers exceed 96 MiB work budget"));
        }
        read_exact_len(reader, target, &mut buf, control, MAX_CBZ_ENCODED_PAGE)?;
        *work += buf.len() - previous;
        previous = buf.len();
        let complete = buf.len() >= total_size;
        match probe_prefix(&buf, complete)? {
            ProbeOutcome::Done(sizes) => return Ok(sizes),
            ProbeOutcome::NeedMore => {
                if complete {
                    return Err(Error::format("Unsupported or damaged image header"));
                }
                let kind = prefix_kind(&buf);
                if buf.len() >= CBZ_CORE_HEADER_LIMIT
                    && matches!(kind, PrefixKind::Png | PrefixKind::Jpeg | PrefixKind::Bmp)
                {
                    return Err(Error::limit("CBZ image header exceeds 1 MiB"));
                }
                target = target.saturating_mul(2).max(buf.len() + 1);
            }
        }
    }
}

fn read_member_full(
    archive: &mut ZipArchive<RangeReader<'_>>,
    index: usize,
    max_bytes: u64,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    check_cancelled(control)?;
    let mut entry = archive
        .by_index(index)
        .map_err(|err| Error::format(format!("Invalid CBZ member directory: {err}")))?;
    if entry.encrypted() {
        return Err(Error::format("Encrypted or unsupported CBZ compression"));
    }
    if !matches!(
        entry.compression(),
        CompressionMethod::Stored | CompressionMethod::Deflated
    ) {
        return Err(Error::format("Encrypted or unsupported CBZ compression"));
    }
    let size = entry.size();
    if size == 0 || size > max_bytes {
        return Err(Error::limit("CBZ member exceeds byte limit"));
    }
    if entry.compression() != CompressionMethod::Stored
        && entry.compressed_size() > MAX_CBZ_COMPRESSED_PAGE
    {
        return Err(Error::limit("CBZ compressed member exceeds 64 MiB"));
    }
    let expected_crc = entry.crc32();
    let mut data = Vec::with_capacity((size as usize).min(1024 * 1024));
    read_exact_len(&mut entry, size as usize, &mut data, control, max_bytes)?;
    if crc32fast::hash(&data) != expected_crc {
        return Err(Error::format("Invalid CBZ member CRC"));
    }
    check_cancelled(control)?;
    Ok(data)
}

fn metadata_key(name: &str) -> Result<String> {
    match name {
        "Title" => Ok("http://purl.org/dc/terms/title".to_owned()),
        "Writer" => Ok("http://purl.org/dc/terms/creator".to_owned()),
        "Summary" => Ok("http://purl.org/dc/terms/description".to_owned()),
        "LanguageISO" => Ok("http://purl.org/dc/terms/language".to_owned()),
        "Publisher" => Ok("http://purl.org/dc/terms/publisher".to_owned()),
        other => {
            if other.len() > 241 {
                return Err(Error::limit("ComicInfo property name exceeds limit"));
            }
            Ok(format!("urn:comicinfo:{other}"))
        }
    }
}

fn parse_comic_info(data: &[u8]) -> Result<Vec<MetadataEntry>> {
    let text = decode_xml_bytes(data)?;
    let xml = parse_xml(&text)?;
    let root = xml.root_element();
    if root.tag_name().name() != "ComicInfo" {
        return Err(Error::format("Invalid ComicInfo root element"));
    }
    let mut entries = Vec::new();
    for child in root.children().filter(roxmltree::Node::is_element) {
        let name = child.tag_name().name();
        let key = metadata_key(name)?;
        let mut value = String::new();
        for text_node in child.children().filter(roxmltree::Node::is_text) {
            if let Some(t) = text_node.text() {
                value.push_str(t);
            }
        }
        if value.is_empty() {
            continue;
        }
        if value.len() > MAX_COMIC_INFO_FIELD_BYTES || entries.len() == MAX_COMIC_INFO_FIELDS {
            return Err(Error::limit("CBZ metadata exceeds field budget"));
        }
        entries.push(MetadataEntry { key, value });
    }
    Ok(entries)
}

fn le16(data: &[u8], at: usize) -> Option<u16> {
    let slice = data.get(at..at + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn le32(data: &[u8], at: usize) -> Option<u32> {
    let slice = data.get(at..at + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Reject duplicate image/ComicInfo central-directory names before `zip`'s
/// name-indexed directory can collapse them.
fn check_duplicate_members(source: &dyn ByteSource, control: Option<&Control<'_>>) -> Result<()> {
    let mut tail = vec![0; source.size().min(65536 + 22) as usize];
    let tail_offset = source.size() - tail.len() as u64;
    for (i, chunk) in tail.chunks_mut(65536).enumerate() {
        read_exact_at(source, tail_offset + (i * 65536) as u64, chunk, control)?;
    }
    let data = &tail[..];
    let search_start = data.len().saturating_sub(65_536 + 22);
    let Some(eocd) = (search_start..data.len().saturating_sub(21))
        .rev()
        .find(|&pos| data[pos..pos + 4] == [b'P', b'K', 5, 6])
    else {
        return Ok(());
    };
    let count = usize::from(le16(data, eocd + 10).unwrap_or(0));
    let cd_size = le32(data, eocd + 12).unwrap_or(0) as usize;
    let cd_offset = le32(data, eocd + 16).unwrap_or(0) as usize;
    if count == 0xffff || cd_offset == 0xffff_ffff || cd_size == 0 {
        return Ok(());
    }
    let Some(cd_end) = cd_offset.checked_add(cd_size) else {
        return Ok(());
    };
    if cd_end as u64 > source.size() {
        return Ok(());
    }
    if count > MAX_CBZ_MEMBERS || cd_size > 32 * 1024 * 1024 {
        return Err(Error::limit("CBZ central directory exceeds budget"));
    }
    let mut at = cd_offset;
    let mut names = HashSet::new();
    for _ in 0..count {
        if at.saturating_add(46) > cd_end {
            return Ok(());
        }
        let mut record = [0u8; 46];
        read_exact_at(source, at as u64, &mut record, control)?;
        if record[..4] != [b'P', b'K', 1, 2] {
            return Ok(());
        }
        let name_len = usize::from(le16(&record, 28).unwrap_or(0));
        let extra_len = usize::from(le16(&record, 30).unwrap_or(0));
        let comment_len = usize::from(le16(&record, 32).unwrap_or(0));
        let Some(name_end) = at.checked_add(46 + name_len) else {
            return Ok(());
        };
        if name_end > cd_end {
            return Ok(());
        }
        let mut raw = vec![0; name_len];
        read_exact_at(source, (at + 46) as u64, &mut raw, control)?;
        let raw = raw.as_slice();
        if !raw.ends_with(b"/")
            && !raw.contains(&0)
            && let Ok(name) = std::str::from_utf8(raw)
        {
            let stripped = name.strip_prefix('/').unwrap_or(name);
            if (is_image_name(stripped) || stripped.eq_ignore_ascii_case("ComicInfo.xml"))
                && !names.insert(raw.to_vec())
            {
                return Err(Error::format("Duplicate CBZ page path or frame id"));
            }
        }
        at = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .unwrap_or(cd_end);
    }
    Ok(())
}

impl CbzDocument {
    /// Open a CBZ file from disk, using the file name as the fallback title.
    pub fn open_path(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_path_with_control(path, None)
    }

    /// Open a CBZ file with optional cooperative cancellation.
    pub fn open_path_with_control(
        path: impl AsRef<Path>,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let path = path.as_ref();
        check_cancelled(control)?;
        let source = Arc::new(FileSource::open_with_limit(path, 2 * 1024 * 1024 * 1024)?);
        let title = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_owned();
        Self::open_source(source, &title, control)
    }

    /// Open a CBZ archive from memory with an empty default title.
    pub fn open_memory(data: &[u8]) -> Result<Self> {
        Self::open_memory_with_title(data, "", None)
    }

    /// Open a CBZ archive from memory with optional title and cancellation.
    pub fn open_memory_with_title(
        data: &[u8],
        title: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        if data.len() as u64 > Limits::MAX_INPUT {
            return Err(Error::limit("CBZ input exceeds 128 MiB"));
        }
        Self::open_source(
            Arc::new(MemorySource::copy_from_slice(data)),
            title,
            control,
        )
    }

    /// Open a seekable archive. Only the page directory, probed image headers
    /// and ComicInfo metadata are needed before rendering. The immutable
    /// backing is retained for independent per-page reads.
    pub fn open_source(
        source: Arc<dyn ByteSource>,
        default_title: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        let archive_len = source.size();
        if archive_len == 0 {
            return Err(Error::format("Invalid CBZ ZIP archive"));
        }
        if archive_len > 2 * 1024 * 1024 * 1024 {
            return Err(Error::limit("CBZ input exceeds 2 GiB"));
        }
        check_duplicate_members(source.as_ref(), control)?;
        let backing = Backing(source);
        backing.with_archive(control, |archive| {
            Self::directory(
                archive,
                archive_len,
                backing.clone(),
                default_title,
                control,
            )
        })
    }

    fn directory(
        mut archive: ZipArchive<RangeReader<'_>>,
        archive_len: u64,
        backing: Backing,
        default_title: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let total = archive.len();
        if total > MAX_CBZ_MEMBERS {
            return Err(Error::limit("CBZ exceeds 10000 archive members"));
        }
        let mut pages: Vec<CbzPage> = Vec::new();
        let mut info_index: Option<usize> = None;
        let mut work = 0usize;
        let mut probed_archive = 0u64;
        for index in 0..total {
            poll_control(control, Stage::Read, index as u64, total as u64)?;
            let mut entry = archive
                .by_index(index)
                .map_err(|err| Error::format(format!("Invalid CBZ member directory: {err}")))?;
            if entry.is_dir() || entry.name_raw().ends_with(b"/") {
                continue;
            }
            let raw_name = entry.name_raw().to_vec();
            if raw_name.len() > 2048 {
                return Err(Error::limit("CBZ member name exceeds 2048 bytes"));
            }
            if raw_name.contains(&0) {
                return Err(Error::format("CBZ member name contains NUL"));
            }
            let original = std::str::from_utf8(&raw_name)
                .map_err(|_| Error::encoding("CBZ member name is not UTF-8"))?
                .to_owned();
            let stripped = original.strip_prefix('/').unwrap_or(&original);
            if !canonical_path(stripped) {
                return Err(Error::format("Unsafe CBZ member path"));
            }
            if stripped.starts_with("__MACOSX/")
                || stripped.starts_with('.')
                || stripped.contains("/.")
            {
                continue;
            }
            let image = is_image_name(stripped);
            let comic_info = stripped.eq_ignore_ascii_case("ComicInfo.xml");
            if !image && !comic_info {
                continue;
            }
            if entry.encrypted()
                || !matches!(
                    entry.compression(),
                    CompressionMethod::Stored | CompressionMethod::Deflated
                )
            {
                return Err(Error::format("Encrypted or unsupported CBZ compression"));
            }
            if comic_info {
                if info_index.is_some() {
                    return Err(Error::format("Duplicate ComicInfo.xml"));
                }
                info_index = Some(index);
                continue;
            }
            let size = entry.size();
            if size == 0 || size > MAX_CBZ_ENCODED_PAGE {
                return Err(Error::limit("CBZ encoded page exceeds 32 MiB"));
            }
            if entry.compression() != CompressionMethod::Stored
                && entry.compressed_size() > MAX_CBZ_COMPRESSED_PAGE
            {
                return Err(Error::limit("CBZ compressed member exceeds 64 MiB"));
            }
            probed_archive = probed_archive.saturating_add(entry.compressed_size());
            if probed_archive > archive_len {
                return Err(Error::limit(
                    "CBZ members overlap: page headers exceed the archive size",
                ));
            }
            let sizes = probe_member(&mut entry, size as usize, &mut work, control)?;
            if sizes.is_empty() || sizes.len() > MAX_CBZ_FRAMES {
                return Err(Error::limit("CBZ image exceeds 4096 frames"));
            }
            if pages.len() > MAX_CBZ_PAGES - sizes.len() {
                return Err(Error::limit(
                    "CBZ exceeds 10000 pages after frame expansion",
                ));
            }
            for (frame, (width, height)) in sizes.into_iter().enumerate() {
                let id = if frame == 0 {
                    original.clone()
                } else {
                    format!("{original}#{frame}")
                };
                pages.push(CbzPage {
                    id,
                    member_name: original.clone(),
                    member_index: index,
                    frame,
                    width,
                    height,
                });
            }
        }
        if pages.is_empty() {
            return Err(Error::format("CBZ contains no supported image pages"));
        }
        pages.sort_by(|a, b| compare_page_names(&a.member_name, &b.member_name, a.frame, b.frame));
        // Normalized leading-slash collisions and duplicate IDs are always errors.
        let mut identities: Vec<(&str, usize, &str)> = pages
            .iter()
            .map(|page| {
                (
                    page.member_name
                        .strip_prefix('/')
                        .unwrap_or(&page.member_name),
                    page.member_index,
                    page.member_name.as_str(),
                )
            })
            .collect();
        identities.sort_by(|a, b| a.0.cmp(b.0).then(a.1.cmp(&b.1)));
        for pair in identities.windows(2) {
            if pair[0].1 != pair[1].1 && pair[0].0 == pair[1].0 {
                return Err(Error::format(if pair[0].2 == pair[1].2 {
                    "Duplicate CBZ page path or frame id"
                } else {
                    "Duplicate CBZ member path after leading-slash normalization"
                }));
            }
        }
        for pair in pages.windows(2) {
            if pair[0].id == pair[1].id {
                return Err(Error::format("Duplicate CBZ page path or frame id"));
            }
        }
        let metadata = if let Some(info) = info_index {
            let data = read_member_full(&mut archive, info, MAX_COMIC_INFO_BYTES, control)?;
            parse_comic_info(&data)?
        } else {
            Vec::new()
        };
        let title = metadata
            .iter()
            .find(|entry| entry.key == "http://purl.org/dc/terms/title")
            .map_or_else(|| default_title.to_owned(), |entry| entry.value.clone());
        poll_control(control, Stage::Read, total as u64, total as u64)?;
        Ok(Self {
            title,
            pages,
            metadata,
            backing,
        })
    }

    /// Return the parsed page directory identifiers in natural order.
    pub fn page_ids(&self) -> impl Iterator<Item = &str> {
        self.pages.iter().map(|page| page.id.as_str())
    }

    fn page(&self, index: usize) -> Result<&CbzPage> {
        self.pages
            .get(index)
            .ok_or_else(|| Error::argument("Invalid CBZ page index"))
    }

    fn decode_page(&self, page: &CbzPage, control: Option<&Control<'_>>) -> Result<Bitmap> {
        check_cancelled(control)?;
        let data = self.backing.with_archive(control, |mut archive| {
            read_member_full(
                &mut archive,
                page.member_index,
                MAX_CBZ_ENCODED_PAGE,
                control,
            )
        })?;
        let bitmap = decode_image_page(&data, page.frame)?;
        if bitmap.width != page.width || bitmap.height != page.height {
            return Err(Error::format("CBZ page dimensions changed"));
        }
        check_cancelled(control)?;
        Ok(bitmap)
    }

    fn render_inner(
        &self,
        page_index: usize,
        scale: f64,
        tile: Option<TileRect>,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        poll_control(control, Stage::Render, 0, 1)?;
        let page = self.page(page_index)?;
        let geometry = PageGeometry {
            bounds: [0.0, 0.0, f64::from(page.width), f64::from(page.height)],
            unit_scale: 1.0,
            rotation: 0,
            y_down: true,
        };
        let base_view = Viewport::new(&geometry, scale)?;
        let view = match tile {
            Some(rect) => base_view.crop_tile(rect.x, rect.y, rect.width, rect.height)?,
            None => base_view,
        };
        let (pixel_w, pixel_h) = match tile {
            Some(rect) => {
                if rect.width == 0
                    || rect.height == 0
                    || rect.width > Limits::MAX_BITMAP_DIM
                    || rect.height > Limits::MAX_BITMAP_DIM
                {
                    return Err(Error::limit(format!(
                        "Fixed page bitmap dimensions exceed {}",
                        Limits::MAX_BITMAP_DIM
                    )));
                }
                (rect.width, rect.height)
            }
            None => view.pixel_size()?,
        };
        let decoded = self.decode_page(page, control)?;
        let is_opaque = decoded
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[3] == 255);
        if tile.is_none()
            && (scale - 1.0).abs() < f64::EPSILON
            && matches!(options.channels, 0 | 4)
            && is_opaque
        {
            poll_control(control, Stage::Render, 1, 1)?;
            return Ok(decoded);
        }
        let layer = ImageLayer {
            bitmap: decoded,
            mask: None,
            // Integer crop translations preserve the original sample grid.
            interpolate: (scale - 1.0).abs() >= f64::EPSILON,
            mask_mode: MASK_ALPHA,
            matte: None,
        };
        let mut canvas = Canvas::create(&CanvasConfig {
            width: pixel_w,
            height: pixel_h,
            channels: options.channels,
            background: options.background,
            mask_budget: options.layer_budget,
        })?;
        check_cancelled(control)?;
        if let Some(tile) = tile {
            canvas.set_image_origin(tile.x, tile.y);
        }
        canvas.draw_image(&layer, view.matrix, 1.0)?;
        let out = canvas.take()?;
        poll_control(control, Stage::Render, 1, 1)?;
        Ok(out)
    }
}

impl FixedDocument for CbzDocument {
    fn title(&self) -> &str {
        &self.title
    }

    fn page_count(&self) -> usize {
        self.pages.len()
    }

    fn page_at(&self, page: usize) -> Result<FixedPage> {
        let info = self.page(page)?;
        Ok(FixedPage {
            id: info.id.clone(),
            label: info.id.clone(),
            geometry: PageGeometry {
                bounds: [0.0, 0.0, f64::from(info.width), f64::from(info.height)],
                unit_scale: 1.0,
                rotation: 0,
                y_down: true,
            },
        })
    }

    fn render(
        &self,
        page: usize,
        scale: f64,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        self.render_inner(page, scale, None, options, control)
    }

    fn render_tile(
        &self,
        page: usize,
        scale: f64,
        tile: TileRect,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        self.render_inner(page, scale, Some(tile), options, control)
    }

    fn load_text(&self, page: usize, _control: Option<&Control<'_>>) -> Result<FixedText> {
        self.page(page)?;
        Ok(FixedText::empty())
    }

    fn load_metadata(&self, _control: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>> {
        Ok(self.metadata.clone())
    }

    fn load_annotations(
        &self,
        page: usize,
        _control: Option<&Control<'_>>,
    ) -> Result<Vec<PageAnnotation>> {
        self.page(page)?;
        Ok(Vec::new())
    }
}
