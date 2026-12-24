// SPDX-License-Identifier: MIT

//! OPDS 1.x (Atom) catalog parsing, OpenSearch templates, and RFC 3986 URL
//! resolution mirroring `include/exr/opds.h` and `src/opds.c`.
//!
//! Pure data operations only: no network access and no filesystem I/O.

use exreader_core::error::{Error, Result};
use roxmltree::{Document, Node, ParsingOptions};

const ATOM_NS: &str = "http://www.w3.org/2005/Atom";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const OPDS_MAX_INPUT: usize = 16 * 1024 * 1024;
const OPDS_MAX_ENTRIES: usize = 4096;
const OPDS_MAX_DEPTH: usize = 64;
const OPDS_MAX_TEXT: usize = 64 * 1024;
const OPDS_MAX_URL: usize = 8192;
const OPDS_MAX_QUERY: usize = 1024;

/// One parsed OPDS 1.x Atom entry (`exr_opds_entry`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpdsEntry {
    /// Entry title, if present.
    pub title: Option<String>,
    /// Comma-separated author names, capped at 64 KiB.
    pub author: Option<String>,
    /// Summary text, falling back to content text when summary is absent.
    pub summary: Option<String>,
    /// Cover URL (`image` preferred over `image/thumbnail`).
    pub cover_url: Option<String>,
    /// Best direct acquisition URL (`None` for navigation entries).
    pub download_url: Option<String>,
    /// Format label (`epub`, `pdf`, `mobi`, `fb2`, `cbz`, `txt`, `rtf`, `docx`, or `other`).
    pub format: Option<String>,
    /// Sub-catalog or entry feed URL.
    pub detail_url: Option<String>,
    /// Advertised download byte count (`length` attribute), `0` when absent.
    pub size: u64,
}

/// Parsed OPDS 1.x Atom feed (`exr_opds_feed`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpdsFeed {
    /// Feed title, if present.
    pub title: Option<String>,
    /// Parsed feed entries in document order.
    pub entries: Vec<OpdsEntry>,
    /// Resolved `rel="next"` pagination link.
    pub next_url: Option<String>,
    /// Resolved inline OpenSearch URL template containing `{searchTerms}`.
    pub search_template: Option<String>,
    /// Resolved `rel="search"` OpenSearch description document URL.
    pub search_description_url: Option<String>,
}

/// RFC 3986 reference resolution for absolute `http`/`https` bases (`exr_opds_resolve_url`).
pub fn resolve_url(base_url: Option<&str>, reference: &str) -> Result<String> {
    let trimmed = reference.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if trimmed.len() > OPDS_MAX_URL {
        return Err(Error::limit("URL exceeds 8 KiB"));
    }
    if has_scheme(trimmed) {
        return Ok(trimmed.to_owned());
    }
    let Some(base) = base_url else {
        return Err(Error::argument(
            "Relative URL needs an absolute http(s) base",
        ));
    };
    if !has_scheme(base) || !base.contains("://") {
        return Err(Error::argument(
            "Relative URL needs an absolute http(s) base",
        ));
    }
    let scheme_len = base.find(':').unwrap_or(0);
    let path_start = scheme_len + 3;
    let auth_end = path_start + find_any(&base[path_start..], &['/', '?', '#']);
    let base_path_end = auth_end + find_any(&base[auth_end..], &['?', '#']);
    let base_no_frag_end = base_path_end + find_any(&base[base_path_end..], &['#']);

    let mut result = if trimmed.starts_with("//") {
        format!("{}:{}", &base[..scheme_len], trimmed)
    } else if trimmed.starts_with('/') {
        format!("{}{}", &base[..auth_end], trimmed)
    } else if trimmed.starts_with('?') {
        format!("{}{}", &base[..base_path_end], trimmed)
    } else if trimmed.starts_with('#') {
        format!("{}{}", &base[..base_no_frag_end], trimmed)
    } else if trimmed.is_empty() {
        base[..base_no_frag_end].to_owned()
    } else {
        let mut dir = base_path_end;
        let base_bytes = base.as_bytes();
        while dir > auth_end && base_bytes[dir - 1] != b'/' {
            dir -= 1;
        }
        if dir == auth_end {
            format!("{}/{}", &base[..auth_end], trimmed)
        } else {
            format!("{}{}", &base[..dir], trimmed)
        }
    };

    let rel_path_pos = path_start + find_any(&result[path_start..], &['/', '?', '#']);
    if result.as_bytes().get(rel_path_pos) == Some(&b'/') {
        let cleaned = remove_dot_segments(&result[rel_path_pos..]);
        result.replace_range(rel_path_pos.., &cleaned);
    }
    Ok(result)
}

