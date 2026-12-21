use y_octo::{
    Any, SessionCommit, SessionReadValue, SessionTxOrigin, SessionValue, TextAttributes,
    TextDeltaOp, TextInsert, TypePath, TypeTarget,
};

use crate::{DocError, DocResult, schema::BlockSpec};

use super::{PageCommit, PageDocSession, SelectionSnapshot, block_target, insertion_marks_at};

#[cfg(test)]
std::thread_local! {
    pub(super) static CHILD_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl PageDocSession {
    /// Add a typed block of a supported flavour with all BlockSuite default properties populated.
    /// If `parent_id` is `Some`, appends `block_id` to `parent.sys:children` (or inserts at `index`).
    pub fn add_block(
        &mut self,
        block_id: impl Into<String>,
        spec: BlockSpec,
        parent_id: Option<&str>,
        index: Option<u64>,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let block_id = block_id.into();
        let entries = spec.into_yblock_entries(&block_id);
        self.insert_block(block_id, entries, parent_id, index, now_ms)
    }

    pub(super) fn insert_block(
        &mut self,
        block_id: String,
        entries: Vec<(String, SessionValue)>,
        parent_id: Option<&str>,
        index: Option<u64>,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        if self
            .session
            .get_map_value(&self.blocks_target, &block_id)
            .ok()
            .flatten()
            .is_some()
        {
            return Err(DocError::InvalidState(format!(
                "duplicate block id: {block_id}"
            )));
        }
        let mut index_had_dups = false;
        if let Some(pid) = parent_id {
            let parent_target = TypeTarget::Path(TypePath::root("blocks").key(pid));
            let children_val = self
                .session
                .get_map_value(&parent_target, "sys:children")
                .map_err(|_| DocError::BlockNotFound(pid.to_string()))?;
            let Some(SessionReadValue::Array(_)) = children_val else {
                return Err(DocError::BlockNotFound(pid.to_string()));
            };
            if let Some(idx) = index {
                let (unique, had_dups) = self.unique_children_with_dups(pid)?;
                index_had_dups = had_dups;
                if idx > unique.len() as u64 {
                    return Err(DocError::Codec(y_octo::JwstCodecError::IndexOutOfBound(
                        idx,
                    )));
                }
            }
        }

        self.advance_time(now_ms)?;
        // Writes that fail part way leave the graph out of date, so the graph returns only
        // after all writes.
        let graph = self.tx_child_graph.take();
        let keeps_graph = !entries.iter().any(|(key, value)| {
            key == "sys:children" && !matches!(value, SessionValue::Array(v) if v.is_empty())
        });
        let graph_entry = graph.filter(|_| keeps_graph).map(|g| (g, block_id.clone()));

        self.session.begin_tx(SessionTxOrigin::Tracked)?;
        self.session.map_set(
            &self.blocks_target,
            block_id.clone(),
            SessionValue::Map(entries),
        )?;
        if let Some(pid) = parent_id {
            let children_target =
                TypeTarget::Path(TypePath::root("blocks").key(pid).key("sys:children"));
            let child_val = vec![SessionValue::Any(Any::String(block_id))];
            match index {
                Some(idx) => {
                    if index_had_dups {
                        self.dedup_children_in_tx(pid)?;
                    }
                    self.session
                        .array_insert(&children_target, idx, child_val)?;
                }
                None => {
                    self.session.array_push(&children_target, child_val)?;
                }
            }
        }
        if let Some((mut graph, id)) = graph_entry
            && graph.add_block(&id, parent_id, index)
        {
            self.tx_child_graph.replace(Some(graph));
        }
        let commit = self.session.commit_tx()?;
        Ok(self.record_commit(commit))
    }

    /// Move an existing child block to a new index within `parent_id`'s `sys:children`.
    pub fn reorder_child(
        &mut self,
        parent_id: &str,
        child_id: &str,
        new_index: u64,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.clear_tx_child_graph();
        let (unique, had_dups) = self.unique_children_with_dups(parent_id)?;
        let old_pos = unique
            .iter()
            .position(|s| s == child_id)
            .ok_or_else(|| DocError::BlockNotFound(child_id.to_string()))?;
        let clamped_index = new_index.min((unique.len().saturating_sub(1)) as u64);

        self.advance_time(now_ms)?;
        let children_target =
            TypeTarget::Path(TypePath::root("blocks").key(parent_id).key("sys:children"));

        self.session.begin_tx(SessionTxOrigin::Tracked)?;
        if had_dups {
            self.dedup_children_in_tx(parent_id)?;
        }
        self.session
            .array_remove(&children_target, old_pos as u64, 1)?;
        self.session.array_insert(
            &children_target,
            clamped_index,
            vec![SessionValue::Any(Any::String(child_id.to_string()))],
        )?;
        let commit = self.session.commit_tx()?;
        Ok(self.record_commit(commit))
    }

    /// Insert text into a block's `Y.Text` property (e.g. `"prop:text"` or `"prop:title"`).
    pub fn insert_text(
        &mut self,
        block_id: &str,
        prop_key: &str,
        index: u64,
        text: &str,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_insert(&target, index, text)?;
        Ok(self.record_commit(commit))
    }

    /// Remove a UTF-16 range from a block's `Y.Text` property.
    pub fn remove_text(
        &mut self,
        block_id: &str,
        prop_key: &str,
        index: u64,
        len: u64,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_remove(&target, index, len)?;
        Ok(self.record_text_change(commit, block_id, prop_key, true, now_ms))
    }

    /// Apply formatting attributes to a range in a block's `Y.Text` property.
    pub fn format_text(
        &mut self,
        block_id: &str,
        prop_key: &str,
        index: u64,
        len: u64,
        attrs: TextAttributes,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_format(&target, index, len, attrs)?;
        Ok(self.record_commit(commit))
    }

    /// Apply a raw delta to a block's `Y.Text` property.
    pub fn apply_text_delta(
        &mut self,
        block_id: &str,
        prop_key: &str,
        delta: &[TextDeltaOp],
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_apply_delta(&target, delta)?;
        let deleted = delta
            .iter()
            .any(|op| matches!(op, TextDeltaOp::Delete { .. }));
        Ok(self.record_text_change(commit, block_id, prop_key, deleted, now_ms))
    }

    /// Splice a UTF-16 range on an existing `Y.Text` target via a single tracked
    /// `text_apply_delta` without calling `structural_edit`, preserving the 500 ms undo
    /// merge window and applying [`insertion_marks_at`] so typing never leaks into adjacent
    /// `"code"`, `"link"`, `"reference"`, `"latex"`, `"footnote"`, or `"mention"` runs.
    pub(crate) fn splice_live_text(
        &mut self,
        target: &TypeTarget,
        utf16_start: u64,
        utf16_delete_len: u64,
        insert: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let len = self.session.read_text_len(target)?;
        let start = utf16_start.min(len);
        let del = utf16_delete_len.min(len.saturating_sub(start));
        if del == 0 && insert.is_empty() {
            return Ok(None);
        }
        let mut ops = Vec::with_capacity(3);
        if start > 0 {
            ops.push(TextDeltaOp::Retain {
                retain: start,
                format: None,
            });
        }
        if del > 0 {
            ops.push(TextDeltaOp::Delete { delete: del });
        }
        if !insert.is_empty() {
            let existing_delta = self.session.read_text_delta(target)?;
            let marks = insertion_marks_at(&existing_delta, start);
            ops.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(insert.to_string()),
                format: (!marks.is_empty()).then_some(marks),
            });
        }
        self.advance_time(now_ms)?;
        let commit = self.session.text_apply_delta(target, &ops)?;
        Ok(self.record_commit(commit))
    }

    /// Set a scalar or nested property on a block (`prop:*`).
    pub fn set_block_prop(
        &mut self,
        block_id: &str,
        prop_key: impl Into<String>,
        value: SessionValue,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let commit = self.session.map_set(&target, prop_key.into(), value)?;
        Ok(self.record_commit(commit))
    }

    /// Resize an `affine:image` block (`prop:width` and `prop:height`) in one tracked undo step.
    pub fn set_image_size(
        &mut self,
        block_id: &str,
        width: f64,
        height: f64,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let w = width.round().max(1.0);
        let h = height.round().max(1.0);
        let id = block_id.to_string();
        self.structural_edit(now_ms, move |page| {
            let target = TypeTarget::Path(TypePath::root("blocks").key(&id));
            page.session.map_set(
                &target,
                "prop:width".to_string(),
                SessionValue::Any(Any::Float64(w.into())),
            )?;
            page.session.map_set(
                &target,
                "prop:height".to_string(),
                SessionValue::Any(Any::Float64(h.into())),
            )?;
            Ok(())
        })
    }

    /// Set `prop:caption` as an untrimmed `Any::String` (including `""` when cleared),
    /// coalescing within the 500 ms undo capture window.
    pub fn set_block_caption(
        &mut self,
        block_id: &str,
        caption: &str,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let value = SessionValue::Any(Any::String(caption.to_string()));
        self.set_block_prop(block_id, "prop:caption", value, now_ms)
    }

    /// The `sys:flavour` of block `id`, empty when the block has none.
    pub(super) fn block_flavour(&self, id: &str) -> DocResult<String> {
        match self.session.get_map_value(&block_target(id), "sys:flavour") {
            Ok(Some(SessionReadValue::Any(Any::String(f)))) => Ok(f),
            Ok(_) => Ok(String::new()),
            Err(_) => Err(DocError::BlockNotFound(id.into())),
        }
    }
}
