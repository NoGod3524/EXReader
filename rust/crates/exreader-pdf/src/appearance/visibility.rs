//! Resolve visibility expressions in the selected page's resource graph.
//! Rewrite memberships in the transient view only. Other resources keep
//! their object identities, including recursively shared Form XObjects.

use super::{
    Control, Dict, Doc, Error, HashSet, Kind, OcgViewState, Result, Value, Writer, check_cancelled,
    ocg, put,
};

pub(super) struct Layers<'a, 'b> {
    view: &'a OcgViewState,
    control: Option<&'a Control<'b>>,
    visited: HashSet<u32>,
    anchor: Option<(u32, bool)>,
}

impl<'a, 'b> Layers<'a, 'b> {
    pub(super) fn new(view: &'a OcgViewState, control: Option<&'a Control<'b>>) -> Self {
        let (on, off) = view.visible_group_numbers();
        let anchor = on
            .first()
            .map(|&id| (id, true))
            .or_else(|| off.first().map(|&id| (id, false)));
        Self {
            view,
            control,
            visited: HashSet::new(),
            anchor,
        }
    }

    pub(super) fn page(
        &mut self,
        doc: &mut Doc<'_>,
        writer: &mut Writer<'_>,
        page: &mut Dict,
    ) -> Result<bool> {
        let mut parent = page.get(b"Parent").cloned();
        for _ in 0..64 {
            if page.contains(b"Resources") {
                break;
            }
            let Some(p) = parent.take() else {
                break;
            };
            let Some(d) = doc.resolve(&p)?.into_dict() else {
                break;
            };
            if let Some(v) = d.get(b"Resources") {
                page.insert(b"Resources", v.clone());
            }
            parent = d.get(b"Parent").cloned();
        }
        self.resources(doc, writer, page, 0)
    }

    fn membership(
        &self,
        doc: &mut Doc<'_>,
        writer: &mut Writer<'_>,
        raw: &mut Value,
    ) -> Result<bool> {
        let oc = doc.resolve(raw)?;
        let Some(d) = oc.as_dict() else {
            return Ok(false);
        };
        let is_ocmd = d.contains(b"VE")
            || d.get(b"Type").and_then(Value::as_name) == Some(b"OCMD")
            || d.contains(b"OCGs");
        if !is_ocmd {
            return Ok(false);
        }
        let Some(visible) = ocg::evaluate_oc_dict(doc, self.view, raw, d, 0, self.control)? else {
            return Ok(false);
        };
        let Some((id, on)) = self.anchor else {
            return Ok(false);
        };
        let mut policy = Dict::new();
        policy.insert(b"Type", Value::name(b"OCMD"));
        policy.insert(b"OCGs", Value::array(vec![Value::reference(id, 0)]));
        policy.insert(
            b"P",
            Value::name(if visible == on {
                b"AnyOn".as_slice()
            } else {
                b"AnyOff"
            }),
        );
        // hayro-interpret resolves /OC BDC properties via indirect object references.
        *raw = put(writer, &Value::dict(policy))?;
        Ok(true)
    }

    pub(super) fn resources(
        &mut self,
        doc: &mut Doc<'_>,
        writer: &mut Writer<'_>,
        owner: &mut Dict,
        depth: usize,
    ) -> Result<bool> {
        if depth > 64 {
            return Err(Error::limit("PDF optional content resource depth"));
        }
        let Some(mut resources) = doc
            .dict_get(owner, b"Resources")?
            .and_then(Value::into_dict)
        else {
            return Ok(false);
        };
        let mut changed = false;
        if let Some(mut props) = doc
            .dict_get(&resources, b"Properties")?
            .and_then(Value::into_dict)
        {
            let mut props_changed = false;
            for (_, v) in props.entries_mut() {
                props_changed |= self.membership(doc, writer, v)?;
            }
            if props_changed {
                resources.insert(b"Properties", Value::dict(props));
                changed = true;
            }
        }
        for key in [b"XObject".as_slice(), b"Pattern", b"ExtGState"] {
            let Some(items) = doc.dict_get(&resources, key)?.and_then(Value::into_dict) else {
                continue;
            };
            for (_, mut raw) in items.into_entries() {
                check_cancelled(self.control)?;
                if key == b"ExtGState" {
                    let Some(state) = doc.resolve(&raw)?.into_dict() else {
                        continue;
                    };
                    let Some(mask) = doc.dict_get(&state, b"SMask")?.and_then(Value::into_dict)
                    else {
                        continue;
                    };
                    let Some(g) = mask.get(b"G") else {
                        continue;
                    };
                    raw = g.clone();
                }
                let Some((id, generation)) = Doc::reference_id(&raw) else {
                    continue;
                };
                if !self.visited.insert(id) {
                    continue;
                }
                if self.visited.len() > 65_536 {
                    return Err(Error::limit("Too many PDF layer resources"));
                }
                let mut obj = doc.resolve(&raw)?;
                let d = match &mut obj.kind {
                    Kind::Stream(s) => &mut s.dict,
                    Kind::Dict(d) => d,
                    _ => continue,
                };
                let mut dirty = self.resources(doc, writer, d, depth + 1)?;
                if let Some(mut oc) = d.get(b"OC").cloned()
                    && self.membership(doc, writer, &mut oc)?
                {
                    d.insert(b"OC", oc);
                    dirty = true;
                }
                if dirty {
                    writer.append_value(id, generation, &obj)?;
                }
            }
        }
        if changed {
            owner.insert(b"Resources", Value::dict(resources));
        }
        Ok(changed)
    }
}
