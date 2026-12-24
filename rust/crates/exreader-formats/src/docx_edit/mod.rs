// SPDX-License-Identifier: MIT

//! Lossless OPC-backed editable DOCX model and IO bridge mirroring all 46 APIs
//! in `include/exr/edit.h`.
//!
//! # API mapping (`include/exr/edit.h`)
//!
//! | C function | Rust API |
//! | --- | --- |
//! | `exr_edit_defaults` | [`EditDocument::defaults`] |
//! | `exr_edit_doc_create` | [`EditDocument::create`] |
//! | `exr_edit_doc_free` | `Drop` on [`EditDocument`] |
//! | `exr_edit_docx_read` | [`EditDocument::read_docx`] |
//! | `exr_edit_docx_open` | [`EditDocument::open_docx`] |
//! | `exr_edit_docx_write` | [`EditDocument::write_docx`] |
//! | `exr_edit_block_count` | [`EditDocument::block_count`] |
//! | `exr_edit_block_at` | [`EditDocument::block_at`] |
//! | `exr_edit_find_block` | [`EditDocument::find_block`] |
//! | `exr_edit_sections` | [`EditDocument::sections`] |
//! | `exr_edit_parts` | [`EditDocument::parts`] |
//! | `exr_edit_header_footer_text` | [`EditDocument::header_footer_text`] |
//! | `exr_edit_set_header_footer_text` | [`EditDocument::set_header_footer_text`] |
//! | `exr_edit_header_footer_flags` | [`EditDocument::header_footer_flags`] |
//! | `exr_edit_set_header_footer_flags` | [`EditDocument::set_header_footer_flags`] |
//! | `exr_edit_memory_bytes` | [`EditDocument::memory_bytes`] |
//! | `exr_edit_insert_paragraph` | [`EditDocument::insert_paragraph`] |
//! | `exr_edit_split_paragraph` | [`EditDocument::split_paragraph`] |
//! | `exr_edit_set_paragraph_props` | [`EditDocument::set_paragraph_props`] |
//! | `exr_edit_set_run_props` | [`EditDocument::set_run_props`] |
//! | `exr_edit_set_run_text` | [`EditDocument::set_run_text`] |
//! | `exr_edit_insert_run` | [`EditDocument::insert_run`] |
//! | `exr_edit_delete_block` | [`EditDocument::delete_block`] |
//! | `exr_edit_footnote_count` | [`EditDocument::footnote_count`] |
//! | `exr_edit_footnote_at` | [`EditDocument::footnote_at`] |
//! | `exr_edit_footnote_insert` | [`EditDocument::footnote_insert`] |
//! | `exr_edit_footnote_set_text` | [`EditDocument::footnote_set_text`] |
//! | `exr_edit_footnote_delete` | [`EditDocument::footnote_delete`] |
//! | `exr_edit_table_insert_row` | [`EditDocument::table_insert_row`] |
//! | `exr_edit_table_delete_row` | [`EditDocument::table_delete_row`] |
//! | `exr_edit_table_set_cell_text` | [`EditDocument::table_set_cell_text`] |
//! | `exr_edit_table_set_width` | [`EditDocument::table_set_width`] |
//! | `exr_edit_table_cell_block_count` | [`EditDocument::table_cell_block_count`] |
//! | `exr_edit_table_cell_block_at` | [`EditDocument::table_cell_block_at`] |
//! | `exr_edit_table_cell_paragraph` | [`EditDocument::table_cell_paragraph`] |
//! | `exr_edit_table_set_column_width` | [`EditDocument::table_set_column_width`] |
//! | `exr_edit_table_set_borders` | [`EditDocument::table_set_borders`] |
//! | `exr_edit_delete_table` | [`EditDocument::delete_table`] |
//! | `exr_edit_insert_image` | [`EditDocument::insert_image`] |
//! | `exr_edit_delete_image` | [`EditDocument::delete_image`] |
//! | `exr_edit_image_position` | [`EditDocument::image_position`] |
//! | `exr_edit_begin` | [`EditDocument::begin`] |
//! | `exr_edit_commit` | [`EditDocument::commit`] |
//! | `exr_edit_rollback` | [`EditDocument::rollback`] |
//! | `exr_edit_undo` | [`EditDocument::undo`] |
//! | `exr_edit_redo` | [`EditDocument::redo`] |

mod footnote;
mod image;
mod io;
mod model;
mod table;
mod xml_util;

use std::sync::Arc;

pub use io::write_durable_file;
use model::{PackageState, TxState};

/// Nonzero document-wide monotonic edit identifier (`exr_edit_id`).
pub type EditId = u64;

