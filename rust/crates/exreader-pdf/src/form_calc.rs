// SPDX-License-Identifier: MIT

//! Restricted AcroForm calculations and range validation. Accept the built-in
//! helpers and a single numeric `event.value` expression without a JS engine.

use exreader_core::error::{Control, Error, Result, check_cancelled};

use crate::edit::{EditDocument, PdfKind, PdfValue};
use crate::forms::{FormModel, PdfFieldKind, PdfFormChange};

pub(crate) struct FormPlan {
    pub(crate) changes: Vec<PdfFormChange>,
    pub(crate) indices: Vec<usize>,
}

struct CalcField {
    value: String,
    multiple: bool,
    pending: bool,
    calculation: Option<String>,
    range: Option<String>,
}

pub(crate) fn evaluate_form_calculations(
    doc: &mut EditDocument<'_>,
    model: &FormModel,
    changes: &[PdfFormChange],
    indices: &[usize],
    control: Option<&Control<'_>>,
) -> Result<FormPlan> {
    check_cancelled(control)?;
    let mut fields: Vec<CalcField> = model
        .fields
        .iter()
        .map(|field| CalcField {
            value: field.values.first().cloned().unwrap_or_default(),
            multiple: field.values.len() > 1,
            pending: false,
            calculation: None,
            range: None,
        })
        .collect();
    let mut scripts = 0usize;
    for index in 0..model.fields.len() {
        if model.fields[index].issues & crate::forms::PDF_FORM_ACTIONS != 0 {
            read_actions(doc, model, index, &mut fields[index], &mut scripts)?;
        }
    }
    let mut plan = FormPlan {
        changes: Vec::new(),
        indices: Vec::new(),
    };
    for (change, &field_index) in changes.iter().zip(indices) {
        if fields[field_index].pending {
            return Err(Error::argument("Cannot assign a calculated PDF field"));
        }
        fields[field_index].value = change.values.first().cloned().unwrap_or_default();
        fields[field_index].multiple = change.values.len() > 1;
        plan.changes.push(change.clone());
        plan.indices.push(field_index);
    }
    let acroform = model
        .acroform
        .as_ref()
        .ok_or_else(|| Error::format("PDF AcroForm missing"))?;
    let order_raw = acroform.get(b"CO").cloned();
    if let Some(raw) = order_raw {
        let resolved = doc.resolve(&raw)?;
        if !resolved.is_null() {
            let order = resolved
                .as_array()
                .ok_or_else(|| Error::format("Invalid PDF calculation order"))?
                .to_vec();
            let mut names = std::collections::HashMap::new();
            let mut targets = std::collections::HashMap::new();
            let mut budget = 64 * 1024 * 1024usize;
            for (i, field) in model.fields.iter().enumerate() {
                check_cancelled(control)?;
                budget = budget
                    .checked_sub(field.name.len() + 1)
                    .ok_or_else(|| Error::limit("PDF form calculation lookup budget exceeded"))?;
                names.entry(field.name.as_str()).or_insert(i);
                targets.entry(model.entries[i].id).or_insert(i);
            }
            for item in order {
                check_cancelled(control)?;
                let target = doc.resolve(&item)?;
                let (target_id, _) = EditDocument::reference_id(&item)
                    .or_else(|| EditDocument::reference_id(&target))
                    .ok_or_else(|| Error::format("Invalid PDF calculation order"))?;
                let Some(&field_index) = targets.get(&target_id) else {
                    return Err(Error::format(
                        "Unknown or repeated field in PDF calculation order",
                    ));
                };
                if !fields[field_index].pending || plan.changes.len() >= model.fields.len() {
                    return Err(Error::format(
                        "Unknown or repeated field in PDF calculation order",
                    ));
                }
                let script = fields[field_index]
                    .calculation
                    .as_deref()
                    .ok_or_else(|| Error::format("Missing PDF calculation script"))?;
                let value = calculate_script(script, |name| {
                    check_cancelled(control)?;
                    let &index = names
                        .get(name)
                        .ok_or_else(|| Error::format("Missing PDF form calculation dependency"))?;
                    lookup_operand(model, &fields, index)
                })?;
                fields[field_index].value.clone_from(&value);
                fields[field_index].pending = false;
                fields[field_index].multiple = false;
                plan.indices.push(field_index);
                plan.changes.push(PdfFormChange {
                    name: model.fields[field_index].name.clone(),
                    values: vec![value],
                });
            }
        }
    }
    for (index, field) in fields.iter().enumerate() {
        if field.pending {
            return Err(Error::format("Calculated PDF field absent from CO"));
        }
        if let Some(script) = &field.range {
            validate_range(doc, script, field, model, index)?;
        }
    }
    check_cancelled(control)?;
    Ok(plan)
}

