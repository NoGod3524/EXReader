// SPDX-License-Identifier: MIT

//! Outlines, tagged structure tree, page annotations, and link destination resolution.
//!
//! Mirrors `src/pdf_navigation.c` and `src/pdf_annotations.c`.

mod bookmarks;

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;

use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use exreader_core::fixed::{LINK_PAGE, LINK_URI, McidRef, NavigationItem, PageAnnotation};
use exreader_core::text::{MetadataEntry, is_safe_uri};
use hayro_syntax::object::{Array, Dict, MaybeRef, Name, Object, ObjectIdentifier};
use hayro_syntax::page::Page;
use hayro_syntax::xref::XRef;

use crate::encoding::decode_pdf_text_string;

/// Build a mapping from page indirect object identifier to zero-based page index.
pub fn build_page_index(pages: &[Page<'_>]) -> HashMap<ObjectIdentifier, usize> {
    let mut map = HashMap::with_capacity(pages.len());
    for (idx, page) in pages.iter().enumerate() {
        if let Some(id) = page.raw().obj_id() {
            map.insert(id, idx);
        }
    }
    map
}

/// Read flattened document outlines followed by tagged structure tree items (`exr_pdf_navigation_read_ex`).
pub fn read_navigation<S: BuildHasher>(
    xref: &XRef,
    page_index: &HashMap<ObjectIdentifier, usize, S>,
    control: Option<&Control<'_>>,
) -> Result<(Vec<NavigationItem>, Vec<McidRef>)> {
    check_cancelled(control)?;
    let Some(catalog) = xref.get::<Dict<'_>>(xref.root_id()) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let mut walker = NavWalker {
        xref,
        catalog: catalog.clone(),
        page_index,
        control,
        steps: 0,
        bytes: 0,
        items: Vec::new(),
        refs: Vec::new(),
        path: Vec::new(),
    };

    if let Some(outlines) = catalog.get::<Dict<'_>>(b"Outlines")
        && let Some(first) = linked_dict(xref, &outlines, b"First")
    {
        walker.walk_outlines(&first, None, 0)?;
    }
    if let Some(struct_root) = catalog.get::<Dict<'_>>(b"StructTreeRoot")
        && let Some(k) = struct_root
            .get_raw::<Object<'_>>(b"K")
            .and_then(|v| resolve(xref, v))
    {
        walker.walk_struct_object(&k, None, None, 0)?;
    }

    Ok((walker.items, walker.refs))
}

/// Read only the document outline items (convenience subset of [`read_navigation`]).
pub fn read_outlines<S: BuildHasher>(
    xref: &XRef,
    page_index: &HashMap<ObjectIdentifier, usize, S>,
    control: Option<&Control<'_>>,
) -> Result<Vec<NavigationItem>> {
    let Some(catalog) = xref.get::<Dict<'_>>(xref.root_id()) else {
        return Ok(Vec::new());
    };
    let mut walker = NavWalker {
        xref,
        catalog: catalog.clone(),
        page_index,
        control,
        steps: 0,
        bytes: 0,
        items: Vec::new(),
        refs: Vec::new(),
        path: Vec::new(),
    };
    if let Some(outlines) = catalog.get::<Dict<'_>>(b"Outlines")
        && let Some(first) = linked_dict(xref, &outlines, b"First")
    {
        walker.walk_outlines(&first, None, 0)?;
    }
    Ok(walker.items)
}

/// Read annotations and resolved link targets for a single page (`exr_pdf_page_annotations`).
pub fn read_page_annotations<S: BuildHasher>(
    page: &Page<'_>,
    xref: &XRef,
    page_index: &HashMap<ObjectIdentifier, usize, S>,
    control: Option<&Control<'_>>,
) -> Result<Vec<PageAnnotation>> {
    read_page_annotations_filtered(page, xref, page_index, control, None)
}