/// Run property presence bit: font family (`EXR_EDIT_FONT`).
pub const EDIT_FONT: u32 = 1;
/// Run property presence bit: size in half-points (`EXR_EDIT_SIZE`).
pub const EDIT_SIZE: u32 = 2;
/// Run property presence bit: bold override (`EXR_EDIT_BOLD`).
pub const EDIT_BOLD: u32 = 4;
/// Run property presence bit: italic override (`EXR_EDIT_ITALIC`).
pub const EDIT_ITALIC: u32 = 8;
/// Run property presence bit: RGB color (`EXR_EDIT_COLOR`).
pub const EDIT_COLOR: u32 = 16;

/// Paragraph property presence bit: alignment (`EXR_EDIT_ALIGN`).
pub const EDIT_ALIGN: u32 = 1;
/// Paragraph property presence bit: indentation (`EXR_EDIT_INDENT`).
pub const EDIT_INDENT: u32 = 2;
/// Paragraph property presence bit: spacing/line rule (`EXR_EDIT_SPACING`).
pub const EDIT_SPACING: u32 = 4;
/// Paragraph property presence bit: `keepNext` (`EXR_EDIT_KEEP_NEXT`).
pub const EDIT_KEEP_NEXT: u32 = 8;
/// Paragraph property presence bit: `keepLines` (`EXR_EDIT_KEEP_LINES`).
pub const EDIT_KEEP_LINES: u32 = 16;
/// Paragraph property presence bit: `pageBreakBefore` (`EXR_EDIT_PAGE_BEFORE`).
pub const EDIT_PAGE_BEFORE: u32 = 32;
/// Paragraph property presence bit: numbering (`EXR_EDIT_NUMBERING`).
pub const EDIT_NUMBERING: u32 = 64;

/// Cell protection bit: horizontal/vertical merge (`EXR_EDIT_CELL_MERGED`).
pub const EDIT_CELL_MERGED: u32 = 1;
/// Cell protection bit: nested table (`EXR_EDIT_CELL_NESTED`).
pub const EDIT_CELL_NESTED: u32 = 2;
/// Cell protection bit: shading (`EXR_EDIT_CELL_SHADING`).
pub const EDIT_CELL_SHADING: u32 = 4;
/// Cell protection bit: opaque content or multiple blocks (`EXR_EDIT_CELL_OPAQUE`).
pub const EDIT_CELL_OPAQUE: u32 = 8;

/// Internal writer flag: cell replaced (`CELL_REPLACED`).
pub const CELL_REPLACED: u32 = 1;
/// Internal writer flag: vertical merge start (`CELL_VMERGE_START`).
pub const CELL_VMERGE_START: u32 = 2;
/// Internal writer flag: vertical merge continuation (`CELL_VMERGE_CONTINUE`).
pub const CELL_VMERGE_CONTINUE: u32 = 4;
/// Internal writer flag: cell patched in place (`CELL_PATCHED`).
pub const CELL_PATCHED: u32 = 8;

/// Direct run formatting overrides (`exr_edit_run_props`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EditRunProps {
    /// Presence bitmask (`EDIT_FONT | EDIT_SIZE | EDIT_BOLD | EDIT_ITALIC | EDIT_COLOR`).
    pub present: u32,
    /// UTF-8 font family name (`< 128` bytes).
    pub font: String,
    /// Font size in half-points (`1..=1638` when `EDIT_SIZE` is set).
    pub size_half_points: u32,
    /// RGB color `0xRRGGBB`.
    pub color_rgb: u32,
    /// Bold flag (overrides inherited style when `EDIT_BOLD` is set).
    pub bold: bool,
    /// Italic flag (overrides inherited style when `EDIT_ITALIC` is set).
    pub italic: bool,
}

/// Paragraph horizontal alignment (`exr_edit_alignment`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u32)]
pub enum EditAlignment {
    /// Left / start alignment.
    #[default]
    Left = 0,
    /// Center alignment.
    Center = 1,
    /// Right / end alignment.
    Right = 2,
    /// Justified / both alignment.
    Justify = 3,
}

/// Paragraph line spacing rule (`exr_edit_line_rule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u32)]
pub enum EditLineRule {
    /// Automatic multiple (`line` in 240ths).
    #[default]
    Auto = 0,
    /// Exact height in twips.
    Exact = 1,
    /// Minimum height in twips.
    AtLeast = 2,
}