/// Expand an OpenSearch URL template (`exr_opds_search_url`).
///
/// Replaces `{searchTerms}` (or `{searchTerms?}`) with the percent-encoded UTF-8
/// `query` and replaces all other `{parameter}` tokens with the empty string.
pub fn expand_search_url(template_url: &str, query: &str) -> Result<String> {
    if query.is_empty() {
        return Err(Error::argument("Empty search query"));
    }
    if query.len() > OPDS_MAX_QUERY {
        return Err(Error::limit("Search query exceeds 1 KiB"));
    }
    let mut out = String::with_capacity(template_url.len() + query.len());
    let mut used = false;
    let mut rest = template_url;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push('{');
            rest = after;
            continue;
        };
        let raw_name = &after[..close];
        let name = raw_name.strip_suffix('?').unwrap_or(raw_name);
        if name == "searchTerms" {
            percent_encode(query.as_bytes(), &mut out);
            used = true;
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    if !used {
        return Err(Error::format("Search template has no {searchTerms}"));
    }
    Ok(out)
}

/// Parse one OPDS 1.x Atom feed (`exr_opds_parse`).
pub fn parse_opds(data: &[u8], base_url: Option<&str>) -> Result<OpdsFeed> {
    if data.len() > OPDS_MAX_INPUT {
        return Err(Error::limit("OPDS feed exceeds 16 MiB"));
    }
    let text = std::str::from_utf8(data)
        .map_err(|err| Error::format(format!("Malformed OPDS XML: {err}")))?;
    check_xml_depth(text, "OPDS nesting exceeds 64")?;
    let doc = Document::parse_with_options(
        text,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: u32::MAX,
            ..ParsingOptions::default()
        },
    )
    .map_err(|err| Error::format(format!("Malformed OPDS XML: {err}")))?;
    let root = doc.root_element();
    if !is_atom(root, "feed") {
        return Err(Error::format(
            "Not an OPDS/Atom feed (root element is not atom:feed)",
        ));
    }

    let mut feed = OpdsFeed::default();
    let root_base = apply_xml_base(root, base_url)?;
    let eff_root_base = root_base.as_deref().or(base_url);

    for child in root.children().filter(Node::is_element) {
        let child_base_owned = apply_xml_base(child, eff_root_base)?;
        let child_base = child_base_owned.as_deref().or(eff_root_base);
        if is_atom(child, "entry") {
            let entry = parse_entry(child, child_base)?;
            if let Some(entry) = entry {
                if feed.entries.len() >= OPDS_MAX_ENTRIES {
                    return Err(Error::limit("OPDS feed exceeds 4096 entries"));
                }
                feed.entries.push(entry);
            }
        } else if is_atom(child, "title") {
            if feed.title.is_none() {
                feed.title = capture_text(child);
            }
        } else if is_atom(child, "link") {
            parse_feed_link(child, child_base, &mut feed);
        }
    }
    Ok(feed)
}

/// Parse an OpenSearch description document and return its resolved Atom/OPDS
/// result URL template (`exr_opds_parse_search`).
pub fn parse_opensearch(data: &[u8], base_url: Option<&str>) -> Result<String> {
    if data.len() > OPDS_MAX_INPUT {
        return Err(Error::limit("OpenSearch description exceeds 16 MiB"));
    }
    let text = std::str::from_utf8(data)
        .map_err(|err| Error::format(format!("Malformed OpenSearch XML: {err}")))?;
    check_xml_depth(text, "OpenSearch nesting exceeds 64")?;
    let doc = Document::parse_with_options(
        text,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: u32::MAX,
            ..ParsingOptions::default()
        },
    )
    .map_err(|err| Error::format(format!("Malformed OpenSearch XML: {err}")))?;

    let mut chosen: Option<String> = None;
    let mut opds_profile = false;
    for node in doc.descendants().filter(Node::is_element) {
        if node.tag_name().name() != "Url" {
            continue;
        }
        let Some(media_type) = node.attribute("type") else {
            continue;
        };
        let Some(tmpl) = node.attribute("template") else {
            continue;
        };
        if !contains_ci(media_type, "atom+xml") {
            continue;
        }
        let is_opds = contains_ci(media_type, "opds-catalog");
        if chosen.is_none() || (!opds_profile && is_opds) {
            chosen = Some(tmpl.to_owned());
            opds_profile = is_opds;
        }
    }
    let Some(tmpl) = chosen else {
        return Err(Error::format(
            "OpenSearch description has no Atom result template",
        ));
    };
    resolve_url(base_url, &tmpl)
}

