// SPDX-License-Identifier: MIT

//! Rich Text Format (`.rtf`) parser mirroring `src/rtf.c`.
//!
//! Supports state stack (depth <= 256), `\ucN`/`\uN` (including UTF-16 surrogates),
//! `\'xx` Windows-1252, `\fonttbl`, `\colortbl`, `\info{\title ...}`, optional `\*`
//! destinations, styling (`\b`/`\i`/`\ul`/`\ulnone`/`\strike`/`\fs`/`\cf`/`\highlight`/
//! alignment/direction/indents/spacing), `\pict` (hex & `\bin`, PNG/JPEG/WMF/EMF),
//! `\field` hyperlinks (`HYPERLINK`, `\l` bookmarks), footnotes (`\footnote`/`\chftn`/`\ftnalt`),
//! tables with horizontal/vertical merges (`\trowd`/`\cellx`/`\clmgf`/`\clmrg`/`\clvmgf`/`\clvmrg`),
//! and multi-level list numbering (`\listtable`/`\listoverridetable`/`\listtext`/`\ls`/`\ilvl`).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use exreader_core::document::{
    Chapter, Document, MAX_RESOURCE_BYTES, NodeKind, Resource, XHTML_NS, local_name,
};
use exreader_core::error::{Error, Format, Limits, Result};
use exreader_core::text::{format_number_text, uri_path, windows1252};

const RTF_FONTS: usize = 32_768;
const P_BOLD: usize = 0;
const P_ITALIC: usize = 1;
const P_SIZE: usize = 2;
const P_COLOR: usize = 3;
const P_BG: usize = 4;
const P_UNDERLINE: usize = 5;
const P_STRIKE: usize = 6;
const P_ALIGN: usize = 7;
const P_LEFT: usize = 8;
const P_RIGHT: usize = 9;
const P_INDENT: usize = 10;
const P_BEFORE: usize = 11;
const P_AFTER: usize = 12;
const P_LEADING: usize = 13;
const P_MULTIPLE: usize = 14;
const P_DIR: usize = 15;
const P_COUNT: usize = 16;

const DEST_NONE: u8 = 0;
const DEST_COLORTBL: u8 = 1;
const DEST_PICT: u8 = 2;
const DEST_FONTTBL: u8 = 3;
const DEST_FLDINST: u8 = 4;
const DEST_BKMK: u8 = 5;
const DEST_INFO: u8 = 6;
const DEST_TITLE: u8 = 7;
const DEST_LIST_TABLE: u8 = 8;
const DEST_LIST_DEF: u8 = 9;
const DEST_LIST_LEVEL: u8 = 10;
const DEST_LEVEL_TEXT: u8 = 11;
const DEST_LEVEL_NUMBERS: u8 = 12;
const DEST_OVERRIDE_TABLE: u8 = 13;
const DEST_LIST_OVERRIDE: u8 = 14;
const DEST_OVERRIDE_LEVEL: u8 = 15;

#[derive(Clone)]
struct RtfState {
    skip: bool,
    inherited_skip: bool,
    star: bool,
    uc: i32,
    destination: u8,
    picture: Option<usize>,
    font: i32,
    font_set: bool,
    field: Option<usize>,
    note: Option<usize>,
    list_id: i32,
    list_level: i32,
    list_text: bool,
    definition: Option<usize>,
    number_level: Option<usize>,
    override_index: Option<usize>,
    override_level: Option<usize>,
    specified: u32,
    properties: [i32; P_COUNT],
}

impl Default for RtfState {
    fn default() -> Self {
        Self {
            skip: false,
            inherited_skip: false,
            star: false,
            uc: 1,
            destination: DEST_NONE,
            picture: None,
            font: -1,
            font_set: false,
            field: None,
            note: None,
            list_id: 0,
            list_level: 0,
            list_text: false,
            definition: None,
            number_level: None,
            override_index: None,
            override_level: None,
            specified: 0,
            properties: [0; P_COUNT],
        }
    }
}

#[derive(Clone)]
struct NumberLevel {
    format: i32,
    start: i32,
    has_start: bool,
    follow: i32,
    legal: bool,
    norestart: bool,
    nfcn: bool,
    font: i32,
    font_set: bool,
    expected: i32,
    text_seen: bool,
    numbers_seen: bool,
    specified: u32,
    properties: [i32; P_COUNT],
    pattern: Vec<u32>,
    references: [u64; 4],
}

impl Default for NumberLevel {
    fn default() -> Self {
        Self {
            format: 0,
            start: 1,
            has_start: false,
            follow: 0,
            legal: false,
            norestart: false,
            nfcn: false,
            font: -1,
            font_set: false,
            expected: -1,
            text_seen: false,
            numbers_seen: false,
            specified: 0,
            properties: [0; P_COUNT],
            pattern: Vec::new(),
            references: [0; 4],
        }
    }
}

struct NumberDef {
    id: i32,
    has_id: bool,
    levels: Vec<NumberLevel>,
}

struct NumberOverride {
    id: i32,
    list_id: i32,
    has_list_id: bool,
    definition: Option<usize>,
    definition_searched: bool,
    expected: usize,
    level_count: usize,
    start_flags: u16,
    start_set: u16,
    format_flags: u16,
    format_set: u16,
    started: u16,
    starts: [i32; 9],
    counter: [i32; 9],
    levels: [NumberLevel; 9],
}

impl Default for NumberOverride {
    fn default() -> Self {
        Self {
            id: 0,
            list_id: 0,
            has_list_id: false,
            definition: None,
            definition_searched: false,
            expected: 0,
            level_count: 0,
            start_flags: 0,
            start_set: 0,
            format_flags: 0,
            format_set: 0,
            started: 0,
            starts: [0; 9],
            counter: [0; 9],
            levels: std::array::from_fn(|_| NumberLevel::default()),
        }
    }
}

struct RtfField {
    instruction: String,
    href: Option<String>,
    ready: bool,
}

struct RtfPicture {
    bytes: Vec<u8>,
    pic_type: u8,
    nibble: i8,
    width: i32,
    height: i32,
    goal_width: i32,
    goal_height: i32,
    scale_x: i32,
    scale_y: i32,
}

#[derive(Clone, Default)]
struct RtfLists {
    container: Option<usize>,
    depth: usize,
    levels: [(usize, Option<usize>, i32); 9],
}

struct RtfNote {
    node: usize,
    paragraph: Option<usize>,
}