type AnnotationFilter<'a> = &'a dyn Fn(&Dict<'_>) -> Result<bool>;

/// Read annotations, optionally applying a visibility predicate before parsing.
pub(crate) fn read_page_annotations_filtered<S: BuildHasher>(
    page: &Page<'_>,
    xref: &XRef,
    page_index: &HashMap<ObjectIdentifier, usize, S>,
    control: Option<&Control<'_>>,
    filter: Option<AnnotationFilter<'_>>,
) -> Result<Vec<PageAnnotation>> {
    let annot_arr = match page.raw().get::<Object<'_>>(b"Annots") {
        Some(Object::Array(arr)) => arr,
        None | Some(Object::Null(_)) => return Ok(Vec::new()),
        _ => return Err(Error::format("Invalid page Annots array")),
    };
    let catalog = xref.get::<Dict<'_>>(xref.root_id());
    let mut entries = Vec::new();
    let mut bytes_used = 0usize;
    let mut steps = 0usize;

    // A missing indirect annotation is a null entry. Continue reading
    // subsequent dictionaries instead of terminating at a dangling reference.
    let raw_items: Vec<Object<'_>> = annot_arr
        .filter_iter::<Object<'_>>()
        .take(Limits::MAX_ANNOTATIONS + 1)
        .collect();
    if raw_items.len() > Limits::MAX_ANNOTATIONS {
        return Err(Error::limit("PDF page exceeds 4096 annotations"));
    }

    for (idx, obj) in raw_items.into_iter().enumerate() {
        poll_control(control, Stage::Read, idx as u64, 0)?;
        if matches!(obj, Object::Null(_)) {
            continue;
        }
        let dict = obj
            .into_dict()
            .ok_or_else(|| Error::format("PDF annotation is not a dictionary"))?;
        if let Some(filter) = filter
            && !filter(&dict)?
        {
            continue;
        }
        let annot = parse_annotation(
            &dict,
            xref,
            catalog.as_ref(),
            page_index,
            &mut steps,
            &mut bytes_used,
        )?;
        entries.push(annot);
    }

    poll_control(
        control,
        Stage::Read,
        entries.len() as u64,
        entries.len() as u64,
    )?;
    Ok(entries)
}

const ANNOT_PROPS: [(&[u8], &str); 5] = [
    (b"Contents", "http://purl.org/dc/terms/description"),
    (b"T", "http://purl.org/dc/terms/creator"),
    (b"Subj", "http://purl.org/dc/terms/subject"),
    (b"CreationDate", "http://ns.adobe.com/xap/1.0/CreateDate"),
    (b"M", "http://ns.adobe.com/xap/1.0/ModifyDate"),
];

fn parse_annotation<'a, S: BuildHasher>(
    dict: &Dict<'a>,
    xref: &'a XRef,
    catalog: Option<&Dict<'a>>,
    page_index: &HashMap<ObjectIdentifier, usize, S>,
    steps: &mut usize,
    bytes_used: &mut usize,
) -> Result<PageAnnotation> {
    let subtype_name = dict
        .get::<Name<'_>>(b"Subtype")
        .ok_or_else(|| Error::format("Missing PDF annotation subtype"))?;
    let kind = std::str::from_utf8(subtype_name.as_ref())
        .map_err(|_| Error::format("Annotation subtype is not UTF-8"))?
        .to_owned();
    if kind.is_empty() || kind.len() > Limits::MAX_PAGE_STRING_BYTES {
        return Err(Error::limit("Annotation subtype invalid or exceeds 64 KiB"));
    }
    charge(bytes_used, kind.len() + 1)?;

    let id = match dict.get::<Object<'_>>(b"NM") {
        Some(o) if !matches!(o, Object::Null(_)) => {
            let s = o
                .into_string()
                .ok_or_else(|| Error::format("Annotation /NM must be a string"))?;
            let decoded = decode_pdf_text_string(s.as_bytes())?;
            charge(bytes_used, decoded.len() + 1)?;
            decoded
        }
        _ => String::new(),
    };

    let rect_vals = read_number_array(dict, b"Rect", bytes_used)?;
    if rect_vals.len() != 4 {
        return Err(Error::format("Annotation Rect must have four coordinates"));
    }
    let bounds = [
        rect_vals[0].min(rect_vals[2]),
        rect_vals[1].min(rect_vals[3]),
        rect_vals[0].max(rect_vals[2]),
        rect_vals[1].max(rect_vals[3]),
    ];

    let quad_vals = read_number_array(dict, b"QuadPoints", bytes_used)?;
    if quad_vals.len() % 8 != 0 {
        return Err(Error::format(
            "Annotation QuadPoints must contain groups of eight",
        ));
    }
    let quads: Vec<[f64; 8]> = quad_vals.as_chunks::<8>().0.to_vec();

    let mut properties = Vec::new();
    for &(pdf_key, uri_key) in &ANNOT_PROPS {
        if let Some(obj) = dict.get::<Object<'_>>(pdf_key)
            && !matches!(obj, Object::Null(_))
        {
            let s = obj
                .into_string()
                .ok_or_else(|| Error::format("Annotation property must be a string"))?;
            let value = decode_pdf_text_string(s.as_bytes())?;
            charge(bytes_used, uri_key.len() + value.len() + 2)?;
            properties.push(MetadataEntry::new(uri_key, value));
        }
    }

    if kind == "Link"
        && let Some((key, value)) = resolve_link_target(dict, xref, catalog, page_index, steps)?
    {
        charge(bytes_used, key.len() + value.len() + 2)?;
        properties.push(MetadataEntry::new(key, value));
    }

    Ok(PageAnnotation {
        id,
        kind,
        bounds,
        quads,
        properties,
    })
}

