// SPDX-License-Identifier: MIT

//! ISO 32000 `/PageLabels` number tree parser matching `src/pdf_labels.c`.

use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use exreader_core::fixed::FixedPage;
use hayro_syntax::object::{Array, Dict, Name, Object, ObjectIdentifier};
use hayro_syntax::xref::XRef;

use crate::encoding::decode_pdf_text_string;

const MAX_DEPTH: usize = 32;
const MAX_NODES: usize = 32_768;
const MAX_LABEL_LEN: usize = 65_536;

/// Populate `pages[i].label` from catalog `/PageLabels` if present and valid.
///
/// Mirrors EXReader's contract: malformed optional `/PageLabels` clears labels
/// cleanly without failing document open, while cancellation and limits propagate.
pub fn apply_page_labels(
    xref: &XRef,
    pages: &mut [FixedPage],
    title_len: usize,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let mut labels: Vec<_> = pages.iter().map(|p| p.label.clone()).collect();
    apply_strings(xref, &mut labels, title_len, control)?;
    for (p, label) in pages.iter_mut().zip(labels) {
        p.label = label;
    }
    Ok(())
}

pub(crate) fn apply_strings(
    xref: &XRef,
    pages: &mut [String],
    title_len: usize,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let Some(catalog) = xref.get::<Dict<'_>>(xref.root_id()) else {
        return Ok(());
    };
    let Some(root) = catalog.get::<Dict<'_>>(b"PageLabels") else {
        return Ok(());
    };
    if title_len > Limits::MAX_PAGE_STRING_BYTES || pages.len() > Limits::MAX_PAGES {
        return Err(Error::limit("PDF directory exceeds limit"));
    }
    let remaining =
        Limits::MAX_DIRECTORY_STRING_BYTES.saturating_sub(title_len + 1 + pages.len() * 11);
    let mut tree = LabelTree {
        pages,
        control,
        key: None,
        remaining,
        nodes: 0,
        path: Vec::new(),
        start: 1,
        prefix: String::new(),
        style: None,
    };
    let result = tree
        .visit(&root, 0)
        .and_then(|_| tree.emit_range(tree.pages.len()));
    match result {
        Ok(()) => Ok(()),
        Err(err) if err.status == exreader_core::error::Status::Cancelled => Err(err),
        Err(_) => {
            for p in &mut *pages {
                p.clear();
            }
            Ok(())
        }
    }
}

struct LabelTree<'a, 'c> {
    pages: &'a mut [String],
    control: Option<&'c Control<'c>>,
    key: Option<usize>,
    remaining: usize,
    nodes: usize,
    path: Vec<ObjectIdentifier>,
    start: u64,
    prefix: String,
    style: Option<u8>,
}

impl LabelTree<'_, '_> {
    fn visit(&mut self, dict: &Dict<'_>, depth: usize) -> Result<Option<usize>> {
        if depth >= MAX_DEPTH || self.nodes >= MAX_NODES {
            return Err(Error::limit("Invalid or oversized PDF PageLabels tree"));
        }
        self.nodes += 1;
        if let Some(id) = dict.obj_id() {
            if self.path.contains(&id) {
                return Err(Error::format("Cyclic PDF PageLabels tree"));
            }
            self.path.push(id);
        }

        let res = self.visit_inner(dict, depth);
        if dict.obj_id().is_some() {
            self.path.pop();
        }
        res
    }

