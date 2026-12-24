// SPDX-License-Identifier: MIT

//! W3C SSML 1.0 chunk generator mirroring `exr_document_ssml` in
//! `include/exr/layout.h` and `src/ssml.c`.

use exreader_core::document::{DocNode, Document, EPUB_NS, NodeKind, XML_NS};
use exreader_core::error::{Control, Error, Result, check_cancelled};
use exreader_core::text::has_token;

use crate::pager::Publication;

/// Emit `"Note."` / `"注。"` hints instead of silently omitting notes.
pub const SSML_HINT_NOTES: u32 = 1;
/// Emit `"Image."` / `"图。"` hints instead of silently omitting images.
pub const SSML_HINT_IMAGES: u32 = 2;
/// Emit `"Table."` / `"表。"` hints instead of silently omitting tables.
pub const SSML_HINT_TABLES: u32 = 4;

const DEFAULT_SSML_MAX_CHARS: usize = 800;
const MAX_SSML_CHARS: usize = 65_536;

/// Opaque resume position for chunked SSML generation (`exr_ssml_position`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SsmlPosition {
    /// Publication part index.
    pub part: usize,
    /// UTF-8 byte offset within the part text.
    pub offset: usize,
    /// DOM node index within the part document.
    pub node: usize,
}

/// Alignment entry mapping one spoken `<s>` element to its source text range
/// (`exr_ssml_sentence`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SsmlSentence {
    /// Source publication part index.
    pub part: usize,
    /// Inclusive start UTF-8 byte offset in the part text.
    pub start_offset: usize,
    /// Exclusive end UTF-8 byte offset in the part text.
    pub end_offset: usize,
    /// Inclusive start UTF-8 byte offset of sentence text inside [`SsmlChunk::ssml`].
    pub ssml_start: usize,
    /// Exclusive end UTF-8 byte offset of sentence text inside [`SsmlChunk::ssml`].
    pub ssml_end: usize,
}

/// Generated W3C SSML 1.0 chunk and sentence map (`exr_ssml_chunk`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsmlChunk {
    /// Well-formed W3C SSML 1.0 XML with no presentation styles.
    pub ssml: String,
    /// Sentence alignment entries in emission order.
    pub sentences: Vec<SsmlSentence>,
    /// Number of emitted Unicode scalar characters (excluding markup).
    pub characters: usize,
    /// Resume position for the next chunk.
    pub next: SsmlPosition,
    /// True when no further linear reading-order parts remain.
    pub end: bool,
}

struct SsmlWriter {
    xml: String,
    sentences: Vec<SsmlSentence>,
    characters: usize,
    block: usize,
    language: &'static str,
    in_paragraph: bool,
    in_sentence: bool,
}

impl SsmlWriter {
    fn new() -> Self {
        Self {
            xml: String::from(
                "<speak xmlns=\"http://www.w3.org/2001/10/synthesis\" version=\"1.0\" xml:lang=\"zh-CN\">",
            ),
            sentences: Vec::new(),
            characters: 0,
            block: 0,
            language: "zh-CN",
            in_paragraph: false,
            in_sentence: false,
        }
    }

    fn push_escaped(&mut self, text: &str) {
        if text.bytes().any(|b| matches!(b, b'&' | b'<' | b'>')) {
            for ch in text.chars() {
                match ch {
                    '&' => self.xml.push_str("&amp;"),
                    '<' => self.xml.push_str("&lt;"),
                    '>' => self.xml.push_str("&gt;"),
                    _ => self.xml.push(ch),
                }
            }
        } else {
            self.xml.push_str(text);
        }
    }

    fn end_sentence(&mut self) {
        if !self.in_sentence {
            return;
        }
        if let Some(last) = self.sentences.last_mut() {
            last.ssml_end = self.xml.len();
        }
        self.in_sentence = false;
        self.xml.push_str("</s>");
    }