fn read_number_array(dict: &Dict<'_>, key: &[u8], bytes_used: &mut usize) -> Result<Vec<f64>> {
    let Some(obj) = dict.get::<Object<'_>>(key) else {
        return Ok(Vec::new());
    };
    if matches!(obj, Object::Null(_)) {
        return Ok(Vec::new());
    }
    let arr = obj
        .into_array()
        .ok_or_else(|| Error::format("Annotation geometry is not an array"))?;
    let mut out = Vec::new();
    for item in arr.iter::<Object<'_>>() {
        let num = item
            .into_number()
            .ok_or_else(|| Error::format("Annotation geometry is not numeric"))?;
        let val = num.as_f64();
        if !val.is_finite() || val.abs() > Limits::MAX_COORD {
            return Err(Error::format("Annotation coordinate exceeds source bounds"));
        }
        out.push(val);
    }
    charge(bytes_used, out.len() * size_of::<f64>())?;
    Ok(out)
}

fn resolve_link_target<'a, S: BuildHasher>(
    dict: &Dict<'a>,
    xref: &'a XRef,
    catalog: Option<&Dict<'a>>,
    page_index: &HashMap<ObjectIdentifier, usize, S>,
    steps: &mut usize,
) -> Result<Option<(&'static str, String)>> {
    let action = dict.get::<Dict<'_>>(b"A");
    let is_uri = action
        .as_ref()
        .and_then(|a| a.get::<Name<'_>>(b"S"))
        .is_some_and(|s| s.as_ref() == b"URI");
    if is_uri && !dict.contains_key(b"Dest") {
        if let Some(uri_obj) = action.as_ref().and_then(|a| a.get::<Object<'_>>(b"URI"))
            && let Some(s) = uri_obj.into_string()
        {
            let decoded = decode_pdf_text_string(s.as_bytes())?;
            if is_safe_uri(&decoded) {
                return Ok(Some((LINK_URI, decoded)));
            }
        }
        return Ok(None);
    }
    if let Some(cat) = catalog
        && let Some(page) = resolve_destination(dict, xref, cat, page_index, steps)?
    {
        return Ok(Some((LINK_PAGE, page.to_string())));
    }
    Ok(None)
}

fn resolve_destination<'a, S: BuildHasher>(
    dict: &Dict<'a>,
    xref: &'a XRef,
    catalog: &Dict<'a>,
    page_index: &HashMap<ObjectIdentifier, usize, S>,
    steps: &mut usize,
) -> Result<Option<usize>> {
    bump_steps(steps)?;
    let dest_obj = if let Some(d) = dict.get::<Object<'_>>(b"Dest") {
        Some(d)
    } else if let Some(action) = dict.get::<Dict<'_>>(b"A")
        && action
            .get::<Name<'_>>(b"S")
            .is_some_and(|s| s.as_ref() == b"GoTo")
    {
        action.get::<Object<'_>>(b"D")
    } else {
        None
    };

    let Some(mut target) = dest_obj else {
        return Ok(None);
    };

    if let Some(name_bytes) = target_name_bytes(&target) {
        if name_bytes.is_empty() || name_bytes.len() > 1024 || name_bytes.contains(&0) {
            return Ok(None);
        }
        let mut found = catalog
            .get::<Dict<'_>>(b"Dests")
            .and_then(|d| d.get::<Object<'_>>(name_bytes));
        if found.is_none()
            && let Some(names) = catalog.get::<Dict<'_>>(b"Names")
            && let Some(dests_tree) = names.get::<Dict<'_>>(b"Dests")
        {
            found = lookup_name_tree(xref, &dests_tree, name_bytes, 0, &mut || bump_steps(steps))?;
        }
        let Some(resolved) = found else {
            return Ok(None);
        };
        target = resolved;
    }

    if let Some(d) = target.clone().into_dict() {
        let Some(inner) = d.get::<Object<'_>>(b"D") else {
            return Ok(None);
        };
        target = inner;
    }

    let Some(arr) = target.into_array() else {
        return Ok(None);
    };
    let Some(first) = arr.raw_iter().next() else {
        return Ok(None);
    };
    match first {
        MaybeRef::Ref(obj_ref) => {
            let id = ObjectIdentifier::from(obj_ref);
            Ok(page_index.get(&id).copied())
        }
        MaybeRef::NotRef(_) => Ok(None),
    }
}

