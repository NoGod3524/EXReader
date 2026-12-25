// SPDX-License-Identifier: MIT

//! Structured reflow document model, atomic construction, text projection,
//! resources, metadata, headings, links, navigation/TOC, media overlays, and
//! pagination input mirroring `include/exr/document.h` and `src/document.c`.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, OnceLock};

use crate::error::{Control, Error, Format, Limits, Result, check_cancelled};
use crate::text::{
    Direction, MetadataEntry, SearchOptions, canonical_path, find_bytes_kmp, find_mapped,
    has_token, is_safe_uri, link_case_equal, parse_decimal_prefix, resolve_path,
    round_forward_utf8,
};

/// XHTML namespace expanded prefix (`URI|local`).
pub const XHTML_NS: &str = "http://www.w3.org/1999/xhtml|";
/// XML namespace expanded prefix.
pub const XML_NS: &str = "http://www.w3.org/XML/1998/namespace|";
/// EPUB OPS namespace expanded prefix.
pub const EPUB_NS: &str = "http://www.idpf.org/2007/ops|";
/// XLink namespace expanded prefix.
pub const XLINK_NS: &str = "http://www.w3.org/1999/xlink|";

/// Maximum chapters/resources/navigation entries matching C SDK ceilings.
pub const MAX_CHAPTERS: usize = 10_000;
/// Maximum resources per document.
pub const MAX_RESOURCES: usize = 10_000;
/// Maximum single embedded resource size (32 MiB).
pub const MAX_RESOURCE_BYTES: usize = 32 * 1024 * 1024;
/// Maximum attributes per DOM node.
pub const MAX_NODE_ATTRIBUTES: usize = 256;
/// Maximum DOM tree nesting depth.
pub const MAX_TREE_DEPTH: usize = 256;

/// Semantic node kinds matching `exr_node_kind` in `include/exr/document.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum NodeKind {
    /// Root document container (node 0).
    Document = 1,
    /// Direct child chapter root.
    Chapter = 2,
    /// Generic element.
    Element = 3,
    /// Raw decoded text node.
    Text = 4,
    /// Section / article / blockquote / poem container.
    Section = 5,
    /// Paragraph.
    Paragraph = 6,
    /// Heading (`h1`..`h6`).
    Heading = 7,
    /// List (`ul` / `ol` / `dl`).
    List = 8,
    /// List item (`li` / `dt` / `dd`).
    ListItem = 9,
    /// Hyperlink (`a`).
    Link = 10,
    /// Image (`img` / `image`).
    Image = 11,
    /// Table (`table`).
    Table = 12,
    /// Table row (`tr`).
    Row = 13,
    /// Table cell (`td` / `th`).
    Cell = 14,
    /// Line break (`br` / `empty-line`).
    Break = 15,
    /// Footnote / endnote (`aside` / `section` with note semantics).
    Note = 16,
}

impl NodeKind {
    /// Classify an XML/XHTML element name (`URI|local` or bare local name) into a [`NodeKind`].
    pub fn from_xml_name(name: &str) -> Self {
        let s = local_name(name);
        match s {
            "section" | "article" => Self::Section,
            "p" => Self::Paragraph,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Self::Heading,
            "ul" | "ol" | "dl" => Self::List,
            "li" | "dt" | "dd" => Self::ListItem,
            "a" => Self::Link,
            "img" | "image" => Self::Image,
            "table" => Self::Table,
            "tr" => Self::Row,
            "td" | "th" => Self::Cell,
            "br" => Self::Break,
            _ => Self::Element,
        }
    }

    /// Default XHTML element name used when serializing an unnamed node.
    pub fn fallback_tag(self) -> &'static str {
        match self {
            Self::Section => "section",
            Self::Paragraph => "p",
            Self::Heading => "h1",
            Self::List => "ul",
            Self::ListItem => "li",
            Self::Link => "a",
            Self::Image => "img",
            Self::Table => "table",
            Self::Row => "tr",
            Self::Cell => "td",
            Self::Break => "br",
            Self::Note => "aside",
            Self::Document | Self::Chapter | Self::Element | Self::Text => "div",
        }
    }
}

/// Return the local part of an expanded `URI|local` XML name.
pub fn local_name(name: &str) -> &str {
    name.rsplit_once('|').map_or(name, |(_, local)| local)
}

/// Node attribute pair (`exr_attribute`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    /// Attribute name (`URI|local` for namespaced attributes).
    pub name: String,
    /// Decoded UTF-8 attribute value.
    pub value: String,
}

impl Attribute {
    /// Create a new attribute pair.
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }
}

/// Structured DOM node matching `exr_node`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocNode {
    /// Semantic kind.
    pub kind: NodeKind,
    /// Parent node index (`None` only for node 0).
    pub parent: Option<usize>,
    /// First child node index.
    pub first_child: Option<usize>,
    /// Next sibling node index.
    pub next_sibling: Option<usize>,
    /// Owning chapter index (`None` only for node 0).
    pub chapter: Option<usize>,
    /// Start byte offset in projected `Document::text()` (`None` if unprojected/hidden).
    pub start: Option<usize>,
    /// Exclusive end byte offset in projected `Document::text()`.
    pub end: Option<usize>,
    /// Expanded XML element name (`URI|local`) or host name.
    pub name: Option<String>,
    /// Raw, uncollapsed decoded text for [`NodeKind::Text`] nodes.
    pub text: Option<String>,
    /// Node attributes in source order.
    pub attributes: Vec<Attribute>,
}

// Every index and byte offset in a parsed document fits in 32 bits. Host
// modifications outside that range simply opt the tree out of compaction.
#[derive(Clone)]
struct StoredNode {
    kind: NodeKind,
    slots: [u32; 6],
    name: Option<Box<str>>,
    text: Option<Box<str>>,
    attributes: Box<[Attribute]>,
}

impl StoredNode {
    fn fields(n: &DocNode) -> [Option<usize>; 6] {
        [
            n.parent,
            n.first_child,
            n.next_sibling,
            n.chapter,
            n.start,
            n.end,
        ]
    }
    fn pack(n: DocNode) -> Self {
        let slots = Self::fields(&n).map(|x| x.map_or(u32::MAX, |i| i as u32));
        Self {
            kind: n.kind,
            slots,
            name: n.name.map(String::into_boxed_str),
            text: n.text.map(String::into_boxed_str),
            attributes: n.attributes.into_boxed_slice(),
        }
    }
    fn expand(self) -> DocNode {
        let [parent, first_child, next_sibling, chapter, start, end] =
            self.slots.map(|x| (x != u32::MAX).then_some(x as usize));
        DocNode {
            kind: self.kind,
            parent,
            first_child,
            next_sibling,
            chapter,
            start,
            end,
            name: self.name.map(String::from),
            text: self.text.map(String::from),
            attributes: self.attributes.into_vec(),
        }
    }
}

fn attribute_payload(attrs: &[Attribute]) -> usize {
    attrs
        .iter()
        .map(|a| a.name.capacity() + a.value.capacity())
        .sum()
}

/// A mutable vector of DOM nodes. Cold snapshots can store the same fields in
/// a narrower representation until the first node access. Reading the length,
/// cloning and memory accounting all preserve the current representation.
pub struct DocumentNodes {
    expanded: OnceLock<Vec<DocNode>>,
    stored: Mutex<Option<Box<[StoredNode]>>>,
}

impl DocumentNodes {
    fn packed(nodes: Box<[StoredNode]>) -> Self {
        Self {
            expanded: OnceLock::new(),
            stored: Mutex::new(Some(nodes)),
        }
    }

    fn inspect<T>(
        &self,
        stored: impl FnOnce(&[StoredNode]) -> T,
        expanded: impl FnOnce(&Vec<DocNode>) -> T,
    ) -> T {
        if let Some(nodes) = self.expanded.get() {
            return expanded(nodes);
        }
        let state = self
            .stored
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(nodes) = state.as_deref() {
            stored(nodes)
        } else {
            expanded(
                self.expanded
                    .get()
                    .expect("tree published before releasing lock"),
            )
        }
    }
    /// Number of nodes, without expanding a cold snapshot.
    pub fn len(&self) -> usize {
        self.inspect(<[StoredNode]>::len, Vec::len)
    }
    /// Whether the document has no nodes.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Whether this tree is still in compact form.
    pub fn is_compact(&self) -> bool {
        self.expanded.get().is_none()
    }

    /// Preserve all fields and node IDs in a compact representation. Returns
    /// false if host-provided offsets cannot be represented losslessly.
    pub fn compact(&mut self) -> bool {
        let Some(nodes) = self.expanded.get() else {
            return true;
        };
        if nodes
            .iter()
            .flat_map(StoredNode::fields)
            .flatten()
            .any(|x| x >= u32::MAX as usize)
        {
            return false;
        }
        let nodes = self.expanded.take().expect("inspected above");
        *self = Self::packed(nodes.into_iter().map(StoredNode::pack).collect());
        true
    }

    /// Bytes for the NUL-terminated strings and attribute arrays of a flat
    /// node view. Counting must not expand a packed publication snapshot.
    pub fn node_payload_size(&self, attribute_size: usize) -> usize {
        let payload = |name: Option<&str>, text: Option<&str>, attrs: &[Attribute]| {
            let mut bytes = name.map_or(0, |s| s.len() + 1) + text.map_or(0, |s| s.len() + 1);
            bytes = bytes.saturating_add(attrs.len().saturating_mul(attribute_size));
            for attr in attrs {
                bytes = bytes.saturating_add(attr.name.len() + attr.value.len() + 2);
            }
            bytes
        };
        self.inspect(
            |nodes| {
                nodes
                    .iter()
                    .map(|n| payload(n.name.as_deref(), n.text.as_deref(), &n.attributes))
                    .fold(0, usize::saturating_add)
            },
            |nodes| {
                nodes
                    .iter()
                    .map(|n| payload(n.name.as_deref(), n.text.as_deref(), &n.attributes))
                    .fold(0, usize::saturating_add)
            },
        )
    }

    fn allocated_bytes(&self) -> usize {
        self.inspect(
            |nodes| {
                std::mem::size_of_val(nodes)
                    + nodes
                        .iter()
                        .map(|n| {
                            n.name.as_deref().map_or(0, str::len)
                                + n.text.as_deref().map_or(0, str::len)
                                + std::mem::size_of_val(n.attributes.as_ref())
                                + attribute_payload(&n.attributes)
                        })
                        .sum::<usize>()
            },
            |nodes| {
                nodes.capacity() * size_of::<DocNode>()
                    + nodes
                        .iter()
                        .map(|n| {
                            n.name.as_ref().map_or(0, String::capacity)
                                + n.text.as_ref().map_or(0, String::capacity)
                                + n.attributes.capacity() * size_of::<Attribute>()
                                + attribute_payload(&n.attributes)
                        })
                        .sum::<usize>()
            },
        )
    }
}