/// Decode RTF bytes into a structured [`Document`].
pub fn parse_rtf(data: &[u8]) -> Result<Document> {
    if data.len() as u64 > Limits::MAX_INPUT {
        return Err(Error::limit("RTF exceeds 128 MiB limit"));
    }
    if !data.starts_with(b"{\\rtf") {
        return Err(Error::format("Invalid RTF header"));
    }

    let mut doc = Document::new_empty(Format::Rtf);
    let doc_root = doc.push_node(None, None, NodeKind::Document, None, None)?;
    let ch_root = doc.push_node(Some(doc_root), Some(0), NodeKind::Chapter, None, None)?;
    doc.chapters.push(Chapter {
        id: "main".to_owned(),
        path: "document.xhtml".to_owned(),
        root: ch_root,
        resource: None,
        in_spine: true,
        linear: true,
    });
    let html = doc.push_node(
        Some(ch_root),
        Some(0),
        NodeKind::Element,
        Some(format!("{XHTML_NS}html")),
        None,
    )?;
    let head = doc.push_node(
        Some(html),
        Some(0),
        NodeKind::Element,
        Some(format!("{XHTML_NS}head")),
        None,
    )?;
    let title_el = doc.push_node(
        Some(head),
        Some(0),
        NodeKind::Element,
        Some(format!("{XHTML_NS}title")),
        None,
    )?;
    let title_text = doc.push_node(
        Some(title_el),
        Some(0),
        NodeKind::Text,
        None,
        Some("Untitled".to_owned()),
    )?;
    let body = doc.push_node(
        Some(html),
        Some(0),
        NodeKind::Element,
        Some(format!("{XHTML_NS}body")),
        None,
    )?;

    let mut ctx = RtfCtx {
        doc,
        body,
        title_text,
        run: String::new(),
        style: RtfState::default(),
        paragraph: None,
        table: None,
        row: None,
        cell: None,
        cell_count: 0,
        def_count: 0,
        cells: [0; 256],
        owner: [None; 256],
        owner_span: [0; 256],
        owner_rows: [0; 256],
        boundaries: [0; 256],
        owner_left: [0; 256],
        owner_right: [0; 256],
        row_left: 0,
        horizontal: [0; 256],
        vertical: [0; 256],
        pending_h: 0,
        pending_v: 0,
        colors: Vec::new(),
        red: 0,
        green: 0,
        blue: 0,
        components: false,
        fonts: BTreeMap::new(),
        font_name: String::new(),
        bookmark: String::new(),
        title_buf: String::new(),
        default_font: -1,
        fields: Vec::new(),
        pictures: Vec::new(),
        lists: RtfLists::default(),
        note_lists: RtfLists::default(),
        number_defs: Vec::new(),
        number_overrides: Vec::new(),
        override_map: BTreeMap::new(),
        notes: Vec::new(),
        pending_note_ref: None,
        active_note: None,
        last_picture: false,
    };

    let mut states = vec![RtfState::default()];
    let mut i = 0usize;
    let mut fallback = 0i32;
    let mut closed = false;
    let mut high_surrogate = 0u32;

    while i < data.len() {
        let c = data[i];
        i += 1;
        if closed {
            if matches!(c, b' ' | b'\t' | b'\r' | b'\n') {
                continue;
            }
            return Err(Error::format("Trailing content after RTF root group"));
        }
        // A group delimiter ends the ANSI fallback of a preceding Unicode
        // control. A nested destination has its own first control symbol.
        if matches!(c, b'{' | b'}') {
            fallback = 0;
        }
        if c == b'{' {
            let depth = states.len() - 1;
            if depth >= 255 {
                return Err(Error::limit("RTF group nesting exceeds 256"));
            }
            let mut next = states[depth].clone();
            next.inherited_skip = states[depth].skip;
            next.star = false;
            states.push(next);
            continue;
        }
        if c == b'}' {
            if states.len() == 1 || high_surrogate != 0 {
                return Err(Error::format("Unbalanced RTF group or surrogate"));
            }
            let top = states.pop().expect("len >= 2");
            let parent = states.last().expect("len >= 1");
            if let Some(pic_idx) = top.picture
                && parent.picture != Some(pic_idx)
            {
                ctx.picture_finish(pic_idx, parent)?;
            }
            ctx.destination_finish(&top, parent)?;
            if states.len() == 1 {
                closed = true;
            }
            continue;
        }
        if c == b'\\' {
            if i >= data.len() {
                return Err(Error::format("Truncated RTF control sequence"));
            }
            let ch = data[i];
            i += 1;
            if !ch.is_ascii_alphabetic() && ch != b'\'' {
                if fallback > 0 {
                    fallback -= 1;
                    continue;
                }
                let st = states.last_mut().expect("nonempty");
                if ch != b'*' {
                    st.star = false;
                }
                if ch == b'*' {
                    st.skip = true;
                    st.star = true;
                } else if matches!(ch, b'\\' | b'{' | b'}') && !st.skip {
                    ctx.literal(st, char::from(ch))?;
                }
                continue;
            }
            if ch == b'\'' {
                if data.len() - i < 2 {
                    return Err(Error::format("Truncated RTF hex escape"));
                }
                let a = hex_val(data[i])?;
                let b = hex_val(data[i + 1])?;
                let byte = a * 16 + b;
                i += 2;
                if fallback > 0 {
                    fallback -= 1;
                    continue;
                }
                let st = states.last_mut().expect("nonempty");
                st.star = false;
                if !st.skip {
                    if st.destination == DEST_LEVEL_TEXT || st.destination == DEST_LEVEL_NUMBERS {
                        ctx.number_literal(st, u32::from(byte), true, true)?;
                    } else {
                        ctx.literal(st, windows1252(byte))?;
                    }
                }
                continue;
            }
            let mut word = String::new();
            word.push(char::from(ch));
            while i < data.len() && data[i].is_ascii_alphabetic() {
                if word.len() < 39 {
                    word.push(char::from(data[i]));
                }
                i += 1;
            }
            let negative = if i < data.len() && data[i] == b'-' {
                i += 1;
                true
            } else {
                false
            };
            let mut has = false;
            let mut mag = 0u64;
            let max_mag = if negative {
                2_147_483_648u64
            } else {
                2_147_483_647u64
            };
            while i < data.len() && data[i].is_ascii_digit() {
                has = true;
                let d = u64::from(data[i] - b'0');
                if mag > (max_mag - d) / 10 {
                    return Err(Error::format("RTF numeric overflow"));
                }
                mag = mag * 10 + d;
                i += 1;
            }
            let mag_i64 = i64::try_from(mag).unwrap_or(i64::MAX);
            let value: i64 = if negative { -mag_i64 } else { mag_i64 };
            if i < data.len() && data[i] == b' ' {
                i += 1;
            }
            if word == "bin" {
                if !has || value < 0 || (value as usize) > data.len() - i {
                    return Err(Error::format("Invalid RTF \\bin length"));
                }
                let len = value as usize;
                let st = states.last().expect("nonempty");
                if fallback == 0
                    && !st.skip
                    && st.destination == DEST_PICT
                    && let Some(pic_idx) = st.picture
                {
                    if ctx.pictures[pic_idx].nibble >= 0 {
                        return Err(Error::format("Misaligned RTF \\bin inside hex picture"));
                    }
                    ctx.picture_bytes(pic_idx, &data[i..i + len])?;
                }
                i += len;
                if fallback > 0 {
                    fallback -= 1;
                }
                continue;
            }
            if fallback > 0 {
                fallback -= 1;
                continue;
            }
            let st = states.last_mut().expect("nonempty");
            let optional = st.star;
            st.star = false;
            if !st.inherited_skip && st.destination == DEST_NONE && (!st.skip || optional) {
                match word.as_str() {
                    "listtable" => {
                        st.skip = false;
                        st.destination = DEST_LIST_TABLE;
                        continue;
                    }
                    "listoverridetable" => {
                        st.skip = false;
                        st.destination = DEST_OVERRIDE_TABLE;
                        continue;
                    }
                    "listtext" | "pntext" => {
                        st.skip = false;
                        st.list_text = true;
                        if st.list_id == 0 {
                            st.list_id = -1;
                        }
                        continue;
                    }
                    "footnote" => {
                        st.skip = false;
                        ctx.note_start(st)?;
                        continue;
                    }
                    "fonttbl" => {
                        st.skip = false;
                        st.destination = DEST_FONTTBL;
                        st.font = -1;
                        ctx.font_name.clear();
                        continue;
                    }
                    "field" => {
                        st.skip = false;
                        ctx.field_start(st)?;
                        continue;
                    }
                    "bkmkstart" => {
                        st.skip = false;
                        st.destination = DEST_BKMK;
                        ctx.bookmark.clear();
                        ctx.run_flush()?;
                        continue;
                    }
                    "bkmkend" => {
                        st.skip = true;
                        continue;
                    }
                    "info" => {
                        st.skip = false;
                        st.destination = DEST_INFO;
                        continue;
                    }
                    _ => {}
                }
            }
            if !st.skip && st.destination == DEST_INFO && word == "title" {
                st.destination = DEST_TITLE;
                ctx.title_buf.clear();
                continue;
            }
            if !st.inherited_skip
                && (!st.skip || optional)
                && let Some(field_idx) = st.field
                && (st.destination == DEST_NONE || st.destination == DEST_FLDINST)
            {
                if word == "fldinst" {
                    st.skip = false;
                    st.destination = DEST_FLDINST;
                    continue;
                }
                if word == "fldrslt" {
                    st.skip = false;
                    st.destination = DEST_NONE;
                    ctx.field_link(field_idx);
                    continue;
                }
            }
            if !st.skip
                && (st.destination == DEST_NONE || st.destination == DEST_FONTTBL)
                && (word == "f" || word == "deff")
            {
                if !has || value < 0 || value as usize >= RTF_FONTS {
                    return Err(Error::format("Invalid RTF font index"));
                }
                if word == "deff" {
                    ctx.default_font = value as i32;
                } else {
                    st.font = value as i32;
                    st.font_set = true;
                }
                continue;
            }
            if optional && !st.inherited_skip && st.destination == DEST_NONE && word == "shppict" {
                st.skip = false;
                continue;
            }
            if !st.skip && word == "nonshppict" && ctx.last_picture {
                st.skip = true;
                continue;
            }
            if !st.skip && st.destination == DEST_NONE && word == "pict" {
                ctx.picture_start(st)?;
                continue;
            }
            if !st.skip && st.destination == DEST_PICT {
                if let Some(pic_idx) = st.picture {
                    ctx.picture_control(pic_idx, &word, value, has)?;
                }
                continue;
            }
            if !st.skip && st.destination == DEST_NONE && word == "colortbl" {
                st.destination = DEST_COLORTBL;
                ctx.colors.clear();
                ctx.red = 0;
                ctx.green = 0;
                ctx.blue = 0;
                ctx.components = false;
                continue;
            }
            if !st.skip && st.destination == DEST_COLORTBL {
                if matches!(word.as_str(), "red" | "green" | "blue") {
                    if !has || !(0..=255).contains(&value) {
                        return Err(Error::format("Invalid RTF colortbl component"));
                    }
                    match word.as_str() {
                        "red" => ctx.red = value as u32,
                        "green" => ctx.green = value as u32,
                        "blue" => ctx.blue = value as u32,
                        _ => {}
                    }
                    ctx.components = true;
                }
                continue;
            }
            if matches!(
                word.as_str(),
                "stylesheet" | "fontemb" | "fontfile" | "object" | "header" | "footer"
            ) {
                st.skip = true;
                continue;
            }
            if st.skip {
                continue;
            }
            if ctx.number_control(st, &word, value, has)? {
                continue;
            }
            if st.destination != DEST_NONE && matches!(word.as_str(), "par" | "line" | "tab") {
                ctx.literal(st, ' ')?;
                continue;
            }
            if st.destination == DEST_NONE && word == "chftn" {
                if let Some(n_idx) = st.note {
                    let s = format!("{} ", n_idx + 1);
                    for ch in s.chars() {
                        ctx.literal(st, ch)?;
                    }
                } else {
                    ctx.note_reference(st)?;
                }
                continue;
            }
            if st.destination == DEST_NONE
                && word == "ftnalt"
                && let Some(n_idx) = st.note
            {
                let nnode = ctx.notes[n_idx].node;
                ctx.doc.nodes[nnode].set_attribute("role", "doc-endnote")?;
                continue;
            }
            if st.destination == DEST_NONE && ctx.table_control(st, &word, value, has)? {
                continue;
            }
            if word == "ansicpg" && value != 1252 {
                return Err(Error::format("Unsupported RTF code page"));
            }
            if word == "uc" {
                if !has || !(0..=16).contains(&value) {
                    return Err(Error::format("Invalid RTF \\uc value"));
                }
                st.uc = value as i32;
            } else if word == "u" {
                if !has || !(-32768..=65535).contains(&value) {
                    return Err(Error::format("Invalid RTF \\u value"));
                }
                let unit = (value as i16) as u16;
                if (0xd800..=0xdbff).contains(&unit) {
                    if high_surrogate != 0 {
                        return Err(Error::format("Unpaired RTF high surrogate"));
                    }
                    high_surrogate = u32::from(unit);
                } else {
                    let cp = if (0xdc00..=0xdfff).contains(&unit) {
                        if high_surrogate == 0 {
                            return Err(Error::format("Unpaired RTF low surrogate"));
                        }
                        let c = 0x10000
                            + ((high_surrogate - 0xd800) << 10)
                            + (u32::from(unit) - 0xdc00);
                        high_surrogate = 0;
                        c
                    } else {
                        if high_surrogate != 0 {
                            return Err(Error::format("Unpaired RTF high surrogate"));
                        }
                        u32::from(unit)
                    };
                    if cp == 0 && st.destination != DEST_LEVEL_TEXT {
                        return Err(Error::format("NUL in RTF text"));
                    }
                    if st.destination >= DEST_LIST_TABLE {
                        ctx.number_literal(st, cp, false, false)?;
                    } else if let Some(ch) = char::from_u32(cp) {
                        ctx.literal(st, ch)?;
                    } else {
                        return Err(Error::format("Invalid RTF Unicode scalar"));
                    }
                }
                fallback = st.uc;
            } else if word == "par" || word == "line" {
                ctx.line_break(st, word == "line")?;
            } else if word == "tab" {
                ctx.literal(st, ' ')?;
            } else {
                style_control(st, &word, value, has)?;
            }
            continue;
        }
        let st = states.last_mut().expect("nonempty");
        if st.skip && !matches!(c, b' ' | b'\t' | b'\r' | b'\n') {
            st.star = false;
        }
        if matches!(c, b'\r' | b'\n') || st.skip {
            continue;
        }
        if fallback > 0 {
            fallback -= 1;
            continue;
        }
        if high_surrogate != 0 || c == 0 {
            return Err(Error::format("Invalid RTF byte or dangling surrogate"));
        }
        if st.destination >= DEST_LIST_TABLE {
            ctx.number_literal(st, u32::from(c), true, false)?;
        } else {
            ctx.literal(st, windows1252(c))?;
        }
    }

    if states.len() != 1
        || high_surrogate != 0
        || ctx.row.is_some()
        || ctx.active_note.is_some()
        || ctx.pending_note_ref.is_some()
    {
        return Err(Error::format("Incomplete or unbalanced RTF stream"));
    }
    ctx.run_flush()?;
    let note_nodes: Vec<usize> = ctx.notes.iter().map(|n| n.node).collect();
    for nn in note_nodes {
        ctx.append_existing(ctx.body, nn);
    }
    ctx.doc.finish_projection()?;
    if ctx.doc.blocks().is_empty() && ctx.doc.resources.is_empty() {
        return Err(Error::format("Document has no supported text content"));
    }
    Ok(ctx.doc)
}

