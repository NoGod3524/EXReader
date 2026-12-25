// SPDX-License-Identifier: MIT

//! Font discovery, indexing, persistent cache, style selection, and 6-step
//! fallback chain mirroring `include/exr/font_manager.h` and `src/font_manager.c`.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::UNIX_EPOCH;

use exreader_core::error::{Error, Result, Status};
use exreader_core::source::read_file_limited;
use serde::{Deserialize, Serialize};
use skrifa::raw::TableProvider as _;
use skrifa::string::StringId;
use skrifa::{FontRef, MetadataProvider};

use crate::text::{FontInput, FontSet, MAX_MANAGED_FONT_BYTES};

/// Maximum faces in one fallback chain (`EXR_FONT_CHAIN_MAX`).
pub const FONT_CHAIN_MAX: usize = 32;
/// Maximum indexed faces allowed by the manager.
const MAX_MANAGER_FACES: usize = 65_536;
/// Maximum directory recursion depth.
const MAX_SCAN_DEPTH: usize = 8;

/// Style bit: regular (`EXR_FONT_STYLE_REGULAR`).
pub const FONT_STYLE_REGULAR: u32 = 0;
/// Style bit: bold (`EXR_FONT_STYLE_BOLD`).
pub const FONT_STYLE_BOLD: u32 = 1;
/// Style bit: italic (`EXR_FONT_STYLE_ITALIC`).
pub const FONT_STYLE_ITALIC: u32 = 2;
/// Style bit: bold italic (`EXR_FONT_STYLE_BOLD_ITALIC`).
pub const FONT_STYLE_BOLD_ITALIC: u32 = 3;

/// Script coverage bit: Latin (`>= 40` of the 52 basic Latin letters).
pub const FONT_SCRIPT_LATIN: u32 = 1;
/// Script coverage bit: CJK (at least one Han/Kana/Hangul/CJK punctuation scalar).
pub const FONT_SCRIPT_CJK: u32 = 2;
/// Script coverage bit: other letter ranges (Greek, Cyrillic, Arabic, Indic, ...).
pub const FONT_SCRIPT_OTHER: u32 = 4;

/// Optional discovery location flag (`EXR_FONT_LOCATION_OPTIONAL`).
pub const FONT_LOCATION_OPTIONAL: u32 = 1;
/// Append OS platform user and system font directories as optional tail locations.
pub const FONT_MANAGER_PLATFORM_DIRECTORIES: u32 = 1;

/// Font discovery input kind (`EXR_FONT_LOCATION_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum FontLocationKind {
    /// Directory scanned recursively (depth <= 8) for `.ttf`/`.otf`/`.ttc`/`.otc`.
    Directory = 0,
    /// Single font file (every collection face indexed).
    File = 1,
}

/// One discovery input (`exr_font_location`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontLocation {
    /// Directory or file path.
    pub path: PathBuf,
    /// Directory vs single file.
    pub kind: FontLocationKind,
    /// Bitmask (`FONT_LOCATION_OPTIONAL`).
    pub flags: u32,
}

impl FontLocation {
    /// Required directory location.
    pub fn directory(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            kind: FontLocationKind::Directory,
            flags: 0,
        }
    }

    /// Required single-file location.
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            kind: FontLocationKind::File,
            flags: 0,
        }
    }
}

/// Options for building a [`FontManager`] (`exr_font_manager_options`).
#[derive(Debug, Clone, Default)]
pub struct FontManagerOptions {
    /// Ordered discovery inputs (earlier locations win ties).
    pub locations: Vec<FontLocation>,
    /// Step 3 fallback family names, in priority order.
    pub fallback_families: Vec<String>,
    /// Comma-separated serif families (step 4); `None` uses platform defaults.
    pub serif_families: Option<String>,
    /// Comma-separated sans-serif families (step 5); `None` uses platform defaults.
    pub sans_serif_families: Option<String>,
    /// Optional persistent font index cache path.
    pub cache_path: Option<PathBuf>,
    /// Bitmask (`FONT_MANAGER_PLATFORM_DIRECTORIES`).
    pub flags: u32,
}

/// Cache status reported in [`FontManagerSummary`] (`EXR_FONT_CACHE_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum FontCacheStatus {
    /// No cache path configured.
    Disabled = 0,
    /// Cache missing/corrupt; all files parsed fresh.
    Miss = 1,
    /// Some files reused from cache, others reparsed.
    Partial = 2,
    /// All files restored from cache.
    Hit = 3,
}

/// Summary metrics of [`FontManager::create`] (`exr_font_manager_summary`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontManagerSummary {
    /// Distinct family names (case-insensitive).
    pub families: usize,
    /// Font files that contributed at least one face.
    pub files: usize,
    /// Indexed faces.
    pub faces: usize,
    /// Recorded skip count.
    pub skipped: usize,
    /// Files parsed from disk during creation.
    pub parsed_files: usize,
    /// Files restored from cache without parsing.
    pub cached_files: usize,
    /// Cache hit state.
    pub cache: FontCacheStatus,
    /// True when the index cache file was written/updated.
    pub cache_written: bool,
    /// Status of cache write (`Status::Ok` when unused or succeeded).
    pub cache_write_status: Status,
    /// Wall elapsed time in milliseconds.
    pub elapsed_ms: f64,
}