/// Direct paragraph formatting overrides (`exr_edit_para_props`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EditParaProps {
    /// Presence bitmask (`EDIT_ALIGN ..= EDIT_NUMBERING`).
    pub present: u32,
    /// Alignment (`w:jc`).
    pub alignment: EditAlignment,
    /// Left indent in twips (`w:ind/@w:left`).
    pub indent_left: i32,
    /// Right indent in twips (`w:ind/@w:right`).
    pub indent_right: i32,
    /// First-line indent in twips (negative means hanging).
    pub indent_first_line: i32,
    /// Space before paragraph in twips.
    pub space_before: u32,
    /// Space after paragraph in twips.
    pub space_after: u32,
    /// Line spacing (twips, or 240ths for `Auto`).
    pub line: u32,
    /// Line spacing rule.
    pub line_rule: EditLineRule,
    /// Keep with next paragraph.
    pub keep_next: bool,
    /// Keep lines together.
    pub keep_lines: bool,
    /// Page break before paragraph.
    pub page_break_before: bool,
    /// Numbering ID (`0` disables numbering).
    pub numbering_id: u32,
    /// Numbering level (`0..=8`).
    pub numbering_level: u32,
}

/// Page geometry and header/footer relationship refs for a section (`exr_edit_section`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditSection {
    /// Section identifier (assigned when `0`).
    pub id: EditId,
    /// Page width in positive twips.
    pub page_width: i32,
    /// Page height in positive twips.
    pub page_height: i32,
    /// Top margin in twips.
    pub margin_top: i32,
    /// Right margin in twips.
    pub margin_right: i32,
    /// Bottom margin in twips.
    pub margin_bottom: i32,
    /// Left margin in twips.
    pub margin_left: i32,
    /// Header distance from top edge in twips.
    pub header_distance: i32,
    /// Footer distance from bottom edge in twips.
    pub footer_distance: i32,
    /// Landscape orientation flag (`w:pgSz/@w:orient`).
    pub landscape: bool,
    /// Header relationship IDs: `[default, first, even]`.
    pub header_refs: [String; 3],
    /// Footer relationship IDs: `[default, first, even]`.
    pub footer_refs: [String; 3],
}

/// Editable run discriminator (`exr_edit_run_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u32)]
pub enum EditRunKind {
    /// Plain editable UTF-8 text run.
    #[default]
    Text = 0,
    /// Complete unmodelled inline XML retained verbatim.
    OpaqueRun = 1,
    /// Atomic body footnote reference whose `text` holds the note content.
    Footnote = 2,
}

/// One inline run within a paragraph (`exr_edit_run`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EditRun {
    /// Stable nonzero run ID.
    pub id: EditId,
    /// Run kind.
    pub kind: EditRunKind,
    /// UTF-8 run text (for `Text` or `Footnote` note content).
    pub text: String,
    /// Direct run formatting properties.
    pub props: EditRunProps,
    /// Original run XML template (or complete XML for `OpaqueRun`).
    pub opaque_xml: Vec<u8>,
}

impl EditRun {
    /// Construct a new plain text run.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            id: 0,
            kind: EditRunKind::Text,
            text: text.into(),
            props: EditRunProps::default(),
            opaque_xml: Vec::new(),
        }
    }

    /// Construct a new plain text run with direct properties.
    pub fn text_with_props(text: impl Into<String>, props: EditRunProps) -> Self {
        Self {
            id: 0,
            kind: EditRunKind::Text,
            text: text.into(),
            props,
            opaque_xml: Vec::new(),
        }
    }

    /// Construct an opaque inline XML run.
    pub fn opaque(xml: impl Into<Vec<u8>>) -> Self {
        Self {
            id: 0,
            kind: EditRunKind::OpaqueRun,
            text: String::new(),
            props: EditRunProps::default(),
            opaque_xml: xml.into(),
        }
    }
}

/// Document-order footnote view (`exr_edit_footnote`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditFootnote {
    /// Footnote reference run ID.
    pub id: EditId,
    /// Owning paragraph block ID (may reside inside a table cell).
    pub paragraph_id: EditId,
    /// Index of this footnote run within the owning paragraph.
    pub run_index: usize,
    /// 1-based document-order footnote number.
    pub number: usize,
    /// Note plain text (`\n` separates paragraphs, `\t` denotes tab).
    pub text: String,
}

/// Top-level or cell block discriminator (`exr_edit_block_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u32)]
pub enum EditBlockKind {
    /// Paragraph block.
    #[default]
    Paragraph = 0,
    /// Table block.
    Table = 1,
    /// Explicit page break block.
    PageBreak = 2,
    /// Unmodelled block XML retained verbatim.
    OpaqueBlock = 3,
    /// Standalone or anchored inline image view.
    Image = 4,
}

/// Table border specification (`exr_edit_borders`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u32)]
pub enum EditBorders {
    /// No borders (`nil`).
    #[default]
    None = 0,
    /// Single border.
    Single = 1,
    /// Double border.
    Double = 2,
}