impl Deref for DocumentNodes {
    type Target = Vec<DocNode>;
    fn deref(&self) -> &Self::Target {
        if let Some(nodes) = self.expanded.get() {
            return nodes;
        }
        let mut state = self
            .stored
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.expanded.get_or_init(|| {
            state
                .take()
                .expect("unexpanded tree")
                .into_vec()
                .into_iter()
                .map(StoredNode::expand)
                .collect()
        })
    }
}
impl DerefMut for DocumentNodes {
    fn deref_mut(&mut self) -> &mut Self::Target {
        let _ = self.deref();
        self.expanded.get_mut().expect("expanded above")
    }
}
impl Default for DocumentNodes {
    fn default() -> Self {
        Vec::new().into()
    }
}
impl From<Vec<DocNode>> for DocumentNodes {
    fn from(nodes: Vec<DocNode>) -> Self {
        Self {
            expanded: OnceLock::from(nodes),
            stored: Mutex::new(None),
        }
    }
}
impl Clone for DocumentNodes {
    fn clone(&self) -> Self {
        self.inspect(
            |nodes| Self::packed(nodes.into()),
            |nodes| nodes.clone().into(),
        )
    }
}
impl std::fmt::Debug for DocumentNodes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.deref().fmt(f)
    }
}
impl<'a> IntoIterator for &'a DocumentNodes {
    type Item = &'a DocNode;
    type IntoIter = std::slice::Iter<'a, DocNode>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
impl<'a> IntoIterator for &'a mut DocumentNodes {
    type Item = &'a mut DocNode;
    type IntoIter = std::slice::IterMut<'a, DocNode>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}
impl IntoIterator for DocumentNodes {
    type Item = DocNode;
    type IntoIter = std::vec::IntoIter<DocNode>;
    fn into_iter(mut self) -> Self::IntoIter {
        std::mem::take(&mut *self).into_iter()
    }
}
impl FromIterator<DocNode> for DocumentNodes {
    fn from_iter<I: IntoIterator<Item = DocNode>>(iter: I) -> Self {
        iter.into_iter().collect::<Vec<_>>().into()
    }
}

impl DocNode {
    /// Look up an attribute by exact name (`URI|local` for namespaced attributes).
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.value.as_str())
    }

    /// Set or replace an attribute value in place.
    pub fn set_attribute(&mut self, name: &str, value: impl Into<String>) -> Result<()> {
        let value = value.into();
        if let Some(attr) = self.attributes.iter_mut().find(|a| a.name == name) {
            attr.value = value;
            return Ok(());
        }
        if self.attributes.len() >= MAX_NODE_ATTRIBUTES {
            return Err(Error::limit("More than 256 node attributes"));
        }
        self.attributes.push(Attribute {
            name: name.to_owned(),
            value,
        });
        Ok(())
    }

    /// Return the XHTML tag name used by projection/layout rules (`exr_html_tag`).
    pub fn html_tag(&self, format: Format) -> &str {
        let Some(name) = self.name.as_deref() else {
            return "";
        };
        if format == Format::Custom {
            name.strip_prefix(XHTML_NS).unwrap_or("")
        } else {
            local_name(name)
        }
    }
}

/// Projected paragraph or heading block (`exr_block`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextBlock {
    /// Start UTF-8 byte offset in `Document::text()`.
    pub start: usize,
    /// Exclusive end UTF-8 byte offset in `Document::text()`.
    pub end: usize,
    /// Zero for body paragraphs; `1..=6` for headings.
    pub heading: u8,
}

/// Document chapter entry (`exr_chapter`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chapter {
    /// Chapter identifier (may be empty).
    pub id: String,
    /// Canonical relative virtual path.
    pub path: String,
    /// Node index of the [`NodeKind::Chapter`] root.
    pub root: usize,
    /// Backing resource index, if any.
    pub resource: Option<usize>,
    /// Whether the chapter belongs to the spine reading order.
    pub in_spine: bool,
    /// Whether the spine item is linear reading content.
    pub linear: bool,
}

/// Backing provider for lazily read archive resources (e.g. EPUB ZIP members).
pub trait ResourceLoader: Send + Sync {
    /// Load raw bytes for the resource at `path` within the configured limit.
    fn load_resource(&self, path: &str, max_bytes: usize) -> Result<Vec<u8>>;
}

/// Backing provider for lazily loaded publication parts (e.g. EPUB chapters).
pub trait PartLoader: Send + Sync {
    /// Load and parse one publication part by index with optional cancellation.
    fn load_part(&self, part: usize, control: Option<&Control<'_>>) -> Result<Document>;
}

/// Embedded or archive-backed resource entry (`exr_resource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resource {
    /// Manifest/resource identifier.
    pub id: String,
    /// Canonical relative virtual path.
    pub path: String,
    /// MIME media type.
    pub media_type: String,
    /// Whitespace-separated manifest properties (e.g. `nav`, `cover-image`).
    pub properties: String,
    /// Inline decoded bytes when owned directly (metadata-only or archive-backed when `None`).
    pub data: Option<Vec<u8>>,
}

/// EPUB 3 Fixed Layout spread placement (`exr_spread_side`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SpreadSide {
    /// Alternating placement.
    #[default]
    Auto = 0,
    /// Left page of a spread.
    Left = 1,
    /// Right page of a spread.
    Right = 2,
    /// Centered single-page spread.
    Center = 3,
}

/// EPUB 3 Fixed Layout rendition metadata for one chapter (`exr_rendition`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rendition {
    /// True when `pre-paginated`.
    pub fixed: bool,
    /// Declared spread placement.
    pub spread: SpreadSide,
    /// Viewport width in CSS pixels (0 when absent).
    pub viewport_width: f32,
    /// Viewport height in CSS pixels (0 when absent).
    pub viewport_height: f32,
}

/// Parse HTML/EPUB viewport content `"width=W, height=H"` (`exr_viewport_parse`).
pub fn parse_viewport(content: &str) -> Option<(f32, f32)> {
    let mut w = 0.0f64;
    let mut h = 0.0f64;
    let mut rest = content;
    while !rest.is_empty() {
        rest = rest.trim_start_matches([' ', ',', ';', '\t', '\n', '\r']);
        if rest.is_empty() {
            break;
        }
        let key_end = rest.find(['=', ',', ';', ' ']).unwrap_or(rest.len());
        let key = &rest[..key_end];
        rest = rest[key_end..].trim_start_matches(' ');
        if let Some(after_eq) = rest.strip_prefix('=') {
            rest = after_eq.trim_start_matches(' ');
            if let Some((val, consumed)) = parse_decimal_prefix(rest)
                && val.is_finite()
            {
                if key == "width" {
                    w = val;
                } else if key == "height" {
                    h = val;
                }
                rest = &rest[consumed..];
            }
        }
        if let Some(next_sep) = rest.find([',', ';']) {
            rest = &rest[next_sep + 1..];
        } else {
            break;
        }
    }
    let wf = w as f32;
    let hf = h as f32;
    if (1.0..=16_384.0).contains(&wf) && (1.0..=16_384.0).contains(&hf) {
        Some((wf, hf))
    } else {
        None
    }
}

/// Media element kind (`exr_media_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum MediaKind {
    /// `<audio>` or audio-typed embedded media.
    Audio = 1,
    /// `<video>` or video-typed embedded media.
    Video = 2,
    /// Other embedded object/plugin media.
    Embedded = 3,
}

/// Resolution state of an embedded media element (`exr_media_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum MediaState {
    /// Local resource present with a recognized audio/video type.
    Available = 0,
    /// Local reference absent from the container.
    Missing = 1,
    /// Legacy/plugin or non-media MIME type.
    Unsupported = 2,
    /// Remote URI outside the book (never fetched).
    Remote = 3,
    /// No `src`/`data` or `<source>` candidate.
    NoSource = 4,
}

/// `autoplay` attribute present.
pub const MEDIA_AUTOPLAY: u32 = 1;
/// `loop` attribute present.
pub const MEDIA_LOOP: u32 = 2;
/// `controls` attribute present.
pub const MEDIA_CONTROLS: u32 = 4;
/// `muted` attribute present.
pub const MEDIA_MUTED: u32 = 8;
/// `hidden` attribute present (no placeholder emitted).
pub const MEDIA_HIDDEN: u32 = 16;
/// Inside cover context.
pub const MEDIA_COVER: u32 = 32;
/// Background audio (`autoplay` + `loop` without `controls`).
pub const MEDIA_BACKGROUND: u32 = 64;
/// MP3 duration estimated from constant bitrate.
pub const MEDIA_DURATION_ESTIMATED: u32 = 128;

/// Recognized embedded media entry (`exr_media_item`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaItem {
    /// Audio, video, or generic embedded object.
    pub kind: MediaKind,
    /// Availability state.
    pub state: MediaState,
    /// Bitmask of `MEDIA_*` flags.
    pub flags: u32,
    /// Node index of the media element.
    pub element: usize,
    /// Node index of the synthesized placeholder text node, if shown.
    pub placeholder: Option<usize>,
    /// Local element name.
    pub tag: String,
    /// Chosen reference attribute as written.
    pub src: String,
    /// Resolved container path, when local and valid.
    pub path: Option<String>,
    /// Manifest or declared MIME type.
    pub media_type: String,
    /// Resolved video poster path, if any.
    pub poster: Option<String>,
    /// Duration in milliseconds from container header (`-1` when unknown).
    pub duration_ms: i64,
    /// Number of candidate references considered (`src` + `<source>`/`<param>`).
    pub source_count: usize,
    /// Visible placeholder label text.
    pub label: String,
}

/// Flattened navigation entry (`exr_navigation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocNavigation {
    /// Parent navigation entry index (`None` for roots).
    pub parent: Option<usize>,
    /// Resolved chapter/part index (`None` if unresolved/ambiguous).
    pub part: Option<usize>,
    /// Decoded label text.
    pub label: String,
    /// Raw href relative to `base`.
    pub href: String,
    /// Base resource path.
    pub base: String,
    /// Navigation role (e.g. `toc`, `page-list`, `landmarks`, `nav-list`).
    pub role: String,
    /// Optional NCX `playOrder`.
    pub play_order: Option<usize>,
}

/// Source of a table-of-contents entry (`exr_toc_source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TocSource {
    /// Host-provided navigation.
    Host,
    /// EPUB 3 `nav` XHTML.
    Nav,
    /// EPUB 2 / MOBI / KF8 NCX.
    Ncx,
    /// Recovered from document headings or chapter-title lines.
    Recovered,
}