fn target_name_bytes<'a>(obj: &'a Object<'_>) -> Option<&'a [u8]> {
    match obj {
        Object::String(s) => Some(s.as_bytes()),
        Object::Name(n) => Some(n.as_ref()),
        _ => None,
    }
}

// The generic object accessor suppresses references back to ancestors.
// Resolve raw links so each traversal can enforce its own cycle and depth limits.
fn resolve<'a>(xref: &'a XRef, value: MaybeRef<Object<'a>>) -> Option<Object<'a>> {
    match value {
        MaybeRef::Ref(reference) => xref.get::<Object<'a>>(reference.into()),
        MaybeRef::NotRef(value) => Some(value),
    }
}

fn linked_dict<'a>(xref: &'a XRef, dict: &Dict<'a>, key: &[u8]) -> Option<Dict<'a>> {
    resolve(xref, dict.get_raw::<Object<'a>>(key)?)?.into_dict()
}

fn lookup_name_tree<'a>(
    xref: &'a XRef,
    tree: &Dict<'a>,
    name: &[u8],
    depth: usize,
    charge: &mut impl FnMut() -> Result<()>,
) -> Result<Option<Object<'a>>> {
    if depth >= 32 {
        return Err(Error::limit("PDF destination tree depth"));
    }
    charge()?;
    if let Some(names) = tree.get::<Array<'a>>(b"Names") {
        let mut entries = names.raw_iter();
        while let Some(key) = entries.next() {
            charge()?;
            let value = entries.next();
            if resolve(xref, key).as_ref().and_then(target_name_bytes) == Some(name) {
                return Ok(value.and_then(|v| resolve(xref, v)));
            }
        }
    }
    if let Some(kids) = tree.get::<Array<'a>>(b"Kids") {
        for child in kids.raw_iter() {
            let Some(kid) = resolve(xref, child).and_then(Object::into_dict) else {
                charge()?;
                continue;
            };
            if let Some(found) = lookup_name_tree(xref, &kid, name, depth + 1, charge)? {
                return Ok(Some(found));
            }
        }
    }
    Ok(None)
}

struct NavWalker<'a, 'c, S: BuildHasher> {
    xref: &'a XRef,
    catalog: Dict<'a>,
    page_index: &'a HashMap<ObjectIdentifier, usize, S>,
    control: Option<&'c Control<'c>>,
    steps: usize,
    bytes: usize,
    items: Vec<NavigationItem>,
    refs: Vec<McidRef>,
    // A direct child dictionary shares its parent's object number. The slice
    // identifies the dictionary itself within the backing object stream.
    path: Vec<&'a [u8]>,
}