/// Reason a candidate path or face was skipped (`EXR_FONT_SKIP_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum FontSkipReason {
    /// Extension is not `.ttf`/`.otf`/`.ttc`/`.otc`.
    NotFont = 1,
    /// Damaged or unparseable font file/face.
    Damaged = 2,
    /// No Unicode charmap or unsupported format.
    Unsupported = 3,
    /// I/O error reading/stating file.
    Io = 4,
    /// Optional location did not exist.
    Missing = 5,
}

/// Skip record (`exr_font_skip`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontSkip {
    /// Path that was skipped.
    pub path: String,
    /// Structured skip reason.
    pub reason: FontSkipReason,
    /// Human-readable detail.
    pub detail: String,
}

/// Indexed metadata for one font face (`exr_font_face_info`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontFaceInfo {
    /// Typographic family (name ID 16, else ID 1).
    pub family: String,
    /// Subfamily/style name.
    pub style_name: String,
    /// Disk file path.
    pub path: String,
    /// Zero-based face index within a collection.
    pub face_index: u32,
    /// Style bitmask (`FONT_STYLE_*`).
    pub style: u32,
    /// OS/2 `usWeightClass` (400 default).
    pub weight: u16,
    /// Script coverage bits (`FONT_SCRIPT_*`).
    pub scripts: u32,
    /// Discovery location index.
    pub location: usize,
    /// Number of mapped Unicode scalars.
    pub codepoints: usize,
}

/// Fallback chain origin step (`EXR_FONT_STEP_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum FontStep {
    /// No face in chain covered the scalar.
    None = 0,
    /// Requested family, nearest style.
    Requested = 1,
    /// Requested family, other style.
    FamilyStyle = 2,
    /// Configured fallback family.
    Fallback = 3,
    /// Serif family list.
    Serif = 4,
    /// Sans-serif family list.
    SansSerif = 5,
    /// Remaining discovered inventory.
    Discovered = 6,
}

/// One entry in a fallback chain (`exr_font_chain_link`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontChainLink {
    /// Manager face index.
    pub face: usize,
    /// Resolution step that contributed this face.
    pub step: FontStep,
}

/// Selection outcome for one Unicode scalar (`exr_font_pick_result`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontPickResult {
    /// Manager face index (`None` when uncovered).
    pub face: Option<usize>,
    /// Resolution step (`FontStep::None` when uncovered).
    pub step: FontStep,
    /// Position inside `chain()` (`None` when uncovered).
    pub chain_position: Option<usize>,
}

#[derive(Clone, Serialize, Deserialize)]
struct CachedFace {
    family: String,
    style_name: String,
    localized_families: Vec<String>,
    face_index: u32,
    style: u32,
    weight: u16,
    scripts: u32,
    is_color: bool,
    ranges: Vec<(u32, u32)>,
    codepoints: usize,
}

#[derive(Serialize, Deserialize)]
struct CachedFileEntry {
    size: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
    faces: Vec<CachedFace>,
}

#[derive(Default, Serialize, Deserialize)]
struct IndexCache {
    version: u32,
    files: HashMap<String, CachedFileEntry>,
}

fn file_stamp(meta: &fs::Metadata) -> (u64, u64, u32) {
    let time = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .unwrap_or_default();
    (meta.len(), time.as_secs(), time.subsec_nanos())
}

impl IndexCache {
    fn load(path: &Path) -> Option<Self> {
        let bytes = read_file_limited(path, 128 * 1024 * 1024).ok()?;
        let (header, data) = bytes.split_at_checked(12)?;
        if &header[..8] != b"EXRFMR02" || header[8..] != crc32fast::hash(data).to_le_bytes() {
            return None;
        }
        let cache: Self = serde_json::from_slice(data).ok()?;
        if cache.version != 2 || cache.files.len() > MAX_MANAGER_FACES {
            return None;
        }
        for entry in cache.files.values() {
            if entry.size > MAX_MANAGED_FONT_BYTES as u64 || entry.faces.is_empty() {
                return None;
            }
            for face in &entry.faces {
                let mut last = None;
                let mut total = 0;
                for &(start, end) in &face.ranges {
                    if start > end
                        || end > 0x0010_ffff
                        || (start <= 0xdfff && end >= 0xd800)
                        || last.is_some_and(|prev| start <= prev)
                    {
                        return None;
                    }
                    total += (end - start + 1) as usize;
                    last = Some(end);
                }
                if total == 0 || total != face.codepoints || face.style > FONT_STYLE_BOLD_ITALIC {
                    return None;
                }
            }
        }
        Some(cache)
    }