/// Internal document target (`exr_target`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Chapter/part index (`None` when missing/ambiguous).
    pub part: Option<usize>,
    /// Decoded fragment ID without leading `#`.
    pub fragment: String,
    /// Part-local normalized UTF-8 byte offset for recovered entries.
    pub offset: Option<usize>,
}

/// Hierarchical table-of-contents entry (`exr_toc_entry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TocEntry {
    /// Display title.
    pub title: String,
    /// One-based nesting level.
    pub level: usize,
    /// Target chapter/fragment/offset.
    pub target: Target,
    /// Origin of this entry.
    pub source: TocSource,
    /// NCX `playOrder`, if present and valid.
    pub play_order: Option<usize>,
}

/// Link target resolution status (`exr_link_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkState {
    /// Target part and anchor were found.
    Found,
    /// Target part exists, but fragment anchor was absent.
    AnchorMissing,
    /// Target part does not exist or is ambiguous.
    PartMissing,
}

/// Resolved destination inside a document (`exr_location`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    /// Chapter/part index (`None` if [`LinkState::PartMissing`]).
    pub part: Option<usize>,
    /// Normalized UTF-8 byte offset (`None` if [`LinkState::PartMissing`]).
    pub offset: Option<usize>,
    /// Resolution state.
    pub state: LinkState,
}

/// Extracted link summary for CLI and host inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkInfo {
    /// Owning chapter index.
    pub chapter: usize,
    /// Node index of the link element.
    pub node: usize,
    /// Raw `href` attribute value.
    pub href: String,
    /// Visible link text, if projected.
    pub text: String,
    /// Link `role` attribute, if present (e.g. `doc-noteref`, `doc-backlink`).
    pub role: Option<String>,
    /// Resolved internal resource index, if local.
    pub resource: Option<usize>,
    /// Resolved internal target node index, if found.
    pub target_node: Option<usize>,
    /// True when `href` is an allowed external URI (`https://`, `http://`, `mailto:`).
    pub external: bool,
    /// True when `href` is unsafe or malformed.
    pub invalid: bool,
}

/// Document heading summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadingEntry {
    /// DOM node index.
    pub node: usize,
    /// Heading level (`1..=6`).
    pub level: u8,
    /// Projected heading text.
    pub title: String,
    /// Owning chapter index.
    pub chapter: usize,
    /// Start byte offset in projected text.
    pub start: usize,
    /// Exclusive end byte offset in projected text.
    pub end: usize,
}

/// One synchronized text/audio clip from an EPUB 3 SMIL Media Overlay (`exr_overlay_clip`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayClip {
    /// SMIL `<par>` id (empty when absent).
    pub par_id: String,
    /// Resolved container path of the referenced XHTML text file.
    pub text_path: String,
    /// Decoded fragment id (empty when absent).
    pub fragment: String,
    /// Chapter/part index matching `text_path`.
    pub text_part: Option<usize>,
    /// Start byte offset in projected text of the fragment element.
    pub text_start: Option<usize>,
    /// Exclusive end byte offset in projected text.
    pub text_end: Option<usize>,
    /// Resolved container path of the audio clip.
    pub audio_path: String,
    /// Start timestamp in milliseconds.
    pub clip_begin_ms: i64,
    /// End timestamp in milliseconds (`-1` when absent).
    pub clip_end_ms: i64,
    /// Whether `audio_path` exists in the document resources.
    pub audio_present: bool,
}

/// Parsed EPUB 3 SMIL Media Overlay for one chapter (`exr_media_overlay`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaOverlay {
    /// Chapter index owning this overlay.
    pub chapter: usize,
    /// Resolved container path of the SMIL file.
    pub smil_path: String,
    /// OPF `media:duration` in milliseconds (`-1` when absent).
    pub duration_ms: i64,
    /// OPF `media:active-class`.
    pub active_class: String,
    /// OPF `media:playback-active-class`.
    pub playback_active_class: String,
    /// Synchronized clips in document order.
    pub clips: Vec<OverlayClip>,
    /// Number of clips whose audio file is absent from the container.
    pub missing_audio: usize,
    /// Number of clips whose text fragment could not be resolved.
    pub unresolved_text: usize,
}

/// Span metadata carried into the next-batch reflow layout/pagination engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaginationSpan {
    /// Source DOM node index.
    pub node: usize,
    /// Semantic kind of the span's element.
    pub kind: NodeKind,
    /// Start byte offset in projected `Document::text()`.
    pub start: usize,
    /// Exclusive end byte offset in projected `Document::text()`.
    pub end: usize,
    /// Inline `style` attribute if present.
    pub style: Option<String>,
    /// `href` attribute for link spans.
    pub href: Option<String>,
    /// `src` attribute for image spans.
    pub src: Option<String>,
}

/// Block item prepared for the next-batch reflow layout/pagination engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaginationBlock {
    /// Owning chapter index.
    pub chapter: usize,
    /// Start byte offset in projected `Document::text()`.
    pub start: usize,
    /// Exclusive end byte offset in projected `Document::text()`.
    pub end: usize,
    /// Heading level (`0` for body, `1..=6` for headings).
    pub heading: u8,
    /// Projected text slice for this block.
    pub text: String,
    /// Inline and semantic spans overlapping this block.
    pub spans: Vec<PaginationSpan>,
}

/// Self-contained pagination input snapshot for downstream reflow layout.
#[derive(Debug, Clone, PartialEq)]
pub struct PaginationInput {
    /// Document title.
    pub title: String,
    /// Primary publication language tag.
    pub language: Option<String>,
    /// Effective physical page progression (`Ltr` or `Rtl`).
    pub page_progression: Direction,
    /// Ordered linear spine chapter indices.
    pub spine_chapters: Vec<usize>,
    /// Projected blocks in reading order.
    pub blocks: Vec<PaginationBlock>,
    /// Per-chapter rendition metadata aligned with `Document::chapters()`.
    pub renditions: Vec<Rendition>,
    /// Total projected UTF-8 text length.
    pub text_bytes: usize,
    /// Number of declared resources available for CSS/image/font resolution.
    pub resource_count: usize,
}

/// Input specification for one node in [`Document::create`] (`exr_node_input`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeInput {
    /// Node kind.
    pub kind: NodeKind,
    /// Preorder ancestor index (`None` only for node 0).
    pub parent: Option<usize>,
    /// Optional expanded XML or host element name.
    pub name: Option<String>,
    /// Decoded text payload (required for [`NodeKind::Text`], forbidden otherwise).
    pub text: Option<String>,
    /// Node attributes.
    pub attributes: Vec<Attribute>,
}

/// Input specification for one chapter in [`Document::create`] (`exr_chapter_input`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterInput {
    /// Optional unique chapter ID.
    pub id: String,
    /// Canonical relative virtual path.
    pub path: String,
    /// Index of the [`NodeKind::Chapter`] node in `DocumentInput::nodes`.
    pub root: usize,
    /// False keeps an auxiliary chapter addressable by links without entering reading order.
    pub in_reading_order: bool,
}

/// Input specification for one resource in [`Document::create`] (`exr_resource_input`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceInput {
    /// Optional unique resource ID.
    pub id: String,
    /// Canonical relative virtual path.
    pub path: String,
    /// MIME media type.
    pub media_type: String,
    /// Whitespace-separated properties.
    pub properties: String,
    /// Optional encoded payload (`None` declares metadata only).
    pub data: Option<Vec<u8>>,
}

/// Atomic construction input mirroring `exr_document_input`.
#[derive(Debug, Clone, Default)]
pub struct DocumentInput {
    /// Optional document title.
    pub title: String,
    /// Preorder node array starting with [`NodeKind::Document`].
    pub nodes: Vec<NodeInput>,
    /// Chapter directory referencing direct children of node 0.
    pub chapters: Vec<ChapterInput>,
    /// Embedded or metadata-only resources.
    pub resources: Vec<ResourceInput>,
}

/// Native Rust structured reflow document mirroring `exr_document`.
pub struct Document {
    /// Origin format.
    pub format: Format,
    /// Document title.
    pub title: String,
    /// Optional publication language tag (fallback for page progression and SSML).
    pub language: Option<String>,
    /// Explicit OPF spine progression (`Auto` infers from `language`).
    pub page_progression: Direction,
    /// Normalized projected UTF-8 text.
    pub text: String,
    /// Projected paragraph/heading blocks.
    pub blocks: Vec<TextBlock>,
    /// Full structured DOM tree in node order.
    pub nodes: DocumentNodes,
    /// Chapter directory (spine + optional auxiliary chapters).
    pub chapters: Vec<Chapter>,
    /// Resource directory.
    pub resources: Vec<Resource>,
    /// Document-level metadata entries (Dublin Core, EXTH, DOCX core, etc.).
    pub metadata: Vec<MetadataEntry>,
    /// Recognized embedded media entries (EPUB).
    pub media: Vec<MediaItem>,
    /// Parsed navigation entries (EPUB nav/NCX, MOBI/KF8 INDX/guide, FB2 headings).
    pub navigation: Vec<DocNavigation>,
    /// Deferred navigation parse error for eager EPUB snapshots.
    pub navigation_error: Option<String>,
    /// Whether an NCX resource was declared (`has_ncx`).
    pub has_ncx: bool,
    /// Resource index of the declared NCX resource, if present.
    pub ncx_resource: Option<usize>,
    /// Optional EPUB 3 rendition metadata indexed by chapter.
    pub renditions: Vec<Rendition>,
    /// Whether `rendition:spread none` was declared.
    pub spread_none: bool,
    /// Parsed EPUB 3 SMIL media overlays.
    pub media_overlays: Vec<MediaOverlay>,
    /// Deferred media-overlay parse error for eager EPUB snapshots.
    pub media_overlay_error: Option<String>,
    /// Optional retained OPF package DOM tree for full EPUB CFI routing/creation.
    pub package_doc: Option<Box<Document>>,
    /// Optional lazy archive backing for EPUB resources.
    resource_loader: Option<Arc<dyn ResourceLoader>>,
    /// Optional lazy part loader for package-directory documents.
    part_loader: Option<Arc<dyn PartLoader>>,
    /// Optional raw source archive bytes (for EPUB validation or round-trip checks).
    archive_bytes: Option<Arc<Vec<u8>>>,
    /// Cached last child index while constructing the tree.
    last_children: Vec<Option<usize>>,
}

impl std::fmt::Debug for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Document")
            .field("format", &self.format)
            .field("title", &self.title)
            .field("language", &self.language)
            .field("text_len", &self.text.len())
            .field("blocks", &self.blocks.len())
            .field("nodes", &self.nodes.len())
            .field("chapters", &self.chapters.len())
            .field("resources", &self.resources.len())
            .field("navigation", &self.navigation.len())
            .finish_non_exhaustive()
    }
}

