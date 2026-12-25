// SPDX-License-Identifier: MIT

//! Optional-content groups (layers), view state, visibility expressions and
//! annotation filtering matching `exr_pdf_ocg_*` and `exr_pdf_*layer_visibility`.

use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};

use crate::edit::{EditDocument, PdfDict, PdfKind, PdfValue, RevisionWriter, write_dict};
use hayro_syntax::object::{Dict, MaybeRef, Name, Object, ObjectIdentifier};
use hayro_syntax::xref::XRef;

const MAX_ENTRIES: usize = 4_096;
const MAX_DEPTH: usize = 64;
const MAX_STEPS: usize = 262_144;

/// One optional-content group in default `/Order` or `/OCGs` order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcgItem {
    /// Indirect object number, or `0` for a direct dictionary.
    pub object_number: u32,
    /// Parent item index, or `None` at the top level.
    pub parent: Option<usize>,
    /// Display name decoded from `/Name`.
    pub name: Option<String>,
    /// First name of `/Intent` (or a single name).
    pub intent: Option<String>,
    /// Initial `/D` visibility state.
    pub visible: bool,
    /// Whether the group is listed in `/Locked`.
    pub locked: bool,
}

#[derive(Debug, Clone)]
struct Group {
    object_number: u32,
    key_id: Option<u32>,
    direct_offset: Option<usize>,
    visible: bool,
    initial: bool,
    locked: bool,
    item_index: Option<usize>,
}

/// Mutable view state for optional-content layers on an opened document.
#[derive(Debug, Clone, Default)]
pub(crate) struct OcgViewState {
    groups: Vec<Group>,
    radio_groups: Vec<Vec<usize>>,
}