    fn visit_inner(&mut self, dict: &Dict<'_>, depth: usize) -> Result<Option<usize>> {
        let nums = dict.get::<Array<'_>>(b"Nums");
        let kids = dict.get::<Array<'_>>(b"Kids");
        let has_nums = dict.contains_key(b"Nums");
        let has_kids = dict.contains_key(b"Kids");
        if has_nums == has_kids {
            return Err(Error::format("Invalid PDF PageLabels node"));
        }

        let mut low: Option<usize> = None;
        if let Some(nums) = nums {
            let mut iter = nums.iter::<Object<'_>>();
            let mut resolved = 0;
            let mut saw_any = false;
            while let Some(key_obj) = iter.next() {
                saw_any = true;
                let index = parse_page_key(&key_obj, self.pages.len())?;
                let val_obj = iter
                    .next()
                    .ok_or_else(|| Error::format("Odd PDF PageLabels /Nums array"))?;
                let label_dict = val_obj
                    .into_dict()
                    .ok_or_else(|| Error::format("PDF PageLabels value is not a dictionary"))?;
                self.apply_range(index, &label_dict)?;
                resolved += 2;
                if low.is_none() {
                    low = Some(index);
                }
            }
            if !saw_any || resolved != nums.raw_iter().count() {
                return Err(Error::format(
                    "Empty or incomplete PDF PageLabels /Nums array",
                ));
            }
        } else if let Some(kids) = kids {
            let mut resolved = 0;
            for kid in kids.iter::<Object<'_>>() {
                resolved += 1;
                let child = kid
                    .into_dict()
                    .ok_or_else(|| Error::format("PDF PageLabels kid is not a dictionary"))?;
                let child_low = self.visit(&child, depth + 1)?;
                if low.is_none() {
                    low = child_low;
                }
            }
            if resolved == 0 || resolved != kids.raw_iter().count() {
                return Err(Error::format(
                    "Empty or incomplete PDF PageLabels /Kids array",
                ));
            }
        } else {
            return Err(Error::format("Malformed PDF PageLabels array"));
        }

        if dict.contains_key(b"Limits") {
            let limits = dict
                .get::<Array<'_>>(b"Limits")
                .ok_or_else(|| Error::format("Invalid PDF PageLabels /Limits"))?;
            let items: Vec<Object<'_>> = limits.iter::<Object<'_>>().collect();
            if items.len() != 2 {
                return Err(Error::format("PDF PageLabels /Limits must have 2 entries"));
            }
            let a = parse_page_key(&items[0], self.pages.len())?;
            let b = parse_page_key(&items[1], self.pages.len())?;
            if Some(a) != low || Some(b) != self.key {
                return Err(Error::format("PDF PageLabels /Limits mismatch"));
            }
        }

        Ok(low)
    }

    fn apply_range(&mut self, index: usize, dict: &Dict<'_>) -> Result<()> {
        match self.key {
            None if index != 0 => {
                return Err(Error::format("PDF PageLabels must start at page 0"));
            }
            Some(prev) if index <= prev => {
                return Err(Error::format("PDF PageLabels keys must strictly increase"));
            }
            _ => {}
        }

        self.emit_range(index)?;
        self.key = Some(index);
        self.start = 1;
        self.style = None;
        self.prefix.clear();

        if dict.contains_key(b"Type") {
            let ty = dict
                .get::<Name<'_>>(b"Type")
                .ok_or_else(|| Error::format("Invalid PageLabel /Type"))?;
            if ty.as_ref() != b"PageLabel" {
                return Err(Error::format("Unexpected PageLabel /Type"));
            }
        }
        if dict.contains_key(b"S") {
            let style_obj = dict
                .get::<Object<'_>>(b"S")
                .ok_or_else(|| Error::format("Invalid PageLabel /S"))?;
            if !matches!(style_obj, Object::Null(_)) {
                let name = style_obj
                    .into_name()
                    .ok_or_else(|| Error::format("PageLabel /S must be a name"))?;
                let bytes = name.as_ref();
                if bytes.len() != 1 || !matches!(bytes[0], b'D' | b'R' | b'r' | b'A' | b'a') {
                    return Err(Error::format("Unsupported PageLabel numbering style"));
                }
                self.style = Some(bytes[0]);
            }
        }
        if dict.contains_key(b"St") {
            let st_obj = dict
                .get::<Object<'_>>(b"St")
                .ok_or_else(|| Error::format("Invalid PageLabel /St"))?;
            if !matches!(st_obj, Object::Null(_)) {
                let num = st_obj
                    .into_number()
                    .ok_or_else(|| Error::format("PageLabel /St must be integer"))?;
                let raw = num.as_f64();
                if !raw.is_finite() || raw.fract() != 0.0 || raw < 1.0 || raw > i64::MAX as f64 {
                    return Err(Error::format("PageLabel /St out of range"));
                }
                self.start = raw as u64;
            }
        }
        if dict.contains_key(b"P") {
            let p_obj = dict
                .get::<Object<'_>>(b"P")
                .ok_or_else(|| Error::format("Invalid PageLabel /P"))?;
            if !matches!(p_obj, Object::Null(_)) {
                let s = p_obj
                    .into_string()
                    .ok_or_else(|| Error::format("PageLabel /P must be string"))?;
                self.prefix = decode_pdf_text_string(s.as_bytes())?;
            }
        }
        Ok(())
    }

    fn emit_range(&mut self, end: usize) -> Result<()> {
        let Some(start_page) = self.key else {
            return Ok(());
        };
        for page_idx in start_page..end {
            check_cancelled(self.control)?;
            let number = self
                .start
                .checked_add((page_idx - start_page) as u64)
                .ok_or_else(|| Error::limit("PageLabel counter overflow"))?;
            let mut label = String::new();
            let (repeat_char, repeat_count, suffix) = format_label_number(self.style, number)?;
            let total_len = self
                .prefix
                .len()
                .saturating_add(repeat_count)
                .saturating_add(suffix.len());
            if repeat_count > MAX_LABEL_LEN
                || total_len > MAX_LABEL_LEN
                || total_len + 1 > self.remaining
            {
                return Err(Error::limit("PDF PageLabels exceed budget"));
            }
            label.reserve(total_len);
            label.push_str(&self.prefix);
            if let Some(ch) = repeat_char {
                for _ in 0..repeat_count {
                    label.push(ch);
                }
            }
            label.push_str(&suffix);
            self.remaining -= label.len() + 1;
            self.pages[page_idx] = label;
        }
        Ok(())
    }
}