impl Document {
    /// Create a new empty document for incremental decoding.
    pub fn new_empty(format: Format) -> Self {
        Self {
            format,
            title: String::new(),
            language: None,
            page_progression: Direction::Auto,
            text: String::new(),
            blocks: Vec::new(),
            nodes: DocumentNodes::default(),
            chapters: Vec::new(),
            resources: Vec::new(),
            metadata: Vec::new(),
            media: Vec::new(),
            navigation: Vec::new(),
            navigation_error: None,
            has_ncx: false,
            ncx_resource: None,
            renditions: Vec::new(),
            spread_none: false,
            media_overlays: Vec::new(),
            media_overlay_error: None,
            package_doc: None,
            resource_loader: None,
            part_loader: None,
            archive_bytes: None,
            last_children: Vec::new(),
        }
    }

    /// Construct a validated custom structured document (`exr_document_create`).
    pub fn create(input: &DocumentInput) -> Result<Self> {
        if input.nodes.len() > Limits::MAX_NODES
            || input.chapters.len() > MAX_CHAPTERS
            || input.resources.len() > MAX_RESOURCES
        {
            return Err(Error::limit(
                "Construction node/chapter/resource limit exceeded",
            ));
        }
        if input.nodes.len() < 2 || input.chapters.is_empty() {
            return Err(Error::argument(
                "Construction requires a document tree and chapters",
            ));
        }

        let mut doc = Self::new_empty(Format::Custom);
        let mut model_bytes = 0usize;
        let check_model_str = |s: &str, bytes: &mut usize| -> Result<()> {
            if s.contains('\0') {
                return Err(Error::encoding("Construction strings must not contain NUL"));
            }
            let add = s.len().saturating_add(1);
            if add > Limits::MAX_TEXT.saturating_sub(*bytes) {
                return Err(Error::limit("Constructed model strings exceed 64 MiB"));
            }
            *bytes += add;
            Ok(())
        };

        check_model_str(&input.title, &mut model_bytes)?;
        doc.title.clone_from(&input.title);

        let mut total_res_bytes = 0usize;
        let mut res_ids = BTreeSet::new();
        let mut res_paths = BTreeMap::new();
        for (idx, r) in input.resources.iter().enumerate() {
            if r.path.is_empty() || !canonical_path(&r.path) {
                return Err(Error::argument(
                    "Resource path must be canonical and relative",
                ));
            }
            check_model_str(&r.id, &mut model_bytes)?;
            check_model_str(&r.path, &mut model_bytes)?;
            check_model_str(&r.media_type, &mut model_bytes)?;
            check_model_str(&r.properties, &mut model_bytes)?;
            if !r.id.is_empty() && !res_ids.insert(r.id.as_str()) {
                return Err(Error::argument("Duplicate resource ID"));
            }
            if res_paths.insert(r.path.as_str(), idx).is_some() {
                return Err(Error::argument("Duplicate resource path"));
            }
            if let Some(data) = &r.data {
                if data.len() > MAX_RESOURCE_BYTES
                    || data.len() > (Limits::MAX_INPUT as usize).saturating_sub(total_res_bytes)
                {
                    return Err(Error::limit(
                        "Resource exceeds 32 MiB or total resources exceed 128 MiB",
                    ));
                }
                total_res_bytes += data.len();
            }
            doc.resources.push(Resource {
                id: r.id.clone(),
                path: r.path.clone(),
                media_type: r.media_type.clone(),
                properties: r.properties.clone(),
                data: r.data.clone(),
            });
        }

        let mut chapter_map = vec![None; input.nodes.len()];
        let mut ch_paths = BTreeSet::new();
        let mut ch_ids = BTreeSet::new();
        for (ch_idx, ch) in input.chapters.iter().enumerate() {
            if ch.path.is_empty() || !canonical_path(&ch.path) {
                return Err(Error::argument(
                    "Chapter path must be canonical and relative",
                ));
            }
            if ch.root == 0
                || ch.root >= input.nodes.len()
                || chapter_map[ch.root].is_some()
                || input.nodes[ch.root].kind != NodeKind::Chapter
                || input.nodes[ch.root].parent != Some(0)
            {
                return Err(Error::argument("Invalid or repeated chapter root/path"));
            }
            check_model_str(&ch.id, &mut model_bytes)?;
            check_model_str(&ch.path, &mut model_bytes)?;
            if !ch_paths.insert(ch.path.as_str()) {
                return Err(Error::argument("Duplicate chapter path"));
            }
            if !ch.id.is_empty() && !ch_ids.insert(ch.id.as_str()) {
                return Err(Error::argument("Duplicate chapter ID"));
            }
            chapter_map[ch.root] = Some(ch_idx);
            let res_idx = res_paths.get(ch.path.as_str()).copied();
            doc.chapters.push(Chapter {
                id: ch.id.clone(),
                path: ch.path.clone(),
                root: ch.root,
                resource: res_idx,
                in_spine: ch.in_reading_order,
                linear: ch.in_reading_order,
            });
        }

        let mut stack: Vec<usize> = Vec::new();
        for (i, node_in) in input.nodes.iter().enumerate() {
            let text_ok = if node_in.kind == NodeKind::Text {
                node_in.text.is_some()
            } else {
                node_in.text.is_none()
            };
            if !text_ok {
                return Err(Error::argument("Invalid node kind or text payload"));
            }
            let chapter = if i == 0 {
                if node_in.kind != NodeKind::Document || node_in.parent.is_some() {
                    return Err(Error::argument("Node zero must be the document root"));
                }
                None
            } else {
                let Some(parent) = node_in.parent else {
                    return Err(Error::argument("Non-root node requires parent"));
                };
                if parent >= i || node_in.kind == NodeKind::Document {
                    return Err(Error::argument("Parent must precede its child"));
                }
                while stack.last().is_some_and(|&top| top != parent) {
                    stack.pop();
                }
                if stack.is_empty() {
                    return Err(Error::argument("Node array must use preorder"));
                }
                if stack.len() >= MAX_TREE_DEPTH {
                    return Err(Error::limit("Constructed tree exceeds depth 256"));
                }
                if matches!(
                    doc.nodes[parent].kind,
                    NodeKind::Text | NodeKind::Break | NodeKind::Image
                ) {
                    return Err(Error::argument(
                        "Text, break and image nodes cannot have children",
                    ));
                }
                if parent == 0 {
                    let Some(ch_idx) = chapter_map[i] else {
                        return Err(Error::argument("Every root child must be a listed chapter"));
                    };
                    if node_in.kind != NodeKind::Chapter {
                        return Err(Error::argument("Every root child must be a listed chapter"));
                    }
                    Some(ch_idx)
                } else {
                    if node_in.kind == NodeKind::Chapter {
                        return Err(Error::argument("Chapters must be root children"));
                    }
                    doc.nodes[parent].chapter
                }
            };

            if node_in.attributes.len() > MAX_NODE_ATTRIBUTES {
                return Err(Error::limit("More than 256 node attributes"));
            }
            let mut attr_names = BTreeSet::new();
            for attr in &node_in.attributes {
                if attr.name.is_empty() {
                    return Err(Error::argument("Attributes require a name and value"));
                }
                check_model_str(&attr.name, &mut model_bytes)?;
                check_model_str(&attr.value, &mut model_bytes)?;
                if !attr_names.insert(attr.name.as_str()) {
                    return Err(Error::argument("Duplicate attribute name"));
                }
            }
            if let Some(name) = &node_in.name {
                check_model_str(name, &mut model_bytes)?;
            }
            if let Some(text) = &node_in.text {
                check_model_str(text, &mut model_bytes)?;
            }

            let idx = doc.push_node(
                node_in.parent,
                chapter,
                node_in.kind,
                node_in.name.clone(),
                node_in.text.clone(),
            )?;
            doc.nodes[idx].attributes.clone_from(&node_in.attributes);
            stack.push(idx);
        }

        doc.finish_projection()?;
        Ok(doc)
    }

    /// Append a node to the DOM tree and link it under `parent`.
    pub fn push_node(
        &mut self,
        parent: Option<usize>,
        chapter: Option<usize>,
        kind: NodeKind,
        name: Option<String>,
        text: Option<String>,
    ) -> Result<usize> {
        let index = self.nodes.len();
        if index >= Limits::MAX_NODES {
            return Err(Error::limit("Document node limit exceeded"));
        }
        if parent.is_some_and(|p| p >= index) {
            return Err(Error::argument("Invalid parent node"));
        }
        if self.last_children.len() != index {
            self.last_children = vec![None; index];
            for (child, n) in self.nodes.iter().enumerate() {
                if let Some(p) = n.parent
                    && let Some(slot) = self.last_children.get_mut(p)
                {
                    *slot = Some(child);
                }
            }
        }
        self.nodes.push(DocNode {
            kind,
            parent,
            first_child: None,
            next_sibling: None,
            chapter,
            start: None,
            end: None,
            name,
            text,
            attributes: Vec::new(),
        });
        self.last_children.push(None);
        if let Some(p) = parent {
            if let Some(prev) = self.last_children[p] {
                self.nodes[prev].next_sibling = Some(index);
            } else {
                self.nodes[p].first_child = Some(index);
            }
            self.last_children[p] = Some(index);
        }
        Ok(index)
    }

    /// Append a trimmed block directly (used by TXT/HTML linear decoders).
    pub fn add_block(&mut self, text: &str, heading: u8) -> Result<()> {
        let trimmed = text.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r'));
        if trimmed.is_empty() {
            return Ok(());
        }
        if self.blocks.len() >= Limits::MAX_ITEMS {
            return Err(Error::limit("Document block limit exceeded"));
        }
        let sep = usize::from(!self.text.is_empty());
        if trimmed.len() + sep > Limits::MAX_TEXT.saturating_sub(self.text.len()) {
            return Err(Error::limit("Decoded text exceeds 64 MiB limit"));
        }
        if sep != 0 {
            self.text.push('\n');
        }
        let start = self.text.len();
        self.text.push_str(trimmed);
        let end = self.text.len();
        self.blocks.push(TextBlock {
            start,
            end,
            heading,
        });
        Ok(())
    }

    /// Attach a lazy archive resource loader (used by EPUB).
    pub fn set_resource_loader(&mut self, loader: Arc<dyn ResourceLoader>) {
        self.resource_loader = Some(loader);
    }

    /// Attach a lazy publication part loader (used by indexed EPUB directories).
    pub fn set_part_loader(&mut self, loader: Arc<dyn PartLoader>) {
        self.part_loader = Some(loader);
    }

    /// Clone the lazy archive resource loader, if present.
    pub fn resource_loader(&self) -> Option<Arc<dyn ResourceLoader>> {
        self.resource_loader.clone()
    }