    fn store(&self, path: &Path) -> std::io::Result<()> {
        static SEQUENCE: AtomicUsize = AtomicUsize::new(0);
        let data = serde_json::to_vec(self)?;
        let suffix = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".{}.{}.tmp", std::process::id(), suffix));
        let tmp = PathBuf::from(name);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let result = (|| {
            file.write_all(b"EXRFMR02")?;
            file.write_all(&crc32fast::hash(&data).to_le_bytes())?;
            file.write_all(&data)?;
            file.flush()?;
            drop(file);
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

struct FaceEntry {
    stamp: (u64, u64, u32),
    info: FontFaceInfo,
    localized_families: Vec<String>,
    is_color: bool,
    ranges: Vec<(u32, u32)>,
}

impl FaceEntry {
    fn covers(&self, cp: u32) -> bool {
        let pos = self.ranges.partition_point(|&(start, _)| start <= cp);
        pos > 0 && cp <= self.ranges[pos - 1].1
    }

    fn added_coverage(&self, covered: &[(u32, u32)]) -> usize {
        let mut added = 0usize;
        for &(s, e) in &self.ranges {
            let mut cur = s;
            let mut idx = covered.partition_point(|&(_, ce)| ce < cur);
            while idx < covered.len() && covered[idx].0 <= e {
                if covered[idx].0 > cur {
                    added += (covered[idx].0 - cur) as usize;
                }
                if covered[idx].1 >= e {
                    cur = e.saturating_add(1);
                    break;
                }
                cur = covered[idx].1.saturating_add(1);
                idx += 1;
            }
            if cur <= e {
                added += (e - cur + 1) as usize;
            }
        }
        added
    }
}

/// Immutable, thread-safe font inventory and fallback resolver (`exr_font_manager`).
pub struct FontManager {
    faces: Vec<FaceEntry>,
    skips: Vec<FontSkip>,
    summary: FontManagerSummary,
    fallback_families: Vec<String>,
    serif_families: Vec<String>,
    sans_serif_families: Vec<String>,
}

impl std::fmt::Debug for FontManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontManager")
            .field("faces", &self.faces.len())
            .field("skips", &self.skips.len())
            .finish_non_exhaustive()
    }
}

