// SPDX-License-Identifier: MIT
//! Host-supplied, document-local fallback faces for rendering and text extraction.
use crate::{PdfFormFont, PdfOpenOptions};
use exreader_core::error::{Error, Limits, Result, Status};
use hayro_interpret::font::{FontData, FontQuery, StandardFont};
use hayro_interpret::hayro_cmap::CidFamily;
use skrifa::{MetadataProvider, string::StringId};
use std::sync::Arc;

/// A shared OpenType face, also usable when writing form appearances.
pub type PdfFallbackFont = PdfFormFont;

struct Face {
    data: FontData,
    index: u32,
    names: Vec<String>,
    latin: bool,
    han: bool,
    kana: bool,
    hangul: bool,
}

impl Face {
    fn new(font: &PdfFallbackFont) -> Result<Self> {
        let face = font.font_ref()?;
        let cmap = face.charmap();
        let has = |c: char| cmap.map(c).is_some_and(|id| id.to_u32() != 0);
        let names = [
            StringId::POSTSCRIPT_NAME,
            StringId::FAMILY_NAME,
            StringId::FULL_NAME,
        ]
        .iter()
        .filter_map(|&key| face.localized_strings(key).english_or_first())
        .map(|n| n.to_string())
        .collect();
        Ok(Self {
            data: Arc::new(font.data.clone()),
            index: font.face_index(),
            names,
            latin: has('A') || has('a'),
            han: has('\u{4e00}') || has('\u{4e2d}'),
            kana: has('\u{3042}'),
            hangul: has('\u{ac00}'),
        })
    }

    fn matches_name(&self, name: &str) -> bool {
        let name = name
            .split_once('+')
            .filter(|(prefix, _)| {
                prefix.len() == 6 && prefix.bytes().all(|b| b.is_ascii_uppercase())
            })
            .map_or(name, |(_, name)| name);
        let family = name.split(['-', ',']).next().unwrap_or(name);
        self.names
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name) || n.eq_ignore_ascii_case(family))
    }
    fn score(&self, query: &FontQuery) -> u8 {
        match query {
            FontQuery::Standard(s) => {
                if self.matches_name(s.postscript_name()) {
                    3
                } else {
                    u8::from(self.latin)
                }
            }
            FontQuery::Fallback(q) => {
                if [&q.post_script_name, &q.font_name, &q.font_family]
                    .into_iter()
                    .flatten()
                    .any(|name| self.matches_name(name))
                {
                    return 3;
                }
                match q.character_collection.as_ref().map(|c| &c.family) {
                    Some(CidFamily::AdobeJapan1) => {
                        if self.kana {
                            2
                        } else {
                            u8::from(self.han)
                        }
                    }
                    Some(CidFamily::AdobeKorea1) => {
                        if self.hangul {
                            2
                        } else {
                            u8::from(self.han)
                        }
                    }
                    Some(CidFamily::AdobeGB1 | CidFamily::AdobeCNS1) => u8::from(self.han),
                    Some(_) => 1,
                    None => u8::from(self.latin),
                }
            }
        }
    }
}

impl PdfOpenOptions {
    /// Use only embedded and explicitly supplied fonts for page painting.
    /// Symbol and ZapfDingbats have dedicated built-in glyph mappings.
    #[must_use]
    pub fn host_fonts_only(mut self) -> Self {
        let settings = self.interpreter_settings.get_or_insert_default();
        let builtin = settings.font_resolver.clone();
        settings.font_resolver = Arc::new(move |query| match query {
            FontQuery::Standard(StandardFont::Symbol | StandardFont::ZapfDingBats) => {
                builtin(query)
            }
            _ => None,
        });
        self
    }

    /// Install an ordered set of at most 32 faces. A matching PDF family or
    /// PostScript name takes priority, then script coverage and list order.
    /// Embedded fonts retain priority. Symbol and Dingbats retain their
    /// dedicated encodings. The resolver is shared by extraction and drawing.
    pub fn with_fallback_fonts(mut self, fonts: &[PdfFallbackFont]) -> Result<Self> {
        if fonts.is_empty() {
            return Err(Error::argument(
                "An ordered PDF fallback list must contain a face",
            ));
        }
        if fonts.len() > 32 {
            return Err(Error::limit("Too many PDF fallback faces"));
        }
        let mut total = 0u64;
        let mut faces = Vec::new();
        for font in fonts {
            total = total.saturating_add(font.data.len() as u64);
            if total > Limits::MAX_INPUT {
                return Err(Error::limit("PDF fallback font data exceeds 128 MiB"));
            }
            let face = Face::new(font)
                .map_err(|_| Error::new(Status::Font, "Invalid PDF fallback face"))?;
            faces.push(face);
        }
        let settings = self.interpreter_settings.get_or_insert_default();
        let prior = settings.font_resolver.clone();
        settings.font_resolver = Arc::new(move |query| {
            if matches!(
                query,
                FontQuery::Standard(StandardFont::Symbol | StandardFont::ZapfDingBats)
            ) {
                return prior(query);
            }
            let best = faces.iter().rev().max_by_key(|f| f.score(query))?;
            if best.score(query) == 0 {
                return prior(query);
            }
            Some((best.data.clone(), best.index))
        });
        Ok(self)
    }
}