/// One cell in an [`EditRow`] (`exr_edit_cell`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EditCell {
    /// Cell ID.
    pub id: EditId,
    /// Cell child blocks (paragraphs or opaque blocks).
    pub blocks: Vec<EditBlock>,
    /// Protection flags (`EDIT_CELL_*`).
    pub unsupported: u32,
    /// Original cell XML.
    pub opaque_xml: Vec<u8>,
    /// Writer bookkeeping flags (`CELL_*`).
    pub changed: u32,
}

/// One physical row in an [`EditTable`] (`exr_edit_row`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EditRow {
    /// Row ID.
    pub id: EditId,
    /// Physical cells in this row.
    pub cells: Vec<EditCell>,
    /// Original row XML.
    pub opaque_xml: Vec<u8>,
    /// Writer bookkeeping index (`0` for newly created rows).
    pub source_index: usize,
}

/// Editable table payload (`exr_edit_table`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EditTable {
    /// Physical rows.
    pub rows: Vec<EditRow>,
    /// Logical column count (`1..=16384`).
    pub column_count: usize,
    /// Table width in twips.
    pub width_twips: i32,
    /// Border specification.
    pub borders: EditBorders,
    /// Writer bookkeeping bitmask (`1` width, `2` borders, `4` grid).
    pub changed: u32,
    /// Optional per-column grid widths in twips.
    pub column_widths: Option<Vec<i32>>,
}

/// Supported editable image format (`exr_edit_image_format`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum EditImageFormat {
    /// PNG.
    Png = 1,
    /// JPEG.
    Jpeg = 2,
    /// GIF (complete animated payload retained).
    Gif = 3,
    /// BMP.
    Bmp = 4,
}

/// Image block payload and exact EMU dimensions (`exr_edit_image`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditImage {
    /// Original encoded payload bytes (never re-encoded).
    pub data: Arc<[u8]>,
    /// Width in EMU (`12700 EMU = 1 pt`, `635 EMU = 1 twip`).
    pub width_emu: i64,
    /// Height in EMU.
    pub height_emu: i64,
    /// Detected image format.
    pub format: EditImageFormat,
    /// Owning run ID for imported inline images (`0` for standalone blocks).
    pub anchor_run_id: EditId,
    /// Original byte offset within the owning run's XML.
    pub anchor_offset: usize,
}

/// Editable document block (`exr_edit_block`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EditBlock {
    /// Block ID.
    pub id: EditId,
    /// Owning section ID (`0` selects the first section on seed).
    pub section_id: EditId,
    /// Block kind.
    pub kind: EditBlockKind,
    /// Direct paragraph properties.
    pub props: EditParaProps,
    /// Inline runs (paragraphs only).
    pub runs: Vec<EditRun>,
    /// Original block XML (paragraphs, tables, opaque blocks, or anchor drawing XML).
    pub opaque_xml: Vec<u8>,
    /// Structured table payload (for `EditBlockKind::Table`).
    pub table: Option<EditTable>,
    /// Image payload (for `EditBlockKind::Image`).
    pub image: Option<EditImage>,
}

/// Retained OPC archive part (`exr_edit_part`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditPart {
    /// Part ID.
    pub id: EditId,
    /// OPC part path (e.g. `word/media/image1.png`).
    pub name: String,
    /// Raw unmodified part bytes.
    pub data: Arc<[u8]>,
}

/// Configuration options for [`EditDocument`] (`exr_edit_options`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditOptions {
    /// Maximum undo depth (`0` disables history).
    pub undo_depth: usize,
}

impl Default for EditOptions {
    fn default() -> Self {
        Self { undo_depth: 100 }
    }
}

/// Unique handle representing an active non-nested transaction (`exr_edit_tx`).
#[derive(Debug)]
pub struct EditTx {
    pub(crate) doc_instance: u64,
    pub(crate) tx_id: u64,
}

/// Lossless editable DOCX document model (`exr_edit_doc`).
///
/// Dropping an `EditDocument` automatically rolls back any active transaction.
pub struct EditDocument {
    pub(crate) instance_id: u64,
    pub(crate) package: Arc<PackageState>,
    pub(crate) blocks: Vec<Arc<EditBlock>>,
    pub(crate) active: Option<TxState>,
    pub(crate) history: Vec<TxState>,
    pub(crate) cursor: usize,
    pub(crate) depth: usize,
    pub(crate) next_id: EditId,
    pub(crate) next_tx_id: u64,
}

impl std::fmt::Debug for EditDocument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditDocument")
            .field("sections", &self.package.sections.len())
            .field("blocks", &self.blocks.len())
            .field("parts", &self.package.parts.len())
            .field("undo_cursor", &self.cursor)
            .field("history_len", &self.history.len())
            .field("active_tx", &self.active.is_some())
            .finish_non_exhaustive()
    }
}