fn read_actions(
    doc: &mut EditDocument<'_>,
    model: &FormModel,
    index: usize,
    field: &mut CalcField,
    scripts: &mut usize,
) -> Result<()> {
    let entry = &model.entries[index];
    if entry.parent_actions {
        return Err(Error::unsupported("Unsupported PDF dynamic form action"));
    }
    let resolved = doc.resolve(&entry.raw)?;
    let field_dict = resolved
        .as_dict()
        .ok_or_else(|| Error::format("PDF field is not a dictionary"))?
        .clone();
    if let Some(action) = field_dict.get(b"A").cloned()
        && !doc.resolve(&action)?.is_null()
    {
        return Err(Error::unsupported("Unsupported PDF dynamic form action"));
    }
    for widget in &entry.widgets {
        if widget.id == entry.id {
            continue;
        }
        let widget_value = doc.resolve(&widget.raw)?;
        if let Some(dict) = widget_value.as_dict() {
            for key in [b"A".as_slice(), b"AA"] {
                if let Some(action) = dict.get(key).cloned()
                    && !doc.resolve(&action)?.is_null()
                {
                    return Err(Error::unsupported("Unsupported PDF dynamic form action"));
                }
            }
        }
    }
    let Some(aa_raw) = field_dict.get(b"AA").cloned() else {
        return Ok(());
    };
    let aa_value = doc.resolve(&aa_raw)?;
    let Some(aa) = aa_value.as_dict() else {
        return Err(Error::unsupported("Unsupported PDF dynamic form action"));
    };
    for (key, value) in aa.entries() {
        if key.as_slice() == b"C" {
            if model.fields[index].kind != PdfFieldKind::Text {
                return Err(Error::unsupported("Unsupported PDF dynamic form action"));
            }
            let script = read_action(doc, value, scripts)?;
            field.calculation = Some(script);
            field.pending = true;
        } else if key.as_slice() == b"V" {
            field.range = Some(read_action(doc, value, scripts)?);
        } else {
            return Err(Error::unsupported("Unsupported PDF dynamic form action"));
        }
    }
    Ok(())
}

fn read_action(doc: &mut EditDocument<'_>, raw: &PdfValue, scripts: &mut usize) -> Result<String> {
    let resolved = doc.resolve(raw)?;
    let dict = resolved
        .as_dict()
        .ok_or_else(|| Error::unsupported("Unsupported PDF dynamic form action"))?
        .clone();
    if dict.contains(b"Next") {
        return Err(Error::unsupported("Unsupported PDF dynamic form action"));
    }
    if dict.get(b"S").and_then(PdfValue::as_name) != Some(b"JavaScript".as_slice()) {
        return Err(Error::unsupported("Unsupported PDF dynamic form action"));
    }
    let Some(js_raw) = dict.get(b"JS").cloned() else {
        return Err(Error::unsupported("Unsupported PDF dynamic form action"));
    };
    let js = doc.resolve(&js_raw)?;
    let script = match &js.kind {
        PdfKind::String(_) => js.decode_text_string()?,
        PdfKind::Stream(_) => {
            let bytes = doc.stream_bytes(&js)?;
            if bytes.len() > 65_536 {
                return Err(Error::limit("PDF form action too long"));
            }
            if bytes.contains(&0) {
                return Err(Error::unsupported("Unsupported PDF dynamic form action"));
            }
            let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
            std::str::from_utf8(bytes)
                .map_err(|_| Error::unsupported("Unsupported PDF dynamic form action"))?
                .to_owned()
        }
        _ => {
            return Err(Error::unsupported("Unsupported PDF dynamic form action"));
        }
    };
    if script.is_empty() {
        return Err(Error::unsupported("Unsupported PDF dynamic form action"));
    }
    *scripts += script.len() + 1;
    if *scripts > 1024 * 1024 {
        return Err(Error::limit("PDF form action budget exceeded"));
    }
    Ok(script)
}