#[derive(Default)]
struct EntryWork {
    title: Option<String>,
    authors: String,
    summary: Option<String>,
    content: Option<String>,
    cover: Option<String>,
    thumb: Option<String>,
    detail: Option<String>,
    download: Option<String>,
    format: Option<String>,
    size: u64,
    rank: u8,
}

fn parse_entry(node: Node<'_, '_>, base: Option<&str>) -> Result<Option<OpdsEntry>> {
    let mut work = EntryWork::default();
    for child in node.children().filter(Node::is_element) {
        let child_base_owned = apply_xml_base(child, base)?;
        let child_base = child_base_owned.as_deref().or(base);
        if is_atom(child, "title") {
            if work.title.is_none() {
                work.title = capture_text(child);
            }
        } else if is_atom(child, "summary") {
            if work.summary.is_none() {
                work.summary = capture_text(child);
            }
        } else if is_atom(child, "content") {
            if work.content.is_none() {
                work.content = capture_text(child);
            }
        } else if is_atom(child, "link") {
            parse_entry_link(child, child_base, &mut work);
        } else if is_atom(child, "author") {
            for sub in child.children().filter(Node::is_element) {
                let _ = apply_xml_base(sub, child_base)?;
                if is_atom(sub, "name")
                    && let Some(name) = capture_text(sub)
                {
                    let sep = usize::from(!work.authors.is_empty()) * 2;
                    if work.authors.len().saturating_add(sep + name.len()) <= OPDS_MAX_TEXT {
                        if !work.authors.is_empty() {
                            work.authors.push_str(", ");
                        }
                        work.authors.push_str(&name);
                    }
                }
            }
        }
    }
    if work.title.is_none() && work.download.is_none() && work.detail.is_none() {
        return Ok(None);
    }
    Ok(Some(OpdsEntry {
        title: work.title,
        author: (!work.authors.is_empty()).then_some(work.authors),
        summary: work.summary.or(work.content),
        cover_url: work.cover.or(work.thumb),
        download_url: work.download,
        format: work.format,
        detail_url: work.detail,
        size: work.size,
    }))
}

fn parse_entry_link(node: Node<'_, '_>, base: Option<&str>, work: &mut EntryWork) {
    let Some(href) = node.attribute("href") else {
        return;
    };
    let rel = node.attribute("rel");
    let media_type = node.attribute("type");
    if let Some(rel) = rel
        && starts_with_ci(rel, "http://opds-spec.org/acquisition")
    {
        let Some((fmt, rank)) = format_of(media_type, href) else {
            return;
        };
        if work.download.is_some() && rank >= work.rank {
            return;
        }
        let Some(url) = resolve_non_data(base, href) else {
            return;
        };
        work.download = Some(url);
        work.format = Some(fmt.to_owned());
        work.rank = rank;
        work.size = node.attribute("length").map_or(0, parse_leading_u64);
    } else if matches!(
        rel,
        Some("http://opds-spec.org/image" | "x-stanza-cover-image")
    ) {
        if work.cover.is_none() {
            work.cover = resolve_non_data(base, href);
        }
    } else if matches!(
        rel,
        Some("http://opds-spec.org/image/thumbnail" | "x-stanza-cover-image-thumbnail")
    ) {
        if work.thumb.is_none() {
            work.thumb = resolve_non_data(base, href);
        }
    } else if (rel.is_none()
        || matches!(rel, Some("alternate" | "subsection"))
        || rel.is_some_and(|r| {
            starts_with_ci(r, "http://opds-spec.org/sort/")
                || starts_with_ci(r, "http://opds-spec.org/facet")
        }))
        && media_type.is_some_and(|t| contains_ci(t, "atom+xml"))
        && work.detail.is_none()
    {
        work.detail = resolve_non_data(base, href);
    }
}