struct RtfCtx {
    doc: Document,
    body: usize,
    title_text: usize,
    run: String,
    style: RtfState,
    paragraph: Option<usize>,
    table: Option<usize>,
    row: Option<usize>,
    cell: Option<usize>,
    cell_count: usize,
    def_count: usize,
    cells: [usize; 256],
    owner: [Option<usize>; 256],
    owner_span: [usize; 256],
    owner_rows: [usize; 256],
    boundaries: [i64; 256],
    owner_left: [i64; 256],
    owner_right: [i64; 256],
    row_left: i64,
    horizontal: [u8; 256],
    vertical: [u8; 256],
    pending_h: u8,
    pending_v: u8,
    colors: Vec<u32>,
    red: u32,
    green: u32,
    blue: u32,
    components: bool,
    fonts: BTreeMap<i32, String>,
    font_name: String,
    bookmark: String,
    title_buf: String,
    default_font: i32,
    fields: Vec<RtfField>,
    pictures: Vec<RtfPicture>,
    lists: RtfLists,
    note_lists: RtfLists,
    number_defs: Vec<NumberDef>,
    number_overrides: Vec<NumberOverride>,
    override_map: BTreeMap<i32, usize>,
    notes: Vec<RtfNote>,
    pending_note_ref: Option<usize>,
    active_note: Option<usize>,
    last_picture: bool,
}

impl RtfCtx {
    fn make(&mut self, parent: Option<usize>, kind: NodeKind, tag: &str) -> Result<usize> {
        self.doc.push_node(
            parent,
            Some(0),
            kind,
            Some(format!("{XHTML_NS}{tag}")),
            None,
        )
    }

    fn make_text(&mut self, parent: usize, text: String) -> Result<usize> {
        self.doc
            .push_node(Some(parent), Some(0), NodeKind::Text, None, Some(text))
    }

    fn append_existing(&mut self, parent: usize, node: usize) {
        self.doc.nodes[node].parent = Some(parent);
        self.doc.nodes[node].next_sibling = None;
        if let Some(first) = self.doc.nodes[parent].first_child {
            let mut cur = first;
            while let Some(next) = self.doc.nodes[cur].next_sibling {
                cur = next;
            }
            self.doc.nodes[cur].next_sibling = Some(node);
        } else {
            self.doc.nodes[parent].first_child = Some(node);
        }
    }

    fn lookup_level(&mut self, st: &RtfState) -> Option<(usize, usize)> {
        if st.list_id <= 0 || st.list_id > 2000 || !(0..=8).contains(&st.list_level) {
            return None;
        }
        let oi = *self.override_map.get(&st.list_id)?;
        let o = &mut self.number_overrides[oi];
        if !o.definition_searched {
            o.definition_searched = true;
            o.definition = self.number_defs.iter().position(|d| d.id == o.list_id);
        }
        let di = o.definition?;
        if (st.list_level as usize) >= self.number_defs[di].levels.len() {
            return None;
        }
        Some((oi, di))
    }

    fn number_level_ref(&mut self, st: &RtfState) -> Option<NumberLevel> {
        let (oi, di) = self.lookup_level(st)?;
        let lvl = st.list_level as usize;
        if (self.number_overrides[oi].format_flags & (1u16 << lvl)) != 0 {
            Some(self.number_overrides[oi].levels[lvl].clone())
        } else {
            Some(self.number_defs[di].levels[lvl].clone())
        }
    }

    fn number_literal(
        &mut self,
        st: &RtfState,
        cp: u32,
        is_byte: bool,
        is_hex: bool,
    ) -> Result<()> {
        if st.destination != DEST_LEVEL_TEXT && st.destination != DEST_LEVEL_NUMBERS {
            return Ok(());
        }
        let Some(nl) = st.number_level else {
            return Err(Error::format("Invalid RTF numbering literal state"));
        };
        let level = if let Some(oi) = st.override_index {
            &mut self.number_overrides[oi].levels[nl]
        } else if let Some(di) = st.definition {
            &mut self.number_defs[di].levels[nl]
        } else {
            return Err(Error::format("Invalid RTF numbering literal target"));
        };
        if st.destination == DEST_LEVEL_TEXT {
            if level.expected < 0 {
                if cp > 255 {
                    return Err(Error::format("Invalid RTF leveltext length"));
                }
                level.expected = i32::try_from(cp).unwrap_or(0);
            } else if level.pattern.len() < level.expected as usize {
                let mapped = if is_byte && cp >= 128 {
                    windows1252(cp as u8) as u32
                } else {
                    cp
                };
                level.pattern.push(mapped);
            } else if !matches!(cp, 59 | 32 | 9 | 13 | 10) {
                return Err(Error::format("Unexpected trailing RTF leveltext"));
            }
        } else if !is_hex && matches!(cp, 59 | 32 | 9 | 13 | 10) {
            return Ok(());
        } else {
            if cp == 0 || cp > 255 {
                return Err(Error::format("Invalid RTF levelnumbers entry"));
            }
            let at = (cp - 1) as usize;
            let bit = 1u64 << (at % 64);
            if (level.references[at / 64] & bit) != 0 {
                return Err(Error::format("Duplicate RTF levelnumbers entry"));
            }
            level.references[at / 64] |= bit;
        }
        Ok(())
    }