    /// Attach retained raw archive bytes.
    pub fn set_archive_bytes(&mut self, bytes: Arc<Vec<u8>>) {
        self.archive_bytes = Some(bytes);
    }

    /// Return retained raw archive bytes, if any.
    pub fn archive_bytes(&self) -> Option<&[u8]> {
        self.archive_bytes.as_deref().map(Vec::as_slice)
    }

    /// Check whether `node` is an engine-synthesized media placeholder text node.
    pub fn is_media_placeholder(&self, node: usize) -> bool {
        if self.media.is_empty() || node >= self.nodes.len() {
            return false;
        }
        let Some(parent) = self.nodes[node].parent else {
            return false;
        };
        self.media_placeholder_of(parent) == Some(node)
    }

    /// Return the placeholder text node index for a media element, if visible.
    pub fn media_placeholder_of(&self, element: usize) -> Option<usize> {
        self.media
            .binary_search_by_key(&element, |m| m.element)
            .ok()
            .and_then(|idx| self.media[idx].placeholder)
    }

    /// Project the DOM tree (or wrap flat blocks) into normalized `text`, `blocks`, and node ranges.
    pub fn finish_projection(&mut self) -> Result<()> {
        if !self.nodes.is_empty() {
            self.text.clear();
            self.blocks.clear();
            for node in &mut self.nodes {
                node.start = None;
                node.end = None;
            }
            let mut proj = Projection {
                text: String::new(),
                blocks: Vec::new(),
                current_block: None,
                pending_space: false,
                previous: '\0',
            };
            let chapter_roots: Vec<usize> = self
                .chapters
                .iter()
                .filter(|c| c.in_spine && c.linear)
                .map(|c| c.root)
                .collect();
            for root in chapter_roots {
                project_node(self, &mut proj, root, 0)?;
            }
            let total = proj.text.len();
            self.text = proj.text;
            self.blocks = proj.blocks;
            self.nodes[0].start = Some(0);
            self.nodes[0].end = Some(total);
        } else if !self.blocks.is_empty() {
            let root = self.push_node(None, None, NodeKind::Document, None, None)?;
            let ch_root = self.push_node(Some(root), Some(0), NodeKind::Chapter, None, None)?;
            let total = self.text.len();
            self.nodes[root].start = Some(0);
            self.nodes[root].end = Some(total);
            self.nodes[ch_root].start = Some(0);
            self.nodes[ch_root].end = Some(total);
            self.chapters.push(Chapter {
                id: String::new(),
                path: String::new(),
                root: ch_root,
                resource: None,
                in_spine: true,
                linear: true,
            });
            let blocks = self.blocks.clone();
            for b in blocks {
                let (kind, name) = if b.heading > 0 {
                    (NodeKind::Heading, format!("h{}", b.heading))
                } else {
                    (NodeKind::Paragraph, "p".to_owned())
                };
                let blk = self.push_node(Some(ch_root), Some(0), kind, Some(name), None)?;
                let slice = self.text[b.start..b.end].to_owned();
                let txt = self.push_node(Some(blk), Some(0), NodeKind::Text, None, Some(slice))?;
                self.nodes[blk].start = Some(b.start);
                self.nodes[blk].end = Some(b.end);
                self.nodes[txt].start = Some(b.start);
                self.nodes[txt].end = Some(b.end);
            }
        }
        self.last_children.clear();
        self.last_children.shrink_to_fit();
        self.nodes.shrink_to_fit();
        self.blocks.shrink_to_fit();
        self.text.shrink_to_fit();
        Ok(())
    }

    /// Document format identifier.
    pub fn format(&self) -> Format {
        self.format
    }

