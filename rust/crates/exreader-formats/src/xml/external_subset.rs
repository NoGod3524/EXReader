// SPDX-License-Identifier: MIT
//! Non-validating XML mode for EPUB and KF8 content with an unread external subset.
//! Expat skips unresolved named references in this mode. Never fetch or
//! evaluate a DTD. The strict tree builder still checks the remaining XML.

use quick_xml::{Reader, events::Event};

// XML 1.0 NameStartChar without ':' (the SDK enables namespace processing).
fn name_start(c: char) -> bool {
    matches!(c, 'A'..='Z'|'_'|'a'..='z'|'\u{c0}'..='\u{d6}'|'\u{d8}'..='\u{f6}'|
        '\u{f8}'..='\u{2ff}'|'\u{370}'..='\u{37d}'|'\u{37f}'..='\u{1fff}'|
        '\u{200c}'..='\u{200d}'|'\u{2070}'..='\u{218f}'|'\u{2c00}'..='\u{2fef}'|
        '\u{3001}'..='\u{d7ff}'|'\u{f900}'..='\u{fdcf}'|'\u{fdf0}'..='\u{fffd}'|
        '\u{10000}'..='\u{effff}')
}

fn unresolved(name: &str) -> bool {
    if matches!(name, "amp" | "lt" | "gt" | "quot" | "apos") {
        return false;
    }
    let mut chars = name.chars();
    chars.next().is_some_and(name_start) && chars.all(|c| {
        name_start(c)
            || matches!(c,'-'|'.'|'0'..='9'|'\u{b7}'|'\u{300}'..='\u{36f}'|'\u{203f}'..='\u{2040}')
    })
}

pub(super) fn skip_unread_references(text: &str) -> Option<String> {
    let mut reader = Reader::from_str(text);
    let mut external = false;
    let mut depth = 0usize;
    let mut copied = 0;
    let mut result = String::new();
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event().ok()?;
        let end = reader.buffer_position() as usize;
        let mut omit = |from: usize, to: usize| {
            result.push_str(&text[copied..from]);
            copied = to;
        };
        match event {
            Event::Decl(decl) => {
                if decl
                    .standalone()
                    .transpose()
                    .ok()?
                    .is_some_and(|v| v.as_ref() == b"yes")
                {
                    return None;
                }
            }
            Event::DocType(dtd) => {
                let raw = std::str::from_utf8(&dtd).ok()?;
                // The parser validates the external identifier and declaration
                // syntax. Internal declarations remain on the strict path.
                if raw.contains('[')
                    || !matches!(
                        raw.split_ascii_whitespace().nth(1),
                        Some("SYSTEM" | "PUBLIC")
                    )
                {
                    return None;
                }
                external = true;
            }
            Event::Start(_) | Event::Empty(_) if !external => return None,
            Event::Start(_) | Event::Empty(_) => {
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                    if depth > super::MAX_TREE_DEPTH + 1 {
                        return None;
                    }
                }
                // The tokenizer reports reference events for content but leaves
                // attributes escaped. Only visit quoted attribute values.
                let mut rest = text.get(start..end)?;
                while let Some(index) = rest.find(['"', '\'']) {
                    let quote = rest.as_bytes()[index] as char;
                    rest = &rest[index + 1..];
                    let close = rest.find(quote)?;
                    let mut value = &rest[..close];
                    while let Some(at) = value.find('&') {
                        let from = end - rest.len() + close - value.len() + at;
                        value = &value[at + 1..];
                        let stop = value.find(';')?;
                        if unresolved(&value[..stop]) {
                            omit(from, from + stop + 2);
                        }
                        value = &value[stop + 1..];
                    }
                    rest = &rest[close + 1..];
                }
            }
            Event::End(_) => depth = depth.checked_sub(1)?,
            Event::GeneralRef(name)
                if external && depth > 0 && unresolved(std::str::from_utf8(&name).ok()?) =>
            {
                omit(start, end);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if copied == 0 {
        return None;
    }
    result.push_str(&text[copied..]);
    Some(result)
}
