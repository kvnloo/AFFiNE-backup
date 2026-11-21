//! Insert pasted leaves after one block in a warm snapshot after a direct paste.

use std::{collections::BTreeSet, sync::Arc};

use y_octo::{
    Any, PathSegment::Key, SessionCommit, SessionOriginKind, SessionReadValue, TypePath, TypeTarget,
};

use crate::{
    DocResult,
    read::{
        BlockNode, PageSnapshot,
        cache::{SnapshotReadCache, decode_leaf_block},
        cache_assemble::{
            CachedLeafBlock, LeafPayload, NodePath, apply_patch_node_from_leaf,
            can_patch_node_from_leaf, resolve_node_mut, resolve_node_ref,
        },
    },
    session::{PageDocSession, SelectionSnapshot},
};

use super::{
    DirectTopologyHint,
    batch::{is_body_content, under_collapsed_heading},
    is_numbered_list, shift_trailing_sibling_paths,
};

/// Accept only the changes of one direct paste: the new entries of the blocks map, one change
/// of the parent's children, and one change of the anchor text when the paste edits it.
/// The new block maps and the text of the last new block are new types of the same
/// transaction, so the commit reports no path for them.
fn matches_insert_batch_commit(
    commits: &[SessionCommit<SelectionSnapshot>],
    parent_id: &str,
    anchor_id: &str,
    inserted: &BTreeSet<&str>,
    anchor_changed: bool,
) -> bool {
    let [commit] = commits else {
        return false;
    };
    if commit.origin_kind != SessionOriginKind::LocalTransact
        || !commit.subdocs_added.is_empty()
        || !commit.subdocs_removed.is_empty()
    {
        return false;
    }
    let (mut entries, mut children, mut text) = (0usize, 0usize, 0usize);
    for change in &commit.changed {
        let Some(path) = change.path.as_ref().filter(|path| path.root == "blocks") else {
            return false;
        };
        match path.segments.as_slice() {
            [] if change.keys.len() == inserted.len()
                && change
                    .keys
                    .iter()
                    .map(String::as_str)
                    .collect::<BTreeSet<_>>()
                    == *inserted =>
            {
                entries += 1;
            }
            [Key(id), Key(field)]
                if id == parent_id && field == "sys:children" && change.keys.is_empty() =>
            {
                children += 1;
            }
            [Key(id), Key(field)]
                if id == anchor_id && field == "prop:text" && change.keys.is_empty() =>
            {
                text += 1;
            }
            _ => return false,
        }
    }
    entries == 1 && children == 1 && text == usize::from(anchor_changed)
}

/// The IDs as a set, when they are all distinct, not empty, and apart from the parent and the
/// anchor.
fn inserted_set<'a>(
    parent_id: &str,
    anchor_id: &str,
    inserted_ids: &'a [String],
) -> Option<BTreeSet<&'a str>> {
    let set: BTreeSet<&str> = inserted_ids.iter().map(String::as_str).collect();
    (!set.is_empty()
        && set.len() == inserted_ids.len()
        && parent_id != anchor_id
        && !set.contains("")
        && !set.contains(parent_id)
        && !set.contains(anchor_id))
    .then_some(set)
}

fn is_body_leaf_block(leaf: &CachedLeafBlock) -> bool {
    leaf.children.is_empty()
        && matches!(&leaf.payload, LeafPayload::Owned(owned)
            if is_body_content(&owned.content, &owned.props))
}

fn decode_block(page: &PageDocSession, id: &str) -> DocResult<Option<CachedLeafBlock>> {
    let Some(SessionReadValue::Map(identity)) =
        page.inner().get_map_value(page.blocks_target(), id)?
    else {
        return Ok(None);
    };
    decode_leaf_block(page, id, identity).map(Some)
}

fn child_is(page: &PageDocSession, children: &TypeTarget, slot: u64, id: &str) -> DocResult<bool> {
    Ok(matches!(
        page.inner().read_array_at(children, slot)?,
        Some(SessionReadValue::Any(Any::String(s))) if s == id
    ))
}