fn parse_feed_link(node: Node<'_, '_>, base: Option<&str>, feed: &mut OpdsFeed) {
    let (Some(rel), Some(href)) = (node.attribute("rel"), node.attribute("href")) else {
        return;
    };
    let media_type = node.attribute("type");
    if rel == "next" {
        if feed.next_url.is_none() {
            feed.next_url = resolve_non_data(base, href);
        }
    } else if rel == "search" {
        if media_type.is_some_and(|t| contains_ci(t, "opensearchdescription")) {
            if feed.search_description_url.is_none() {
                feed.search_description_url = resolve_non_data(base, href);
            }
        } else if href.contains("{searchTerms") && feed.search_template.is_none() {
            feed.search_template = resolve_non_data(base, href);
        }
    }
}

fn apply_xml_base(node: Node<'_, '_>, current: Option<&str>) -> Result<Option<String>> {
    let Some(base) = node.attribute((XML_NS, "base")) else {
        return Ok(None);
    };
    let resolved = resolve_url(current, base).map_err(|err| {
        if err.status == exreader_core::error::Status::Argument {
            Error::format("Invalid OPDS xml:base")
        } else {
            err
        }
    })?;
    if resolved.len() > OPDS_MAX_URL {
        return Err(Error::limit("OPDS xml:base exceeds 8 KiB"));
    }
    Ok(Some(resolved))
}

fn resolve_non_data(base: Option<&str>, href: &str) -> Option<String> {
    if href.is_empty() || starts_with_ci(href, "data:") {
        return None;
    }
    resolve_url(base, href).ok()
}