fn calculate_script(script: &str, mut field: impl FnMut(&str) -> Result<f64>) -> Result<String> {
    let mut parser = ScriptParser::new(script);
    if parser.take("event") {
        return parser.assignment(field);
    }
    parser.literal("AFSimple_Calculate")?;
    parser.literal("(")?;
    let (op, op_len) = parser.quoted()?;
    if op_len != 3 {
        return Err(Error::unsupported("Unsupported PDF dynamic form action"));
    }
    let op = match op {
        "SUM" => 0,
        "AVG" => 1,
        "PRD" => 2,
        "MIN" => 3,
        "MAX" => 4,
        _ => {
            return Err(Error::unsupported("Unsupported PDF dynamic form action"));
        }
    };
    parser.literal(",")?;
    let closing = if parser.take("[") {
        "]"
    } else {
        parser.word("new")?;
        parser.word("Array")?;
        parser.literal("(")?;
        ")"
    };
    let mut value = 0.0f64;
    let mut correction = 0.0f64;
    let mut count = 0usize;
    loop {
        let (name, _) = parser.quoted()?;
        if count >= 4_096 {
            return Err(Error::limit("PDF calculation operand limit"));
        }
        let operand = field(name)?;
        if count == 0 {
            value = operand;
        } else if op < 2 {
            let sum = value + operand;
            correction += if value.abs() >= operand.abs() {
                (value - sum) + operand
            } else {
                (operand - sum) + value
            };
            value = sum;
        } else if op == 2 {
            value *= operand;
        } else if (op == 3 && operand < value) || (op == 4 && operand > value) {
            value = operand;
        }
        if !value.is_finite() {
            return Err(Error::limit("PDF calculation overflow"));
        }
        count += 1;
        if !parser.take(",") {
            break;
        }
    }
    parser.literal(closing)?;
    parser.literal(")")?;
    parser.take(";");
    parser.finish()?;
    value += correction;
    if op == 1 {
        value /= count as f64;
    }
    if !value.is_finite() || value.abs() > 1e12 {
        return Err(Error::limit("PDF calculation result out of range"));
    }
    Ok(format_form_number(value))
}

fn lookup_operand(model: &FormModel, fields: &[CalcField], index: usize) -> Result<f64> {
    let field = &model.fields[index];
    let value = &fields[index];
    if value.pending {
        return Err(Error::format(
            "Forward or cyclic PDF calculation dependency",
        ));
    }
    if value.multiple
        || !matches!(field.kind, PdfFieldKind::Text | PdfFieldKind::Choice)
        || (field.kind == PdfFieldKind::Text && field.flags & ((1 << 13) | (1 << 20)) != 0)
    {
        return Err(Error::unsupported("Unsupported PDF dynamic form action"));
    }
    parse_form_number(&value.value).ok_or_else(|| Error::argument("Expected a numeric PDF field"))
}

fn validate_range(
    _doc: &mut EditDocument<'_>,
    script: &str,
    field: &CalcField,
    _model: &FormModel,
    _index: usize,
) -> Result<()> {
    let mut parser = ScriptParser::new(script);
    parser.literal("AFRange_Validate")?;
    parser.literal("(")?;
    let lower = parser.boolean()?;
    parser.literal(",")?;
    let low = parser.decimal()?;
    parser.literal(",")?;
    let upper = parser.boolean()?;
    parser.literal(",")?;
    let high = parser.decimal()?;
    parser.literal(")")?;
    parser.take(";");
    parser.finish()?;
    if lower && upper && low > high {
        return Err(Error::unsupported("Unsupported PDF dynamic form action"));
    }
    if field.multiple {
        return Err(Error::unsupported("Unsupported PDF dynamic form action"));
    }
    if !field.value.is_empty() {
        let value = parse_form_number(&field.value)
            .ok_or_else(|| Error::argument("PDF field violates numeric validation"))?;
        if (lower && value < low) || (upper && value > high) {
            return Err(Error::argument("PDF field violates numeric validation"));
        }
    }
    Ok(())
}