    fn end_paragraph(&mut self, pause: bool) {
        if !self.in_paragraph {
            return;
        }
        self.end_sentence();
        self.xml.push_str("</p>");
        self.in_paragraph = false;
        if pause {
            self.xml.push_str("<break time=\"300ms\"/>");
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit(
        &mut self,
        text: &str,
        characters: usize,
        part: usize,
        start: usize,
        end: usize,
        block: usize,
        lang: &'static str,
    ) {
        if self.in_paragraph && self.block != block {
            self.end_paragraph(true);
        }
        if !self.in_paragraph {
            self.xml.push_str("<p>");
            self.in_paragraph = true;
            self.block = block;
        }
        if self.in_sentence
            && (self.language != lang
                || self.sentences.last().is_some_and(|s| s.end_offset != start))
        {
            self.end_sentence();
        }
        if !self.in_sentence {
            self.xml.push_str("<s xml:lang=\"");
            self.xml.push_str(lang);
            self.xml.push_str("\">");
            let pos = self.xml.len();
            self.sentences.push(SsmlSentence {
                part,
                start_offset: start,
                end_offset: start,
                ssml_start: pos,
                ssml_end: pos,
            });
            self.language = lang;
            self.in_sentence = true;
        }
        self.push_escaped(text);
        if let Some(last) = self.sentences.last_mut() {
            last.end_offset = end;
        }
        self.characters += characters;
    }
}

fn ssml_omit_kind(n: &DocNode) -> u32 {
    let role = n.attribute("role");
    let epub_type_ns = format!("{EPUB_NS}type");
    let ty = n
        .attribute(&epub_type_ns)
        .or_else(|| n.attribute("epub:type"));
    if n.kind == NodeKind::Table {
        return SSML_HINT_TABLES;
    }
    if n.kind == NodeKind::Image {
        return SSML_HINT_IMAGES;
    }
    if n.kind == NodeKind::Note
        || has_token(ty, "noteref")
        || has_token(ty, "footnote")
        || has_token(ty, "endnote")
        || has_token(role, "doc-noteref")
        || has_token(role, "doc-footnote")
        || has_token(role, "doc-endnote")
    {
        return SSML_HINT_NOTES;
    }
    0
}

fn ssml_language(doc: &Document, mut index: usize) -> &'static str {
    let xml_lang_ns = format!("{XML_NS}lang");
    let mut found: Option<&str> = None;
    let nodes = doc.nodes();
    while index < nodes.len() {
        let n = &nodes[index];
        let lang = n
            .attribute(&xml_lang_ns)
            .or_else(|| n.attribute("xml:lang"))
            .or_else(|| n.attribute("lang"));
        if let Some(l) = lang
            && !l.is_empty()
        {
            found = Some(l);
            break;
        }
        match n.parent {
            Some(p) => index = p,
            None => break,
        }
    }
    let lang = found.or_else(|| doc.language()).unwrap_or("");
    let b = lang.as_bytes();
    if b.len() >= 2
        && b[0].eq_ignore_ascii_case(&b'e')
        && b[1].eq_ignore_ascii_case(&b'n')
        && (b.len() == 2 || b[2] == b'-')
    {
        "en-US"
    } else {
        "zh-CN"
    }
}

fn ssml_after(doc: &Document, mut node: usize) -> usize {
    let nodes = doc.nodes();
    loop {
        if let Some(sib) = nodes[node].next_sibling {
            return sib;
        }
        match nodes[node].parent {
            Some(p) => node = p,
            None => return nodes.len(),
        }
    }
}

/// Generate a bounded W3C SSML 1.0 chunk starting at `from`
/// (`exr_document_ssml`).
///
/// Passing `max_chars == 0` selects the default budget of `800` Unicode
/// characters. When any omission hint flag is set (`flags != 0`), `max_chars`
/// must be at least `8`.
pub fn document_ssml(
    publication: &Publication,
    from: SsmlPosition,
    max_chars: usize,
    flags: u32,
    control: Option<&Control<'_>>,
) -> Result<SsmlChunk> {
    let limit = if max_chars == 0 {
        DEFAULT_SSML_MAX_CHARS
    } else {
        max_chars
    };
    let parts = publication.parts();
    if from.part > parts.len()
        || (from.part == parts.len() && (from.offset != 0 || from.node != 0))
        || (flags & !7) != 0
        || limit > MAX_SSML_CHARS
        || (flags != 0 && limit < 8)
    {
        return Err(Error::argument(
            "Invalid SSML cursor, flags or character budget",
        ));
    }
    check_cancelled(control)?;

    let mut w = SsmlWriter::new();
    let mut next = from;

    for (part_idx, part) in parts.iter().enumerate().skip(from.part) {
        if !part.linear {
            next = SsmlPosition {
                part: part_idx + 1,
                offset: 0,
                node: 0,
            };
            continue;
        }
        check_cancelled(control)?;
        let doc = publication.load(part_idx)?;
        let text = doc.text();
        let bytes = text.as_bytes();
        let nodes = doc.nodes();
        let blocks = doc.blocks();

        let mut at = if part_idx == from.part {
            from.offset
        } else {
            0
        };
        let mut node_idx = if part_idx == from.part { from.node } else { 0 };
        if at > bytes.len()
            || node_idx > nodes.len()
            || (at < bytes.len() && (bytes[at] & 0xc0) == 0x80)
        {
            return Err(Error::argument(
                "SSML cursor is outside text or inside UTF-8",
            ));
        }

        let mut block = 0usize;
        while node_idx < nodes.len() {
            if node_idx.trailing_zeros() >= 8 {
                check_cancelled(control)?;
            }
            let n = &nodes[node_idx];
            let omit = ssml_omit_kind(n);
            let (Some(n_start), Some(n_end)) = (n.start, n.end) else {
                node_idx += 1;
                continue;
            };
            if n_end < at || (n_end == at && n_start < n_end) {
                node_idx += 1;
                continue;
            }
            if omit == 0 && n.kind != NodeKind::Text {
                node_idx += 1;
                continue;
            }
            if n_start > at {
                at = n_start;
            }
            while block + 1 < blocks.len() && at >= blocks[block + 1].start {
                block += 1;
            }
            let lang = ssml_language(&doc, node_idx);
            if omit != 0 {
                w.end_sentence();
                if (flags & omit) != 0 {
                    let english = lang == "en-US";
                    let hint = match omit {
                        SSML_HINT_IMAGES => {
                            if english {
                                "Image."
                            } else {
                                "图。"
                            }
                        }
                        SSML_HINT_TABLES => {
                            if english {
                                "Table."
                            } else {
                                "表。"
                            }
                        }
                        _ => {
                            if english {
                                "Note."
                            } else {
                                "注。"
                            }
                        }
                    };
                    let chars = if english { hint.len() } else { 2 };
                    if chars > limit - w.characters {
                        break;
                    }
                    w.emit(hint, chars, part_idx, at, n_end, block, lang);
                    w.end_sentence();
                }
                at = n_end;
                node_idx = ssml_after(&doc, node_idx);
            } else {
                while at < n_end && w.characters < limit {
                    let slice = text
                        .get(at..n_end)
                        .ok_or_else(|| Error::encoding("Invalid SSML source UTF-8"))?;
                    let Some(ch) = slice.chars().next() else {
                        break;
                    };
                    let start = at;
                    at += ch.len_utf8();
                    let cp = ch as u32;
                    if (cp < 32 && cp != 9 && cp != 10 && cp != 13) || cp == 0xfffe || cp == 0xffff
                    {
                        continue;
                    }
                    w.emit(&text[start..at], 1, part_idx, start, at, block, lang);
                    if matches!(ch, '.' | '!' | '?' | '。' | '！' | '？' | '；') {
                        w.end_sentence();
                    }
                }
                if at == n_end {
                    node_idx += 1;
                }
            }
            if w.characters == limit {
                break;
            }
        }

        next = if node_idx == nodes.len() {
            SsmlPosition {
                part: part_idx + 1,
                offset: 0,
                node: 0,
            }
        } else {
            SsmlPosition {
                part: part_idx,
                offset: at,
                node: node_idx,
            }
        };
        let end_pause = !blocks.is_empty() && at >= blocks[block].end;
        w.end_paragraph(end_pause);
        if w.characters > 0 {
            break;
        }
    }

    while next.part < parts.len() && !parts[next.part].linear {
        next.part += 1;
    }
    let end = next.part == parts.len();
    w.xml.push_str("</speak>");
    check_cancelled(control)?;
    Ok(SsmlChunk {
        ssml: w.xml,
        sentences: w.sentences,
        characters: w.characters,
        next,
        end,
    })
}