fn parse_page_key(obj: &Object<'_>, page_count: usize) -> Result<usize> {
    let num = obj
        .clone()
        .into_number()
        .ok_or_else(|| Error::format("PageLabel key is not numeric"))?;
    let val = num.as_f64();
    if !val.is_finite() || val.fract() != 0.0 || val < 0.0 {
        return Err(Error::format("PageLabel key is not a non-negative integer"));
    }
    let idx = val as usize;
    if idx >= page_count {
        return Err(Error::format("PageLabel key out of page range"));
    }
    Ok(idx)
}

fn format_label_number(style: Option<u8>, number: u64) -> Result<(Option<char>, usize, String)> {
    const VALUES: [u64; 12] = [900, 500, 400, 100, 90, 50, 40, 10, 9, 5, 4, 1];
    const DIGITS: [&str; 12] = [
        "cm", "d", "cd", "c", "xc", "l", "xl", "x", "ix", "v", "iv", "i",
    ];
    match style {
        None => Ok((None, 0, String::new())),
        Some(b'D') => Ok((None, 0, number.to_string())),
        Some(s @ (b'R' | b'r')) => {
            let repeat = number / 1000;
            if repeat > MAX_LABEL_LEN as u64 {
                return Err(Error::limit("Roman page label exceeds limit"));
            }
            let mut rem = number % 1000;
            let mut out = String::new();
            for (val, dig) in VALUES.iter().zip(DIGITS.iter()) {
                while rem >= *val {
                    rem -= *val;
                    if s == b'R' {
                        for ch in dig.chars() {
                            out.push(ch.to_ascii_uppercase());
                        }
                    } else {
                        out.push_str(dig);
                    }
                }
            }
            let rep_char = if s == b'R' { 'M' } else { 'm' };
            Ok((Some(rep_char), repeat as usize, out))
        }
        Some(s @ (b'A' | b'a')) => {
            let zero_based = number
                .checked_sub(1)
                .ok_or_else(|| Error::format("Alpha page label below 1"))?;
            let repeat = 1 + (zero_based / 26);
            if repeat > MAX_LABEL_LEN as u64 {
                return Err(Error::limit("Alpha page label exceeds limit"));
            }
            let letter = char::from(s + (zero_based % 26) as u8);
            Ok((Some(letter), repeat as usize, String::new()))
        }
        Some(_) => Err(Error::format("Unsupported page label style")),
    }
}