impl<'a, S: BuildHasher> NavWalker<'a, '_, S> {
    fn walk_outlines(
        &mut self,
        first: &Dict<'a>,
        parent: Option<usize>,
        depth: usize,
    ) -> Result<()> {
        if depth >= Limits::MAX_NAVIGATION_DEPTH {
            return Err(Error::limit("PDF navigation depth"));
        }
        let mut current = Some(first.clone());
        let mut siblings = HashSet::new();
        while let Some(dict) = current {
            check_cancelled(self.control)?;
            bump_steps(&mut self.steps)?;
            let data = dict.data();
            if !siblings.insert(std::ptr::from_ref(data))
                || self.path.iter().any(|p| std::ptr::eq(*p, data))
            {
                return Err(Error::limit("Cyclic PDF navigation tree"));
            }
            self.path.push(data);

            if self.items.len() >= Limits::MAX_NAVIGATION_ITEMS {
                return Err(Error::limit("PDF navigation entry limit"));
            }

            let title = self.label(&dict, b"Title")?;
            let page = resolve_destination(
                &dict,
                self.xref,
                &self.catalog,
                self.page_index,
                &mut self.steps,
            )?;
            let index = self.items.len();
            self.items.push(NavigationItem {
                parent,
                page,
                title,
                alt: None,
                role: String::new(),
                tagged: false,
            });

            if let Some(child) = linked_dict(self.xref, &dict, b"First") {
                self.walk_outlines(&child, Some(index), depth + 1)?;
            }

            self.path.pop();
            current = linked_dict(self.xref, &dict, b"Next");
        }
        Ok(())
    }

    fn walk_struct_object(
        &mut self,
        obj: &Object<'a>,
        parent: Option<usize>,
        inherited_page: Option<usize>,
        depth: usize,
    ) -> Result<()> {
        if depth >= Limits::MAX_NAVIGATION_DEPTH {
            return Err(Error::limit("PDF navigation depth"));
        }
        check_cancelled(self.control)?;
        bump_steps(&mut self.steps)?;

        if let Some(num) = obj.clone().into_number() {
            let v = num.as_f64();
            if v.is_finite() && v.fract() == 0.0 && v >= 0.0 && v <= f64::from(u32::MAX) {
                self.add_mcid_ref(parent, inherited_page, v as u32, 0)?;
            }
            return Ok(());
        }
        if let Some(arr) = obj.clone().into_array() {
            // Resolving through the array iterator can silently truncate a
            // cyclic /K array. Resolve each reference independently so the
            // ancestor guard below sees the cycle and reports the limit.
            for elem in arr.raw_iter() {
                let Some(child) = resolve(self.xref, elem) else {
                    continue;
                };
                self.walk_struct_object(&child, parent, inherited_page, depth + 1)?;
            }
            return Ok(());
        }
        let Some(dict) = obj.clone().into_dict() else {
            return Ok(());
        };
        let data = dict.data();
        if self.path.iter().any(|p| std::ptr::eq(*p, data)) {
            return Err(Error::limit("Cyclic PDF navigation tree"));
        }
        self.path.push(data);
        let res = self.walk_struct_dict(&dict, parent, inherited_page, depth);
        self.path.pop();
        res
    }

    fn walk_struct_dict(
        &mut self,
        dict: &Dict<'a>,
        parent: Option<usize>,
        inherited_page: Option<usize>,
        depth: usize,
    ) -> Result<()> {
        // Handle OBJR and MCR content items without allocating a navigation element.
        let ty = dict.get::<Name<'_>>(b"Type");
        if ty.as_ref().is_some_and(|n| n.as_ref() == b"OBJR") {
            return Ok(());
        }
        if ty.as_ref().is_some_and(|n| n.as_ref() == b"MCR") || dict.contains_key(b"MCID") {
            let page = self.resolve_page_ref(dict, inherited_page);
            // An invalid stream reference must not match the page's own MCID.
            let stream = match dict.get_raw::<Object<'_>>(b"Stm") {
                None | Some(MaybeRef::NotRef(Object::Null(_))) => 0,
                Some(MaybeRef::Ref(r)) => match self.xref.get::<Object<'_>>(r.into()) {
                    Some(Object::Stream(_)) => r.obj_number,
                    Some(Object::Null(_)) => 0,
                    _ => return Ok(()),
                },
                Some(MaybeRef::NotRef(_)) => return Ok(()),
            };
            if let Some(mcid_num) = dict.get::<f64>(b"MCID")
                && mcid_num.is_finite()
                && mcid_num.fract() == 0.0
                && mcid_num >= 0.0
                && mcid_num <= f64::from(u32::MAX)
            {
                self.add_mcid_ref(parent, page, mcid_num as u32, stream)?;
            }
            return Ok(());
        }

        if self.items.len() >= Limits::MAX_NAVIGATION_ITEMS {
            return Err(Error::limit("PDF navigation entry limit"));
        }

        let role = dict
            .get::<Name<'_>>(b"S")
            .and_then(|n| std::str::from_utf8(n.as_ref()).ok().map(str::to_owned))
            .unwrap_or_default();
        let title = self.label(dict, b"T")?;
        let alt = self.label(dict, b"Alt")?;
        let page = self.resolve_page_ref(dict, inherited_page);
        let index = self.items.len();
        self.items.push(NavigationItem {
            parent,
            page,
            title,
            alt,
            role,
            tagged: true,
        });

        // The ordinary dictionary resolver silently drops ancestor
        // references. Preserve these so walk_struct_object detects cycles.
        if let Some(k) = dict
            .get_raw::<Object<'a>>(b"K")
            .and_then(|v| resolve(self.xref, v))
        {
            self.walk_struct_object(&k, Some(index), page, depth + 1)?;
        }
        Ok(())
    }

    fn resolve_page_ref(&self, dict: &Dict<'_>, inherited: Option<usize>) -> Option<usize> {
        let Some(raw) = dict.get_raw::<Object<'_>>(b"Pg") else {
            return inherited;
        };
        if let Some(reference) = raw.as_obj_ref()
            && let Some(&page) = self.page_index.get(&reference.into())
        {
            return Some(page);
        }
        match resolve(self.xref, raw) {
            None | Some(Object::Null(_)) => inherited,
            _ => None,
        }
    }

    fn add_mcid_ref(
        &mut self,
        item: Option<usize>,
        page: Option<usize>,
        mcid: u32,
        stream: u32,
    ) -> Result<()> {
        let Some(item_idx) = item else {
            return Ok(());
        };
        if self.refs.len() >= Limits::MAX_MCID_REFS {
            return Err(Error::limit("PDF structure MCID limit"));
        }
        self.refs.push(McidRef {
            item: item_idx,
            page,
            mcid,
            stream,
        });
        Ok(())
    }

    fn label(&mut self, dict: &Dict<'_>, key: &[u8]) -> Result<Option<String>> {
        let Some(text) = dict.get::<Object<'_>>(key).and_then(Object::into_string) else {
            return Ok(None);
        };
        let text = decode_pdf_text_string(text.as_bytes())?;
        self.bytes = self.bytes.saturating_add(text.len() + 1);
        if self.bytes > Limits::MAX_METADATA_BYTES {
            return Err(Error::limit("PDF navigation text budget"));
        }
        Ok(Some(text))
    }
}

fn charge(bytes_used: &mut usize, amount: usize) -> Result<()> {
    if amount > Limits::MAX_ANNOTATION_BYTES.saturating_sub(*bytes_used) {
        return Err(Error::limit("PDF page annotations exceed 8 MiB"));
    }
    *bytes_used += amount;
    Ok(())
}

fn bump_steps(steps: &mut usize) -> Result<()> {
    *steps = steps.saturating_add(1);
    if *steps > Limits::MAX_NAVIGATION_STEPS {
        return Err(Error::limit("PDF navigation step limit"));
    }
    Ok(())
}