    fn number_control(
        &mut self,
        st: &mut RtfState,
        word: &str,
        value: i64,
        has: bool,
    ) -> Result<bool> {
        if st.destination < DEST_LIST_TABLE {
            return Ok(false);
        }
        if matches!(word, "u" | "uc") {
            return Ok(false);
        }
        if st.destination == DEST_LIST_TABLE && word == "list" {
            if self.number_defs.len() >= 2000 {
                return Err(Error::limit("RTF listtable limit exceeded"));
            }
            st.definition = Some(self.number_defs.len());
            st.override_index = None;
            st.number_level = None;
            st.destination = DEST_LIST_DEF;
            self.number_defs.push(NumberDef {
                id: 0,
                has_id: false,
                levels: Vec::new(),
            });
            return Ok(true);
        }
        if st.destination == DEST_OVERRIDE_TABLE && word == "listoverride" {
            if self.number_overrides.len() >= 2000 {
                return Err(Error::limit("RTF listoverridetable limit exceeded"));
            }
            st.override_index = Some(self.number_overrides.len());
            st.definition = None;
            st.number_level = None;
            st.override_level = None;
            st.destination = DEST_LIST_OVERRIDE;
            self.number_overrides.push(NumberOverride::default());
            return Ok(true);
        }
        if st.destination == DEST_LIST_OVERRIDE && word == "lfolevel" {
            let oi = st
                .override_index
                .ok_or_else(|| Error::format("Missing RTF listoverride"))?;
            let o = &mut self.number_overrides[oi];
            if o.level_count >= 9 {
                return Err(Error::format("Too many RTF lfolevel entries"));
            }
            st.override_level = Some(o.level_count);
            o.level_count += 1;
            st.number_level = None;
            st.destination = DEST_OVERRIDE_LEVEL;
            return Ok(true);
        }
        if (st.destination == DEST_LIST_DEF || st.destination == DEST_OVERRIDE_LEVEL)
            && word == "listlevel"
        {
            if st.destination == DEST_LIST_DEF {
                let di = st
                    .definition
                    .ok_or_else(|| Error::format("Missing RTF list def"))?;
                let d = &mut self.number_defs[di];
                if d.levels.len() >= 9 {
                    return Err(Error::format("Too many RTF listlevel entries"));
                }
                st.number_level = Some(d.levels.len());
                d.levels.push(NumberLevel::default());
            } else {
                let ol = st
                    .override_level
                    .ok_or_else(|| Error::format("Missing RTF override level"))?;
                let oi = st
                    .override_index
                    .ok_or_else(|| Error::format("Missing RTF override"))?;
                self.number_overrides[oi].levels[ol] = NumberLevel::default();
                st.number_level = Some(ol);
            }
            st.font = -1;
            st.font_set = false;
            st.specified = 0;
            st.properties = [0; P_COUNT];
            st.destination = DEST_LIST_LEVEL;
            return Ok(true);
        }
        if word == "listid"
            && (st.destination == DEST_LIST_DEF || st.destination == DEST_LIST_OVERRIDE)
        {
            if !has {
                return Err(Error::format("Missing RTF \\listid value"));
            }
            if let Some(oi) = st.override_index {
                self.number_overrides[oi].list_id = value as i32;
                self.number_overrides[oi].has_list_id = true;
            } else if let Some(di) = st.definition {
                self.number_defs[di].id = value as i32;
                self.number_defs[di].has_id = true;
            }
            return Ok(true);
        }
        if st.destination == DEST_LIST_OVERRIDE {
            let oi = st
                .override_index
                .ok_or_else(|| Error::format("Missing RTF listoverride"))?;
            if word == "ls" {
                if !has || !(1..=2000).contains(&value) {
                    return Err(Error::format("Invalid RTF listoverride \\ls"));
                }
                self.number_overrides[oi].id = value as i32;
                return Ok(true);
            }
            if word == "listoverridecount" {
                if !has || !(0..=9).contains(&value) {
                    return Err(Error::format("Invalid RTF listoverridecount"));
                }
                self.number_overrides[oi].expected = value as usize;
                return Ok(true);
            }
            return Ok(true);
        }
        if st.destination == DEST_OVERRIDE_LEVEL {
            let (Some(oi), Some(ol)) = (st.override_index, st.override_level) else {
                return Err(Error::format("Invalid RTF override level state"));
            };
            let bit = 1u16 << ol;
            match word {
                "listoverridestartat" | "listoverridestart" => {
                    self.number_overrides[oi].start_flags |= bit;
                }
                "listoverrideformat" => {
                    if !has || value != 0 {
                        self.number_overrides[oi].format_flags |= bit;
                    }
                }
                "levelstartat" => {
                    if !has {
                        return Err(Error::format("Missing RTF levelstartat value"));
                    }
                    self.number_overrides[oi].starts[ol] = value as i32;
                    self.number_overrides[oi].start_set |= bit;
                }
                _ => {}
            }
            return Ok(true);
        }
        if st.destination != DEST_LIST_LEVEL {
            return Ok(true);
        }
        let nl = st
            .number_level
            .ok_or_else(|| Error::format("Missing RTF number level"))?;
        let level = if let Some(oi) = st.override_index {
            &mut self.number_overrides[oi].levels[nl]
        } else if let Some(di) = st.definition {
            &mut self.number_defs[di].levels[nl]
        } else {
            return Err(Error::format("Invalid RTF listlevel state"));
        };
        match word {
            "leveltext" => {
                if level.text_seen {
                    return Err(Error::format("Duplicate RTF \\leveltext"));
                }
                level.text_seen = true;
                st.destination = DEST_LEVEL_TEXT;
            }
            "levelnumbers" => {
                if level.numbers_seen {
                    return Err(Error::format("Duplicate RTF \\levelnumbers"));
                }
                level.numbers_seen = true;
                st.destination = DEST_LEVEL_NUMBERS;
            }
            "levelnfc" | "levelnfcn" => {
                if !has || !(0..=255).contains(&value) {
                    return Err(Error::format("Invalid RTF \\levelnfc"));
                }
                if word == "levelnfcn" {
                    level.format = value as i32;
                    level.nfcn = true;
                } else if !level.nfcn {
                    level.format = value as i32;
                }
            }
            "levelstartat" => {
                if !has {
                    return Err(Error::format("Invalid RTF \\levelstartat"));
                }
                level.start = value as i32;
                level.has_start = true;
            }
            "levelfollow" => {
                if !has || !(0..=2).contains(&value) {
                    return Err(Error::format("Invalid RTF \\levelfollow"));
                }
                level.follow = value as i32;
            }
            "levellegal" => level.legal = !has || value != 0,
            "levelnorestart" => level.norestart = !has || value != 0,
            "f" => {
                if !has || value < 0 || value as usize >= RTF_FONTS {
                    return Err(Error::format("Invalid RTF font index in listlevel"));
                }
                st.font = value as i32;
                st.font_set = true;
            }
            _ => style_control(st, word, value, has)?,
        }
        Ok(true)
    }

    fn number_finish(&mut self, st: &RtfState, parent: &RtfState) -> Result<()> {
        if st.destination == DEST_LEVEL_TEXT && parent.destination != DEST_LEVEL_TEXT {
            let nl = st
                .number_level
                .ok_or_else(|| Error::format("Invalid RTF leveltext end"))?;
            let level = if let Some(oi) = st.override_index {
                &self.number_overrides[oi].levels[nl]
            } else if let Some(di) = st.definition {
                &self.number_defs[di].levels[nl]
            } else {
                return Err(Error::format("Invalid RTF leveltext end"));
            };
            if level.expected < 0 || level.pattern.len() != level.expected as usize {
                return Err(Error::format("RTF leveltext length mismatch"));
            }
        }
        if st.destination == DEST_LIST_LEVEL && parent.destination != DEST_LIST_LEVEL {
            let nl = st
                .number_level
                .ok_or_else(|| Error::format("Invalid RTF listlevel end"))?;
            let (has_start, start_val) = {
                let level = if let Some(oi) = st.override_index {
                    &mut self.number_overrides[oi].levels[nl]
                } else if let Some(di) = st.definition {
                    &mut self.number_defs[di].levels[nl]
                } else {
                    return Err(Error::format("Invalid RTF listlevel end"));
                };
                for i in 0..255usize {
                    let is_ref = (level.references[i / 64] & (1u64 << (i % 64))) != 0;
                    if is_ref && (i >= level.pattern.len() || level.pattern[i] > 8) {
                        return Err(Error::format("Invalid RTF levelnumbers placeholder"));
                    }
                    if i < level.pattern.len() && level.pattern[i] <= 8 && !is_ref {
                        return Err(Error::format("Missing RTF levelnumbers reference"));
                    }
                }
                level.font = st.font;
                level.font_set = st.font_set;
                level.specified = st.specified;
                level.properties = st.properties;
                (level.has_start, level.start)
            };
            if let Some(oi) = st.override_index {
                let bit = 1u16 << nl;
                let o = &mut self.number_overrides[oi];
                o.format_set |= bit;
                if has_start {
                    o.start_set |= bit;
                    o.starts[nl] = start_val;
                }
            }
        }
        if st.destination == DEST_LIST_DEF && parent.destination != DEST_LIST_DEF {
            let di = st
                .definition
                .ok_or_else(|| Error::format("Invalid RTF list end"))?;
            let d = &self.number_defs[di];
            if !d.has_id || d.levels.is_empty() {
                return Err(Error::format("Incomplete RTF list definition"));
            }
            for (i, other) in self.number_defs.iter().enumerate() {
                if i != di && other.has_id && other.id == d.id {
                    return Err(Error::format("Duplicate RTF listid"));
                }
            }
        }
        if st.destination == DEST_LIST_OVERRIDE && parent.destination != DEST_LIST_OVERRIDE {
            let oi = st
                .override_index
                .ok_or_else(|| Error::format("Invalid RTF listoverride end"))?;
            let o = &self.number_overrides[oi];
            if o.id == 0
                || !o.has_list_id
                || self.override_map.contains_key(&o.id)
                || (o.expected != 0 && o.expected != o.level_count)
                || (o.start_flags & !o.start_set) != 0
                || (o.format_flags & !o.format_set) != 0
            {
                return Err(Error::format("Invalid RTF listoverride"));
            }
            self.override_map.insert(o.id, oi);
        }
        Ok(())
    }