impl FontManager {
    /// Scan configured locations and construct an immutable [`FontManager`].
    pub fn create(options: &FontManagerOptions) -> Result<Self> {
        #[cfg(not(target_arch = "wasm32"))]
        let start = std::time::Instant::now();
        if options.flags & !FONT_MANAGER_PLATFORM_DIRECTORIES != 0
            || options.locations.iter().any(|loc| {
                loc.flags & !FONT_LOCATION_OPTIONAL != 0 || loc.path.as_os_str().is_empty()
            })
        {
            return Err(Error::argument("Invalid font discovery options"));
        }
        let mut locations = options.locations.clone();
        if (options.flags & FONT_MANAGER_PLATFORM_DIRECTORIES) != 0 {
            for dir in platform_font_dirs() {
                locations.push(FontLocation {
                    path: dir,
                    kind: FontLocationKind::Directory,
                    flags: FONT_LOCATION_OPTIONAL,
                });
            }
        }
        let mut cache = options.cache_path.as_deref().and_then(IndexCache::load);
        let cache_loaded = cache.is_some();
        let mut next_cache = IndexCache {
            version: 2,
            files: HashMap::new(),
        };

        let mut faces: Vec<FaceEntry> = Vec::new();
        let mut skips: Vec<FontSkip> = Vec::new();
        let mut parsed_files = 0usize;
        let mut cached_files = 0usize;
        let mut contributing_files = 0usize;

        for (loc_idx, loc) in locations.iter().enumerate() {
            let optional = (loc.flags & FONT_LOCATION_OPTIONAL) != 0;
            if !loc.path.exists() {
                if optional {
                    skips.push(FontSkip {
                        path: loc.path.to_string_lossy().into_owned(),
                        reason: FontSkipReason::Missing,
                        detail: "Optional font location does not exist".to_owned(),
                    });
                    continue;
                }
                return Err(Error::io(format!(
                    "Font location does not exist: {}",
                    loc.path.display()
                )));
            }
            if loc.kind == FontLocationKind::File && !loc.path.is_file() {
                if !optional {
                    return Err(Error::io(format!(
                        "Not a font file: {}",
                        loc.path.display()
                    )));
                }
                skips.push(FontSkip {
                    path: loc.path.to_string_lossy().into_owned(),
                    reason: FontSkipReason::Io,
                    detail: "Expected a regular file".to_owned(),
                });
                continue;
            }
            let mut candidates = Vec::new();
            match loc.kind {
                FontLocationKind::File => candidates.push(loc.path.clone()),
                FontLocationKind::Directory => {
                    if let Err(e) = collect_font_files(&loc.path, 0, &mut candidates, &mut skips) {
                        if optional {
                            skips.push(FontSkip {
                                path: loc.path.to_string_lossy().into_owned(),
                                reason: FontSkipReason::Io,
                                detail: e.message,
                            });
                            continue;
                        }
                        return Err(e);
                    }
                }
            }
            candidates.sort();
            for file in candidates {
                let path_str = file.to_string_lossy().into_owned();
                if !is_font_extension(&file) {
                    skips.push(FontSkip {
                        path: path_str,
                        reason: FontSkipReason::NotFont,
                        detail: "Unsupported font file extension".to_owned(),
                    });
                    continue;
                }
                let required_file = loc.kind == FontLocationKind::File && !optional;
                let meta = match fs::metadata(&file) {
                    Err(e) if required_file => {
                        return Err(Error::io(format!("Cannot inspect {path_str}: {e}")));
                    }
                    Ok(m) => m,
                    Err(e) => {
                        skips.push(FontSkip {
                            path: path_str,
                            reason: FontSkipReason::Io,
                            detail: e.to_string(),
                        });
                        continue;
                    }
                };
                let (size, mtime_secs, mtime_nanos) = file_stamp(&meta);
                let key = path_str.clone();
                let cached = cache
                    .as_mut()
                    .and_then(|c| c.files.remove(&key))
                    .filter(|e| {
                        e.size == meta.len()
                            && e.mtime_secs == mtime_secs
                            && e.mtime_nanos == mtime_nanos
                    });
                let parsed_list = if let Some(hit) = cached {
                    cached_files += 1;
                    hit.faces
                } else {
                    parsed_files += 1;
                    let bytes = match read_file_limited(&file, MAX_MANAGED_FONT_BYTES as u64) {
                        Ok(b) => b,
                        Err(e) if required_file && e.status == Status::Io => {
                            return Err(Error::io(format!(
                                "Cannot read {path_str}: {}",
                                e.message
                            )));
                        }
                        Err(e) => {
                            skips.push(FontSkip {
                                path: path_str,
                                reason: FontSkipReason::Io,
                                detail: e.message,
                            });
                            continue;
                        }
                    };
                    index_font_bytes(&bytes, &path_str, &mut skips)?
                };
                if !parsed_list.is_empty() {
                    contributing_files += 1;
                    for cf in &parsed_list {
                        if faces.len() >= MAX_MANAGER_FACES {
                            return Err(Error::limit("Font manager exceeds 65536 faces"));
                        }
                        faces.push(FaceEntry {
                            stamp: (size, mtime_secs, mtime_nanos),
                            info: FontFaceInfo {
                                family: cf.family.clone(),
                                style_name: cf.style_name.clone(),
                                path: path_str.clone(),
                                face_index: cf.face_index,
                                style: cf.style,
                                weight: cf.weight,
                                scripts: cf.scripts,
                                location: loc_idx,
                                codepoints: cf.codepoints,
                            },
                            localized_families: cf.localized_families.clone(),
                            is_color: cf.is_color,
                            ranges: cf.ranges.clone(),
                        });
                    }
                    next_cache.files.insert(
                        key,
                        CachedFileEntry {
                            size: meta.len(),
                            mtime_secs,
                            mtime_nanos,
                            faces: parsed_list,
                        },
                    );
                }
            }
        }

        if faces.is_empty() {
            return Err(Error::new(
                Status::Font,
                "No usable Unicode font face was found",
            ));
        }

        let cache_status = if options.cache_path.is_none() {
            FontCacheStatus::Disabled
        } else if !cache_loaded || cached_files == 0 {
            FontCacheStatus::Miss
        } else if parsed_files == 0 {
            FontCacheStatus::Hit
        } else {
            FontCacheStatus::Partial
        };

        let mut cache_written = false;
        let mut cache_write_status = Status::Ok;
        if let Some(cache_path) = &options.cache_path
            && (!cache_loaded
                || parsed_files > 0
                || cache.as_ref().is_some_and(|c| !c.files.is_empty()))
        {
            if next_cache.store(cache_path).is_ok() {
                cache_written = true;
            } else {
                cache_write_status = Status::Io;
            }
        }

        let family_set: BTreeSet<String> = faces
            .iter()
            .map(|f| folded_family(&f.info.family))
            .collect();
        let serif_families = match options.serif_families.as_deref() {
            Some(s) => split_family_list(s),
            None => default_serif_families(),
        };
        let sans_serif_families = match options.sans_serif_families.as_deref() {
            Some(s) => split_family_list(s),
            None => default_sans_serif_families(),
        };

        let summary = FontManagerSummary {
            families: family_set.len(),
            files: contributing_files,
            faces: faces.len(),
            skipped: skips.len(),
            parsed_files,
            cached_files,
            cache: cache_status,
            cache_written,
            cache_write_status,
            #[cfg(target_arch = "wasm32")]
            elapsed_ms: 0.0,
            #[cfg(not(target_arch = "wasm32"))]
            elapsed_ms: start.elapsed().as_secs_f64() * 1_000.0,
        };
        Ok(Self {
            faces,
            skips,
            summary,
            fallback_families: options.fallback_families.clone(),
            serif_families,
            sans_serif_families,
        })
    }