    /// Projected normalized UTF-8 text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Document title (empty string when absent).
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Publication language tag, if known.
    pub fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }

    /// Document-level metadata entries.
    pub fn metadata(&self) -> &[MetadataEntry] {
        &self.metadata
    }

    /// Effective physical book progression (`exr_document_page_progression`).
    pub fn page_progression(&self) -> Direction {
        const RTL_SUBTAGS: [&str; 9] = ["ar", "he", "iw", "fa", "ur", "yi", "ps", "sd", "dv"];
        if self.page_progression != Direction::Auto {
            return self.page_progression;
        }
        if let Some(lang) = self.language.as_deref() {
            let primary = lang.split('-').next().unwrap_or("");
            if RTL_SUBTAGS.iter().any(|&t| primary.eq_ignore_ascii_case(t)) {
                return Direction::Rtl;
            }
        }
        Direction::Ltr
    }

    /// Projected text blocks.
    pub fn blocks(&self) -> &[TextBlock] {
        &self.blocks
    }

    /// Full DOM node array.
    pub fn nodes(&self) -> &[DocNode] {
        &self.nodes
    }

    /// Chapter directory.
    pub fn chapters(&self) -> &[Chapter] {
        &self.chapters
    }

    /// Resource directory.
    pub fn resources(&self) -> &[Resource] {
        &self.resources
    }

    /// Recognized embedded media entries.
    pub fn media(&self) -> &[MediaItem] {
        &self.media
    }

    /// Declared rendition info for `chapter`, if the package declared rendition metadata.
    pub fn rendition(&self, chapter: usize) -> Option<Rendition> {
        self.renditions.get(chapter).copied()
    }

    /// Whether `rendition:spread none` was set on the EPUB package.
    pub fn spread_none(&self) -> bool {
        self.spread_none
    }

    /// Parsed EPUB 3 SMIL media overlays.
    pub fn media_overlays(&self) -> &[MediaOverlay] {
        &self.media_overlays
    }

    /// Raw navigation entries (nav/NCX/INDX/guide/etc.).
    pub fn navigation(&self) -> &[DocNavigation] {
        &self.navigation
    }

    /// Return authored navigation or the deferred parse error, if any.
    pub fn try_navigation(&self) -> Result<&[DocNavigation]> {
        if let Some(message) = &self.navigation_error {
            return Err(Error::format(message.clone()));
        }
        Ok(&self.navigation)
    }

    /// Return parsed media overlays or the deferred parse error, if any.
    pub fn try_media_overlays(&self) -> Result<&[MediaOverlay]> {
        if let Some(message) = &self.media_overlay_error {
            return Err(Error::format(message.clone()));
        }
        Ok(&self.media_overlays)
    }

    /// Read raw encoded bytes for `resource` (bounded by 32 MiB).
    pub fn resource_bytes(&self, resource: usize) -> Result<Vec<u8>> {
        let entry = self
            .resources
            .get(resource)
            .ok_or_else(|| Error::argument("Invalid resource index"))?;
        if let Some(data) = &entry.data {
            return Ok(data.clone());
        }
        if let Some(loader) = &self.resource_loader {
            return loader.load_resource(&entry.path, MAX_RESOURCE_BYTES);
        }
        Err(Error::format("Resource has no encoded bytes"))
    }

    /// Allocated capacity of the snapshot, including owned DOMs, strings and
    /// resources. Shared source bytes and the resource loader are external.
    pub fn memory_size(&self) -> usize {
        let opt = |s: &Option<String>| s.as_ref().map_or(0, String::capacity);
        let mut total = size_of::<Self>()
            + self.text.capacity()
            + self.title.capacity()
            + opt(&self.language)
            + self.blocks.capacity() * size_of::<TextBlock>()
            + self.nodes.allocated_bytes()
            + self.last_children.capacity() * size_of::<Option<usize>>()
            + self.chapters.capacity() * size_of::<Chapter>()
            + self.resources.capacity() * size_of::<Resource>()
            + self.renditions.capacity() * size_of::<Rendition>()
            + self.metadata.capacity() * size_of::<MetadataEntry>()
            + self.media.capacity() * size_of::<MediaItem>()
            + self.navigation.capacity() * size_of::<DocNavigation>()
            + opt(&self.navigation_error)
            + self.media_overlays.capacity() * size_of::<MediaOverlay>()
            + opt(&self.media_overlay_error)
            + self.package_doc.as_deref().map_or(0, Self::memory_size);
        for ch in &self.chapters {
            total += ch.id.capacity() + ch.path.capacity();
        }
        for res in &self.resources {
            total += res.id.capacity()
                + res.path.capacity()
                + res.properties.capacity()
                + res.media_type.capacity()
                + res.data.as_ref().map_or(0, Vec::capacity);
        }
        for entry in &self.metadata {
            total += entry.key.capacity() + entry.value.capacity();
        }
        for m in &self.media {
            total += m.tag.capacity()
                + m.src.capacity()
                + opt(&m.path)
                + m.media_type.capacity()
                + opt(&m.poster)
                + m.label.capacity();
        }
        for n in &self.navigation {
            total += n.label.capacity() + n.href.capacity() + n.base.capacity() + n.role.capacity();
        }
        for overlay in &self.media_overlays {
            total += overlay.smil_path.capacity()
                + overlay.active_class.capacity()
                + overlay.playback_active_class.capacity()
                + overlay.clips.capacity() * size_of::<OverlayClip>();
            for clip in &overlay.clips {
                total += clip.par_id.capacity()
                    + clip.text_path.capacity()
                    + clip.fragment.capacity()
                    + clip.audio_path.capacity();
            }
        }
        total
    }

    /// Exact case-sensitive UTF-8 byte search (`exr_document_find`).
    pub fn find(&self, query: &str, from: usize) -> Result<Option<(usize, usize)>> {
        find_bytes_kmp(self.text.as_bytes(), query.as_bytes(), from, None)
    }

    /// Search projected text with optional Unicode NFKC normalization and full case folding.
    pub fn find_with_options(
        &self,
        query: &str,
        from: usize,
        options: SearchOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Option<(usize, usize)>> {
        find_mapped(&self.text, query, from, options, control)
    }

    /// Return all non-overlapping matches across projected text.
    pub fn find_all(
        &self,
        query: &str,
        from: usize,
        options: SearchOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<(usize, usize)>> {
        let mut matches = Vec::new();
        let mut cursor = from;
        while let Some((start, end)) = self.find_with_options(query, cursor, options, control)? {
            matches.push((start, end));
            if end == cursor {
                if end >= self.text.len() {
                    break;
                }
                cursor = round_forward_utf8(self.text.as_bytes(), end + 1);
            } else {
                cursor = end;
            }
            if cursor >= self.text.len() {
                break;
            }
        }
        Ok(matches)
    }

    /// Resolve a fragment ID (`id`, `xml:id`, legacy `a@name`, or `kf8-offset-N`) inside one chapter.
    pub fn locate_in_chapter(&self, chapter: usize, fragment: &str) -> Result<Location> {
        if chapter >= self.chapters.len() {
            return Err(Error::argument("Invalid chapter index"));
        }
        if fragment.len() > 2046 {
            return Err(Error::limit("Fragment exceeds 2046 bytes"));
        }
        if fragment.is_empty() {
            let start = self
                .nodes
                .get(self.chapters[chapter].root)
                .and_then(|n| n.start)
                .unwrap_or(0);
            return Ok(Location {
                part: Some(chapter),
                offset: Some(start),
                state: LinkState::Found,
            });
        }
        if let Some(path) = fragment
            .strip_prefix("epubcfi(")
            .and_then(|s| s.strip_suffix(')'))
        {
            let point = if path.contains('!') && self.package_doc.is_some() {
                let (resolved, point) = self.cfi_resolve(fragment, None)?;
                if resolved != chapter {
                    return Err(Error::argument("CFI belongs to another chapter"));
                }
                point
            } else {
                self.cfi_path_resolve(chapter, path, None)?
            };
            let offset = self.cfi_point_offset(chapter, point, None)?;
            return Ok(Location {
                part: Some(chapter),
                state: LinkState::Found,
                offset: Some(offset),
            });
        }
        if self.format == Format::Mobi
            && let Some(rest) = fragment.strip_prefix("kf8-offset-")
        {
            if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Error::format("KF8_POSITION: invalid source offset"));
            }
            let wanted: usize = rest
                .parse()
                .map_err(|_| Error::format("KF8_POSITION: invalid source offset"))?;
            let mut best: Option<(usize, usize)> = None;
            for node in &self.nodes {
                if node.chapter != Some(chapter) {
                    continue;
                }
                if let (Some(val), Some(start)) =
                    (node.attribute("data-exr-kf8-offset"), node.start)
                    && let Ok(off) = val.parse::<usize>()
                    && off <= wanted
                    && best.is_none_or(|(_, b)| off >= b)
                {
                    best = Some((start, off));
                }
            }
            return Ok(match best {
                Some((offset, _)) => Location {
                    part: Some(chapter),
                    offset: Some(offset),
                    state: LinkState::Found,
                },
                None => Location {
                    part: Some(chapter),
                    offset: None,
                    state: LinkState::AnchorMissing,
                },
            });
        }
        let xml_id_key = format!("{XML_NS}id");
        for pass in 0..2 {
            let mut matches = 0usize;
            let mut found_idx = None;
            for (i, node) in self.nodes.iter().enumerate() {
                if node.chapter != Some(chapter) {
                    continue;
                }
                let legacy_name = if node.html_tag(self.format) == "a" {
                    node.attribute("name")
                } else {
                    None
                };
                let ids = [
                    node.attribute("id"),
                    node.attribute(&xml_id_key),
                    legacy_name,
                ];
                let hit = ids.into_iter().flatten().any(|cand| {
                    if pass == 0 {
                        cand == fragment
                    } else {
                        link_case_equal(cand, fragment)
                    }
                });
                if hit {
                    found_idx = Some(i);
                    matches += 1;
                    if pass == 0 {
                        break;
                    }
                }
            }
            if matches == 1
                && let Some(idx) = found_idx
            {
                let mut offset = self.nodes[idx].start.unwrap_or_else(|| {
                    self.nodes[idx + 1..]
                        .iter()
                        .find(|n| n.chapter == Some(chapter) && n.start.is_some())
                        .and_then(|n| n.start)
                        .unwrap_or(self.text.len())
                });
                let bytes = self.text.as_bytes();
                while offset < bytes.len() && matches!(bytes[offset], b' ' | b'\t' | b'\n' | b'\r')
                {
                    offset += 1;
                }
                return Ok(Location {
                    part: Some(chapter),
                    offset: Some(offset),
                    state: LinkState::Found,
                });
            }
            if matches > 1 {
                break;
            }
        }
        Ok(Location {
            part: Some(chapter),
            offset: Some(self.nodes[self.chapters[chapter].root].start.unwrap_or(0)),
            state: LinkState::AnchorMissing,
        })
    }

    /// Resolve a fragment inside chapter 0 (`exr_document_locate` for single-part snapshots).
    pub fn locate(&self, fragment: &str) -> Result<Location> {
        if self.chapters.len() != 1 {
            return Err(Error::argument(
                "Link location requires a single-part snapshot",
            ));
        }
        self.locate_in_chapter(0, fragment)
    }

    /// Resolve a local chapter-relative URI to `(resource_index, node_index)` (`exr_document_resolve`).
    pub fn resolve(&self, chapter: usize, uri: &str) -> Result<(Option<usize>, Option<usize>)> {
        let ch = self
            .chapters
            .get(chapter)
            .ok_or_else(|| Error::argument("Invalid link chapter"))?;
        let path = resolve_path(&ch.path, uri)
            .ok_or_else(|| Error::argument("URI is external or invalid"))?;
        let hash_fragment = match uri.split_once('#') {
            Some((_, frag)) => Some(
                crate::text::uri_decode(frag)
                    .ok_or_else(|| Error::argument("URI is external or invalid"))?,
            ),
            None => None,
        };
        let resource = self.resources.iter().position(|r| r.path == path);
        let Some(target_ch) = self.chapters.iter().position(|c| c.path == path) else {
            return Ok((resource, None));
        };
        let Some(frag) = hash_fragment.filter(|f| !f.is_empty()) else {
            return Ok((resource, Some(self.chapters[target_ch].root)));
        };
        let xml_id_key = format!("{XML_NS}id");
        let mut cursor = self.chapters[target_ch].root;
        while cursor < self.nodes.len() && self.nodes[cursor].chapter == Some(target_ch) {
            let node = &self.nodes[cursor];
            let id = node.attribute("id").or_else(|| node.attribute(&xml_id_key));
            if id == Some(frag.as_str()) {
                return Ok((resource, Some(cursor)));
            }
            cursor += 1;
        }
        Ok((resource, None))
    }

    /// Collect all headings (`h1`..`h6`) in projected document order.
    pub fn headings(&self) -> Vec<HeadingEntry> {
        let mut out = Vec::new();
        for (idx, node) in self.nodes.iter().enumerate() {
            if node.kind != NodeKind::Heading {
                continue;
            }
            let (Some(start), Some(end), Some(chapter)) = (node.start, node.end, node.chapter)
            else {
                continue;
            };
            if end <= start || end > self.text.len() {
                continue;
            }
            let tag = node.html_tag(self.format);
            let level = parse_heading_level(tag);
            out.push(HeadingEntry {
                node: idx,
                level,
                title: self.text[start..end].to_owned(),
                chapter,
                start,
                end,
            });
        }
        out
    }

    /// Collect all hyperlinks in the document along with resolution info.
    pub fn links(&self) -> Vec<LinkInfo> {
        let mut out = Vec::new();
        for (idx, node) in self.nodes.iter().enumerate() {
            if node.kind != NodeKind::Link {
                continue;
            }
            let Some(href) = node.attribute("href") else {
                continue;
            };
            let chapter = node.chapter.unwrap_or(0);
            let text = match (node.start, node.end) {
                (Some(s), Some(e)) if s < e && e <= self.text.len() => self.text[s..e].to_owned(),
                _ => String::new(),
            };
            let (resource, target_node, external, invalid) = if is_safe_uri(href) {
                (None, None, true, false)
            } else if href.contains(':') || href.starts_with("//") {
                (None, None, false, true)
            } else if let Ok((res, target)) = self.resolve(chapter, href) {
                (res, target, false, false)
            } else {
                (None, None, false, true)
            };
            out.push(LinkInfo {
                chapter,
                node: idx,
                href: href.to_owned(),
                text,
                role: node.attribute("role").map(str::to_owned),
                resource,
                target_node,
                external,
                invalid,
            });
        }
        out
    }

    /// Build the effective table of contents following EXReader priority:
    /// authored `nav`/`toc` -> NCX `navMap` -> body recovery (Chinese chapter titles or `h1`..`h6`).
    pub fn toc(&self) -> Vec<TocEntry> {
        self.toc_with_navigation(&self.navigation)
    }

    /// Build the effective table of contents from an explicit navigation list,
    /// falling back to NCX/body recovery when no usable linked TOC is present.
    pub fn toc_with_navigation(&self, navigation: &[DocNavigation]) -> Vec<TocEntry> {
        if self.part_loader.is_some()
            && let Ok(entries) = self.toc_with_navigation_controlled(navigation, None)
        {
            return entries;
        }
        let (entries, usable) = self.authored_toc(navigation);
        if usable {
            return entries;
        }
        let recovered = self.recover_toc();
        if recovered.is_empty() {
            entries
        } else {
            recovered
        }
    }

    /// Build the effective table of contents from an explicit navigation list
    /// with cooperative cancellation and strict entry limits.
    ///
    /// Authored entries win when at least one non-license link exists.
    /// Otherwise, reading-order parts are scanned for Chinese chapter-title
    /// lines before falling back to `h1`..`h6` headings. When a lazy
    /// [`PartLoader`] is attached, parts are loaded one at a time and split
    /// image-only separator anchors are followed into their continuation part.
    pub fn toc_with_navigation_controlled(
        &self,
        navigation: &[DocNavigation],
        control: Option<&Control<'_>>,
    ) -> Result<Vec<TocEntry>> {
        check_cancelled(control)?;
        let (mut entries, usable) = self.authored_toc(navigation);
        if !usable {
            let recovered = if let Some(loader) = &self.part_loader {
                self.recover_toc_parts(loader.as_ref(), control)?
            } else {
                self.recover_toc()
            };
            if !recovered.is_empty() {
                entries = recovered;
            }
        }
        if entries.len() > MAX_CHAPTERS {
            return Err(Error::limit("TOC exceeds 10000 entries"));
        }
        if let Some(loader) = &self.part_loader {
            self.follow_toc_continuations(&mut entries, loader.as_ref(), control)?;
        }
        Ok(entries)
    }

    fn in_reading_order(&self, part: usize) -> bool {
        self.chapters
            .get(part)
            .is_some_and(|c| c.in_spine && c.linear)
    }

    fn recover_toc_parts(
        &self,
        loader: &dyn PartLoader,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<TocEntry>> {
        let mut titles = Vec::new();
        let mut headings = Vec::new();
        for part in (0..self.chapters.len()).filter(|&p| self.in_reading_order(p)) {
            let doc = loader.load_part(part, control)?;
            doc.recover_toc_titles(part, &mut titles);
            if titles.len() > MAX_CHAPTERS {
                return Err(Error::limit("TOC exceeds 10000 entries"));
            }
            if titles.is_empty() && headings.len() <= MAX_CHAPTERS {
                doc.recover_toc_headings(part, &mut headings);
            }
        }
        Ok(if titles.is_empty() { headings } else { titles })
    }

    /// Some split EPUBs link chapters to an image-only separator and repeat the
    /// anchor in the next part, above the title. Move only those verified
    /// entries; ordinary href resolution keeps the linked resource.
    fn follow_toc_continuations(
        &self,
        toc: &mut [TocEntry],
        loader: &dyn PartLoader,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let mut separators: BTreeMap<usize, Option<Document>> = BTreeMap::new();
        for entry in toc {
            let target = &mut entry.target;
            let Some(part) = target.part else { continue };
            if target.offset.is_some()
                || target.fragment.is_empty()
                || !self.in_reading_order(part)
                || !self.in_reading_order(part + 1)
            {
                continue;
            }
            let separator = match separators.entry(part) {
                std::collections::btree_map::Entry::Occupied(slot) => slot.into_mut(),
                std::collections::btree_map::Entry::Vacant(slot) => {
                    match loader.load_part(part, control) {
                        Ok(doc) => slot.insert(doc.text().is_empty().then_some(doc)),
                        Err(err)
                            if matches!(
                                err.status,
                                crate::error::Status::Cancelled
                                    | crate::error::Status::Io
                                    | crate::error::Status::Limit
                            ) =>
                        {
                            return Err(err);
                        }
                        Err(_) => slot.insert(None),
                    }
                }
            };
            let Some(separator) = separator else { continue };
            if separator.locate(&target.fragment)?.state != LinkState::Found {
                continue;
            }
            let next = match loader.load_part(part + 1, control) {
                Ok(doc) => doc,
                Err(err)
                    if matches!(
                        err.status,
                        crate::error::Status::Cancelled
                            | crate::error::Status::Io
                            | crate::error::Status::Limit
                    ) =>
                {
                    return Err(err);
                }
                Err(_) => continue,
            };
            let there = next.locate(&target.fragment)?;
            if there.state == LinkState::Found
                && next
                    .blocks()
                    .iter()
                    .any(|b| b.heading > 0 && Some(b.start) >= there.offset)
            {
                target.part = Some(part + 1);
            }
        }
        Ok(())
    }

    /// Convert authored navigation to TOC entries. The flag is `false` when no
    /// entry links to content other than a license, so recovery should be tried.
    pub fn authored_toc(&self, navigation: &[DocNavigation]) -> (Vec<TocEntry>, bool) {
        let mut entries = Vec::new();
        let mut linked = 0usize;
        let mut only_license = true;
        let mut ncx_base = ("", false);
        for (i, nav) in navigation.iter().enumerate() {
            if !has_token(Some(&nav.role), "toc") {
                continue;
            }
            if nav.base != ncx_base.0 {
                ncx_base = (&nav.base, self.is_ncx_path(&nav.base));
            }
            let mut level = 1usize;
            let mut parent = nav.parent;
            let mut child = i;
            while let Some(p) = parent {
                if p >= child {
                    break;
                }
                child = p;
                let Some(entry) = navigation.get(p) else {
                    break;
                };
                if has_token(Some(&entry.role), "toc") {
                    level += 1;
                }
                parent = entry.parent;
            }
            let target = if nav.href.is_empty() {
                Target {
                    part: nav.part,
                    fragment: String::new(),
                    offset: None,
                }
            } else {
                linked += 1;
                if !is_license_label(&nav.label) {
                    only_license = false;
                }
                self.resolve_nav_target(&nav.base, &nav.href)
            };
            let source = if nav.play_order.is_some() || ncx_base.1 {
                TocSource::Ncx
            } else if nav.base.is_empty() && self.format == Format::Custom {
                TocSource::Host
            } else {
                TocSource::Nav
            };
            entries.push(TocEntry {
                title: nav.label.clone(),
                level,
                target,
                source,
                play_order: nav.play_order,
            });
        }
        (entries, linked > 0 && !only_license)
    }

    /// An NCX may use any manifest name, so prefer its declared role and type.
    fn is_ncx_path(&self, path: &str) -> bool {
        path.to_ascii_lowercase().ends_with(".ncx")
            || self.resources.iter().enumerate().any(|(i, r)| {
                r.path == path
                    && (self.ncx_resource == Some(i) || r.media_type == "application/x-dtbncx+xml")
            })
    }

    fn resolve_nav_target(&self, base: &str, href: &str) -> Target {
        let fragment = href
            .split_once('#')
            .map_or(Some(String::new()), |(_, f)| crate::text::uri_decode(f));
        // External and malformed references stay in the TOC as unresolved targets.
        let (Some(path), Some(fragment)) = (resolve_path(base, href), fragment) else {
            return Target {
                part: None,
                fragment: String::new(),
                offset: None,
            };
        };
        let part = self.find_unique_chapter(&path);
        Target {
            part,
            fragment,
            offset: None,
        }
    }

    fn find_unique_chapter(&self, path: &str) -> Option<usize> {
        for pass in 0..2 {
            let mut matched = None;
            let mut count = 0usize;
            for (i, ch) in self.chapters.iter().enumerate() {
                let eq = if pass == 0 {
                    ch.path == path
                } else {
                    link_case_equal(&ch.path, path)
                };
                if eq {
                    matched = Some(i);
                    count += 1;
                }
            }
            if count > 0 {
                return (count == 1).then_some(matched).flatten();
            }
        }
        None
    }

    fn recover_toc(&self) -> Vec<TocEntry> {
        let mut out = Vec::new();
        self.recover_toc_titles(0, &mut out);
        if out.is_empty() {
            self.recover_toc_headings(0, &mut out);
        }
        out
    }

    /// Append standalone Chinese chapter-title lines (`第` + numeral + `回/章/卷/节/節`).
    ///
    /// Reported parts are `first_part` plus the local chapter index, so that
    /// part snapshots of one publication can share `out`. A title repeated at
    /// the start of the next part keeps only the later position.
    pub fn recover_toc_titles(&self, first_part: usize, out: &mut Vec<TocEntry>) {
        for (idx, node) in self.nodes.iter().enumerate() {
            if node.kind != NodeKind::Text {
                continue;
            }
            let (Some(start), Some(end), Some(ch)) = (node.start, node.end, node.chapter) else {
                continue;
            };
            if !self
                .chapters
                .get(ch)
                .is_some_and(|c| c.in_spine && c.linear)
            {
                continue;
            }
            let Some(raw) = node.text.as_deref() else {
                continue;
            };
            if self.is_excluded_for_toc_recovery(idx) {
                continue;
            }
            let part = first_part + ch;
            let mut cursor = start;
            let mut line_start = 0usize;
            for line in raw.split('\n') {
                let rest = &raw[line_start..];
                line_start += line.len() + 1;
                if let Some((marker_start, marker_len)) = chinese_chapter_marker(line)
                    && line.len() - marker_start <= 512
                {
                    let key = &line[marker_start..marker_start + marker_len];
                    let Some(slice) = self.text.get(cursor..end.min(self.text.len())) else {
                        break;
                    };
                    // Compare past the line end: prose may mention the same title first.
                    if let Some(rel) =
                        find_matching_heading_context(slice, key, &rest[marker_start..])
                    {
                        let offset = cursor + rel;
                        cursor = offset + key.len();
                        let title = collapse_toc_title(&line[marker_start..]);
                        if let Some(last) = out.last_mut()
                            && last.target.part.is_some_and(|p| p + 1 == part)
                            && last.title == title
                        {
                            last.target.part = Some(part);
                            last.target.offset = Some(offset);
                        } else {
                            out.push(TocEntry {
                                title,
                                level: 1,
                                target: Target {
                                    part: Some(part),
                                    fragment: String::new(),
                                    offset: Some(offset),
                                },
                                source: TocSource::Recovered,
                                play_order: None,
                            });
                        }
                    }
                }
            }
        }
    }

    /// Append `h1`..`h6` headings of at most 512 bytes, except license notices.
    /// Parts are numbered as in [`Self::recover_toc_titles`].
    pub fn recover_toc_headings(&self, first_part: usize, out: &mut Vec<TocEntry>) {
        for h in self.headings() {
            if !self
                .chapters
                .get(h.chapter)
                .is_some_and(|c| c.in_spine && c.linear)
            {
                continue;
            }
            if h.end - h.start > 512
                || is_license_label(&h.title)
                || h.title.contains("Project Gutenberg")
            {
                continue;
            }
            out.push(TocEntry {
                title: h.title,
                level: usize::from(h.level),
                target: Target {
                    part: Some(first_part + h.chapter),
                    fragment: String::new(),
                    offset: Some(h.start),
                },
                source: TocSource::Recovered,
                play_order: None,
            });
        }
    }

    fn is_excluded_for_toc_recovery(&self, node_idx: usize) -> bool {
        let mut parent = self.nodes[node_idx].parent;
        let mut in_body = false;
        while let Some(p) = parent {
            let a = &self.nodes[p];
            let tag = a.html_tag(self.format);
            if tag == "body" {
                in_body = true;
            }
            if a.kind == NodeKind::Link
                || a.attribute("hidden").is_some()
                || matches!(tag, "nav" | "head" | "footer")
            {
                return true;
            }
            parent = a.parent;
        }
        self.format == Format::Epub && !in_body
    }

    /// Build a self-contained [`PaginationInput`] snapshot for the next-batch reflow engine.
    pub fn pagination_input(&self, control: Option<&Control<'_>>) -> Result<PaginationInput> {
        check_cancelled(control)?;
        let spine_chapters: Vec<usize> = self
            .chapters
            .iter()
            .enumerate()
            .filter_map(|(i, c)| (c.in_spine && c.linear).then_some(i))
            .collect();
        let mut blocks = Vec::with_capacity(self.blocks.len());
        let mut spans_all = Vec::new();
        for (idx, node) in self.nodes.iter().enumerate() {
            let (Some(start), Some(end)) = (node.start, node.end) else {
                continue;
            };
            if start >= end || end > self.text.len() {
                continue;
            }
            if matches!(
                node.kind,
                NodeKind::Link
                    | NodeKind::Image
                    | NodeKind::Note
                    | NodeKind::Break
                    | NodeKind::Element
                    | NodeKind::Heading
                    | NodeKind::Paragraph
                    | NodeKind::ListItem
                    | NodeKind::Cell
            ) && (node.attribute("style").is_some()
                || node.attribute("href").is_some()
                || node.attribute("src").is_some()
                || matches!(node.kind, NodeKind::Link | NodeKind::Image | NodeKind::Note))
            {
                spans_all.push((
                    node.chapter.unwrap_or(0),
                    PaginationSpan {
                        node: idx,
                        kind: node.kind,
                        start,
                        end,
                        style: node.attribute("style").map(str::to_owned),
                        href: node.attribute("href").map(str::to_owned),
                        src: node.attribute("src").map(str::to_owned),
                    },
                ));
            }
        }
        let mut span_cursor = 0usize;
        for (bi, blk) in self.blocks.iter().enumerate() {
            if bi.trailing_zeros() >= 8 {
                check_cancelled(control)?;
            }
            let chapter = self
                .chapters
                .iter()
                .position(|c| {
                    let node = &self.nodes[c.root];
                    c.in_spine
                        && c.linear
                        && matches!((node.start, node.end), (Some(cs), Some(ce)) if blk.start >= cs && blk.end <= ce)
                })
                .unwrap_or(0);
            while span_cursor < spans_all.len() && spans_all[span_cursor].1.end <= blk.start {
                span_cursor += 1;
            }
            let mut spans = Vec::new();
            let mut k = span_cursor;
            while k < spans_all.len() && spans_all[k].1.start < blk.end {
                if spans_all[k].1.end > blk.start {
                    spans.push(spans_all[k].1.clone());
                }
                k += 1;
            }
            blocks.push(PaginationBlock {
                chapter,
                start: blk.start,
                end: blk.end,
                heading: blk.heading,
                text: self.text[blk.start..blk.end].to_owned(),
                spans,
            });
        }
        let renditions = if self.renditions.len() == self.chapters.len() {
            self.renditions.clone()
        } else {
            vec![Rendition::default(); self.chapters.len()]
        };
        Ok(PaginationInput {
            title: self.title.clone(),
            language: self.language.clone(),
            page_progression: self.page_progression(),
            spine_chapters,
            blocks,
            renditions,
            text_bytes: self.text.len(),
            resource_count: self.resources.len(),
        })
    }

    /// Return the direct non-text root element inside `chapter` (for CFI).
    pub fn chapter_root_element(&self, chapter: usize) -> Result<usize> {
        let ch = self
            .chapters
            .get(chapter)
            .ok_or_else(|| Error::argument("Invalid CFI chapter"))?;
        let mut found = None;
        let mut child = self.nodes[ch.root].first_child;
        while let Some(idx) = child {
            let node = &self.nodes[idx];
            if node.kind == NodeKind::Text {
                if node.text.as_deref().is_some_and(|s| {
                    s.bytes()
                        .any(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
                }) {
                    return Err(Error::format(
                        "Invalid or unsupported chapter-local CFI path",
                    ));
                }
            } else {
                if found.is_some() {
                    return Err(Error::format(
                        "Invalid or unsupported chapter-local CFI path",
                    ));
                }
                found = Some(idx);
            }
            child = node.next_sibling;
        }
        found.ok_or_else(|| Error::format("Invalid or unsupported chapter-local CFI path"))
    }
}

/// Return `true` when `ch` counts as collapsible projection whitespace (`exr_projection_space`).
pub fn is_projection_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{3000}' | '\u{00a0}')
}