    fn number_marker(&mut self, st: &RtfState) -> Result<()> {
        let Some((oi, di)) = self.lookup_level(st) else {
            return Ok(());
        };
        let lvl = st.list_level as usize;
        let bit = 1u16 << lvl;
        let level_def = if (self.number_overrides[oi].format_flags & bit) != 0 {
            self.number_overrides[oi].levels[lvl].clone()
        } else {
            self.number_defs[di].levels[lvl].clone()
        };
        if (self.number_overrides[oi].started & bit) != 0 {
            if self.number_overrides[oi].counter[lvl] == i32::MAX {
                return Err(Error::limit("RTF list counter overflow"));
            }
            self.number_overrides[oi].counter[lvl] += 1;
        } else {
            let start = if (self.number_overrides[oi].start_flags & bit) != 0 {
                self.number_overrides[oi].starts[lvl]
            } else {
                self.number_defs[di].levels[lvl].start
            };
            self.number_overrides[oi].counter[lvl] = start;
            self.number_overrides[oi].started |= bit;
        }
        for i in (lvl + 1)..9 {
            let mut other = st.clone();
            other.list_level = i32::try_from(i).unwrap_or(0);
            let norestart = self.number_level_ref(&other).is_some_and(|l| l.norestart);
            if !norestart {
                self.number_overrides[oi].started &= !(1u16 << i);
            }
        }
        if st.list_text || level_def.format == 255 {
            return Ok(());
        }
        let mut label = String::new();
        if level_def.expected >= 0 {
            for &cp in &level_def.pattern {
                if cp <= 8 {
                    let ref_l = cp as usize;
                    let mut other = st.clone();
                    other.list_level = i32::try_from(cp).unwrap_or(0);
                    let ref_def = self
                        .number_level_ref(&other)
                        .ok_or_else(|| Error::format("Missing RTF referenced list level"))?;
                    let fmt_id = if level_def.legal && ref_l < lvl {
                        0
                    } else {
                        ref_def.format
                    };
                    let fmt = rtf_number_format(fmt_id)
                        .ok_or_else(|| Error::format("Unsupported RTF list format"))?;
                    let rbit = 1u16 << ref_l;
                    let o = &self.number_overrides[oi];
                    let val = if (o.started & rbit) != 0 {
                        o.counter[ref_l]
                    } else if (o.start_flags & rbit) != 0 {
                        o.starts[ref_l]
                    } else {
                        self.number_defs[di].levels[ref_l].start
                    };
                    label.push_str(&format_number_text(val, fmt)?);
                } else if let Some(ch) = char::from_u32(cp) {
                    label.push(ch);
                }
            }
        } else if level_def.format == 23 {
            label.push('\u{2022}');
        } else {
            let fmt = rtf_number_format(level_def.format)
                .ok_or_else(|| Error::format("Unsupported RTF list format"))?;
            label.push_str(&format_number_text(
                self.number_overrides[oi].counter[lvl],
                fmt,
            )?);
            label.push('.');
        }
        if !label.is_empty() && level_def.follow != 2 {
            label.push(if level_def.follow != 0 { ' ' } else { '\t' });
        }
        if label.len() > 4096 {
            return Err(Error::limit("RTF list marker exceeds limit"));
        }
        if label.is_empty() {
            return Ok(());
        }
        let mut marker = st.clone();
        for i in 0..P_ALIGN {
            if (level_def.specified & (1u32 << i)) != 0 {
                marker.properties[i] = level_def.properties[i];
            }
        }
        if level_def.font_set {
            marker.font = level_def.font;
        }
        marker.list_text = true;
        let saved_run = std::mem::replace(&mut self.run, label);
        let saved_style = std::mem::replace(&mut self.style, marker);
        let res = self.run_flush();
        self.run = saved_run;
        self.style = saved_style;
        res
    }

    fn paragraph_style(&mut self, st: &RtfState) -> Result<()> {
        let Some(pnode) = self.paragraph else {
            return Ok(());
        };
        let mut p = st.properties;
        if let Some(level) = self.number_level_ref(st) {
            if (st.specified & (1u32 << P_LEFT)) == 0 && (level.specified & (1u32 << P_LEFT)) != 0 {
                p[P_LEFT] = level.properties[P_LEFT];
            }
            if (st.specified & (1u32 << P_INDENT)) == 0
                && (level.specified & (1u32 << P_INDENT)) != 0
            {
                p[P_INDENT] = level.properties[P_INDENT];
            }
        }
        let mut css = String::new();
        css.push_str(match p[P_ALIGN] {
            1 => "text-align:right;",
            2 => "text-align:center;",
            3 => "text-align:justify;",
            _ => "text-align:left;",
        });
        let _ = write!(
            css,
            "margin-left:{:.4}px;margin-right:{:.4}px;text-indent:{:.4}px;margin-top:{:.4}px;margin-bottom:{:.4}px;",
            f64::from(p[P_LEFT]) / 15.0,
            f64::from(p[P_RIGHT]) / 15.0,
            f64::from(p[P_INDENT]) / 15.0,
            f64::from(p[P_BEFORE]) / 15.0,
            f64::from(p[P_AFTER]) / 15.0
        );
        if p[P_LEADING] != 0 {
            let val = f64::from(p[P_LEADING]).abs() / if p[P_MULTIPLE] != 0 { 240.0 } else { 15.0 };
            let unit = if p[P_MULTIPLE] != 0 { "" } else { "px" };
            let _ = write!(css, "line-height:{val:.4}{unit};");
        }
        if p[P_DIR] != 0 {
            css.push_str(if p[P_DIR] == 1 {
                "direction:ltr;"
            } else {
                "direction:rtl;"
            });
        }
        self.doc.nodes[pnode].set_attribute("style", css)
    }

    fn list_parent(&mut self, st: &RtfState, container: usize, marker_text: &str) -> Result<usize> {
        if self.lists.container != Some(container) {
            self.lists.container = Some(container);
            self.lists.depth = 0;
        }
        if st.list_id == 0 {
            self.lists.depth = 0;
            return Ok(container);
        }
        let level = usize::try_from(st.list_level)
            .ok()
            .filter(|&l| l < 9)
            .ok_or_else(|| Error::format("Invalid RTF list level"))?;
        let mut bullet = if st.list_text {
            marker_text
                .trim_start()
                .chars()
                .next()
                .is_some_and(|c| matches!(c, '•' | '·' | '●' | '○' | '▪' | '*' | '-'))
        } else {
            false
        };
        let def_opt = self.number_level_ref(st);
        if let Some(def) = &def_opt {
            bullet = def.format == 23;
        }
        if self.lists.depth > level {
            let cur_tag = self.doc.nodes[self.lists.levels[level].0]
                .name
                .as_deref()
                .map_or("", local_name);
            let want_tag = if bullet { "ul" } else { "ol" };
            if self.lists.levels[level].2 != st.list_id
                || ((st.list_text || def_opt.is_some()) && cur_tag != want_tag)
            {
                self.lists.depth = level;
            }
        }
        for k in self.lists.depth..=level {
            let owner = if k > 0 {
                self.lists.levels[k - 1].1.unwrap_or(container)
            } else {
                container
            };
            let mut at_lvl = st.clone();
            at_lvl.list_level = i32::try_from(k).unwrap_or(0);
            let k_lookup = self.lookup_level(&at_lvl);
            let k_def = self.number_level_ref(&at_lvl);
            let level_bullet = k_def
                .as_ref()
                .map_or(k == level && bullet, |d| d.format == 23);
            let list = self.make(
                Some(owner),
                NodeKind::List,
                if level_bullet { "ul" } else { "ol" },
            )?;
            self.doc.nodes[list]
                .set_attribute("style", "list-style-type:none;padding:0;margin:0;")?;
            if let (Some(def), Some((oi, di))) = (k_def, k_lookup) {
                self.doc.nodes[list]
                    .set_attribute("data-rtf-number-format", def.format.to_string())?;
                if !level_bullet {
                    let bit = 1u16 << k;
                    let o = &self.number_overrides[oi];
                    let start = if (o.started & bit) != 0 {
                        o.counter[k].saturating_add(i32::from(o.counter[k] < i32::MAX))
                    } else if (o.start_flags & bit) != 0 {
                        o.starts[k]
                    } else {
                        self.number_defs[di].levels[k].start
                    };
                    self.doc.nodes[list].set_attribute("start", start.to_string())?;
                }
                if (1..=4).contains(&def.format) {
                    let t = match def.format {
                        1 => "I",
                        2 => "i",
                        3 => "A",
                        _ => "a",
                    };
                    self.doc.nodes[list].set_attribute("type", t)?;
                }
            }
            self.doc.nodes[list].set_attribute("data-rtf-list-id", st.list_id.to_string())?;
            self.doc.nodes[list].set_attribute("data-rtf-list-level", k.to_string())?;
            self.lists.levels[k] = (list, None, st.list_id);
            if k < level {
                let li = self.make(Some(list), NodeKind::ListItem, "li")?;
                self.doc.nodes[li].set_attribute("role", "presentation")?;
                self.lists.levels[k].1 = Some(li);
            }
        }
        let li = self.make(Some(self.lists.levels[level].0), NodeKind::ListItem, "li")?;
        self.lists.levels[level].1 = Some(li);
        self.lists.depth = level + 1;
        Ok(li)
    }

    fn ensure_paragraph(&mut self, st: &RtfState) -> Result<usize> {
        self.ensure_paragraph_with_marker(st, "")
    }

    fn ensure_paragraph_with_marker(&mut self, st: &RtfState, marker_text: &str) -> Result<usize> {
        if self.paragraph.is_none() {
            let parent = if let Some(n_idx) = self.active_note {
                self.notes[n_idx].node
            } else if let Some(row) = self.row {
                if self.cell.is_none() {
                    if self.cell_count >= 256 {
                        return Err(Error::limit("RTF table column limit exceeded"));
                    }
                    let td = self.make(Some(row), NodeKind::Cell, "td")?;
                    self.cells[self.cell_count] = td;
                    self.cell = Some(td);
                }
                self.cell.expect("just set")
            } else {
                self.table = None;
                self.body
            };
            let p_parent = self.list_parent(st, parent, marker_text)?;
            let p = self.make(Some(p_parent), NodeKind::Paragraph, "p")?;
            self.paragraph = Some(p);
            self.number_marker(st)?;
        }
        self.paragraph_style(st)?;
        Ok(self.paragraph.expect("set"))
    }