fn capture_text(node: Node<'_, '_>) -> Option<String> {
    let mut buf = String::new();
    append_node_text(node, &mut buf);
    let trimmed = buf.trim_matches(|c: char| c.is_ascii_whitespace());
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn append_node_text(node: Node<'_, '_>, buf: &mut String) {
    for child in node.children() {
        if child.is_text() {
            if let Some(t) = child.text()
                && buf.len() + t.len() <= OPDS_MAX_TEXT
            {
                buf.push_str(t);
            }
        } else if child.is_element() {
            if !buf.is_empty() && !buf.ends_with('\n') && buf.len() < OPDS_MAX_TEXT {
                buf.push('\n');
            }
            append_node_text(child, buf);
        }
    }
}

fn is_atom(node: Node<'_, '_>, local: &str) -> bool {
    node.tag_name().namespace() == Some(ATOM_NS) && node.tag_name().name() == local
}

fn format_of(media_type: Option<&str>, href: &str) -> Option<(&'static str, u8)> {
    const KNOWN: &[(&str, &str, u8)] = &[
        ("epub", "epub", 0),
        ("pdf", "pdf", 1),
        ("mobipocket", "mobi", 2),
        ("x-mobi", "mobi", 2),
        ("fb2", "fb2", 3),
        ("comicbook+zip", "cbz", 4),
        ("cbz", "cbz", 4),
        ("text/plain", "txt", 5),
        ("rtf", "rtf", 6),
        ("wordprocessingml", "docx", 7),
    ];
    const EXT: &[(&str, &str, u8)] = &[
        (".epub", "epub", 0),
        (".pdf", "pdf", 1),
        (".mobi", "mobi", 2),
        (".azw3", "mobi", 2),
        (".fb2", "fb2", 3),
        (".cbz", "cbz", 4),
        (".txt", "txt", 5),
        (".rtf", "rtf", 6),
        (".docx", "docx", 7),
    ];
    if let Some(t) = media_type {
        for &(needle, name, rank) in KNOWN {
            if contains_ci(t, needle) {
                return Some((name, rank));
            }
        }
    }
    let path_len = find_any(href, &['?', '#']);
    let path = &href[..path_len];
    for &(suffix, name, rank) in EXT {
        if ends_with_ci(path, suffix) {
            return Some((name, rank));
        }
    }
    let t = media_type?;
    if contains_ci(t, "html") || contains_ci(t, "atom+xml") || contains_ci(t, "opds") {
        return None;
    }
    Some(("other", 8))
}

fn check_xml_depth(text: &str, msg: &'static str) -> Result<()> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let rest = &bytes[i..];
        if rest.starts_with(b"<!--") {
            let Some(end) = find_subslice(&rest[4..], b"-->") else {
                break;
            };
            i += 4 + end + 3;
        } else if rest.starts_with(b"<![CDATA[") {
            let Some(end) = find_subslice(&rest[9..], b"]]>") else {
                break;
            };
            i += 9 + end + 3;
        } else if rest.starts_with(b"<?") {
            let Some(end) = find_subslice(&rest[2..], b"?>") else {
                break;
            };
            i += 2 + end + 2;
        } else if rest.starts_with(b"<!") {
            // Defer DTD/declaration rejection to roxmltree (allow_dtd = false).
            return Ok(());
        } else if rest.starts_with(b"</") {
            let Some(end) = rest.iter().position(|&b| b == b'>') else {
                break;
            };
            depth = depth.saturating_sub(1);
            i += end + 1;
        } else {
            let mut j = 1usize;
            let mut quote = 0u8;
            while j < rest.len() {
                let b = rest[j];
                if quote != 0 {
                    if b == quote {
                        quote = 0;
                    }
                } else if b == b'"' || b == b'\'' {
                    quote = b;
                } else if b == b'>' {
                    break;
                }
                j += 1;
            }
            if j >= rest.len() {
                break;
            }
            let self_closing = j > 1 && rest[j - 1] == b'/';
            depth += 1;
            if depth > OPDS_MAX_DEPTH {
                return Err(Error::limit(msg));
            }
            if self_closing {
                depth -= 1;
            }
            i += j + 1;
        }
    }
    Ok(())
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn has_scheme(s: &str) -> bool {
    let bytes = s.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    for &b in &bytes[1..] {
        if b == b':' {
            return true;
        }
        if !(b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
            return false;
        }
    }
    false
}

fn find_any(s: &str, chars: &[char]) -> usize {
    s.find(|c| chars.contains(&c)).unwrap_or(s.len())
}

fn remove_dot_segments(path: &str) -> String {
    let end = find_any(path, &['?', '#']);
    let bytes = path.as_bytes();
    let mut read = 0usize;
    let mut out = Vec::with_capacity(path.len());
    while read < end {
        let rem = &bytes[read..end];
        if rem.starts_with(b"../") {
            read += 3;
        } else if rem.starts_with(b"./") {
            read += 2;
        } else if rem == b"." || rem == b".." {
            break;
        } else if rem == b"/." || rem.starts_with(b"/./") {
            read += 2;
            if read == end {
                out.push(b'/');
            }
        } else if rem == b"/.." || rem.starts_with(b"/../") {
            while let Some(&last) = out.last() {
                if last == b'/' {
                    break;
                }
                out.pop();
            }
            out.pop();
            read += 3;
            if read == end {
                out.push(b'/');
            }
        } else {
            let start = read;
            read += 1;
            while read < end && bytes[read] != b'/' {
                read += 1;
            }
            out.extend_from_slice(&bytes[start..read]);
        }
    }
    out.extend_from_slice(&bytes[end..]);
    // Input slices always split at ASCII delimiters, so UTF-8 validity holds.
    String::from_utf8(out).unwrap_or_default()
}

fn percent_encode(bytes: &[u8], out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[usize::from(b >> 4)] as char);
            out.push(HEX[usize::from(b & 0x0f)] as char);
        }
    }
}

fn parse_leading_u64(s: &str) -> u64 {
    let trimmed = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let mut val = 0u64;
    for b in trimmed.bytes() {
        if !b.is_ascii_digit() {
            break;
        }
        val = val.saturating_mul(10).saturating_add(u64::from(b - b'0'));
    }
    val
}

fn contains_ci(hay: &str, needle: &str) -> bool {
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn starts_with_ci(s: &str, prefix: &str) -> bool {
    let sb = s.as_bytes();
    let pb = prefix.as_bytes();
    sb.len() >= pb.len() && sb[..pb.len()].eq_ignore_ascii_case(pb)
}

fn ends_with_ci(s: &str, suffix: &str) -> bool {
    let sb = s.as_bytes();
    let pb = suffix.as_bytes();
    sb.len() >= pb.len() && sb[sb.len() - pb.len()..].eq_ignore_ascii_case(pb)
}