/// Return `true` when `ch` is a CJK ideograph or fullwidth punctuation (`exr_projection_cjk`).
pub fn is_projection_cjk(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x3400..=0x4dbf
            | 0x4e00..=0x9fff
            | 0xf900..=0xfaff
            | 0x20000..=0x2ee5f
            | 0x2f800..=0x2fa1f
            | 0x30000..=0x3347f
            | 0x3001..=0x303f
            | 0xfe10..=0xfe1f
            | 0xfe30..=0xfe4f
            | 0xff00..=0xffef
            | 0x2018..=0x201d
            | 0x2026
            | 0x2014
            | 0x2015
            | 0x00b7
    )
}

/// Return `true` when a node introduces a block boundary in text projection (`exr_projection_boundary`).
pub fn is_projection_boundary(kind: NodeKind, tag: &str) -> bool {
    matches!(
        kind,
        NodeKind::Chapter
            | NodeKind::Section
            | NodeKind::Paragraph
            | NodeKind::Heading
            | NodeKind::List
            | NodeKind::ListItem
            | NodeKind::Table
            | NodeKind::Row
            | NodeKind::Cell
            | NodeKind::Break
            | NodeKind::Note
    ) || matches!(tag, "div" | "blockquote" | "pre")
}

struct Projection {
    text: String,
    blocks: Vec<TextBlock>,
    current_block: Option<usize>,
    pending_space: bool,
    previous: char,
}