    fn run_flush(&mut self) -> Result<()> {
        if self.run.is_empty() {
            return Ok(());
        }
        let text = std::mem::take(&mut self.run);
        let st = self.style.clone();
        let mut parent = self.ensure_paragraph_with_marker(&st, &text)?;
        if let Some(fi) = st.field
            && let Some(href) = self.fields[fi].href.clone()
        {
            parent = self.make(Some(parent), NodeKind::Link, "a")?;
            self.doc.nodes[parent].set_attribute("href", href)?;
        }
        if st.properties[P_BOLD] != 0 {
            parent = self.make(Some(parent), NodeKind::Element, "strong")?;
        }
        if st.properties[P_ITALIC] != 0 {
            parent = self.make(Some(parent), NodeKind::Element, "em")?;
        }
        if st.properties[P_UNDERLINE] != 0 {
            parent = self.make(Some(parent), NodeKind::Element, "u")?;
        }
        if st.properties[P_STRIKE] != 0 {
            parent = self.make(Some(parent), NodeKind::Element, "s")?;
        }
        let mut css = String::new();
        let font_id = if st.font < 0 {
            self.default_font
        } else {
            st.font
        };
        if let Some(family) = self.fonts.get(&font_id) {
            css.push_str("font-family:\"");
            for ch in family.chars() {
                if ch == '"' || ch == '\\' {
                    css.push('\\');
                }
                css.push(ch);
            }
            css.push_str("\";");
        }
        if st.properties[P_SIZE] != 0 {
            let _ = write!(
                css,
                "font-size:{:.4}px;",
                f64::from(st.properties[P_SIZE]) * 2.0 / 3.0
            );
        }
        self.push_color(&mut css, "color", st.properties[P_COLOR])?;
        self.push_color(&mut css, "background-color", st.properties[P_BG])?;
        let span = self.make(Some(parent), NodeKind::Element, "span")?;
        if st.list_text {
            self.doc.nodes[span].set_attribute("role", "presentation")?;
            self.doc.nodes[span].set_attribute("aria-hidden", "true")?;
        }
        if !css.is_empty() {
            self.doc.nodes[span].set_attribute("style", css)?;
        }
        self.make_text(span, text)?;
        Ok(())
    }

    fn push_color(&self, css: &mut String, prop: &str, idx: i32) -> Result<()> {
        if idx == 0 {
            return Ok(());
        }
        if idx < 0 || idx as usize >= self.colors.len() {
            return Err(Error::format("RTF color index out of range"));
        }
        let color = self.colors[idx as usize];
        if color != 0 {
            let _ = write!(css, "{prop}:#{:06x};", color >> 8);
        }
        Ok(())
    }

    fn literal(&mut self, st: &RtfState, ch: char) -> Result<()> {
        if st.skip {
            return Ok(());
        }
        if ch == '\0' {
            return Err(Error::format("NUL in RTF text"));
        }
        match st.destination {
            DEST_FONTTBL => {
                if ch == ';' {
                    if st.font >= 0 {
                        if st.font as usize >= RTF_FONTS {
                            return Err(Error::format("RTF font index out of range"));
                        }
                        let trimmed = self.font_name.trim().to_owned();
                        self.fonts.insert(st.font, trimmed);
                    }
                    self.font_name.clear();
                } else if self.font_name.len() + ch.len_utf8() <= 65_536 {
                    self.font_name.push(ch);
                } else {
                    return Err(Error::limit("RTF font name exceeds 64 KiB"));
                }
            }
            DEST_FLDINST => {
                if let Some(fi) = st.field {
                    let instr = &mut self.fields[fi].instruction;
                    if instr.len() + ch.len_utf8() > 65_536 {
                        return Err(Error::limit("RTF field instruction exceeds 64 KiB"));
                    }
                    instr.push(ch);
                }
            }
            DEST_BKMK => {
                if self.bookmark.len() + ch.len_utf8() > 65_536 {
                    return Err(Error::limit("RTF bookmark exceeds 64 KiB"));
                }
                self.bookmark.push(ch);
            }
            DEST_TITLE => {
                if self.title_buf.len() + ch.len_utf8() > 65_536 {
                    return Err(Error::limit("RTF title exceeds 64 KiB"));
                }
                self.title_buf.push(ch);
            }
            DEST_PICT => {
                if let Some(pic_idx) = st.picture {
                    let p = &mut self.pictures[pic_idx];
                    if p.pic_type == 0 || matches!(ch, ' ' | '\t' | '\r' | '\n') {
                        return Ok(());
                    }
                    if !ch.is_ascii() {
                        return Err(Error::format("Invalid RTF picture hex character"));
                    }
                    let d = hex_val(ch as u8)?.cast_signed();
                    if p.nibble < 0 {
                        p.nibble = d;
                    } else {
                        let byte = ((p.nibble as u8) << 4) | (d as u8);
                        p.nibble = -1;
                        self.picture_bytes(pic_idx, &[byte])?;
                    }
                }
            }
            DEST_COLORTBL => {
                if ch == ';' {
                    if self.colors.len() >= 4096 {
                        return Err(Error::limit("RTF colortbl exceeds 4096 entries"));
                    }
                    let rgba = if self.components {
                        (self.red << 24) | (self.green << 16) | (self.blue << 8) | 0xff
                    } else {
                        0
                    };
                    self.colors.push(rgba);
                    self.red = 0;
                    self.green = 0;
                    self.blue = 0;
                    self.components = false;
                }
            }
            DEST_NONE => {
                if !matches!(ch, ' ' | '\t' | '\n' | '\r') {
                    self.last_picture = false;
                }
                if !self.run.is_empty()
                    && (self.style.properties != st.properties
                        || self.style.font != st.font
                        || self.style.field != st.field
                        || self.style.specified != st.specified
                        || self.style.list_text != st.list_text
                        || self.style.list_id != st.list_id
                        || self.style.list_level != st.list_level)
                {
                    self.run_flush()?;
                }
                if self.run.is_empty() {
                    self.style = st.clone();
                }
                if ch.len_utf8() > Limits::MAX_TEXT.saturating_sub(self.run.len()) {
                    return Err(Error::limit("RTF text exceeds limit"));
                }
                self.run.push(ch);
            }
            _ => {}
        }
        Ok(())
    }

    fn line_break(&mut self, st: &RtfState, soft: bool) -> Result<()> {
        self.run_flush()?;
        self.last_picture = false;
        if soft {
            let p = self.ensure_paragraph(st)?;
            self.make(Some(p), NodeKind::Break, "br")?;
        } else {
            self.paragraph = None;
            if self.row.is_none() {
                self.table = None;
            }
        }
        Ok(())
    }

    fn picture_start(&mut self, st: &mut RtfState) -> Result<()> {
        if st.picture.is_some() {
            return Err(Error::format("Nested RTF \\pict"));
        }
        if self.pictures.len() >= 9996 {
            return Err(Error::limit("RTF picture limit exceeded"));
        }
        let idx = self.pictures.len();
        self.pictures.push(RtfPicture {
            bytes: Vec::new(),
            pic_type: 0,
            nibble: -1,
            width: 0,
            height: 0,
            goal_width: 0,
            goal_height: 0,
            scale_x: 100,
            scale_y: 100,
        });
        st.picture = Some(idx);
        st.destination = DEST_PICT;
        self.run_flush()
    }

    fn picture_bytes(&mut self, idx: usize, data: &[u8]) -> Result<()> {
        let p = &mut self.pictures[idx];
        if data.len() > MAX_RESOURCE_BYTES.saturating_sub(p.bytes.len()) {
            return Err(Error::limit("RTF picture exceeds 32 MiB"));
        }
        p.bytes.extend_from_slice(data);
        Ok(())
    }