    /// Load a UTF-8 line-based font configuration file (`exr_font_manager_open`).
    pub fn open(config_path: impl AsRef<Path>) -> Result<Self> {
        let path = config_path.as_ref();
        let text = fs::read_to_string(path)
            .map_err(|e| Error::io(format!("Cannot read font config {}: {e}", path.display())))?;
        let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
        let mut opts = FontManagerOptions::default();
        let mut saw_version = false;
        for (idx, raw) in text.lines().enumerate() {
            let line_no = idx + 1;
            let trimmed = raw
                .trim_start_matches('\u{feff}')
                .split('#')
                .next()
                .unwrap_or_default()
                .trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some((key, val)) = trimmed.split_once('=') else {
                return Err(Error::format(format!(
                    "Font config line {line_no}: expected 'key = value'"
                )));
            };
            let k = key.trim();
            let v = val.trim();
            if v.is_empty() && !matches!(k, "serif" | "sans_serif") || v.contains('\0') {
                return Err(Error::format(format!(
                    "Font config line {line_no}: invalid value"
                )));
            }
            if !saw_version {
                if k != "version" || v != "1" {
                    return Err(Error::format(format!(
                        "Font config line {line_no}: first key must be 'version = 1'"
                    )));
                }
                saw_version = true;
                continue;
            }
            match k {
                "font_dir" => opts
                    .locations
                    .push(FontLocation::directory(resolve_cfg_path(base_dir, v))),
                "font_dir?" => opts.locations.push(FontLocation {
                    path: resolve_cfg_path(base_dir, v),
                    kind: FontLocationKind::Directory,
                    flags: FONT_LOCATION_OPTIONAL,
                }),
                "font_file" => opts
                    .locations
                    .push(FontLocation::file(resolve_cfg_path(base_dir, v))),
                "font_file?" => opts.locations.push(FontLocation {
                    path: resolve_cfg_path(base_dir, v),
                    kind: FontLocationKind::File,
                    flags: FONT_LOCATION_OPTIONAL,
                }),
                "platform_dirs" => match v {
                    "yes" | "true" | "1" => opts.flags |= FONT_MANAGER_PLATFORM_DIRECTORIES,
                    "no" | "false" | "0" => opts.flags &= !FONT_MANAGER_PLATFORM_DIRECTORIES,
                    _ => {
                        return Err(Error::format(format!(
                            "Font config line {line_no}: invalid platform_dirs value"
                        )));
                    }
                },
                "fallback" => opts.fallback_families.push(v.to_owned()),
                "serif" => opts.serif_families = Some(v.to_owned()),
                "sans_serif" => opts.sans_serif_families = Some(v.to_owned()),
                "cache" => opts.cache_path = Some(resolve_cfg_path(base_dir, v)),
                _ => {
                    return Err(Error::format(format!(
                        "Font config line {line_no}: unknown key '{k}'"
                    )));
                }
            }
        }
        if !saw_version {
            return Err(Error::format("Font config line 1: missing 'version = 1'"));
        }
        Self::create(&opts)
    }

    /// Return creation summary metrics.
    pub fn summary(&self) -> FontManagerSummary {
        self.summary
    }

    /// Return skip record at `index`, if any.
    pub fn skip(&self, index: usize) -> Option<&FontSkip> {
        self.skips.get(index)
    }

    /// Total number of indexed faces.
    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    /// Return metadata for face `index`.
    pub fn face(&self, index: usize) -> Result<&FontFaceInfo> {
        self.faces
            .get(index)
            .map(|f| &f.info)
            .ok_or_else(|| Error::argument("Font face index out of range"))
    }

    /// Check indexed cmap coverage without disk access (`exr_font_manager_face_covers`).
    pub fn face_covers(&self, index: usize, codepoint: u32) -> bool {
        self.faces.get(index).is_some_and(|f| f.covers(codepoint))
    }

    /// Case-insensitive family match across primary and localized family names.
    pub fn has_family(&self, family: &str) -> bool {
        let query = family.trim();
        !query.is_empty() && self.faces.iter().any(|f| family_matches(f, query))
    }