impl SnapshotReadCache {
    pub(super) fn queue_insert_batch(
        &mut self,
        commits: &[SessionCommit<SelectionSnapshot>],
        hint: DirectTopologyHint,
    ) -> bool {
        let DirectTopologyHint::InsertBatch {
            parent_id,
            anchor_id,
            inserted_ids,
            anchor_changed,
        } = &hint
        else {
            return false;
        };
        let matched = inserted_set(parent_id, anchor_id, inserted_ids).is_some_and(|set| {
            matches_insert_batch_commit(commits, parent_id, anchor_id, &set, *anchor_changed)
        });
        if matched {
            self.pending_topology_patch = Some(hint);
        }
        matched
    }

    pub(super) fn invalidate_insert_batch(&mut self, hint: &DirectTopologyHint) {
        let DirectTopologyHint::InsertBatch {
            parent_id,
            anchor_id,
            inserted_ids,
            ..
        } = hint
        else {
            return;
        };
        self.assembled_full_rebuild = true;
        self.mark_dirty(parent_id);
        self.mark_dirty(anchor_id);
        for id in inserted_ids {
            self.mark_dirty(id);
        }
    }

    pub(in crate::read) fn discard_pending_insert_batch(&mut self) {
        if matches!(
            self.pending_topology_patch,
            Some(DirectTopologyHint::InsertBatch { .. })
        ) {
            self.discard_pending_topology_patch();
        }
    }

    pub(in crate::read) fn finish_pending_insert_batch(
        &mut self,
        page: &PageDocSession,
    ) -> DocResult {
        if !matches!(
            self.pending_topology_patch,
            Some(DirectTopologyHint::InsertBatch { .. })
        ) {
            return Ok(());
        }
        let Some(hint) = self.pending_topology_patch.take() else {
            return Ok(());
        };
        if !self.splice_insert_batch(page, &hint)? {
            self.invalidate_insert_batch(&hint);
            page.refresh_block_leaves(self)?;
        }
        Ok(())
    }

    /// Check the old tree, the cache and the live children of the parent. Returns the slot of
    /// the anchor. Reads only.
    fn validate_insert_batch(
        &self,
        page: &PageDocSession,
        snap: &PageSnapshot,
        parent_path: &NodePath,
        parent_id: &str,
        anchor_id: &str,
        inserted_ids: &[String],
    ) -> DocResult<Option<usize>> {
        let NodePath::Root(steps) = parent_path else {
            return Ok(None);
        };
        let (Some(parent), Some(parent_leaf), Some(anchor_leaf)) = (
            resolve_node_ref(snap, parent_path),
            self.leaves.get(parent_id),
            self.leaves.get(anchor_id),
        ) else {
            return Ok(None);
        };
        let Some(slot) = self
            .assembled_paths
            .get(anchor_id)
            .and_then(|path| path.child_slot_of(parent_path))
        else {
            return Ok(None);
        };
        let next = parent.children.get(slot + 1);
        if steps.as_slice().len() != 1
            || !snap
                .root
                .as_ref()
                .is_some_and(|root| root.flavour == "affine:page")
            || parent.id != parent_id
            || parent_leaf.flavour != "affine:note"
            || !parent.is_page_visible_note()
            || parent.children.len() != parent_leaf.children.len()
            || parent.children.get(slot).is_none_or(|node| {
                node.id != anchor_id
                    || node.flavour != anchor_leaf.flavour
                    || !node.children.is_empty()
                    || !is_body_content(&node.content, &node.props)
            })
            || parent_leaf.children.get(slot).map(String::as_str) != Some(anchor_id)
            || !anchor_leaf.children.is_empty()
            || parent_leaf.children.get(slot + 1) != next.map(|node| &node.id)
            || next.is_some_and(|node| is_numbered_list(&node.content))
            || under_collapsed_heading(&parent.children[..slot])
        {
            return Ok(None);
        }
        let trimmed = snap.lookup.trimmed.as_deref();
        if inserted_ids.iter().any(|id| {
            self.leaves.contains_key(id)
                || self.assembled_paths.contains_key(id)
                || self.page_block_ids.contains(id)
                || self.surface_ids.contains(id)
                || trimmed.is_some_and(|meta| meta.non_standard_flags.contains_key(id))
        }) {
            return Ok(None);
        }
        // The paste wrote the new blocks in hint order at consecutive slots in this commit.
        // Each read walks the array, so read only the seams: the anchor, the first and the last
        // new block, the old next sibling, and the old last child at the new end.
        let target = TypeTarget::Path(TypePath::root("blocks").key(parent_id));
        let Some(SessionReadValue::Array(children)) =
            page.inner().get_map_value(&target, "sys:children")?
        else {
            return Ok(None);
        };
        let children = TypeTarget::Identity(children);
        let count = inserted_ids.len();
        let (Some(first), Some(last), Some(old_last)) = (
            inserted_ids.first(),
            inserted_ids.last(),
            parent.children.last(),
        ) else {
            return Ok(None);
        };
        let new_len = (parent.children.len() + count) as u64;
        let mut seams = vec![
            (slot as u64, anchor_id),
            ((slot + 1) as u64, first.as_str()),
            ((slot + count) as u64, last.as_str()),
        ];
        if let Some(node) = next {
            seams.push(((slot + count + 1) as u64, node.id.as_str()));
            seams.push((new_len - 1, old_last.id.as_str()));
        }
        seams.sort_unstable();
        seams.dedup();
        if page.inner().read_array_at(&children, new_len)?.is_some() {
            return Ok(None);
        }
        for (at, id) in seams {
            if !child_is(page, &children, at, id)? {
                return Ok(None);
            }
        }
        Ok(Some(slot))
    }

