// SPDX-License-Identifier: MIT
//! Lazy page-tree directory. A child may cover zero, one or many pages,
//! even if the parent's /Count happens to equal the length of /Kids.

use super::{Directory, Id, Input, count, reference};
use crate::edit::{EditDocument, PdfDict, PdfValue};
use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

const KEYS: [&[u8]; 4] = [b"MediaBox", b"CropBox", b"Rotate", b"Resources"];
type Inherited = [Option<Arc<PdfValue>>; KEYS.len()];

#[derive(Clone, Copy, Default)]
struct Slot {
    branch: usize,
    leaf: Option<Id>,
}

struct Branch {
    id: Id,
    depth: usize,
    next: usize,
    end: usize,
    inherited: Inherited,
    // Unvisited children, reversed so that we can discard each visited ID.
    // Invalid references are errors only when we actually reach them.
    kids: Option<Vec<Option<Id>>>,
}

pub(super) struct PageTree {
    branches: Vec<Branch>,
    slots: Vec<Slot>,
    seen: HashSet<Id>,
    children: usize,
}

impl PageTree {
    fn new(root: Id, count: usize) -> Self {
        Self {
            branches: vec![Branch {
                id: root,
                depth: 0,
                next: 0,
                end: count,
                inherited: Inherited::default(),
                kids: None,
            }],
            slots: vec![Slot::default(); count],
            seen: HashSet::from([root]),
            children: 0,
        }
    }
}

fn inherit(mut leaf: PdfDict, attrs: Inherited) -> PdfDict {
    for (key, value) in KEYS.into_iter().zip(attrs) {
        if let Some(value) = value
            && leaf.get(key).is_none_or(PdfValue::is_null)
        {
            leaf.insert(key, (*value).clone());
        }
    }
    leaf
}

fn mismatch() -> Error {
    Error::format("PDF page subtree count mismatch")
}

impl Directory {
    pub(super) fn locate(
        &self,
        input: &Input<'_>,
        page: usize,
        control: Option<&Control<'_>>,
    ) -> Result<(Id, PdfDict)> {
        let root = reference(self.catalog.get(b"Pages"))?;
        let tree = self
            .tree
            .get_or_init(|| Mutex::new(PageTree::new(root, self.count)));
        let lock = || {
            tree.lock()
                .map_err(|_| Error::io("PDF page directory lock poisoned"))
        };
        // Host reads and cancellation callbacks may re-enter the document.
        // Only publish an opened branch or advance its cursor after a successful
        // read, and only if another reader has not already done the same work.
        for _ in 0..Limits::MAX_NAVIGATION_STEPS {
            check_cancelled(control)?;
            let cache = lock()?;
            let slot = *cache.slots.get(page).ok_or_else(mismatch)?;
            let at = slot.branch;
            let parent = &cache.branches[at];
            if let Some(id) = slot.leaf {
                let attrs = parent.inherited.clone();
                drop(cache);
                let leaf = self.index.dictionary(input, id, control)?;
                return Ok((id, inherit(leaf, attrs)));
            }
            let parent_id = parent.id;
            let Some(kids) = &parent.kids else {
                let mut attrs = parent.inherited.clone();
                drop(cache);
                let dict = self.index.dictionary(input, parent_id, control)?;
                for (key, attr) in KEYS.into_iter().zip(&mut attrs) {
                    if let Some(value) = dict.get(key).filter(|v| !v.is_null()) {
                        *attr = Some(Arc::new(value.clone()));
                    }
                }
                let array = self.kids(input, &dict, control)?;
                let children = array
                    .as_array()
                    .ok_or_else(|| Error::format("Invalid PDF Kids"))?;
                let mut cache = lock()?;
                if cache.branches[at].kids.is_none() {
                    if children.len() > Limits::MAX_NODES - cache.children {
                        return Err(Error::limit("PDF page tree node limit"));
                    }
                    cache.children += children.len();
                    let branch = &mut cache.branches[at];
                    branch.inherited = attrs;
                    branch.kids = Some(
                        children
                            .iter()
                            .rev()
                            .map(EditDocument::reference_id)
                            .collect(),
                    );
                }
                continue;
            };
            let cursor = kids.len();
            let id = kids
                .last()
                .copied()
                .ok_or_else(mismatch)?
                .ok_or_else(|| Error::format("Invalid PDF page tree child"))?;
            if cache.seen.contains(&id) {
                return Err(Error::format("Repeated or cyclic PDF page tree node"));
            }
            if parent.depth + 1 >= 128 {
                return Err(Error::limit("PDF page tree too deep"));
            }
            drop(cache);

            let dict = self.index.dictionary(input, id, control)?;
            if reference(dict.get(b"Parent"))? != parent_id {
                return Err(Error::format("Invalid PDF page tree parent"));
            }
            let leaf = dict.get(b"Type").and_then(PdfValue::as_name) == Some(b"Page");
            let span = if leaf { 1 } else { count(&dict)? };
            let mut cache = lock()?;
            let parent = &cache.branches[at];
            if parent.kids.as_ref().map(Vec::len) != Some(cursor) {
                continue;
            }
            let start = parent.next;
            if span > parent.end - start {
                return Err(mismatch());
            }
            let depth = parent.depth + 1;
            let attrs = parent.inherited.clone();
            if !cache.seen.insert(id) {
                return Err(Error::format("Repeated or cyclic PDF page tree node"));
            }
            let parent = &mut cache.branches[at];
            parent.next += span;
            if let Some(kids) = &mut parent.kids {
                kids.pop();
            }
            if span == 0 {
                continue;
            }
            if leaf {
                cache.slots[start].leaf = Some(id);
                if start == page {
                    drop(cache);
                    return Ok((id, inherit(dict, attrs)));
                }
            } else {
                let branch = cache.branches.len();
                cache.branches.push(Branch {
                    id,
                    depth,
                    next: start,
                    end: start + span,
                    inherited: attrs,
                    kids: None,
                });
                cache.slots[start..start + span].fill(Slot { branch, leaf: None });
            }
        }
        Err(Error::limit("PDF page tree work exceeded"))
    }
}