pub(crate) fn parse_form_number(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return Some(0.0);
    }
    let value = parse_decimal_str(text)?;
    Some(value)
}

fn parse_decimal_str(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    if index < bytes.len() && matches!(bytes[index], b'+' | b'-') {
        index += 1;
    }
    let mut digits = 0usize;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
        digits += 1;
    }
    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
            digits += 1;
        }
    }
    if index != bytes.len() || digits == 0 || digits > 32 {
        return None;
    }
    let value = text.parse::<f64>().ok()?;
    if value.is_finite() && value.abs() <= 1e12 {
        Some(value)
    } else {
        None
    }
}

pub(crate) fn format_form_number(value: f64) -> String {
    let scaled = value * 1_000_000.0;
    let base = scaled.floor();
    let rounded = (base + f64::from(scaled - base >= 0.5)) / 1_000_000.0;
    let value = if rounded == 0.0 { 0.0 } else { rounded };
    let mut text = format!("{value:.6}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text == "-0" || text.is_empty() {
        "0".to_owned()
    } else {
        text
    }
}

struct ScriptParser<'a> {
    text: &'a str,
    cursor: usize,
}

impl<'a> ScriptParser<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, cursor: 0 }
    }

    fn skip_space(&mut self) {
        while let Some(ch) = self.text[self.cursor..].chars().next() {
            if !ch.is_ascii_whitespace() {
                break;
            }
            self.cursor += ch.len_utf8();
        }
    }

    fn literal(&mut self, word: &str) -> Result<()> {
        self.skip_space();
        if self.text[self.cursor..].starts_with(word) {
            self.cursor += word.len();
            Ok(())
        } else {
            Err(Error::unsupported("Unsupported PDF dynamic form action"))
        }
    }

    fn word(&mut self, word: &str) -> Result<()> {
        self.literal(word)?;
        if let Some(ch) = self.text[self.cursor..].chars().next()
            && (ch.is_ascii_alphanumeric() || ch == '_')
        {
            return Err(Error::unsupported("Unsupported PDF dynamic form action"));
        }
        Ok(())
    }

    fn take(&mut self, token: &str) -> bool {
        self.skip_space();
        if self.text[self.cursor..].starts_with(token) {
            self.cursor += token.len();
            true
        } else {
            false
        }
    }

    fn quoted(&mut self) -> Result<(&'a str, usize)> {
        self.skip_space();
        let Some(quote) = self.text[self.cursor..].chars().next() else {
            return Err(Error::unsupported("Unsupported PDF dynamic form action"));
        };
        if quote != '\'' && quote != '"' {
            return Err(Error::unsupported("Unsupported PDF dynamic form action"));
        }
        self.cursor += 1;
        let start = self.cursor;
        while let Some(ch) = self.text[self.cursor..].chars().next() {
            if ch == quote {
                let value = &self.text[start..self.cursor];
                self.cursor += 1;
                if value.is_empty() || value.chars().any(|c| c.is_ascii_control()) {
                    return Err(Error::unsupported("Unsupported PDF dynamic form action"));
                }
                return Ok((value, value.len()));
            }
            if ch == '\\' || ch.is_ascii_control() {
                return Err(Error::unsupported("Unsupported PDF dynamic form action"));
            }
            self.cursor += ch.len_utf8();
        }
        Err(Error::unsupported("Unsupported PDF dynamic form action"))
    }

    fn boolean(&mut self) -> Result<bool> {
        self.skip_space();
        if self.take("true") {
            Ok(true)
        } else if self.take("false") {
            Ok(false)
        } else {
            Err(Error::unsupported("Unsupported PDF dynamic form action"))
        }
    }

    fn decimal(&mut self) -> Result<f64> {
        self.skip_space();
        let bytes = self.text.as_bytes();
        let start = self.cursor;
        let mut cursor = start;
        if cursor < bytes.len() && matches!(bytes[cursor], b'+' | b'-') {
            cursor += 1;
        }
        let mut digits = 0usize;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
            digits += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b'.' {
            cursor += 1;
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                cursor += 1;
                digits += 1;
            }
        }
        if digits == 0 || digits > 32 {
            return Err(Error::unsupported("Unsupported PDF dynamic form action"));
        }
        let value = parse_decimal_str(&self.text[start..cursor])
            .ok_or_else(|| Error::unsupported("Unsupported PDF dynamic form action"))?;
        self.cursor = cursor;
        Ok(value)
    }

    // One numeric assignment only. We never pass document text to a JS
    // engine. Reject unknown tokens, extra statements and writes to fields.
    fn assignment(&mut self, mut field: impl FnMut(&str) -> Result<f64>) -> Result<String> {
        self.literal(".")?;
        self.word("value")?;
        self.literal("=")?;
        let mut budget = 4096;
        let value = self.expression(0, 0, &mut budget, &mut field)?;
        self.take(";");
        self.finish()?;
        if !value.is_finite() || value.abs() > 1e12 {
            return Err(Error::limit("PDF calculation result out of range"));
        }
        Ok(format_form_number(value))
    }

    fn expression(
        &mut self,
        precedence: u8,
        depth: usize,
        budget: &mut usize,
        field: &mut impl FnMut(&str) -> Result<f64>,
    ) -> Result<f64> {
        if depth >= 32 || *budget == 0 {
            return Err(Error::limit("PDF calculation expression limit"));
        }
        *budget -= 1;
        self.skip_space();
        let mut value = if self.take("(") {
            let result = self.expression(0, depth + 1, budget, field)?;
            self.literal(")")?;
            result
        } else if self.take("this") {
            self.literal(".")?;
            self.word("getField")?;
            self.literal("(")?;
            let (name, _) = self.quoted()?;
            self.literal(")")?;
            self.literal(".")?;
            self.word("value")?;
            field(name)?
        } else if self.take("Number") {
            self.literal("(")?;
            let result = self.expression(0, depth + 1, budget, field)?;
            self.literal(")")?;
            result
        } else if self.take("Math") {
            self.literal(".")?;
            let op = ["round", "ceil", "floor", "abs", "max", "min"]
                .into_iter()
                .find(|op| self.take(op))
                .ok_or_else(|| Error::unsupported("Unsupported PDF math function"))?;
            self.literal("(")?;
            let mut result = self.expression(0, depth + 1, budget, field)?;
            result = match op {
                "round" => result.floor() + f64::from(result - result.floor() >= 0.5),
                "ceil" => result.ceil(),
                "floor" => result.floor(),
                "abs" => result.abs(),
                _ => {
                    while self.take(",") {
                        let rhs = self.expression(0, depth + 1, budget, field)?;
                        result = if op == "max" {
                            result.max(rhs)
                        } else {
                            result.min(rhs)
                        };
                    }
                    result
                }
            };
            self.literal(")")?;
            result
        } else if self.text[self.cursor..].starts_with(['+', '-']) {
            let negative = self.take("-");
            if !negative {
                self.literal("+")?;
            }
            if self.text[self.cursor..].starts_with(if negative { '-' } else { '+' }) {
                return Err(Error::unsupported("Unsupported PDF calculation operator"));
            }
            let result = self.expression(3, depth + 1, budget, field)?;
            if negative { -result } else { result }
        } else {
            self.decimal()?
        };
        loop {
            self.skip_space();
            let remaining = &self.text[self.cursor..];
            if remaining.starts_with("++") || remaining.starts_with("--") {
                return Err(Error::unsupported("Unsupported PDF calculation operator"));
            }
            let Some(op) = remaining.as_bytes().first().copied() else {
                break;
            };
            let level = match op {
                b'+' | b'-' => 1,
                b'*' | b'/' => 2,
                _ => break,
            };
            if level < precedence {
                break;
            }
            self.cursor += 1;
            let rhs = self.expression(level + 1, depth + 1, budget, field)?;
            value = match op {
                b'+' => value + rhs,
                b'-' => value - rhs,
                b'*' => value * rhs,
                _ if rhs == 0. => {
                    return Err(Error::argument("Division by zero in PDF calculation"));
                }
                _ => value / rhs,
            };
            if !value.is_finite() {
                return Err(Error::limit("PDF calculation overflow"));
            }
        }
        Ok(value)
    }

    fn finish(&mut self) -> Result<()> {
        self.skip_space();
        if self.cursor == self.text.len() {
            Ok(())
        } else {
            Err(Error::unsupported("Unsupported PDF dynamic form action"))
        }
    }
}