    /// Build the 6-step compacted fallback chain (`exr_font_manager_chain`).
    pub fn chain(&self, family: &str, style: u32) -> Vec<FontChainLink> {
        let mut out: Vec<FontChainLink> = Vec::new();
        let mut seen = vec![false; self.faces.len()];
        let mut covered: Vec<(u32, u32)> = Vec::new();

        let requested = split_family_list(family);
        let target = if style & FONT_STYLE_BOLD != 0 {
            700
        } else {
            400
        };
        let rank = |idx: usize| {
            let face = &self.faces[idx].info;
            let diff = face.style ^ style;
            (
                diff & FONT_STYLE_ITALIC != 0,
                diff & FONT_STYLE_BOLD != 0,
                face.weight.abs_diff(target),
                idx,
            )
        };
        let push_face = |face_idx: usize,
                         step: FontStep,
                         out: &mut Vec<FontChainLink>,
                         seen: &mut [bool],
                         covered: &mut Vec<(u32, u32)>,
                         faces: &[FaceEntry]| {
            if out.len() >= FONT_CHAIN_MAX || seen[face_idx] {
                return;
            }
            if !out.is_empty() && faces[face_idx].added_coverage(covered) == 0 {
                return;
            }
            seen[face_idx] = true;
            merge_ranges(covered, &faces[face_idx].ranges);
            out.push(FontChainLink {
                face: face_idx,
                step,
            });
        };

        let add_family_group = |fam: &str,
                                primary_step: FontStep,
                                other_style_step: Option<FontStep>,
                                out: &mut Vec<FontChainLink>,
                                seen: &mut [bool],
                                covered: &mut Vec<(u32, u32)>,
                                faces: &[FaceEntry]| {
            let mut by_style: [Option<usize>; 4] = [None; 4];
            for (idx, face) in faces.iter().enumerate() {
                if family_matches(face, fam) {
                    let slot = &mut by_style[face.info.style as usize];
                    if slot.is_none_or(|prev| rank(idx) < rank(prev)) {
                        *slot = Some(idx);
                    }
                }
            }
            let mut ordered = by_style.into_iter().flatten().collect::<Vec<_>>();
            ordered.sort_unstable_by_key(|&idx| rank(idx));
            for (pos, idx) in ordered.into_iter().enumerate() {
                let step = if pos == 0 {
                    primary_step
                } else {
                    other_style_step.unwrap_or(primary_step)
                };
                push_face(idx, step, out, seen, covered, faces);
            }
        };

        // Steps 1 & 2: requested family (expand generic serif/sans-serif without recursion).
        for req in &requested {
            if req.eq_ignore_ascii_case("serif") {
                for fam in &self.serif_families {
                    if !fam.eq_ignore_ascii_case("serif") {
                        add_family_group(
                            fam,
                            FontStep::Requested,
                            Some(FontStep::FamilyStyle),
                            &mut out,
                            &mut seen,
                            &mut covered,
                            &self.faces,
                        );
                    }
                }
            } else if req.eq_ignore_ascii_case("sans-serif") {
                for fam in &self.sans_serif_families {
                    if !fam.eq_ignore_ascii_case("sans-serif") {
                        add_family_group(
                            fam,
                            FontStep::Requested,
                            Some(FontStep::FamilyStyle),
                            &mut out,
                            &mut seen,
                            &mut covered,
                            &self.faces,
                        );
                    }
                }
            } else {
                add_family_group(
                    req,
                    FontStep::Requested,
                    Some(FontStep::FamilyStyle),
                    &mut out,
                    &mut seen,
                    &mut covered,
                    &self.faces,
                );
            }
        }
        // Step 3: configured fallback families.
        for fam in &self.fallback_families {
            add_family_group(
                fam,
                FontStep::Fallback,
                None,
                &mut out,
                &mut seen,
                &mut covered,
                &self.faces,
            );
        }
        // Step 4: serif families.
        for fam in &self.serif_families {
            if !fam.eq_ignore_ascii_case("serif") {
                add_family_group(
                    fam,
                    FontStep::Serif,
                    None,
                    &mut out,
                    &mut seen,
                    &mut covered,
                    &self.faces,
                );
            }
        }
        // Step 5: sans-serif families.
        for fam in &self.sans_serif_families {
            if !fam.eq_ignore_ascii_case("sans-serif") {
                add_family_group(
                    fam,
                    FontStep::SansSerif,
                    None,
                    &mut out,
                    &mut seen,
                    &mut covered,
                    &self.faces,
                );
            }
        }
        // Step 6: remaining discovered inventory (disabled when both serif & sans-serif lists are empty).
        if !self.serif_families.is_empty() || !self.sans_serif_families.is_empty() {
            while out.len() < FONT_CHAIN_MAX {
                let remaining = out.iter().fold(MAX_MANAGED_FONT_BYTES as u64, |n, link| {
                    n.saturating_sub(self.faces[link.face].stamp.0)
                });
                let best = self
                    .faces
                    .iter()
                    .enumerate()
                    .filter(|(idx, face)| !seen[*idx] && face.stamp.0 <= remaining)
                    .map(|(idx, face)| {
                        (
                            face.is_color,
                            face.added_coverage(&covered),
                            Reverse(rank(idx)),
                            idx,
                        )
                    })
                    .filter(|&(_, added, _, _)| added > 0)
                    .max();
                let Some((_, _, _, idx)) = best else {
                    break;
                };
                push_face(
                    idx,
                    FontStep::Discovered,
                    &mut out,
                    &mut seen,
                    &mut covered,
                    &self.faces,
                );
            }
        }
        out
    }

    /// Pick the best face able to render one Unicode scalar (`exr_font_manager_pick`).
    pub fn pick(&self, family: &str, style: u32, codepoint: u32) -> Result<FontPickResult> {
        if char::from_u32(codepoint).is_none() {
            return Err(Error::argument("Codepoint is not a valid Unicode scalar"));
        }
        let chain = self.chain(family, style);
        for (pos, link) in chain.iter().enumerate() {
            if self.faces[link.face].covers(codepoint) {
                return Ok(FontPickResult {
                    face: Some(link.face),
                    step: link.step,
                    chain_position: Some(pos),
                });
            }
        }
        Ok(FontPickResult {
            face: None,
            step: FontStep::None,
            chain_position: None,
        })
    }