impl OcgViewState {
    pub(crate) fn from_snapshot(snapshot: &OcgSnapshot) -> Self {
        Self {
            groups: snapshot.groups.clone(),
            radio_groups: snapshot.radio_groups.clone(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    pub(crate) fn group_visible_by_object(&self, object_number: u32) -> Option<bool> {
        if object_number == 0 {
            return None;
        }
        self.groups
            .iter()
            .find(|group| group.object_number == object_number)
            .map(|group| group.visible)
    }

    pub(crate) fn visibility(&self, object_number: u32) -> Result<bool> {
        self.group_visible_by_object(object_number)
            .ok_or_else(|| Error::argument("Unknown PDF layer object number"))
    }

    pub(crate) fn set_visibility(&mut self, object_number: u32, value: i32) -> Result<()> {
        if !(-1..=1).contains(&value) {
            return Err(Error::argument("Invalid PDF layer visibility"));
        }
        let Some(index) = self
            .groups
            .iter()
            .position(|group| group.object_number == object_number && group.object_number != 0)
        else {
            return Err(Error::argument("Unknown PDF layer object number"));
        };
        if self.groups[index].locked {
            return Err(Error::argument("PDF layer is locked"));
        }
        let desired = if value < 0 {
            self.groups[index].initial
        } else {
            value != 0
        };
        if desired {
            self.show_group(index)
        } else {
            self.groups[index].visible = false;
            Ok(())
        }
    }

    fn show_group(&mut self, target: usize) -> Result<()> {
        let mut hide = vec![false; self.groups.len()];
        for set in &self.radio_groups {
            if !set.contains(&target) {
                continue;
            }
            for &peer in set {
                if peer != target {
                    hide[peer] = true;
                }
            }
        }
        for (index, group) in self.groups.iter().enumerate() {
            if hide[index] && group.visible && group.locked {
                return Err(Error::argument(
                    "Cannot hide a locked PDF radio group member",
                ));
            }
        }
        for (index, group) in self.groups.iter_mut().enumerate() {
            if hide[index] {
                group.visible = false;
            }
        }
        self.groups[target].visible = true;
        Ok(())
    }

    pub(crate) fn visible_group_numbers(&self) -> (Vec<u32>, Vec<u32>) {
        let mut on = Vec::new();
        let mut off = Vec::new();
        for group in &self.groups {
            if group.object_number == 0 {
                continue;
            }
            if group.visible {
                on.push(group.object_number);
            } else {
                off.push(group.object_number);
            }
        }
        (on, off)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct OcgSnapshot {
    pub(crate) items: Vec<OcgItem>,
    groups: Vec<Group>,
    radio_groups: Vec<Vec<usize>>,
}

/// Read optional-content groups from RAW, unencrypted PDF input.
pub fn read_ocgs(data: &[u8], control: Option<&Control<'_>>) -> Result<Vec<OcgItem>> {
    let snapshot = read_ocg_snapshot(data, control)?;
    Ok(snapshot.items)
}

pub(crate) fn read_ocg_snapshot(data: &[u8], control: Option<&Control<'_>>) -> Result<OcgSnapshot> {
    let mut doc = EditDocument::open_unencrypted(data)?;
    poll_control(control, Stage::Read, 0, data.len() as u64)?;
    read_ocg_document(&mut doc, control)
}

pub(crate) fn read_ocg_document(
    doc: &mut EditDocument<'_>,
    control: Option<&Control<'_>>,
) -> Result<OcgSnapshot> {
    let catalog = doc.catalog()?;
    let catalog_dict = catalog
        .as_dict()
        .ok_or_else(|| Error::format("PDF catalog is not a dictionary"))?
        .clone();
    let Some(properties_raw) = catalog_dict.get(b"OCProperties").cloned() else {
        return Ok(OcgSnapshot {
            items: Vec::new(),
            groups: Vec::new(),
            radio_groups: Vec::new(),
        });
    };
    let properties = doc.resolve(&properties_raw)?;
    let Some(properties_dict) = properties.as_dict() else {
        return Ok(OcgSnapshot {
            items: Vec::new(),
            groups: Vec::new(),
            radio_groups: Vec::new(),
        });
    };
    let properties_dict = properties_dict.clone();
    let ocgs_raw = properties_dict.get(b"OCGs").cloned();
    let config = match properties_dict.get(b"Configs") {
        Some(_) => None,
        None => match properties_dict.get(b"D").cloned() {
            Some(raw) => {
                let resolved = doc.resolve(&raw)?;
                resolved.as_dict().cloned()
            }
            None => None,
        },
    };
    let mut reader = OcgReader {
        doc,
        control,
        steps: 0,
        bytes: 0,
        groups: Vec::new(),
        items: Vec::new(),
        path: Vec::new(),
    };
    let base_visible = !matches!(
        config
            .as_ref()
            .and_then(|dict| dict.get(b"BaseState"))
            .and_then(PdfValue::as_name),
        Some(b"OFF")
    );
    if let Some(raw) = ocgs_raw {
        let array = reader.resolve(&raw)?;
        if let Some(items) = array.as_array() {
            if items.len() > MAX_ENTRIES {
                return Err(Error::limit("PDF OCG entry limit"));
            }
            let array_id = EditDocument::reference_id(&raw).map(|(id, _)| id);
            for item in items {
                let entry = reader.resolve(item)?;
                if array_id.is_some()
                    && EditDocument::reference_id(item).map(|(id, _)| id) == array_id
                {
                    return Err(Error::limit("Cyclic PDF OCG list"));
                }
                let Some(_) = entry.as_dict() else {
                    continue;
                };
                reader.add_group(item, &entry, base_visible, 0)?;
            }
        }
    }
    if let Some(config) = &config {
        if let Some(raw) = config.get(b"ON").cloned() {
            reader.configure(&raw, false, true)?;
        }
        if let Some(raw) = config.get(b"OFF").cloned() {
            reader.configure(&raw, false, false)?;
        }
        if let Some(raw) = config.get(b"Locked").cloned() {
            reader.configure(&raw, true, false)?;
        }
        let mut ordered = 0usize;
        let mut branches = 0usize;
        if let Some(raw) = config.get(b"Order").cloned() {
            reader.order(&raw, None, 0, &mut ordered, &mut branches)?;
        }
    }
    if let Some(raw) = properties_dict.get(b"OCGs").cloned() {
        let array = reader.resolve(&raw)?;
        if let Some(items) = array.as_array() {
            for item in items {
                let entry = reader.resolve(item)?;
                if entry.as_dict().is_some() {
                    let _ = reader.emit_group(item, &entry, None)?;
                }
            }
        }
    }
    let radio_groups = reader.radio_groups_from(config.as_ref())?;
    for group in &mut reader.groups {
        group.initial = group.visible;
    }
    Ok(OcgSnapshot {
        items: reader.items,
        groups: reader.groups,
        radio_groups,
    })
}

struct OcgReader<'a, 'b> {
    doc: &'b mut EditDocument<'a>,
    control: Option<&'b Control<'b>>,
    steps: usize,
    bytes: usize,
    groups: Vec<Group>,
    items: Vec<OcgItem>,
    path: Vec<usize>,
}

impl OcgReader<'_, '_> {
    fn step(&mut self) -> Result<()> {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Err(Error::limit("PDF snapshot traversal budget"));
        }
        if self.steps.is_multiple_of(256) {
            check_cancelled(self.control)?;
        }
        Ok(())
    }

    fn resolve(&mut self, raw: &PdfValue) -> Result<PdfValue> {
        self.step()?;
        self.doc.resolve(raw)
    }

    fn charge(&mut self, amount: usize) -> Result<()> {
        if amount > Limits::MAX_METADATA_BYTES.saturating_sub(self.bytes) {
            return Err(Error::limit("PDF snapshot text budget"));
        }
        self.bytes += amount;
        Ok(())
    }

    fn group_key(raw: &PdfValue, resolved: &PdfValue) -> (Option<u32>, Option<usize>) {
        if let Some((id, _)) = EditDocument::reference_id(raw) {
            return (Some(id), None);
        }
        let offset = resolved.span.map(|span| span.start);
        (None, offset)
    }

    fn add_group(
        &mut self,
        raw: &PdfValue,
        resolved: &PdfValue,
        visible: bool,
        _object_number: u32,
    ) -> Result<()> {
        let (key_id, direct_offset) = Self::group_key(raw, resolved);
        let object_number = key_id.unwrap_or(0);
        if self.find_group(key_id, direct_offset).is_some() {
            return Ok(());
        }
        if self.groups.len() >= MAX_ENTRIES {
            return Err(Error::limit("PDF OCG entry limit"));
        }
        self.groups.push(Group {
            object_number,
            key_id,
            direct_offset,
            visible,
            initial: visible,
            locked: false,
            item_index: None,
        });
        Ok(())
    }

    fn find_group(&self, key_id: Option<u32>, direct_offset: Option<usize>) -> Option<usize> {
        self.groups
            .iter()
            .position(|group| group.key_id == key_id && group.direct_offset == direct_offset)
    }

    fn configure(&mut self, raw: &PdfValue, locked: bool, visible: bool) -> Result<()> {
        let array = self.resolve(raw)?;
        let Some(items) = array.as_array() else {
            return Ok(());
        };
        if items.len() > MAX_ENTRIES {
            return Err(Error::limit("PDF OCG configuration limit"));
        }
        let array_id = EditDocument::reference_id(raw).map(|(id, _)| id);
        for item in items {
            if array_id.is_some() && EditDocument::reference_id(item).map(|(id, _)| id) == array_id
            {
                return Err(Error::limit("Cyclic PDF OCG configuration"));
            }
            let resolved = self.resolve(item)?;
            let (key_id, direct_offset) = Self::group_key(item, &resolved);
            if let Some(index) = self.find_group(key_id, direct_offset) {
                if locked {
                    self.groups[index].locked = true;
                } else {
                    self.groups[index].visible = visible;
                }
            }
        }
        Ok(())
    }

    fn order(
        &mut self,
        raw: &PdfValue,
        parent: Option<usize>,
        depth: usize,
        ordered: &mut usize,
        branches: &mut usize,
    ) -> Result<()> {
        if depth >= MAX_DEPTH {
            return Err(Error::limit("PDF snapshot depth limit"));
        }
        let resolved = self.resolve(raw)?;
        let Some(items) = resolved.as_array() else {
            return Ok(());
        };
        let id = resolved.span.map(|span| span.start);
        if let Some(id) = id {
            if self.path.contains(&id) {
                return Err(Error::limit("Cyclic PDF snapshot tree"));
            }
            self.path.push(id);
        }
        if items.len() > MAX_ENTRIES {
            return Err(Error::limit("PDF OCG order limit"));
        }
        let mut previous = None;
        for item in items {
            self.step()?;
            let entry = self.resolve(item)?;
            if entry.as_array().is_some() {
                *branches += 1;
                if *branches > MAX_ENTRIES {
                    return Err(Error::limit("PDF OCG subgroup limit"));
                }
                let child_parent = previous.or(parent);
                self.order(item, child_parent, depth + 1, ordered, branches)?;
                previous = None;
            } else if entry.as_dict().is_some() {
                *ordered += 1;
                if *ordered > MAX_ENTRIES {
                    return Err(Error::limit("PDF OCG order limit"));
                }
                previous = self.emit_group(item, &entry, parent)?;
            }
        }
        if id.is_some() {
            self.path.pop();
        }
        Ok(())
    }

    fn emit_group(
        &mut self,
        raw: &PdfValue,
        resolved: &PdfValue,
        parent: Option<usize>,
    ) -> Result<Option<usize>> {
        let (key_id, direct_offset) = Self::group_key(raw, resolved);
        let Some(index) = self.find_group(key_id, direct_offset) else {
            return Ok(None);
        };
        // Detect cycles or oversized parent chains before reusing an emitted group.
        let mut cursor = parent;
        let mut depth = 1usize;
        while let Some(parent_index) = cursor {
            if Some(parent_index) == self.groups[index].item_index
                || parent_index >= self.items.len()
            {
                return Err(Error::limit("Cyclic or oversized PDF OCG hierarchy"));
            }
            depth += 1;
            if depth > MAX_DEPTH {
                return Err(Error::limit("Cyclic or oversized PDF OCG hierarchy"));
            }
            cursor = self.items[parent_index].parent;
        }
        if let Some(existing) = self.groups[index].item_index {
            return Ok(Some(existing));
        }
        if self.items.len() >= MAX_ENTRIES {
            return Err(Error::limit("PDF OCG entry limit"));
        }
        let dict = resolved
            .as_dict()
            .ok_or_else(|| Error::format("PDF OCG is not a dictionary"))?
            .clone();
        let name = self.read_text(dict.get(b"Name"))?;
        let intent = self.read_intent(dict.get(b"Intent"))?;
        let item_index = self.items.len();
        self.groups[index].item_index = Some(item_index);
        self.items.push(OcgItem {
            object_number: self.groups[index].object_number,
            parent,
            name,
            intent,
            visible: self.groups[index].visible,
            locked: self.groups[index].locked,
        });
        Ok(Some(item_index))
    }

    fn read_text(&mut self, raw: Option<&PdfValue>) -> Result<Option<String>> {
        let Some(raw) = raw.cloned() else {
            return Ok(None);
        };
        let value = self.resolve(&raw)?;
        let Some(bytes) = value.as_string_bytes() else {
            return Ok(None);
        };
        let text = crate::encoding::decode_pdf_text_string(bytes)?;
        if text.len() > 65_536 {
            return Err(Error::limit("PDF snapshot name exceeds 64 KiB"));
        }
        self.charge(text.len() + 1)?;
        Ok(Some(text))
    }

    fn read_intent(&mut self, raw: Option<&PdfValue>) -> Result<Option<String>> {
        let Some(raw) = raw.cloned() else {
            return Ok(None);
        };
        let value = self.resolve(&raw)?;
        if let Some(name) = value.as_name() {
            return self.read_name_bytes(name);
        }
        let Some(items) = value.as_array() else {
            return Ok(None);
        };
        let array_id = EditDocument::reference_id(&raw).map(|(id, _)| id);
        for item in items {
            let resolved = self.resolve(item)?;
            if array_id.is_some() && EditDocument::reference_id(item).map(|(id, _)| id) == array_id
            {
                return Err(Error::limit("Cyclic PDF OCG intent"));
            }
            if let Some(name) = resolved.as_name() {
                return self.read_name_bytes(name);
            }
        }
        Ok(None)
    }

    fn read_name_bytes(&mut self, name: &[u8]) -> Result<Option<String>> {
        if name.len() > 65_536 {
            return Err(Error::limit("PDF snapshot name exceeds 64 KiB"));
        }
        let text = std::str::from_utf8(name)
            .map_err(|_| Error::encoding("PDF snapshot name is not UTF-8"))?;
        if text.contains('\0') {
            return Err(Error::encoding("PDF snapshot name is not UTF-8"));
        }
        self.charge(name.len() + 1)?;
        Ok(Some(text.to_owned()))
    }

    fn radio_groups_from(&mut self, config: Option<&PdfDict>) -> Result<Vec<Vec<usize>>> {
        let mut out = Vec::new();
        let Some(config) = config else {
            return Ok(out);
        };
        let Some(raw) = config.get(b"RBGroups").cloned() else {
            return Ok(out);
        };
        let groups = self.resolve(&raw)?;
        let Some(sets) = groups.as_array() else {
            return Err(Error::format("Invalid PDF radio groups"));
        };
        let sets_id = EditDocument::reference_id(&raw).map(|(id, _)| id);
        let mut set_indexes = Vec::new();
        for set_raw in sets {
            let set_id = EditDocument::reference_id(set_raw).map(|(id, _)| id);
            if sets_id.is_some() && set_id == sets_id {
                return Err(Error::format("Invalid PDF radio group"));
            }
            let set = self.resolve(set_raw)?;
            let Some(members) = set.as_array() else {
                return Err(Error::format("Invalid PDF radio group"));
            };
            if members.len() > MAX_ENTRIES {
                return Err(Error::limit("PDF radio group size limit"));
            }
            let mut indexes = Vec::new();
            for member in members {
                let resolved = self.resolve(member)?;
                let (key_id, direct_offset) = Self::group_key(member, &resolved);
                if let Some(index) = self.find_group(key_id, direct_offset) {
                    indexes.push(index);
                }
            }
            if !indexes.is_empty() {
                set_indexes.push(indexes);
            }
        }
        out.extend(set_indexes);
        Ok(out)
    }
}

/// Evaluate whether an annotation with an optional `/OC` entry is visible.
pub(crate) fn annotation_visible(
    doc: &mut EditDocument<'_>,
    view: &OcgViewState,
    annot: &PdfDict,
    control: Option<&Control<'_>>,
) -> Result<bool> {
    let Some(oc_raw) = annot.get(b"OC").cloned() else {
        return Ok(true);
    };
    let oc = doc.resolve(&oc_raw)?;
    let Some(dict) = oc.as_dict() else {
        return Ok(true);
    };
    if let Some(value) = evaluate_oc_dict(doc, view, &oc_raw, dict, 0, control)? {
        return Ok(value);
    }
    Ok(true)
}

pub(crate) fn evaluate_oc_dict(
    doc: &mut EditDocument<'_>,
    view: &OcgViewState,
    raw: &PdfValue,
    dict: &PdfDict,
    depth: usize,
    control: Option<&Control<'_>>,
) -> Result<Option<bool>> {
    if depth >= 64 {
        return Err(Error::limit("PDF optional content expression depth"));
    }
    check_cancelled(control)?;
    if let Some(ve_raw) = dict.get(b"VE").cloned() {
        let ve_resolved = doc.resolve(&ve_raw)?;
        if !ve_resolved.is_null() {
            let mut steps = 0usize;
            let mut path = Vec::new();
            return Ok(Some(evaluate_ve(
                doc, view, &ve_raw, depth, &mut steps, &mut path, control,
            )?));
        }
    }
    if let Some(object_number) = EditDocument::reference_id(raw).map(|(id, _)| id)
        && let Some(visible) = view.group_visible_by_object(object_number)
    {
        return Ok(Some(visible));
    }
    let policy = dict
        .get(b"P")
        .and_then(PdfValue::as_name)
        .unwrap_or(b"AnyOn");
    let Some(ocgs_raw) = dict.get(b"OCGs").cloned() else {
        return Ok(None);
    };
    let ocgs = doc.resolve(&ocgs_raw)?;
    let mut values = Vec::new();
    match &ocgs.kind {
        PdfKind::Array(items) => {
            for item in items {
                let resolved = doc.resolve(item)?;
                if let Some(id) = EditDocument::reference_id(item).map(|(id, _)| id)
                    && let Some(visible) = view.group_visible_by_object(id)
                {
                    values.push(visible);
                } else if let Some(dict) = resolved.as_dict()
                    && let Some(value) =
                        evaluate_oc_dict(doc, view, item, dict, depth + 1, control)?
                {
                    values.push(value);
                }
            }
        }
        PdfKind::Dict(_) | PdfKind::Stream(_) => {
            if let Some(id) = EditDocument::reference_id(&ocgs_raw).map(|(id, _)| id)
                && let Some(visible) = view.group_visible_by_object(id)
            {
                values.push(visible);
            }
        }
        _ => {}
    }
    let result = match policy {
        b"AllOn" => values.iter().all(|v| *v),
        b"AnyOn" => values.iter().any(|v| *v),
        b"AnyOff" => values.iter().any(|v| !*v),
        b"AllOff" => values.iter().all(|v| !*v),
        _ => values.iter().any(|v| *v),
    };
    Ok(Some(if values.is_empty() { true } else { result }))
}

/// Evaluate an annotation `/OC` entry through a `hayro-syntax` resolved dict.
pub(crate) fn hayro_annotation_visible(
    xref: &XRef,
    view: &OcgViewState,
    annot: &Dict<'_>,
) -> Result<bool> {
    let Some(oc) = annot.get::<Object<'_>>(b"OC") else {
        return Ok(true);
    };
    if let Some(obj_ref) = annot.get_ref(b"OC") {
        let id: ObjectIdentifier = obj_ref.into();
        if let Some(visible) = view.group_visible_by_object(id.obj_number) {
            return Ok(visible);
        }
    }
    hayro_eval_oc_object(xref, view, &oc, 0)
}

fn hayro_eval_oc_object(
    xref: &XRef,
    view: &OcgViewState,
    object: &Object<'_>,
    depth: usize,
) -> Result<bool> {
    if depth >= 64 {
        return Err(Error::limit("PDF optional content expression depth"));
    }
    let Some(dict) = object.clone().into_dict() else {
        return Ok(true);
    };
    if let Some(id) = dict.obj_id()
        && let Some(visible) = view.group_visible_by_object(id.obj_number)
    {
        return Ok(visible);
    }
    if let Some(ve) = dict.get::<Object<'_>>(b"VE")
        && !matches!(ve, Object::Null(_))
    {
        return hayro_eval_ve_object(xref, view, &ve, depth + 1);
    }
    if let Some(ocgs) = dict.get::<Object<'_>>(b"OCGs") {
        let policy = dict
            .get::<Name<'_>>(b"P")
            .map_or_else(|| b"AnyOn".to_vec(), |name| name.as_ref().to_vec());
        let mut values = Vec::new();
        if let Object::Array(array) = ocgs {
            for raw in array.raw_iter() {
                if let Some(value) = hayro_eval_ref(xref, view, &raw, depth + 1)? {
                    values.push(value);
                }
            }
        } else if let Some(obj_ref) = dict.get_ref(b"OCGs") {
            let id: ObjectIdentifier = obj_ref.into();
            if let Some(visible) = view.group_visible_by_object(id.obj_number) {
                values.push(visible);
            }
        }
        if values.is_empty() {
            return Ok(true);
        }
        let result = match policy.as_slice() {
            b"AllOn" => values.iter().all(|v| *v),
            b"AnyOn" => values.iter().any(|v| *v),
            b"AnyOff" => values.iter().any(|v| !*v),
            b"AllOff" => values.iter().all(|v| !*v),
            _ => values.iter().any(|v| *v),
        };
        return Ok(result);
    }
    Ok(true)
}

fn hayro_eval_ve_object(
    xref: &XRef,
    view: &OcgViewState,
    object: &Object<'_>,
    depth: usize,
) -> Result<bool> {
    if depth >= 64 {
        return Err(Error::limit("PDF optional content expression depth"));
    }
    let Some(array) = object.clone().into_array() else {
        return Ok(true);
    };
    let mut operator: Option<Vec<u8>> = None;
    let mut values = Vec::new();
    for raw in array.raw_iter() {
        let element = match raw {
            MaybeRef::Ref(obj_ref) => {
                let id: ObjectIdentifier = obj_ref.into();
                if let Some(visible) = view.group_visible_by_object(id.obj_number) {
                    values.push(visible);
                    continue;
                }
                match xref.get::<Object<'_>>(id) {
                    Some(object) => object,
                    None => continue,
                }
            }
            MaybeRef::NotRef(object) => object,
        };
        if operator.is_none() {
            if let Some(name) = element.into_name() {
                operator = Some(name.as_ref().to_vec());
            }
            continue;
        }
        values.push(hayro_eval_ve_object(xref, view, &element, depth + 1)?);
    }
    match operator.as_deref() {
        Some(b"And") => Ok(values.iter().all(|v| *v)),
        Some(b"Or") => Ok(values.iter().any(|v| *v)),
        Some(b"Not") => Ok(!values.first().copied().unwrap_or(false)),
        _ => Ok(true),
    }
}

fn hayro_eval_ref(
    xref: &XRef,
    view: &OcgViewState,
    raw: &MaybeRef<Object<'_>>,
    depth: usize,
) -> Result<Option<bool>> {
    match raw {
        MaybeRef::Ref(obj_ref) => {
            let id: ObjectIdentifier = (*obj_ref).into();
            if let Some(visible) = view.group_visible_by_object(id.obj_number) {
                return Ok(Some(visible));
            }
            Ok(xref
                .get::<Object<'_>>(id)
                .map(|object| hayro_eval_oc_object(xref, view, &object, depth).unwrap_or(true)))
        }
        MaybeRef::NotRef(Object::Dict(dict)) => Ok(Some(hayro_eval_oc_object(
            xref,
            view,
            &Object::Dict(dict.clone()),
            depth,
        )?)),
        MaybeRef::NotRef(Object::Array(array)) => Ok(Some(hayro_eval_ve_object(
            xref,
            view,
            &Object::Array(array.clone()),
            depth,
        )?)),
        MaybeRef::NotRef(_) => Ok(None),
    }
}

fn evaluate_ve(
    doc: &mut EditDocument<'_>,
    view: &OcgViewState,
    raw: &PdfValue,
    depth: usize,
    steps: &mut usize,
    path: &mut Vec<u32>,
    control: Option<&Control<'_>>,
) -> Result<bool> {
    if depth >= MAX_DEPTH {
        return Err(Error::limit("PDF optional content expression depth"));
    }
    check_cancelled(control)?;
    let obj_id = EditDocument::reference_id(raw).map(|(id, _)| id);
    if let Some(id) = obj_id
        && path.contains(&id)
    {
        return Err(Error::format("Cyclic PDF visibility expression"));
    }
    let resolved = doc.resolve(raw)?;
    let items = resolved
        .as_array()
        .ok_or_else(|| Error::format("PDF visibility expression must be an array"))?;
    if items.len() < 2 {
        return Err(Error::format("Empty PDF visibility expression"));
    }
    let operator = items[0]
        .as_name()
        .ok_or_else(|| Error::format("PDF visibility expression lacks operator"))?;
    let members = &items[1..];
    if members.len() > MAX_ENTRIES {
        return Err(Error::limit("PDF visibility expression operand limit"));
    }
    match operator {
        b"And" | b"Or" => {}
        b"Not" => {
            if members.len() != 1 {
                return Err(Error::format("PDF visibility Not requires one operand"));
            }
        }
        _ => return Err(Error::format("Unknown PDF visibility expression operator")),
    }
    if let Some(id) = obj_id {
        path.push(id);
    }
    let mut values = Vec::with_capacity(members.len());
    let result = (|| -> Result<()> {
        for member in members {
            *steps += 1;
            if *steps > MAX_ENTRIES {
                return Err(Error::limit("PDF visibility expression operand limit"));
            }
            if (*steps).is_multiple_of(256) {
                check_cancelled(control)?;
            }
            if let Some((mid, _)) = EditDocument::reference_id(member) {
                if path.contains(&mid) {
                    return Err(Error::format("Cyclic PDF visibility expression"));
                }
                if let Some(visible) = view.group_visible_by_object(mid) {
                    values.push(visible);
                    continue;
                }
                let target = doc.resolve(member)?;
                match &target.kind {
                    PdfKind::Array(_) => {
                        values.push(evaluate_ve(
                            doc,
                            view,
                            member,
                            depth + 1,
                            steps,
                            path,
                            control,
                        )?);
                    }
                    PdfKind::Dict(d)
                        if d.get(b"Type").and_then(PdfValue::as_name) == Some(b"OCG") =>
                    {
                        values.push(true);
                    }
                    _ => {
                        return Err(Error::format("Invalid PDF visibility expression operand"));
                    }
                }
            } else if member.as_array().is_some() {
                values.push(evaluate_ve(
                    doc,
                    view,
                    member,
                    depth + 1,
                    steps,
                    path,
                    control,
                )?);
            } else {
                return Err(Error::format("Invalid PDF visibility expression operand"));
            }
        }
        Ok(())
    })();
    if obj_id.is_some() {
        path.pop();
    }
    result?;
    match operator {
        b"And" => Ok(values.iter().all(|&v| v)),
        b"Or" => Ok(values.iter().any(|&v| v)),
        b"Not" => Ok(!values[0]),
        _ => unreachable!(),
    }
}

/// Compose one transient view. The source bytes and exported revisions remain unchanged.
pub(crate) fn build_view_pdf(
    data: &[u8],
    view: &OcgViewState,
    params: crate::appearance::View<'_>,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    let mut doc = EditDocument::open_unencrypted(data)?;
    let mut writer = RevisionWriter::new(&doc);
    if !view.is_empty() {
        let (id, gen_id) = doc
            .catalog_raw()
            .and_then(EditDocument::reference_id)
            .ok_or_else(|| Error::format("Direct PDF catalog cannot carry OCG view state"))?;
        let mut catalog = doc
            .catalog()?
            .into_dict()
            .ok_or_else(|| Error::format("Invalid PDF catalog"))?;
        let mut props = doc
            .dict_get(&catalog, b"OCProperties")?
            .and_then(PdfValue::into_dict)
            .unwrap_or_default();
        let mut config = doc
            .dict_get(&props, b"D")?
            .and_then(PdfValue::into_dict)
            .unwrap_or_default();
        let (on, off) = view.visible_group_numbers();
        config.insert(b"BaseState", PdfValue::name(b"ON"));
        for (key, ids) in [(b"ON".as_slice(), on), (b"OFF", off)] {
            config.insert(
                key,
                PdfValue::array(
                    ids.into_iter()
                        .map(|id| PdfValue::reference(id, 0))
                        .collect(),
                ),
            );
        }
        props.insert(b"D", PdfValue::dict(config));
        catalog.insert(b"OCProperties", PdfValue::dict(props));
        writer.append_value(id, gen_id, &PdfValue::dict(catalog))?;
    }
    crate::appearance::prepare(&mut doc, &mut writer, view, params, control)?;
    writer.finish(&doc, None, None, control)
}

/// Extract all semantic text independently of initial or interactive visibility.
pub(crate) fn semantic_pdf(data: &[u8], control: Option<&Control<'_>>) -> Result<Vec<u8>> {
    check_cancelled(control)?;
    let mut doc = EditDocument::open_unencrypted(data)?;
    let (id, generation) = doc
        .catalog_raw()
        .and_then(EditDocument::reference_id)
        .ok_or_else(|| Error::format("Missing PDF Root"))?;
    let catalog = doc
        .catalog()?
        .into_dict()
        .ok_or_else(|| Error::format("Invalid PDF catalog"))?;
    let mut body = Vec::new();
    write_dict(&mut body, &catalog, doc.input(), &[b"OCProperties"]);
    let mut writer = RevisionWriter::new(&doc);
    writer.append_object(id, generation, &body)?;
    writer.finish(&doc, None, None, control)
}