    fn splice_insert_batch(
        &mut self,
        page: &PageDocSession,
        hint: &DirectTopologyHint,
    ) -> DocResult<bool> {
        let DirectTopologyHint::InsertBatch {
            parent_id,
            anchor_id,
            inserted_ids,
            ..
        } = hint
        else {
            return Ok(false);
        };
        if !self.is_clean_warm_for_topology_splice()
            || inserted_set(parent_id, anchor_id, inserted_ids).is_none()
        {
            return Ok(false);
        }
        let Some(snap) = self.assembled.as_mut().and_then(Arc::get_mut) else {
            return Ok(false);
        };
        if !Arc::ptr_eq(
            &snap.surface_ref_registration,
            &page.surface_ref_registration(),
        ) {
            return Ok(false);
        }
        let Some((snap, parent_path)) = self
            .assembled
            .as_deref()
            .zip(self.assembled_paths.get(parent_id))
        else {
            return Ok(false);
        };
        let parent_path = parent_path.clone();
        let Some(slot) = self.validate_insert_batch(
            page,
            snap,
            &parent_path,
            parent_id,
            anchor_id,
            inserted_ids,
        )?
        else {
            return Ok(false);
        };
        // Decode the edited anchor and every new block before the first write. Check the typed
        // content, not only the flavour.
        let Some(mut anchor) = decode_block(page, anchor_id)? else {
            return Ok(false);
        };
        let mut fresh = Vec::with_capacity(inserted_ids.len());
        for id in inserted_ids {
            let Some(mut leaf) = decode_block(page, id)? else {
                return Ok(false);
            };
            if !is_body_leaf_block(&leaf) {
                return Ok(false);
            }
            let LeafPayload::Owned(owned) =
                std::mem::replace(&mut leaf.payload, LeafPayload::InAssembled)
            else {
                return Ok(false);
            };
            fresh.push((leaf, owned));
        }
        let anchor_node = resolve_node_ref(snap, &parent_path).and_then(|p| p.children.get(slot));
        if !is_body_leaf_block(&anchor)
            || !anchor_node.is_some_and(|node| can_patch_node_from_leaf(node, anchor_id, &anchor))
        {
            return Ok(false);
        }

        // All checks passed. Write in place.
        let (Some(snap), Some(parent_leaf)) = (
            self.assembled.as_mut().and_then(Arc::get_mut),
            self.leaves.get_mut(parent_id),
        ) else {
            return Ok(false);
        };
        let Some(parent) = resolve_node_mut(snap, &parent_path) else {
            return Ok(false);
        };
        apply_patch_node_from_leaf(&mut parent.children[slot], &mut anchor);
        let mut flags = Vec::with_capacity(fresh.len() + 1);
        flags.push((
            anchor_id.clone(),
            anchor.flavour.clone(),
            anchor.trimmed_flags,
        ));
        let mut nodes = Vec::with_capacity(fresh.len());
        let mut leaves = Vec::with_capacity(fresh.len());
        for (id, (leaf, owned)) in inserted_ids.iter().zip(fresh) {
            flags.push((id.clone(), leaf.flavour.clone(), leaf.trimmed_flags));
            nodes.push(BlockNode {
                id: id.clone(),
                flavour: leaf.flavour.clone(),
                version: leaf.version,
                content: owned.content,
                props: owned.props,
                children: Vec::new(),
            });
            leaves.push((id.clone(), leaf));
        }
        let first = slot + 1;
        let end = first + nodes.len();
        parent.children.splice(first..first, nodes);
        parent_leaf
            .children
            .splice(first..first, inserted_ids.iter().cloned());
        for (at, id) in (first..).zip(inserted_ids) {
            self.assembled_paths
                .insert(id.clone(), parent_path.child(at));
        }
        shift_trailing_sibling_paths(
            &parent.children[end..],
            end,
            parent_path.depth(),
            &mut self.assembled_paths,
        );
        snap.lookup.reset_index();
        for (id, flavour, bits) in &flags {
            snap.lookup.update_trimmed_flag(id, flavour, *bits);
        }
        self.leaves.insert(anchor_id.clone(), anchor);
        self.leaves.extend(leaves);
        #[cfg(test)]
        {
            self.insert_batch_splice_hits += 1;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use y_octo::{Any, SessionValue, TextAttributes, TextDeltaOp, TextInsert};

    use crate::{
        DocResult,
        read::{
            PageSnapshot,
            cache_splice::{
                DirectTopologyHint,
                tests::{para, seed_multi_note_page, verify_snapshot_and_paths},
            },
        },
        schema::{BlockSpec, ListType, ParagraphType},
        session::{LeafPaste, PageDocSession},
    };

    type Leaf = (String, &'static str, Vec<(String, SessionValue)>);

    fn text(s: &str) -> Vec<TextDeltaOp> {
        if s.is_empty() {
            return Vec::new();
        }
        vec![TextDeltaOp::Insert {
            insert: TextInsert::Text(s.into()),
            format: None,
        }]
    }

    /// New blocks whose IDs sort in the reverse of their paste order. Every third one is a
    /// bulleted list.
    fn leaves(prefix: &str, count: usize) -> Vec<Leaf> {
        (0..count)
            .map(|n| {
                let body = SessionValue::Text(text(&format!("pasted {n}")));
                let (flavour, kind) = if n % 3 == 2 {
                    ("affine:list", "bulleted")
                } else {
                    ("affine:paragraph", "text")
                };
                let props = vec![
                    (
                        "prop:type".into(),
                        SessionValue::Any(Any::String(kind.into())),
                    ),
                    ("prop:text".into(), body),
                ];
                (format!("{prefix}-{:03}", count - n), flavour, props)
            })
            .collect()
    }

    /// A page with a bold run in each anchor, opened from a stored update.
    fn load(
        count: usize,
        extra: impl FnOnce(&mut PageDocSession) -> DocResult,
    ) -> DocResult<PageDocSession> {
        let mut seed = seed_multi_note_page(count)?;
        let bold = TextAttributes::from([("bold".to_owned(), Any::True)]);
        for id in ["p0", &format!("p{}", count / 2), "p-last"] {
            seed.format_text_untracked(id, "prop:text", 2, 5, bold.clone())?;
        }
        extra(&mut seed)?;
        let mut page = PageDocSession::new(seed.guid(), 44)?;
        page.apply_remote_update_v1(&seed.encode_update_v1()?)?;
        Ok(page)
    }

    fn slot_of(page: &PageDocSession, id: &str) -> DocResult<u64> {
        let snap = page.read_page_snapshot_arc()?;
        let note = snap.block("note").expect("note");
        Ok(note
            .children
            .iter()
            .position(|c| c.id == id)
            .expect("anchor") as u64)
    }

    #[allow(clippy::too_many_arguments)]
    fn paste(
        page: &mut PageDocSession,
        anchor: &str,
        slot: u64,
        from: u64,
        end: u64,
        head: &str,
        leaves: &[Leaf],
        now: u64,
    ) -> DocResult {
        let paste = LeafPaste {
            block_id: anchor,
            parent_id: "note",
            slot: slot + 1,
            from,
            end,
            head: text(head),
            leaves: leaves
                .iter()
                .map(|(id, f, p)| (id.as_str(), *f, 1, p.as_slice()))
                .collect(),
        };
        let commit = page.paste_leaves_direct(&paste, now)?;
        assert!(commit.is_some_and(|c| c.is_some()), "direct paste refused");
        Ok(())
    }

    fn hits(page: &PageDocSession) -> usize {
        page.snapshot_cache_mut().insert_batch_splice_hits
    }

    fn pending_batch(page: &PageDocSession) -> bool {
        matches!(
            page.snapshot_cache_mut().pending_topology_patch,
            Some(DirectTopologyHint::InsertBatch { .. })
        )
    }

    fn cold_parity(page: &PageDocSession, label: &str) -> DocResult<Arc<PageSnapshot>> {
        let hot = verify_snapshot_and_paths(page, label)?;
        let mut cold = PageDocSession::new(page.guid(), 45)?;
        cold.apply_remote_update_v1(&page.encode_update_v1()?)?;
        assert_eq!(*hot, cold.read_page_snapshot()?, "{label}");
        Ok(hot)
    }

    #[test]
    fn paste_batch_splices_in_place_for_each_anchor_size_and_text_edit() -> DocResult {
        const COUNT: usize = 120;
        let mid = format!("p{}", COUNT / 2);
        for anchor in ["p0", mid.as_str(), "p-last"] {
            for k in [1, 49] {
                // (label, from, end, head, anchor text changes)
                for (mode, from, end, head, changed) in [
                    ("empty first line at end", None, None, "", false),
                    ("insert inside marks", Some(4), Some(4), "Head", true),
                    ("replace selection", Some(1), Some(6), "X", true),
                ] {
                    let label = format!("{anchor} k={k} {mode}");
                    let mut page = load(COUNT, |_| Ok(()))?;
                    let slot = slot_of(&page, anchor)?;
                    let warm = page.read_page_snapshot_arc()?;
                    let ptr = Arc::as_ptr(&warm);
                    let len = match anchor.strip_prefix('p') {
                        Some("-last") => "last line".len(),
                        Some(n) => format!("line-{n} tail").len(),
                        None => unreachable!(),
                    } as u64;
                    drop(warm);
                    let batch = leaves(&format!("{anchor}-{k}"), k);
                    let (from, end) = (from.unwrap_or(len), end.unwrap_or(len));
                    paste(&mut page, anchor, slot, from, end, head, &batch, 10)?;
                    assert!(pending_batch(&page), "{label}");
                    if let Some(DirectTopologyHint::InsertBatch { anchor_changed, .. }) =
                        &page.snapshot_cache_mut().pending_topology_patch
                    {
                        assert_eq!(*anchor_changed, changed, "{label}");
                    }
                    let hot = cold_parity(&page, &label)?;
                    assert_eq!(Arc::as_ptr(&hot), ptr, "{label}");
                    assert_eq!(hits(&page), 1, "{label}");
                    let note = hot.block("note").unwrap();
                    let ids: Vec<&str> = note.children[slot as usize..=slot as usize + k]
                        .iter()
                        .map(|c| c.id.as_str())
                        .collect();
                    let want: Vec<&str> = std::iter::once(anchor)
                        .chain(batch.iter().map(|(id, ..)| id.as_str()))
                        .collect();
                    assert_eq!(ids, want, "{label}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn paste_batch_falls_back_for_shared_snapshot_second_commit_searchable_remote_and_unsafe_neighbors()
    -> DocResult {
        let numbered = |page: &mut PageDocSession, id: &str, slot: u64| -> DocResult {
            let spec = BlockSpec::List {
                list_type: ListType::Numbered,
                text: "numbered".into(),
                checked: false,
                order: Some(1),
            };
            page.add_block(id, spec, Some("note"), Some(slot), 3)?;
            Ok(())
        };
        for case in [
            "shared arc",
            "weak snapshot",
            "second commit before read",
            "searchable read",
            "remote update",
            "numbered next sibling",
            "numbered anchor",
            "collapsed heading",
        ] {
            let mut page = load(10, |seed| match case {
                "numbered next sibling" => numbered(seed, "num", 4),
                "numbered anchor" => numbered(seed, "num", 3),
                "collapsed heading" => {
                    let spec = BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::H1,
                        text: "Heading".into(),
                    };
                    seed.add_block("h", spec, Some("note"), Some(1), 3)?;
                    seed.set_block_prop("h", "prop:collapsed", SessionValue::Any(Any::True), 4)?;
                    Ok(())
                }
                _ => Ok(()),
            })?;
            let anchor = if case == "numbered anchor" {
                "num"
            } else {
                "p3"
            };
            let slot = slot_of(&page, anchor)?;
            let warm = page.read_page_snapshot_arc()?;
            let held = (case == "shared arc").then(|| ((*warm).clone(), Arc::clone(&warm)));
            let weak = (case == "weak snapshot").then(|| Arc::downgrade(&warm));
            drop(warm);
            let batch = leaves("new", 5);
            paste(&mut page, anchor, slot, 2, 2, "Head", &batch, 10)?;
            match case {
                "second commit before read" => {
                    let more = leaves("more", 3);
                    let last = &batch[4].0;
                    paste(&mut page, last, slot + 5, 0, 0, "", &more, 11)?;
                    assert!(!pending_batch(&page), "{case}");
                }
                "searchable read" => {
                    let searchable = page.read_searchable_page_snapshot()?;
                    assert!(searchable.block(&batch[0].0).is_some(), "{case}");
                    assert!(!pending_batch(&page), "{case}");
                }
                "remote update" => {
                    let mut peer = PageDocSession::new(page.guid(), 2)?;
                    peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
                    let remote = peer.split_text_block("p5", "p5-remote", 2, para(""), 20)?;
                    page.apply_remote_update_v1(&remote.unwrap().update)?;
                    assert!(!pending_batch(&page), "{case}");
                }
                _ => {}
            }
            let hot = cold_parity(&page, case)?;
            assert_eq!(hits(&page), 0, "{case}");
            assert!(hot.block(&batch[0].0).is_some(), "{case}");
            if let Some((old, arc)) = held {
                assert_ne!(Arc::as_ptr(&arc), Arc::as_ptr(&hot), "{case}");
                assert_eq!(*arc, old, "{case}");
            }
            drop(weak);
        }
        Ok(())
    }

    #[test]
    fn paste_batch_keeps_splice_across_title_read_and_matches_cold_after_undo_redo() -> DocResult {
        let mut page = load(40, |_| Ok(()))?;
        let slot = slot_of(&page, "p7")?;
        let ptr = Arc::as_ptr(&page.read_page_snapshot_arc()?);
        let batch = leaves("t", 12);
        paste(&mut page, "p7", slot, 3, 3, "Head", &batch, 10)?;
        assert_eq!(page.read_page_title()?.as_deref(), Some("Title"));
        assert!(pending_batch(&page));
        let hot = cold_parity(&page, "after title read")?;
        assert_eq!(Arc::as_ptr(&hot), ptr);
        assert_eq!(hits(&page), 1);
        drop(hot);
        let before = page.read_page_snapshot()?;
        assert!(page.undo()?.is_some());
        let undone = cold_parity(&page, "undo")?;
        assert!(undone.block(&batch[0].0).is_none());
        drop(undone);
        assert!(page.redo()?.is_some());
        let redone = cold_parity(&page, "redo")?;
        assert_eq!(*redone, before);
        Ok(())
    }
}