    /// Materialize the fallback chain into a usable [`FontSet`] (`exr_font_manager_create_font`).
    ///
    /// Returns `(font_set, manager_face_indices)`.
    pub fn create_font(&self, family: &str, style: u32) -> Result<(FontSet, Vec<usize>)> {
        let chain = self.chain(family, style);
        let mut inputs = Vec::new();
        let mut map = Vec::new();
        let mut file_cache: HashMap<String, Arc<Vec<u8>>> = HashMap::new();
        let mut total = 0usize;
        let mut automatic = 0;
        for link in chain {
            let entry = &self.faces[link.face];
            let info = &entry.info;
            if fs::metadata(&info.path)
                .ok()
                .is_none_or(|meta| file_stamp(&meta) != entry.stamp)
            {
                continue;
            }
            let bytes = if let Some(b) = file_cache.get(&info.path) {
                Arc::clone(b)
            } else {
                let Ok(raw) = read_file_limited(&info.path, MAX_MANAGED_FONT_BYTES as u64) else {
                    continue;
                };
                let arc = Arc::new(raw);
                file_cache.insert(info.path.clone(), Arc::clone(&arc));
                arc
            };
            if bytes.len() > MAX_MANAGED_FONT_BYTES.saturating_sub(total)
                || bytes.len() as u64 != entry.stamp.0
                || FontRef::from_index(bytes.as_slice(), info.face_index).is_err()
            {
                continue;
            }
            total += bytes.len();
            inputs.push(FontInput {
                data: bytes,
                face_index: info.face_index,
            });
            map.push(link.face);
            automatic += usize::from(link.step == FontStep::Discovered);
        }
        if inputs.is_empty() {
            return Err(Error::new(
                Status::Font,
                "No chain face could be loaded from disk",
            ));
        }
        let mut font = FontSet::create_managed(&inputs)?;
        font.set_managed_order(automatic);
        Ok((font, map))
    }
}

fn resolve_cfg_path(base: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

fn split_family_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(|part| part.trim().trim_matches(|c| c == '\'' || c == '"'))
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

fn folded_family(name: &str) -> String {
    icu_casemap::CaseMapper::new()
        .fold_string(name)
        .into_owned()
}

fn family_matches(entry: &FaceEntry, query: &str) -> bool {
    let q = folded_family(query);
    folded_family(&entry.info.family) == q
        || entry
            .localized_families
            .iter()
            .any(|lf| folded_family(lf) == q)
}

fn is_font_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "ttf" | "otf" | "ttc" | "otc"
            )
        })
}

fn collect_font_files(
    dir: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
    skips: &mut Vec<FontSkip>,
) -> Result<()> {
    if depth > MAX_SCAN_DEPTH {
        return Ok(());
    }
    let entries = fs::read_dir(dir)
        .map_err(|e| Error::io(format!("Cannot read font directory {}: {e}", dir.display())))?;
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                skips.push(FontSkip {
                    path: dir.to_string_lossy().into_owned(),
                    reason: FontSkipReason::Io,
                    detail: e.to_string(),
                });
                continue;
            }
        };
        let path = entry.path();
        if path.is_dir() {
            collect_font_files(&path, depth + 1, out, skips)?;
        } else if is_font_extension(&path) {
            out.push(path);
        } else {
            skips.push(FontSkip {
                path: path.to_string_lossy().into_owned(),
                reason: FontSkipReason::NotFont,
                detail: "Unsupported font file extension".to_owned(),
            });
        }
    }
    Ok(())
}