impl Projection {
    fn end_block(&mut self) {
        self.current_block = None;
        self.pending_space = false;
    }
}

fn project_text(
    doc: &mut Document,
    proj: &mut Projection,
    index: usize,
    heading: u8,
) -> Result<()> {
    let raw = doc.nodes[index].text.clone().unwrap_or_default();
    let mut start: Option<usize> = None;
    let is_epub_text = doc.format == Format::EpubText;

    for ch in raw.chars() {
        if ch == '\n' && is_epub_text {
            proj.end_block();
            continue;
        }
        if is_projection_space(ch) {
            if proj.current_block.is_some() {
                proj.pending_space = true;
            }
            continue;
        }
        if proj.current_block.is_none() {
            if !proj.text.is_empty() {
                if proj.text.len() >= Limits::MAX_TEXT {
                    return Err(Error::limit("Projected text exceeds limit"));
                }
                proj.text.push('\n');
            }
            if proj.blocks.len() >= Limits::MAX_ITEMS {
                return Err(Error::limit("Projected block limit exceeded"));
            }
            let pos = proj.text.len();
            proj.current_block = Some(proj.blocks.len());
            proj.blocks.push(TextBlock {
                start: pos,
                end: pos,
                heading,
            });
        }
        if start.is_none() {
            start = Some(proj.text.len());
        }
        if proj.pending_space && !(is_projection_cjk(proj.previous) && is_projection_cjk(ch)) {
            if proj.text.len() >= Limits::MAX_TEXT {
                return Err(Error::limit("Projected text exceeds limit"));
            }
            proj.text.push(' ');
        }
        proj.pending_space = false;
        if ch.len_utf8() > Limits::MAX_TEXT.saturating_sub(proj.text.len()) {
            return Err(Error::limit("Projected text exceeds limit"));
        }
        proj.text.push(ch);
        proj.previous = ch;
        if let Some(bi) = proj.current_block {
            proj.blocks[bi].end = proj.text.len();
        }
    }
    let end = proj.text.len();
    doc.nodes[index].start = Some(start.unwrap_or(end));
    doc.nodes[index].end = Some(end);
    Ok(())
}

fn project_node(
    doc: &mut Document,
    proj: &mut Projection,
    index: usize,
    mut heading: u8,
) -> Result<()> {
    let kind = doc.nodes[index].kind;
    if kind == NodeKind::Text {
        return project_text(doc, proj, index, heading);
    }
    let tag = doc.nodes[index].html_tag(doc.format).to_owned();
    let hidden = doc.nodes[index].attribute("hidden").is_some();
    if matches!(tag.as_str(), "head" | "script" | "style" | "template") || hidden {
        return Ok(());
    }
    let placeholder = doc.media_placeholder_of(index);
    if tag == "object" && placeholder.is_none() {
        return Ok(());
    }
    let boundary = is_projection_boundary(kind, &tag) || placeholder.is_some();
    if boundary {
        proj.end_block();
    }
    if kind == NodeKind::Heading {
        heading = parse_heading_level(&tag);
    }
    let mut start: Option<usize> = None;
    let mut end = 0usize;
    let mut child = doc.nodes[index].first_child;
    while let Some(c) = child {
        let next = doc.nodes[c].next_sibling;
        if placeholder.is_some() && Some(c) != placeholder {
            child = next;
            continue;
        }
        project_node(doc, proj, c, heading)?;
        if let (Some(cs), Some(ce)) = (doc.nodes[c].start, doc.nodes[c].end)
            && ce > cs
        {
            if start.is_none() {
                start = Some(cs);
            }
            end = ce;
        }
        child = next;
    }
    let cur_len = proj.text.len();
    doc.nodes[index].start = Some(start.unwrap_or(cur_len));
    doc.nodes[index].end = Some(if start.is_some() { end } else { cur_len });
    if boundary {
        proj.end_block();
    }
    Ok(())
}

fn parse_heading_level(tag: &str) -> u8 {
    let b = tag.as_bytes();
    if b.len() == 2 && b[0] == b'h' && (b'1'..=b'6').contains(&b[1]) {
        b[1] - b'0'
    } else {
        1
    }
}

fn is_license_label(s: &str) -> bool {
    s.contains("LICENSE") || s.contains("License") || s.contains("license") || s.contains("许可证")
}

fn is_chinese_chapter_numeral(ch: char) -> bool {
    matches!(
        ch,
        '0'..='9'
            | '\u{ff10}'..='\u{ff19}'
            | '零'
            | '〇'
            | '一'
            | '二'
            | '三'
            | '四'
            | '五'
            | '六'
            | '七'
            | '八'
            | '九'
            | '十'
            | '百'
            | '千'
            | '兩'
            | '两'
    )
}

fn chinese_chapter_marker(line: &str) -> Option<(usize, usize)> {
    let mut chars = line.char_indices();
    let (start, first) = chars.find(|&(_, ch)| !is_projection_space(ch))?;
    if first != '第' {
        return None;
    }
    let mut digits = 0usize;
    for (idx, ch) in chars {
        if is_chinese_chapter_numeral(ch) {
            digits += 1;
            if digits > 16 {
                return None;
            }
            continue;
        }
        if digits == 0 || !matches!(ch, '回' | '章' | '卷' | '节' | '節') {
            return None;
        }
        let end = idx + ch.len_utf8();
        if end < line.len() {
            let next_ch = line[end..].chars().next()?;
            if !is_projection_space(next_ch) {
                return None;
            }
        }
        return Some((start, end - start));
    }
    None
}

fn find_matching_heading_context(haystack: &str, key: &str, raw_line: &str) -> Option<usize> {
    let mut search_from = 0usize;
    while let Some(rel) = haystack[search_from..].find(key) {
        let abs = search_from + rel;
        let mut a = raw_line.chars().filter(|&c| !is_projection_space(c));
        let mut b = haystack[abs..].chars().filter(|&c| !is_projection_space(c));
        let mut matched = 0usize;
        let mut ok = true;
        while matched < 64 {
            match a.next() {
                None => break,
                Some(ac) => {
                    if b.next() != Some(ac) {
                        ok = false;
                        break;
                    }
                    matched += 1;
                }
            }
        }
        if ok && matched > 0 {
            return Some(abs);
        }
        search_from = abs + key.len();
    }
    None
}

fn collapse_toc_title(raw: &str) -> String {
    let mut out = String::new();
    let mut need_space = false;
    for ch in raw.chars() {
        if is_projection_space(ch) {
            if !out.is_empty() {
                need_space = true;
            }
            continue;
        }
        if need_space {
            out.push(' ');
            need_space = false;
        }
        out.push(ch);
    }
    out
}