    fn picture_control(&mut self, idx: usize, word: &str, value: i64, has: bool) -> Result<()> {
        let p = &mut self.pictures[idx];
        match word {
            "pngblip" => p.pic_type = 1,
            "jpegblip" => p.pic_type = 2,
            "wmetafile" => p.pic_type = 3,
            "emfblip" => p.pic_type = 4,
            "picw" | "pich" | "picwgoal" | "pichgoal" | "picscalex" | "picscaley" => {
                if !has || !(0..=100_000_000).contains(&value) {
                    return Err(Error::format("Invalid RTF picture dimension"));
                }
                let v = value as i32;
                match word {
                    "picw" => p.width = v,
                    "pich" => p.height = v,
                    "picwgoal" => p.goal_width = v,
                    "pichgoal" => p.goal_height = v,
                    "picscalex" => p.scale_x = v,
                    "picscaley" => p.scale_y = v,
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn picture_finish(&mut self, idx: usize, parent_state: &RtfState) -> Result<()> {
        let p = &mut self.pictures[idx];
        if p.pic_type == 0 {
            return Ok(());
        }
        if p.nibble >= 0
            || p.bytes.is_empty()
            || (p.pic_type == 1 && !p.bytes.starts_with(b"\x89PNG\r\n\x1a\n"))
            || (p.pic_type == 2 && !p.bytes.starts_with(&[0xff, 0xd8]))
        {
            return Err(Error::format("Invalid RTF picture data"));
        }
        let (mime, ext) = match p.pic_type {
            1 => ("image/png", "png"),
            2 => ("image/jpeg", "jpg"),
            3 => ("image/wmf", "wmf"),
            _ => ("image/emf", "emf"),
        };
        let ri = self.doc.resources.len();
        let path = format!("assets/rtf-picture-{ri}.{ext}");
        let bytes = std::mem::take(&mut p.bytes);
        let (gw, w, gh, h, sx, sy) = (
            p.goal_width,
            p.width,
            p.goal_height,
            p.height,
            p.scale_x,
            p.scale_y,
        );
        let pic_type = p.pic_type;
        self.doc.resources.push(Resource {
            id: format!("picture-{ri}"),
            path: path.clone(),
            media_type: mime.to_owned(),
            properties: String::new(),
            data: Some(bytes),
        });
        let para = self.ensure_paragraph(parent_state)?;
        let img = self.make(Some(para), NodeKind::Image, "img")?;
        self.doc.nodes[img].set_attribute("src", path)?;
        if gw != 0 || w != 0 {
            let val = if gw != 0 {
                f64::from(gw) / 15.0
            } else {
                f64::from(w)
            } * f64::from(sx)
                / 100.0;
            self.doc.nodes[img].set_attribute("width", format!("{val:.4}"))?;
        }
        if gh != 0 || h != 0 {
            let val = if gh != 0 {
                f64::from(gh) / 15.0
            } else {
                f64::from(h)
            } * f64::from(sy)
                / 100.0;
            self.doc.nodes[img].set_attribute("height", format!("{val:.4}"))?;
        }
        self.last_picture = pic_type == 1 || pic_type == 2;
        Ok(())
    }

    fn field_start(&mut self, st: &mut RtfState) -> Result<()> {
        if self.fields.len() >= 10_000 {
            return Err(Error::limit("RTF field limit exceeded"));
        }
        let idx = self.fields.len();
        self.fields.push(RtfField {
            instruction: String::new(),
            href: None,
            ready: false,
        });
        st.field = Some(idx);
        self.run_flush()
    }

    fn field_link(&mut self, idx: usize) {
        let field = &mut self.fields[idx];
        if field.ready {
            return;
        }
        field.ready = true;
        let instr = std::mem::take(&mut field.instruction);
        let mut cursor = instr.as_str();
        let Some(cmd) = next_field_token(&mut cursor) else {
            return;
        };
        if !cmd.eq_ignore_ascii_case("HYPERLINK") {
            return;
        }
        let mut url = String::new();
        let mut anchor = String::new();
        while let Some(tok) = next_field_token(&mut cursor) {
            if tok.starts_with('\\') {
                if tok.eq_ignore_ascii_case("\\l") {
                    if let Some(a) = next_field_token(&mut cursor) {
                        anchor = a;
                    }
                } else if tok.eq_ignore_ascii_case("\\o") || tok.eq_ignore_ascii_case("\\t") {
                    let _ = next_field_token(&mut cursor);
                } else if !tok.eq_ignore_ascii_case("\\m") && !tok.eq_ignore_ascii_case("\\n") {
                    return;
                }
            } else if url.is_empty() {
                url = tok;
            }
        }
        if url.is_empty() && anchor.is_empty() {
            return;
        }
        let mut href = String::new();
        if !url.is_empty() {
            href.push_str(&url);
        }
        if !anchor.is_empty() {
            href.push_str(if url.is_empty() { "#bookmark-" } else { "#" });
            href.push_str(&uri_path(&anchor));
        }
        field.href = Some(href);
    }

    fn note_reference(&mut self, st: &RtfState) -> Result<()> {
        if self.pending_note_ref.is_some() {
            return Err(Error::format("Unexpected duplicate RTF note reference"));
        }
        if self.notes.len() >= 10_000 {
            return Err(Error::limit("RTF note limit exceeded"));
        }
        self.run_flush()?;
        let para = self.ensure_paragraph(st)?;
        let n = self.notes.len() + 1;
        let a = self.make(Some(para), NodeKind::Link, "a")?;
        self.doc.nodes[a].set_attribute("id", format!("rtf-ref-{n}"))?;
        self.doc.nodes[a].set_attribute("href", format!("#rtf-note-{n}"))?;
        self.doc.nodes[a].set_attribute("role", "doc-noteref")?;
        self.make_text(a, n.to_string())?;
        self.pending_note_ref = Some(a);
        Ok(())
    }

    fn note_start(&mut self, st: &mut RtfState) -> Result<()> {
        if st.note.is_some() || self.active_note.is_some() {
            return Err(Error::format("Nested RTF footnotes unsupported"));
        }
        self.run_flush()?;
        self.ensure_paragraph(st)?;
        if self.notes.len() >= 10_000 {
            return Err(Error::limit("RTF note limit exceeded"));
        }
        if self.pending_note_ref.is_none() {
            self.note_reference(st)?;
        }
        self.pending_note_ref = None;
        let idx = self.notes.len();
        let node = self.make(None, NodeKind::Note, "aside")?;
        self.doc.nodes[node].set_attribute("id", format!("rtf-note-{}", idx + 1))?;
        self.doc.nodes[node].set_attribute("role", "doc-footnote")?;
        self.notes.push(RtfNote {
            node,
            paragraph: self.paragraph,
        });
        self.note_lists = self.lists.clone();
        st.note = Some(idx);
        st.field = None;
        st.list_id = 0;
        st.list_level = 0;
        st.list_text = false;
        self.active_note = Some(idx);
        self.paragraph = None;
        self.last_picture = false;
        Ok(())
    }

    fn note_finish(&mut self, st: &RtfState) -> Result<()> {
        let Some(n_idx) = st.note else {
            return Err(Error::format("Invalid RTF footnote end"));
        };
        if self.active_note != Some(n_idx) {
            return Err(Error::format("Unbalanced RTF footnote end"));
        }
        self.run_flush()?;
        let para = self.ensure_paragraph(st)?;
        let a = self.make(Some(para), NodeKind::Link, "a")?;
        self.doc.nodes[a].set_attribute("href", format!("#rtf-ref-{}", n_idx + 1))?;
        self.doc.nodes[a].set_attribute("role", "doc-backlink")?;
        self.make_text(a, "\u{21a9}".to_owned())?;
        self.paragraph = self.notes[n_idx].paragraph;
        self.lists = self.note_lists.clone();
        self.active_note = None;
        self.last_picture = false;
        Ok(())
    }

    fn destination_finish(&mut self, st: &RtfState, parent: &RtfState) -> Result<()> {
        if st.destination >= DEST_LIST_TABLE {
            self.number_finish(st, parent)?;
        }
        if st.note.is_some() && st.note != parent.note {
            self.note_finish(st)?;
        }
        if st.list_text && !parent.list_text {
            self.run_flush()?;
            self.paragraph_style(parent)?;
        }
        if st.destination == DEST_BKMK && parent.destination != DEST_BKMK {
            let trimmed = self.bookmark.trim().to_owned();
            if !trimmed.is_empty() {
                let para = self.ensure_paragraph(st)?;
                let span = self.make(Some(para), NodeKind::Element, "span")?;
                self.doc.nodes[span].set_attribute("id", format!("bookmark-{trimmed}"))?;
            }
        }
        if st.destination == DEST_TITLE && parent.destination != DEST_TITLE {
            let title = self.title_buf.clone();
            self.doc.title.clone_from(&title);
            self.doc.nodes[self.title_text].text = Some(title);
        }
        Ok(())
    }

    fn table_control(&mut self, st: &RtfState, word: &str, value: i64, has: bool) -> Result<bool> {
        if self.active_note.is_some()
            && (matches!(word, "trowd" | "cell" | "row" | "cellx" | "trleft")
                || word.starts_with("clm")
                || word.starts_with("clvm"))
        {
            return Err(Error::format("RTF tables inside footnotes unsupported"));
        }
        match word {
            "trowd" => {
                if self.row.is_some() {
                    return Err(Error::format("Nested RTF \\trowd"));
                }
                self.run_flush()?;
                self.paragraph = None;
                self.last_picture = false;
                self.lists.depth = 0;
                if self.table.is_none() {
                    let tbl = self.make(Some(self.body), NodeKind::Table, "table")?;
                    self.table = Some(tbl);
                    self.owner = [None; 256];
                }
                let tbl = self.table.expect("set");
                let r = self.make(Some(tbl), NodeKind::Row, "tr")?;
                self.row = Some(r);
                self.cell = None;
                self.cell_count = 0;
                self.def_count = 0;
                self.row_left = 0;
                self.pending_h = 0;
                self.pending_v = 0;
            }
            "cellx" => {
                if self.row.is_none()
                    || !has
                    || !(-10_000_000..=10_000_000).contains(&value)
                    || (self.def_count > 0 && value <= self.boundaries[self.def_count - 1])
                {
                    return Err(Error::format("Invalid RTF \\cellx"));
                }
                if self.def_count == 256 {
                    return Err(Error::limit("RTF table column limit exceeded"));
                }
                self.horizontal[self.def_count] = self.pending_h;
                self.vertical[self.def_count] = self.pending_v;
                self.pending_h = 0;
                self.pending_v = 0;
                self.boundaries[self.def_count] = value;
                self.def_count += 1;
            }
            "cell" => {
                if self.row.is_none() {
                    return Err(Error::format("RTF \\cell outside row"));
                }
                self.run_flush()?;
                if self.cell.is_none() {
                    self.ensure_paragraph(st)?;
                }
                self.cell = None;
                self.paragraph = None;
                self.last_picture = false;
                self.cell_count += 1;
            }
            "row" => {
                let Some(row) = self.row else {
                    return Err(Error::format("RTF \\row outside row"));
                };
                self.run_flush()?;
                if self.cell.is_some()
                    || self.cell_count == 0
                    || self.pending_h != 0
                    || self.pending_v != 0
                    || (self.def_count != 0 && self.def_count != self.cell_count)
                {
                    return Err(Error::format("Invalid RTF \\row state"));
                }
                for i in 0..self.def_count {
                    self.doc.nodes[self.cells[i]]
                        .set_attribute("data-rtf-cellx", self.boundaries[i].to_string())?;
                }
                self.doc.nodes[row]
                    .set_attribute("data-rtf-row-left", self.row_left.to_string())?;
                self.row_merge(row)?;
                self.row = None;
                self.cell = None;
                self.paragraph = None;
                self.last_picture = false;
            }
            "intbl" => {}
            "itap" => {
                if !has || !(0..=1).contains(&value) {
                    return Err(Error::format("Unsupported nested RTF table"));
                }
            }
            "trleft" => {
                if self.row.is_none() || !has || !(-10_000_000..=10_000_000).contains(&value) {
                    return Err(Error::format("Invalid RTF \\trleft"));
                }
                self.row_left = value;
            }
            "clmgf" | "clmrg" | "clvmgf" | "clvmrg" => {
                if self.row.is_none() {
                    return Err(Error::format("RTF merge outside row"));
                }
                let flag = if word == "clmgf" || word == "clvmgf" {
                    1
                } else {
                    2
                };
                let slot = if word.starts_with("clv") {
                    &mut self.pending_v
                } else {
                    &mut self.pending_h
                };
                if *slot != 0 {
                    return Err(Error::format("Duplicate RTF merge flag"));
                }
                *slot = flag;
            }
            "nestcell" | "nestrow" => {
                return Err(Error::format("Nested RTF tables unsupported"));
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn row_merge(&mut self, row: usize) -> Result<()> {
        // Detach existing physical cells from row so we can re-link merged owners cleanly.
        self.doc.nodes[row].first_child = None;
        let mut i = 0usize;
        while i < self.cell_count {
            let mut end = i + 1;
            let h = if self.def_count > 0 {
                self.horizontal[i]
            } else {
                0
            };
            if h == 2 {
                return Err(Error::format("Invalid RTF horizontal merge"));
            }
            if h == 1 {
                while end < self.cell_count && self.horizontal[end] == 2 {
                    end += 1;
                }
            }
            let left = if self.def_count > 0 {
                if i > 0 {
                    self.boundaries[i - 1]
                } else {
                    self.row_left
                }
            } else {
                0
            };
            let mut right = 0i64;
            let mut v = 0u8;
            if self.def_count > 0 {
                right = self.boundaries[end - 1];
                for k in i..end {
                    if self.vertical[k] != 0 {
                        if v != 0 && v != self.vertical[k] {
                            return Err(Error::format("Conflicting RTF vertical merge"));
                        }
                        v = self.vertical[k];
                    }
                }
            }
            let (td, rows) = if v == 2 {
                let td =
                    self.owner[i].ok_or_else(|| Error::format("Invalid RTF vertical merge"))?;
                let rows = self.owner_rows[i] + 1;
                if self.owner_span[i] != end - i
                    || self.owner_left[i] != left
                    || self.owner_right[i] != right
                {
                    return Err(Error::format("Invalid RTF vertical merge"));
                }
                for k in i..end {
                    if self.owner[k] != Some(td)
                        || self.owner_span[k] != end - i
                        || self.owner_rows[k] + 1 != rows
                    {
                        return Err(Error::format("Invalid RTF vertical merge"));
                    }
                }
                self.doc.nodes[td].set_attribute("rowspan", rows.to_string())?;
                for k in i..end {
                    self.reparent_as_cont(td, self.cells[k])?;
                }
                (td, rows)
            } else {
                let td = self.cells[i];
                self.append_existing(row, td);
                if end - i > 1 {
                    self.doc.nodes[td].set_attribute("colspan", (end - i).to_string())?;
                }
                for k in (i + 1)..end {
                    self.reparent_as_cont(td, self.cells[k])?;
                }
                (td, 1)
            };
            for k in i..end {
                self.owner[k] = (v != 0).then_some(td);
                self.owner_span[k] = end - i;
                self.owner_rows[k] = rows;
                self.owner_left[k] = left;
                self.owner_right[k] = right;
            }
            i = end;
        }
        for slot in &mut self.owner[i..] {
            *slot = None;
        }
        Ok(())
    }

    fn reparent_as_cont(&mut self, parent: usize, cell: usize) -> Result<()> {
        self.doc.nodes[cell].name = Some(format!("{XHTML_NS}div"));
        self.doc.nodes[cell].kind = NodeKind::Element;
        if !has_visible_content(&self.doc, cell) {
            self.doc.nodes[cell].set_attribute("style", "display:none;")?;
        }
        self.append_existing(parent, cell);
        Ok(())
    }
}

fn has_visible_content(d: &Document, node: usize) -> bool {
    let mut c = d.nodes[node].first_child;
    while let Some(ci) = c {
        let n = &d.nodes[ci];
        if matches!(n.kind, NodeKind::Image | NodeKind::Break) {
            return true;
        }
        if n.kind == NodeKind::Text
            && n.text.as_deref().is_some_and(|s| {
                s.bytes()
                    .any(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
            })
        {
            return true;
        }
        if has_visible_content(d, ci) {
            return true;
        }
        c = n.next_sibling;
    }
    false
}

fn style_control(st: &mut RtfState, word: &str, value: i64, has: bool) -> Result<()> {
    match word {
        "b" | "i" | "ul" | "ulnone" | "strike" => {
            let key = match word {
                "b" => P_BOLD,
                "i" => P_ITALIC,
                "ul" | "ulnone" => P_UNDERLINE,
                _ => P_STRIKE,
            };
            st.properties[key] = i32::from(word != "ulnone" && (!has || value != 0));
            st.specified |= 1u32 << key;
        }
        "fs" => {
            if !has || !(1..=32767).contains(&value) {
                return Err(Error::format("Invalid RTF \\fs size"));
            }
            st.properties[P_SIZE] = value as i32;
            st.specified |= 1u32 << P_SIZE;
        }
        "cf" | "highlight" => {
            if !has || !(0..4096).contains(&value) {
                return Err(Error::format("Invalid RTF color index"));
            }
            let key = if word == "cf" { P_COLOR } else { P_BG };
            st.properties[key] = value as i32;
            st.specified |= 1u32 << key;
        }
        "ql" => {
            st.properties[P_ALIGN] = 0;
            st.specified |= 1u32 << P_ALIGN;
        }
        "qr" => {
            st.properties[P_ALIGN] = 1;
            st.specified |= 1u32 << P_ALIGN;
        }
        "qc" => {
            st.properties[P_ALIGN] = 2;
            st.specified |= 1u32 << P_ALIGN;
        }
        "qj" => {
            st.properties[P_ALIGN] = 3;
            st.specified |= 1u32 << P_ALIGN;
        }
        "ltrpar" => {
            st.properties[P_DIR] = 1;
            st.specified |= 1u32 << P_DIR;
        }
        "rtlpar" => {
            st.properties[P_DIR] = 2;
            st.specified |= 1u32 << P_DIR;
        }
        "plain" => {
            for slot in &mut st.properties[..P_ALIGN] {
                *slot = 0;
            }
            st.font = -1;
            st.font_set = true;
            st.specified |= (1u32 << P_ALIGN) - 1;
        }
        "pard" => {
            for slot in &mut st.properties[P_ALIGN..] {
                *slot = 0;
            }
            st.specified &= (1u32 << P_ALIGN) - 1;
            if !st.list_text {
                st.list_id = 0;
                st.list_level = 0;
            }
        }
        "ls" => {
            if !has || value < 0 || value > i64::from(i32::MAX) {
                return Err(Error::format("Invalid RTF \\ls value"));
            }
            st.list_id = value as i32;
        }
        "ilvl" => {
            if !has || !(0..=8).contains(&value) {
                return Err(Error::format("Invalid RTF \\ilvl value"));
            }
            st.list_level = value as i32;
        }
        "li" | "ri" | "fi" | "sb" | "sa" | "sl" | "slmult" => {
            if !has || !(-10_000_000..=10_000_000).contains(&value) {
                return Err(Error::format("Invalid RTF layout measurement"));
            }
            let key = match word {
                "li" => P_LEFT,
                "ri" => P_RIGHT,
                "fi" => P_INDENT,
                "sb" => P_BEFORE,
                "sa" => P_AFTER,
                "sl" => P_LEADING,
                _ => P_MULTIPLE,
            };
            st.properties[key] = value as i32;
            st.specified |= 1u32 << key;
        }
        _ => {}
    }
    Ok(())
}

fn rtf_number_format(fmt: i32) -> Option<&'static str> {
    match fmt {
        0 => Some("decimal"),
        1 => Some("upperRoman"),
        2 => Some("lowerRoman"),
        3 => Some("upperLetter"),
        4 => Some("lowerLetter"),
        22 => Some("decimalZero"),
        _ => None,
    }
}

fn next_field_token(cursor: &mut &str) -> Option<String> {
    let s = cursor.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if s.is_empty() {
        *cursor = s;
        return None;
    }
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let quoted = bytes[0] == b'"';
    if quoted {
        i += 1;
    }
    let mut out = String::new();
    while i < bytes.len() {
        let ch = s[i..].chars().next()?;
        if quoted {
            if ch == '"' {
                *cursor = &s[i + 1..];
                return Some(out);
            }
            if ch == '\\'
                && let Some(next) = s[i + 1..].chars().next()
                && (next == '"' || next == '\\')
            {
                out.push(next);
                i += 1 + next.len_utf8();
                continue;
            }
        } else if ch.is_ascii_whitespace() {
            break;
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    if quoted {
        return None;
    }
    *cursor = &s[i..];
    Some(out)
}

fn hex_val(b: u8) -> Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(Error::format("Invalid RTF hex digit")),
    }
}

#[cfg(test)]
mod fallback_tests {
    use super::parse_rtf;

    #[test]
    fn unicode_fallback_stops_at_group_delimiters() {
        for (rtf, expected) in [
            (br"{\rtf1\uc1{\u945}X}".as_slice(), "αX"),
            (br"{\rtf1\uc1\u945{X}Y}".as_slice(), "αXY"),
            (br"{\rtf1\uc1\u945{\*\unknown ignored}X}".as_slice(), "αX"),
            (br"{\rtf1\uc1\u945\{X}".as_slice(), "αX"),
        ] {
            assert_eq!(parse_rtf(rtf).unwrap().text(), expected);
        }
    }
}