fn index_font_bytes(
    bytes: &[u8],
    path_str: &str,
    skips: &mut Vec<FontSkip>,
) -> Result<Vec<CachedFace>> {
    let count = if bytes.len() >= 12 && &bytes[0..4] == b"ttcf" {
        let count = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        if count == 0 || count as usize > (bytes.len() - 12) / 4 {
            skips.push(FontSkip {
                path: path_str.to_owned(),
                reason: FontSkipReason::Damaged,
                detail: "Invalid font collection directory".to_owned(),
            });
            return Ok(Vec::new());
        }
        if count as usize > MAX_MANAGER_FACES {
            return Err(Error::limit("Font collection exceeds face limit"));
        }
        count
    } else {
        1
    };
    let mut out = Vec::new();
    for face_index in 0..count {
        let font_ref = match FontRef::from_index(bytes, face_index) {
            Ok(f) => f,
            Err(e) => {
                skips.push(FontSkip {
                    path: path_str.to_owned(),
                    reason: FontSkipReason::Damaged,
                    detail: e.to_string(),
                });
                continue;
            }
        };
        if font_ref.glyf().is_err()
            && font_ref.cff().is_err()
            && font_ref.cff2().is_err()
            && (font_ref.cbdt().is_err() || font_ref.cblc().is_err())
        {
            skips.push(FontSkip {
                path: path_str.to_owned(),
                reason: FontSkipReason::Unsupported,
                detail: "Face has no supported outlines or CBDT strikes".to_owned(),
            });
            continue;
        }
        let mut cps: Vec<u32> = font_ref
            .charmap()
            .mappings()
            .filter_map(|(cp, gid)| {
                (gid.to_u32() != 0 && char::from_u32(cp).is_some()).then_some(cp)
            })
            .collect();
        if cps.is_empty() {
            skips.push(FontSkip {
                path: path_str.to_owned(),
                reason: FontSkipReason::Unsupported,
                detail: "Face has no Unicode charmap".to_owned(),
            });
            continue;
        }
        cps.sort_unstable();
        cps.dedup();
        let codepoints = cps.len();
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        let mut latin_count = 0usize;
        let mut scripts = 0u32;
        for &cp in &cps {
            if let Some(last) = ranges.last_mut()
                && cp <= last.1.saturating_add(1)
            {
                last.1 = last.1.max(cp);
            } else {
                ranges.push((cp, cp));
            }
            if matches!(cp, 0x41..=0x5a | 0x61..=0x7a) {
                latin_count += 1;
            } else if matches!(
                cp,
                0x3000..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xac00..=0xd7af | 0xf900..=0xfaff | 0x20000..=0x3347f
            ) {
                scripts |= FONT_SCRIPT_CJK;
            } else if matches!(cp, 0x0370..=0x06ff | 0x0900..=0x10ff | 0x1200..=0x1fff) {
                scripts |= FONT_SCRIPT_OTHER;
            }
        }
        if latin_count >= 40 {
            scripts |= FONT_SCRIPT_LATIN;
        }
        let family = font_ref
            .localized_strings(StringId::TYPOGRAPHIC_FAMILY_NAME)
            .english_or_first()
            .or_else(|| {
                font_ref
                    .localized_strings(StringId::FAMILY_NAME)
                    .english_or_first()
            })
            .map(|s| s.to_string())
            .unwrap_or_default();
        let mut localized_families = Vec::new();
        for id in [StringId::TYPOGRAPHIC_FAMILY_NAME, StringId::FAMILY_NAME] {
            for s in font_ref.localized_strings(id) {
                let text = s.to_string();
                if !text.is_empty() && !localized_families.contains(&text) {
                    localized_families.push(text);
                }
            }
        }
        let style_name = font_ref
            .localized_strings(StringId::TYPOGRAPHIC_SUBFAMILY_NAME)
            .english_or_first()
            .or_else(|| {
                font_ref
                    .localized_strings(StringId::SUBFAMILY_NAME)
                    .english_or_first()
            })
            .map_or_else(|| "Regular".to_owned(), |s| s.to_string());
        let os2 = font_ref.os2().ok();
        let weight = os2
            .as_ref()
            .map_or(400, skrifa::raw::TableRef::us_weight_class);
        let mut style = 0u32;
        if weight >= 600
            || os2
                .as_ref()
                .is_some_and(|t| (t.fs_selection().bits() & 0x0020) != 0)
        {
            style |= FONT_STYLE_BOLD;
        }
        if os2
            .as_ref()
            .is_some_and(|t| (t.fs_selection().bits() & 0x0201) != 0)
            || style_name.to_ascii_lowercase().contains("italic")
            || style_name.to_ascii_lowercase().contains("oblique")
        {
            style |= FONT_STYLE_ITALIC;
        }
        let is_color = font_ref.colr().is_ok()
            || font_ref.cbdt().is_ok()
            || font_ref.sbix().is_ok()
            || font_ref.svg().is_ok();
        out.push(CachedFace {
            family,
            style_name,
            localized_families,
            face_index,
            style,
            weight,
            scripts,
            is_color,
            ranges,
            codepoints,
        });
    }
    Ok(out)
}

fn merge_ranges(dst: &mut Vec<(u32, u32)>, add: &[(u32, u32)]) {
    if add.is_empty() {
        return;
    }
    dst.extend_from_slice(add);
    dst.sort_unstable();
    let mut write = 0usize;
    for read in 0..dst.len() {
        if write > 0 && dst[read].0 <= dst[write - 1].1.saturating_add(1) {
            dst[write - 1].1 = dst[write - 1].1.max(dst[read].1);
        } else {
            dst[write] = dst[read];
            write += 1;
        }
    }
    dst.truncate(write);
}

fn platform_font_dirs() -> Vec<PathBuf> {
    #[cfg(not(any(unix, windows)))]
    let out = Vec::new();
    #[cfg(any(unix, windows))]
    let mut out = Vec::new();
    #[cfg(target_os = "android")]
    out.extend([
        PathBuf::from("/system/fonts"),
        PathBuf::from("/product/fonts"),
    ]);
    #[cfg(target_os = "windows")]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            out.push(
                PathBuf::from(local)
                    .join("Microsoft")
                    .join("Windows")
                    .join("Fonts"),
            );
        }
        if let Ok(windir) = std::env::var("WINDIR") {
            out.push(PathBuf::from(windir).join("Fonts"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            out.push(PathBuf::from(home).join("Library").join("Fonts"));
        }
        out.push(PathBuf::from("/Library/Fonts"));
        out.push(PathBuf::from("/System/Library/Fonts"));
    }
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            out.push(PathBuf::from(xdg).join("fonts"));
        } else if let Ok(home) = std::env::var("HOME") {
            out.push(PathBuf::from(home).join(".local/share/fonts"));
        }
        if let Ok(home) = std::env::var("HOME") {
            out.push(PathBuf::from(home).join(".fonts"));
        }
        out.push(PathBuf::from("/usr/local/share/fonts"));
        out.push(PathBuf::from("/usr/share/fonts"));
    }
    out
}

fn default_serif_families() -> Vec<String> {
    vec![
        "Georgia".to_owned(),
        "Times New Roman".to_owned(),
        "Noto Serif".to_owned(),
        "Noto Serif CJK SC".to_owned(),
        "SimSun".to_owned(),
    ]
}

fn default_sans_serif_families() -> Vec<String> {
    vec![
        "Segoe UI".to_owned(),
        "Helvetica Neue".to_owned(),
        "Noto Sans".to_owned(),
        "Noto Sans CJK SC".to_owned(),
        "Microsoft YaHei".to_owned(),
    ]
}
