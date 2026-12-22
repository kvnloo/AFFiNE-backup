use y_octo::{Any, SessionReadValue, SessionValue, StateVector, TypeTarget};

use crate::{
    DocError, DocResult,
    schema::{BlockSpec, ListType},
};

#[cfg(test)]
use super::{HistoryGroupId, ResolvedSelection};
use super::{PageCommit, PageDocSession, block_target, child_values, children_target};

enum DirectConvert {
    Committed(PageCommit),
    Fallback,
}

impl PageDocSession {
    pub fn convert_block_flavour(
        &mut self,
        id: &str,
        replacement_id: &str,
        spec: BlockSpec,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.convert_with_initial_order(id, replacement_id, spec, 1, now_ms)
    }

    /// A typed numbered prefix supplies its starting order when no numbered sibling precedes it.
    pub fn convert_markdown_block(
        &mut self,
        id: &str,
        replacement_id: &str,
        spec: BlockSpec,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let initial = match &spec {
            BlockSpec::List { order: Some(n), .. } => *n,
            _ => 1,
        };
        self.convert_with_initial_order(id, replacement_id, spec, initial, now_ms)
    }

    /// Remove a typed Markdown prefix and convert the block in one undo step.
    pub fn remove_prefix_and_convert_markdown_block(
        &mut self,
        id: &str,
        prefix_end: u64,
        replacement_id: &str,
        spec: BlockSpec,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        match self.try_remove_prefix_and_convert_paragraph_direct(
            id,
            prefix_end,
            &spec,
            now_ms,
            u32::MAX.into(),
        )? {
            DirectConvert::Committed(commit) => Ok(commit),
            DirectConvert::Fallback => self.structural_edit(now_ms, |page| {
                page.remove_text(id, "prop:text", 0, prefix_end, now_ms)?;
                page.convert_markdown_block(id, replacement_id, spec, now_ms)?;
                Ok(())
            }),
        }
    }

    fn try_remove_prefix_and_convert_paragraph_direct(
        &mut self,
        id: &str,
        prefix_end: u64,
        spec: &BlockSpec,
        now_ms: u64,
        item_limit: u64,
    ) -> DocResult<DirectConvert> {
        let BlockSpec::Paragraph { paragraph_type, .. } = spec else {
            return Ok(DirectConvert::Fallback);
        };
        if self.session.client_required()
            || self.session.tx_depth() != 0
            || self.had_raw_inner_mut
            || self.had_failed_remote_apply
            || self.block_flavour(id)? != "affine:paragraph"
        {
            return Ok(DirectConvert::Fallback);
        }

        let block = block_target(id);
        let target_type = paragraph_type.as_str();
        let current_type = self.session.get_map_value(&block, "prop:type")?;
        let same_type = match &current_type {
            None => false,
            Some(SessionReadValue::Any(Any::String(current))) => current == target_type,
            _ => return Ok(DirectConvert::Fallback),
        };
        if !self.verify_mounted_in_clean_topology(id)? {
            return Ok(DirectConvert::Fallback);
        }
        let Some(SessionReadValue::Text(text_id)) =
            self.session.get_map_value(&block, "prop:text")?
        else {
            return Ok(DirectConvert::Fallback);
        };
        let text_target = TypeTarget::Identity(text_id);
        if !self.can_remove_markdown_prefix(&text_target, prefix_end)? {
            return Ok(DirectConvert::Fallback);
        }
        if prefix_end == 0 && same_type {
            self.stop_capturing()?;
            self.advance_time(now_ms)?;
            return Ok(DirectConvert::Committed(None));
        }
        // The removal can split two items. The type change can add one item.
        if !self.markdown_write_fits(0, 3, 1, item_limit)? {
            return Ok(DirectConvert::Fallback);
        }
        let commit = self.run_direct_undo_step(now_ms, None, |session, _| {
            if prefix_end > 0 {
                session.text_remove(&text_target, 0, prefix_end)?;
            }
            if !same_type {
                session.map_set(
                    &block,
                    "prop:type".to_owned(),
                    SessionValue::Any(Any::String(target_type.to_owned())),
                )?;
            }
            Ok(())
        })?;
        Ok(DirectConvert::Committed(commit))
    }

    /// Remove the typed prefix and insert a divider before the paragraph in one undo step.
    pub fn insert_markdown_divider(
        &mut self,
        id: &str,
        parent: &str,
        slot: usize,
        prefix_end: u64,
        divider_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        match self.try_insert_markdown_divider_direct(
            id,
            (parent, slot),
            prefix_end,
            divider_id,
            now_ms,
            u32::MAX.into(),
        )? {
            DirectConvert::Committed(commit) => Ok(commit),
            DirectConvert::Fallback => self.structural_edit(now_ms, |page| {
                page.remove_text(id, "prop:text", 0, prefix_end, now_ms)?;
                page.add_block(
                    divider_id,
                    BlockSpec::Divider,
                    Some(parent),
                    Some(slot as u64),
                    now_ms,
                )?;
                Ok(())
            }),
        }
    }

    fn try_insert_markdown_divider_direct(
        &mut self,
        id: &str,
        (parent, index): (&str, usize),
        prefix_end: u64,
        divider_id: &str,
        now_ms: u64,
        item_limit: u64,
    ) -> DocResult<DirectConvert> {
        if self.session.client_required()
            || self.session.tx_depth() != 0
            || self.had_raw_inner_mut
            || self.had_failed_remote_apply
            || divider_id.is_empty()
            || divider_id == id
            || divider_id == parent
            || parent == id
            || self
                .session
                .get_map_value(&self.blocks_target, divider_id)?
                .is_some()
        {
            return Ok(DirectConvert::Fallback);
        }
        let Some(SessionReadValue::Map(block)) =
            self.session.get_map_value(&self.blocks_target, id)?
        else {
            return Ok(DirectConvert::Fallback);
        };
        let block = TypeTarget::Identity(block);
        if !matches!(
            self.session.get_map_value(&block, "sys:flavour")?,
            Some(SessionReadValue::Any(Any::String(flavour))) if flavour == "affine:paragraph"
        ) {
            return Ok(DirectConvert::Fallback);
        }
        let Some(SessionReadValue::Text(text)) = self.session.get_map_value(&block, "prop:text")?
        else {
            return Ok(DirectConvert::Fallback);
        };
        let text = TypeTarget::Identity(text);
        if !self.can_remove_markdown_prefix(&text, prefix_end)? {
            return Ok(DirectConvert::Fallback);
        }
        let entries = BlockSpec::Divider.into_yblock_entries(divider_id);
        // The map, its four fields, and the child reference use six clocks.
        // Allow two splits in the text and two splits in the child list.
        if !matches!(
            entries.as_slice(),
            [(id_key, SessionValue::Any(Any::String(_))),
             (flavour_key, SessionValue::Any(Any::String(_))),
             (version_key, SessionValue::Any(Any::Integer(_))),
             (children_key, SessionValue::Array(values))]
                if id_key == "sys:id" && flavour_key == "sys:flavour"
                    && version_key == "sys:version" && children_key == "sys:children"
                    && values.is_empty()
        ) || !self.markdown_write_fits(2, 10, 6, item_limit)?
        {
            return Ok(DirectConvert::Fallback);
        }

        let Some(SessionReadValue::Map(parent_map)) =
            self.session.get_map_value(&self.blocks_target, parent)?
        else {
            return Ok(DirectConvert::Fallback);
        };
        let Some(SessionReadValue::Array(children)) = self
            .session
            .get_map_value(&TypeTarget::Identity(parent_map), "sys:children")?
        else {
            return Ok(DirectConvert::Fallback);
        };
        let children = TypeTarget::Identity(children);
        let slot = index as u64;
        let graph = self.clean_topology.take();
        let scanned;
        let siblings = if let Some(graph) = &graph {
            if graph.is_referenced(divider_id)
                || graph.children(divider_id).is_some()
                || !matches!(graph.parent_slot(id), Ok(found) if found == (parent, slot))
            {
                return Ok(DirectConvert::Fallback);
            }
            let Some(siblings) = graph.children(parent) else {
                return Ok(DirectConvert::Fallback);
            };
            siblings
        } else {
            let (list, had_dups, irregular) = self.scan_children(parent)?;
            if had_dups
                || irregular
                || list.get(index).is_none_or(|value| value != id)
                || list.iter().any(|value| value == divider_id)
            {
                return Ok(DirectConvert::Fallback);
            }
            scanned = list;
            &scanned
        };
        let len = siblings.len() as u64;
        let child_is = |at, expected: &str| -> DocResult<bool> {
            Ok(matches!(
                self.session.read_array_at(&children, at)?,
                Some(SessionReadValue::Any(Any::String(value))) if value == expected
            ))
        };
        let Some(last) = siblings.last() else {
            return Ok(DirectConvert::Fallback);
        };
        if len.checked_add(1).is_none() {
            if let Some(graph) = graph {
                self.store_clean_topology(graph);
            }
            return Ok(DirectConvert::Fallback);
        }
        if !child_is(slot, id)?
            || (slot != len - 1 && !child_is(len - 1, last)?)
            || self.session.read_array_at(&children, len)?.is_some()
        {
            return Ok(DirectConvert::Fallback);
        }

        let commit = self.run_direct_undo_step(now_ms, None, |session, blocks| {
            if prefix_end > 0 {
                session.text_remove(&text, 0, prefix_end)?;
            }
            session.map_set(blocks, divider_id.to_owned(), SessionValue::Map(entries))?;
            session.array_insert(
                &children,
                slot,
                vec![SessionValue::Any(Any::String(divider_id.to_owned()))],
            )?;
            Ok(())
        })?;
        if commit.is_some()
            && let Some(mut graph) = graph
            && graph.add_block(divider_id, Some(parent), Some(slot))
        {
            self.store_clean_topology(graph);
        }
        Ok(DirectConvert::Committed(commit))
    }

    fn can_remove_markdown_prefix(&self, target: &TypeTarget, end: u64) -> DocResult<bool> {
        let len = self.session.read_text_len(target)?;
        if end == 0 || end > len {
            return Ok(end == 0);
        }
        let text = self.session.read_text_string(target)?;
        if text.encode_utf16().count() as u64 != len {
            return Ok(false);
        }
        Ok(end == len
            || text
                .chars()
                .scan(0, |offset, ch| {
                    *offset += ch.len_utf16() as u64;
                    Some(*offset)
                })
                .take_while(|offset| *offset <= end)
                .any(|offset| offset == end))
    }

    fn markdown_write_fits(
        &self,
        types: u64,
        items: u64,
        clocks: u64,
        item_limit: u64,
    ) -> DocResult<bool> {
        let state = StateVector::decode_v1(self.encode_state_vector_v1()?)?;
        let sum = state
            .iter()
            .try_fold(0_u64, |sum, (_, clock)| sum.checked_add(*clock));
        Ok(sum.is_some_and(|sum| {
            sum.checked_add(items).is_some_and(|n| n <= item_limit)
                && sum
                    .checked_mul(2)
                    .and_then(|n| n.checked_add(2 + types))
                    .is_some_and(|n| n <= u32::MAX.into())
                && state.get(&self.client_id()).checked_add(clocks).is_some()
        }))
    }

    fn verify_mounted_in_clean_topology(&self, id: &str) -> DocResult<bool> {
        if let Some(graph) = self.clean_topology.borrow().as_ref() {
            if !graph.is_clean_single_parent() {
                return Ok(false);
            }
            graph.parent_slot(id)?;
            return Ok(true);
        }
        let graph = self.build_child_graph(true)?;
        if !graph.is_clean_single_parent() {
            return Ok(false);
        }
        let res = graph.parent_slot(id).map(|_| true);
        if self.session.tx_depth() == 0 {
            self.clean_topology.replace(Some(graph));
        }
        res
    }

    fn try_convert_same_flavour_type_direct(
        &mut self,
        id: &str,
        spec: &BlockSpec,
        now_ms: u64,
    ) -> DocResult<DirectConvert> {
        if self.session.tx_depth() > 0 || self.session.client_required() {
            return Ok(DirectConvert::Fallback);
        }
        let (target_flavour, target_type, check_list_defaults) = match spec {
            BlockSpec::Paragraph { paragraph_type, .. } => {
                ("affine:paragraph", paragraph_type.as_str(), false)
            }
            BlockSpec::List {
                list_type: list_type @ (ListType::Bulleted | ListType::Toggle),
                checked: false,
                order: None,
                ..
            } => ("affine:list", list_type.as_str(), true),
            _ => return Ok(DirectConvert::Fallback),
        };
        if self.block_flavour(id)? != target_flavour {
            return Ok(DirectConvert::Fallback);
        }
        let block = block_target(id);
        let current_type = self.session.get_map_value(&block, "prop:type")?;
        if check_list_defaults {
            if matches!(
                &current_type,
                Some(SessionReadValue::Any(Any::String(t)))
                    if t == "numbered" || t == "todo"
            ) {
                return Ok(DirectConvert::Fallback);
            }
            if self.session.get_map_value(&block, "prop:checked")?
                != Some(SessionReadValue::Any(Any::False))
                || self.session.get_map_value(&block, "prop:order")?
                    != Some(SessionReadValue::Any(Any::Null))
            {
                return Ok(DirectConvert::Fallback);
            }
        }
        if !self.verify_mounted_in_clean_topology(id)? {
            return Ok(DirectConvert::Fallback);
        }
        if current_type == Some(SessionReadValue::Any(Any::String(target_type.to_owned()))) {
            self.stop_capturing()?;
            self.advance_time(now_ms)?;
            return Ok(DirectConvert::Committed(None));
        }
        let commit = self.single_map_set_undo_step(
            None,
            id,
            &block,
            "prop:type".to_owned(),
            SessionValue::Any(Any::String(target_type.to_owned())),
            now_ms,
        )?;
        Ok(DirectConvert::Committed(commit))
    }

    fn convert_with_initial_order(
        &mut self,
        id: &str,
        replacement_id: &str,
        spec: BlockSpec,
        initial: i32,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if let DirectConvert::Committed(commit) =
            self.try_convert_same_flavour_type_direct(id, &spec, now_ms)?
        {
            return Ok(commit);
        }
        let accepts_children = matches!(
            spec,
            BlockSpec::Paragraph { .. }
                | BlockSpec::List { .. }
                | BlockSpec::Callout { .. }
                | BlockSpec::Note { .. }
                | BlockSpec::Frame { .. }
                | BlockSpec::EdgelessText { .. }
                | BlockSpec::Page { .. }
        );
        let numbered = matches!(
            spec,
            BlockSpec::List {
                list_type: ListType::Numbered,
                ..
            }
        );
        let old_flavour = self.block_flavour(id)?;
        let same = old_flavour == spec.flavour();
        if !same
            && self
                .session
                .get_map_value(&self.blocks_target, replacement_id)?
                .is_some()
        {
            return Err(DocError::InvalidState(
                "replacement id must be fresh".into(),
            ));
        }
        let topology = if !same || numbered {
            Some(self.with_child_graph(true, |g| {
                let (old_children, _) = if same {
                    (Vec::new(), false)
                } else {
                    self.children_in(g, id)?
                };
                let (parent, slot) = g.parent_slot(id)?;
                Ok((old_children, parent.to_owned(), slot, g.had_dups(parent)))
            })?)
        } else {
            if self.session.tx_depth() > 0 || !self.verify_mounted_in_clean_topology(id)? {
                self.with_child_graph(true, |g| g.parent_slot(id).map(|_| ()))?;
            }
            None
        };
        self.structural_edit_keeping_graph(now_ms, move |page| {
            if same {
                for (key, value) in spec.into_yblock_entries(id) {
                    if matches!(
                        key.as_str(),
                        "prop:type" | "prop:checked" | "prop:order" | "prop:language"
                    ) && let SessionValue::Any(v) = &value
                        && page.session.get_map_value(&block_target(id), &key)?
                            != Some(SessionReadValue::Any(v.clone()))
                    {
                        page.session.map_set(&block_target(id), key, value)?;
                    }
                }
            } else {
                let (old_children, parent, slot, parent_had_dups) = topology
                    .as_ref()
                    .ok_or_else(|| DocError::InvalidState("missing conversion topology".into()))?;
                let slot = *slot;
                let delta = if matches!(
                    spec,
                    BlockSpec::Paragraph { .. } | BlockSpec::List { .. } | BlockSpec::Code { .. }
                ) {
                    page.read_editable_text(id)?.0.delta
                } else {
                    Vec::new()
                };
                let align = page
                    .session
                    .get_map_value(&block_target(id), "prop:textAlign")?;
                if *parent_had_dups {
                    page.dedup_children_in_tx(parent)?;
                }
                page.add_block(replacement_id, spec, Some(parent), Some(slot), now_ms)?;
                if !delta.is_empty() {
                    page.apply_text_delta(replacement_id, "prop:text", &delta, now_ms)?;
                }
                if let Some(SessionReadValue::Any(value)) = align {
                    page.set_block_prop(
                        replacement_id,
                        "prop:textAlign",
                        SessionValue::Any(value),
                        now_ms,
                    )?;
                }
                page.session
                    .array_remove(&children_target(parent), slot + 1, 1)?;
                page.session.map_remove(&page.blocks_target, id)?;
                if !old_children.is_empty() {
                    if accepts_children {
                        page.session.array_push(
                            &children_target(replacement_id),
                            child_values(old_children),
                        )?;
                    } else {
                        page.session.array_insert(
                            &children_target(parent),
                            slot + 1,
                            child_values(old_children),
                        )?;
                    }
                }
                let (old, new) = ((slot as usize + 1, id), replacement_id);
                let children = (&old_children[..], accepts_children);
                page.update_tx_child_graph(|g| g.replace_block(parent, old, new, children));
            }
            if numbered {
                let (_, parent, slot, _) = topology
                    .as_ref()
                    .ok_or_else(|| DocError::InvalidState("missing numbered topology".into()))?;
                page.correct_numbered_order_from(parent, *slot as usize, initial)?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use y_octo::{Any, SessionValue, StateVector, TextAttributes, TextDeltaOp, TextInsert};

    use super::{
        DirectConvert, HistoryGroupId, PageCommit, PageDocSession, ResolvedSelection,
        children_target,
    };
    use crate::{
        DocError, DocResult,
        read::BlockContent,
        schema::{BlockSpec, ListType, ParagraphType},
    };

    fn para(paragraph_type: ParagraphType, text: &str) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type,
            text: text.into(),
        }
    }

    fn list(list_type: ListType, text: &str, checked: bool, order: Option<i32>) -> BlockSpec {
        BlockSpec::List {
            list_type,
            text: text.into(),
            checked,
            order,
        }
    }

    fn seeded_page() -> DocResult<PageDocSession> {
        let mut page = PageDocSession::new("convert-page", 1)?;
        page.add_block("root", BlockSpec::Page { title: "T".into() }, None, None, 1)?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )?;
        page.add_block(
            "p1",
            para(ParagraphType::Text, "hello world"),
            Some("note"),
            None,
            1,
        )?;
        page.add_block(
            "l1",
            list(ListType::Bulleted, "item one", false, None),
            Some("note"),
            None,
            1,
        )?;
        page.session
            .clear_stack_history(page.undo_stack_id, true, true)?;
        Ok(page)
    }

    fn assert_matches_cold_read(page: &PageDocSession) -> DocResult {
        let live = page.read_page_snapshot()?;
        let bytes = page.encode_update_v1()?;
        let mut cold = PageDocSession::new("convert-page", 99)?;
        cold.apply_remote_update_v1(&bytes)?;
        assert_eq!(live, cold.read_page_snapshot()?);
        Ok(())
    }

    fn structural_markdown_conversion(
        page: &mut PageDocSession,
        end: u64,
        kind: ParagraphType,
        now: u64,
    ) -> DocResult<PageCommit> {
        page.structural_edit(now, |page| {
            page.remove_text("p1", "prop:text", 0, end, now)?;
            page.convert_markdown_block("p1", "replacement", para(kind, ""), now)?;
            Ok(())
        })
    }

    fn assert_same_commit(mut a: PageCommit, mut b: PageCommit) {
        for commit in [&mut a, &mut b].into_iter().flatten() {
            commit
                .changed
                .sort_by_cached_key(|change| format!("{:?}", change.identity));
        }
        assert_eq!(a, b);
    }

    #[test]
    fn direct_markdown_conversion_matches_updates_history_and_remote_replay() -> DocResult {
        let bold = TextAttributes::from([("bold".into(), Any::True)]);
        let mention = TextAttributes::from([("mention".into(), Any::String("member".into()))]);
        for (before, offset, input, kind, now, marks) in [
            ("", 0, "# ", ParagraphType::H1, 0, None),
            ("#", 1, "# ", ParagraphType::H2, 0, None),
            (">", 1, " ", ParagraphType::Quote, 12, None),
            ("#hello", 1, " ", ParagraphType::H1, 12, None),
            ("#🦀hello", 1, " ", ParagraphType::H1, 12, None),
            ("#hello", 1, " ", ParagraphType::H1, 12, Some(&bold)),
            (">@", 1, " ", ParagraphType::Quote, 12, Some(&mention)),
        ] {
            let mut seed = seeded_page()?;
            seed.remove_text("p1", "prop:text", 0, 11, 0)?;
            seed.insert_text("p1", "prop:text", 0, before, 0)?;
            if let Some(attrs) = marks {
                seed.format_text(
                    "p1",
                    "prop:text",
                    0,
                    before.encode_utf16().count() as u64,
                    attrs.clone(),
                    0,
                )?;
            }
            let base = seed.encode_update_v1()?;
            for warm in [false, true] {
                let mut direct = PageDocSession::new(seed.guid(), 3)?;
                let mut reference = PageDocSession::new(seed.guid(), 3)?;
                let mut peer = PageDocSession::new(seed.guid(), 4)?;
                peer.apply_remote_update_v1(&base)?;
                for page in [&mut direct, &mut reference] {
                    page.apply_remote_update_v1(&base)?;
                    page.read_page_snapshot()?;
                    if warm {
                        page.structural_edit(0, |_| Ok(()))?;
                    }
                }

                let mut ops = Vec::new();
                if offset > 0 {
                    ops.push(TextDeltaOp::Retain {
                        retain: offset,
                        format: None,
                    });
                }
                ops.push(TextDeltaOp::Insert {
                    insert: TextInsert::Text(input.into()),
                    format: marks.cloned(),
                });
                let end = offset + input.encode_utf16().count() as u64;
                let mut input_commits = Vec::new();
                let mut selections = Vec::new();
                for page in [&mut direct, &mut reference] {
                    let selection = page.capture_selection_snapshot("p1", offset, "p1", offset)?;
                    let commit = page
                        .apply_text_delta("p1", "prop:text", &ops, now)?
                        .unwrap();
                    assert!(page.set_undo_selection_snapshot(selection)?);
                    selections.push(page.capture_selection_snapshot("p1", end, "p1", end)?);
                    page.stop_capturing()?;
                    input_commits.push(commit);
                }
                assert_same_commit(
                    Some(input_commits[0].clone()),
                    Some(input_commits[1].clone()),
                );
                let ours = direct
                    .remove_prefix_and_convert_markdown_block(
                        "p1",
                        end,
                        "replacement",
                        para(kind, ""),
                        now,
                    )?
                    .unwrap();
                let theirs =
                    structural_markdown_conversion(&mut reference, end, kind, now)?.unwrap();
                assert_same_commit(Some(ours.clone()), Some(theirs));
                assert_eq!(direct.has_validation_shadow(), warm, "{before:?}");
                assert!(direct.has_clean_topology());
                assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
                assert!(direct.set_undo_selection_snapshot(selections.remove(0))?);
                assert!(reference.set_undo_selection_snapshot(selections.remove(0))?);
                peer.apply_remote_update_v1(&input_commits[0].update)?;
                peer.apply_remote_update_v1(&ours.update)?;
                assert_eq!(peer.read_page_snapshot()?, direct.read_page_snapshot()?);
                if warm {
                    for page in [&mut direct, &mut reference] {
                        assert!(page.structural_edit(now, |_| Ok(()))?.is_none());
                        assert!(page.has_validation_shadow());
                    }
                }

                for (redo, expected) in [
                    (false, Some(end)),
                    (false, Some(offset)),
                    (true, None),
                    (true, None),
                ] {
                    let step = |page: &mut PageDocSession| {
                        if redo { page.redo() } else { page.undo() }
                    };
                    let a = step(&mut direct)?.unwrap();
                    let b = step(&mut reference)?.unwrap();
                    assert_same_commit(Some(a.clone()), Some(b.clone()));
                    let resolve = |page: &PageDocSession,
                                   meta: &Option<crate::session::SelectionSnapshot>|
                     -> DocResult<Option<ResolvedSelection>> {
                        meta.as_ref()
                            .map(|sel| page.resolve_selection_snapshot(sel))
                            .transpose()
                            .map(Option::flatten)
                    };
                    let selection = resolve(&direct, &a.selection_meta)?;
                    assert_eq!(selection, resolve(&reference, &b.selection_meta)?);
                    if let Some(offset) = expected {
                        let point = ("p1".to_owned(), offset);
                        assert_eq!(
                            selection,
                            Some(ResolvedSelection {
                                anchor: point.clone(),
                                focus: point
                            })
                        );
                    }
                    assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
                }
                let edit = |page: &mut PageDocSession| {
                    page.structural_edit(now + 1, |page| {
                        page.add_block(
                            "next",
                            para(ParagraphType::Text, "next"),
                            Some("note"),
                            None,
                            now + 1,
                        )?;
                        Ok(())
                    })
                };
                assert_same_commit(edit(&mut direct)?, edit(&mut reference)?);
                assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
            }
        }
        Ok(())
    }

    fn structural_markdown_divider(
        page: &mut PageDocSession,
        divider_id: &str,
        end: u64,
        slot: usize,
    ) -> DocResult<PageCommit> {
        page.structural_edit(10, |page| {
            page.remove_text("p1", "prop:text", 0, end, 10)?;
            page.add_block(
                divider_id,
                BlockSpec::Divider,
                Some("note"),
                Some(slot as u64),
                10,
            )?;
            Ok(())
        })
    }

    #[test]
    fn markdown_divider_matches_structural_updates_history_and_remote_replay() -> DocResult {
        for (input, before, offset, slot, marked, numbered, mounted) in [
            ("--- ", "", 0, 0, false, false, true),
            (" ", "***tail", 3, 1, true, false, true),
            (" ", "___🦀tail", 3, 2, true, false, true),
            ("- ", "---tail", 3, 1, false, true, true),
            (" ", "---tail", 3, 1, false, false, false),
        ] {
            let mut seed = seeded_page()?;
            seed.remove_text("p1", "prop:text", 0, 11, 2)?;
            seed.insert_text("p1", "prop:text", 0, before, 2)?;
            seed.add_block(
                "child",
                para(ParagraphType::Text, "nested"),
                Some("p1"),
                None,
                2,
            )?;
            let preceding = if numbered {
                list(ListType::Numbered, "item", false, Some(1))
            } else {
                para(ParagraphType::Text, "sibling")
            };
            seed.add_block("before", preceding, Some("note"), None, 2)?;
            if numbered {
                seed.reorder_child("note", "before", 0, 2)?;
            }
            seed.reorder_child("note", "p1", slot as u64, 2)?;
            let marks = marked.then(|| TextAttributes::from([("bold".into(), Any::True)]));
            if let Some(marks) = &marks {
                seed.format_text(
                    "p1",
                    "prop:text",
                    0,
                    before.encode_utf16().count() as u64,
                    marks.clone(),
                    2,
                )?;
            }
            if !mounted {
                seed.session.array_remove(&children_target("root"), 0, 1)?;
            }
            let base = seed.encode_update_v1()?;
            for (warm_shadow, warm_graph) in
                [(false, false), (false, true), (true, false), (true, true)]
            {
                let mut direct = PageDocSession::new(seed.guid(), 3)?;
                let mut reference = PageDocSession::new(seed.guid(), 3)?;
                let mut peer_a = PageDocSession::new(seed.guid(), 4)?;
                let mut peer_b = PageDocSession::new(seed.guid(), 5)?;
                for peer in [&mut peer_a, &mut peer_b] {
                    peer.apply_remote_update_v1(&base)?;
                }
                let mut input_commits = Vec::new();
                let end = offset + input.encode_utf16().count() as u64;
                let mut selections = Vec::new();
                for page in [&mut direct, &mut reference] {
                    page.apply_remote_update_v1(&base)?;
                    page.read_page_snapshot()?;
                    if warm_shadow {
                        page.structural_edit(0, |_| Ok(()))?;
                    }
                    if warm_graph {
                        let graph = page.take_clean_topology()?.unwrap();
                        page.store_clean_topology(graph);
                    }
                    let mut ops = Vec::new();
                    if offset > 0 {
                        ops.push(TextDeltaOp::Retain {
                            retain: offset,
                            format: None,
                        });
                    }
                    ops.push(TextDeltaOp::Insert {
                        insert: TextInsert::Text(input.into()),
                        format: marks.clone(),
                    });
                    let before = page.capture_selection_snapshot("p1", offset, "p1", offset)?;
                    let commit = page.apply_text_delta("p1", "prop:text", &ops, 10)?;
                    assert!(page.set_undo_selection_snapshot(before)?);
                    selections.push(page.capture_selection_snapshot("p1", end, "p1", end)?);
                    page.stop_capturing()?;
                    input_commits.push(commit.unwrap());
                }

                assert_same_commit(
                    Some(input_commits[0].clone()),
                    Some(input_commits[1].clone()),
                );
                assert_eq!(direct.has_clean_topology(), warm_graph);
                let ours =
                    direct.insert_markdown_divider("p1", "note", slot, end, "divider", 10)?;
                let theirs = structural_markdown_divider(&mut reference, "divider", end, slot)?;
                assert_same_commit(ours.clone(), theirs.clone());
                assert_eq!(direct.has_validation_shadow(), warm_shadow);
                assert_eq!(direct.has_clean_topology(), warm_graph, "{input:?}");
                assert_eq!(direct.export_doc_json()?, reference.export_doc_json()?);
                assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
                for (page, selection) in [&mut direct, &mut reference].into_iter().zip(selections) {
                    assert!(page.set_undo_selection_snapshot(selection)?);
                }
                for ((peer, input), divider) in [&mut peer_a, &mut peer_b]
                    .into_iter()
                    .zip(input_commits)
                    .zip([ours.unwrap(), theirs.unwrap()])
                {
                    peer.apply_remote_update_v1(&input.update)?;
                    peer.apply_remote_update_v1(&divider.update)?;
                }
                assert!(peer_a.encode_update_v1()? == peer_b.encode_update_v1()?);
                let snapshot = direct.read_page_snapshot()?;
                assert_eq!(peer_a.read_page_snapshot()?, snapshot);
                assert_eq!(peer_b.read_page_snapshot()?, snapshot);
                assert_eq!(reference.read_page_snapshot()?, snapshot);
                if mounted {
                    assert_eq!(snapshot.block("p1").unwrap().children[0].id, "child");
                    assert!(matches!(
                        snapshot.block("divider").unwrap().content,
                        BlockContent::Divider
                    ));
                }
                assert_matches_cold_read(&direct)?;

                for (redo, expected) in [
                    (false, Some(end)),
                    (false, Some(offset)),
                    (true, None),
                    (true, None),
                ] {
                    let step = |page: &mut PageDocSession| {
                        if redo { page.redo() } else { page.undo() }
                    };
                    let a = step(&mut direct)?.unwrap();
                    let b = step(&mut reference)?.unwrap();
                    assert_same_commit(Some(a.clone()), Some(b.clone()));
                    let resolve = |page: &PageDocSession,
                                   commit: &y_octo::SessionCommit<_>|
                     -> DocResult<_> {
                        match &commit.selection_meta {
                            Some(meta) => page.resolve_selection_snapshot(meta),
                            None => Ok(None),
                        }
                    };
                    let selection = resolve(&direct, &a)?;
                    assert_eq!(selection, resolve(&reference, &b)?);
                    if let Some(offset) = expected {
                        let point = ("p1".to_owned(), offset);
                        assert_eq!(
                            selection,
                            Some(ResolvedSelection {
                                anchor: point.clone(),
                                focus: point
                            })
                        );
                    }
                    assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
                    assert_eq!(direct.export_doc_json()?, reference.export_doc_json()?);
                }

                let next = |page: &mut PageDocSession| {
                    page.structural_edit(11, |p| {
                        p.add_block(
                            "next",
                            para(ParagraphType::Text, "next"),
                            Some("note"),
                            Some(1),
                            11,
                        )?;
                        Ok(())
                    })
                };
                assert_same_commit(next(&mut direct)?, next(&mut reference)?);
                assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
                assert_matches_cold_read(&direct)?;
            }
        }
        Ok(())
    }

    #[test]
    fn markdown_divider_preflight_keeps_topology_and_leaves_the_document_unchanged() -> DocResult {
        use y_octo::{CrdtWriter, RawEncoder};

        for reason in [
            "duplicate",
            "dangling",
            "array-string",
            "array-value",
            "duplicate-child",
            "embed",
            "half-surrogate",
            "capacity",
        ] {
            let mut seed = seeded_page()?;
            let slot = 0;
            match reason {
                "duplicate" => {
                    seed.add_block("divider", BlockSpec::Divider, None, None, 2)?;
                }
                "dangling" | "array-value" | "duplicate-child" => {
                    let value = match reason {
                        "dangling" => Any::String("divider".into()),
                        "duplicate-child" => Any::String("p1".into()),
                        _ => Any::True,
                    };
                    seed.session
                        .array_push(&children_target("note"), vec![SessionValue::Any(value)])?;
                }
                "array-string" => {
                    let mut update = RawEncoder::default();
                    let left = seed
                        .session
                        .create_relative_position(&children_target("note"), 1, 0)?
                        .item
                        .unwrap();
                    for word in [1, 1, 2, 0] {
                        update.write_var_u64(word)?;
                    }
                    // One array item with a left origin and string content.
                    update.write_info(0x84)?;
                    update.write_item_id(&left)?;
                    update.write_var_string("foreign")?;
                    update.write_var_u64(0)?;
                    seed.apply_remote_update_v1(&update.into_inner())?;
                    assert_eq!(seed.session.read_array(&children_target("note"))?.len(), 3);
                    assert!(
                        seed.session
                            .read_array_at(&children_target("note"), 3)?
                            .is_some()
                    );
                }
                "embed" => {
                    seed.apply_text_delta(
                        "p1",
                        "prop:text",
                        &[TextDeltaOp::Insert {
                            insert: TextInsert::Embed(vec![Any::Integer(1)]),
                            format: None,
                        }],
                        2,
                    )?;
                }
                "half-surrogate" => {
                    seed.insert_text("p1", "prop:text", 0, "🦀", 2)?;
                }
                _ => {}
            }
            let state = seed.encode_update_v1()?;
            for warm in [false, true] {
                let (mut page, mut reference) = (
                    PageDocSession::new(seed.guid(), 3)?,
                    PageDocSession::new(seed.guid(), 3)?,
                );
                for page in [&mut page, &mut reference] {
                    page.apply_remote_update_v1(&state)?;
                    if warm && let Some(graph) = page.take_clean_topology()? {
                        page.store_clean_topology(graph);
                    }
                }
                let before = page.encode_update_v1()?;
                let limit = if reason == "capacity" {
                    StateVector::decode_v1(page.encode_state_vector_v1()?)?
                        .iter()
                        .map(|(_, clock)| *clock)
                        .sum::<u64>()
                        + 9
                } else {
                    u64::from(u32::MAX)
                };
                assert!(
                    matches!(
                        page.try_insert_markdown_divider_direct(
                            "p1",
                            ("note", slot),
                            1,
                            "divider",
                            10,
                            limit
                        )?,
                        DirectConvert::Fallback
                    ),
                    "{reason}, warm={warm}"
                );
                assert_eq!(
                    page.has_clean_topology(),
                    warm && matches!(
                        reason,
                        "duplicate" | "embed" | "half-surrogate" | "capacity"
                    ),
                    "{reason}, warm={warm}"
                );
                assert_eq!(page.encode_update_v1()?, before);
                assert_eq!(page.local_commits(), 0);
                assert!(!page.can_undo());

                if reason == "duplicate" {
                    let err = page
                        .insert_markdown_divider("p1", "note", slot, 1, "divider", 10)
                        .unwrap_err();
                    assert!(
                        matches!(err, DocError::InvalidState(message) if message == "duplicate block id: divider")
                    );
                    assert_eq!(page.encode_update_v1()?, before);
                }
                if matches!(
                    reason,
                    "dangling" | "array-string" | "array-value" | "duplicate-child" | "embed"
                ) {
                    let ours =
                        page.insert_markdown_divider("p1", "note", slot, 1, "divider", 10)?;
                    assert_same_commit(
                        ours,
                        structural_markdown_divider(&mut reference, "divider", 1, slot)?,
                    );
                    assert_eq!(page.encode_update_v1()?, reference.encode_update_v1()?);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn markdown_conversion_checks_capacity_text_boundaries_and_raw_writes_before_edit() -> DocResult
    {
        let mut seed = seeded_page()?;
        seed.insert_text("p1", "prop:text", 0, "🦀", 0)?;
        let base = seed.encode_update_v1()?;
        let kind = para(ParagraphType::H1, "");
        for reason in ["half-surrogate", "past-end", "capacity", "raw", "embed"] {
            let prepare = || -> DocResult<PageDocSession> {
                let mut page = PageDocSession::new(seed.guid(), 3)?;
                page.apply_remote_update_v1(&base)?;
                if reason == "embed" {
                    page.apply_text_delta(
                        "p1",
                        "prop:text",
                        &[
                            TextDeltaOp::Retain {
                                retain: 2,
                                format: None,
                            },
                            TextDeltaOp::Insert {
                                insert: TextInsert::Embed(vec![Any::Integer(1)]),
                                format: None,
                            },
                        ],
                        1,
                    )?;
                }
                Ok(page)
            };
            let mut page = prepare()?;
            if reason == "raw" {
                let _ = page.inner_mut();
            }
            let state = StateVector::decode_v1(page.encode_state_vector_v1()?)?;
            let sum: u64 = state.iter().map(|(_, clock)| *clock).sum();
            let limit = sum + if reason == "capacity" { 2 } else { 3 };
            let end = match reason {
                "half-surrogate" => 1,
                "past-end" => 99,
                _ => 2,
            };
            let before = page.encode_update_v1()?;
            let commits = page.local_commits();
            let can_undo = page.can_undo();
            assert!(
                matches!(
                    page.try_remove_prefix_and_convert_paragraph_direct(
                        "p1", end, &kind, 2, limit
                    )?,
                    DirectConvert::Fallback
                ),
                "{reason}"
            );
            assert_eq!(page.encode_update_v1()?, before);
            assert_eq!(page.local_commits(), commits);
            assert_eq!(page.can_undo(), can_undo);
            assert!(!page.has_validation_shadow());

            if matches!(reason, "raw" | "embed") {
                let mut reference = prepare()?;
                let ours = page
                    .remove_prefix_and_convert_markdown_block(
                        "p1",
                        end,
                        "replacement",
                        kind.clone(),
                        2,
                    )?
                    .unwrap();
                let theirs =
                    structural_markdown_conversion(&mut reference, end, ParagraphType::H1, 2)?
                        .unwrap();
                assert_eq!(ours.update, theirs.update);
                assert_eq!(page.encode_update_v1()?, reference.encode_update_v1()?);
                assert!(page.has_validation_shadow());
            }
        }
        Ok(())
    }

    #[test]
    fn markdown_conversion_skips_a_matching_type_and_preserves_the_local_clock() -> DocResult {
        let mut page = seeded_page()?;
        let spec = para(ParagraphType::Text, "");
        let before = page.encode_update_v1()?;
        let state = page.encode_state_vector_v1()?;
        assert!(
            page.remove_prefix_and_convert_markdown_block("p1", 0, "replacement", spec.clone(), 0)?
                .is_none()
        );
        assert_eq!(page.encode_update_v1()?, before);
        assert!(!page.can_undo());
        assert!(
            page.remove_prefix_and_convert_markdown_block("p1", 1, "replacement", spec, 0)?
                .is_some()
        );
        assert_eq!(page.encode_state_vector_v1()?, state);
        assert_eq!(page.read_editable_text("p1")?.0.plain, "ello world");
        assert!(!page.has_validation_shadow());
        Ok(())
    }

    #[test]
    fn direct_same_flavour_paragraph_and_list_preserves_shadow_topology_and_undo() -> DocResult {
        let mut page = seeded_page()?;
        let cases: &[(&str, BlockSpec, &str)] = &[
            ("p1", para(ParagraphType::H2, ""), "h2"),
            ("p1", para(ParagraphType::Quote, ""), "quote"),
            ("p1", para(ParagraphType::Text, ""), "text"),
            ("l1", list(ListType::Toggle, "", false, None), "toggle"),
            ("l1", list(ListType::Bulleted, "", false, None), "bulleted"),
        ];

        for (step, (id, spec, expected_type)) in cases.iter().enumerate() {
            let now = 100 + step as u64 * 10;
            let sel = page.capture_selection_snapshot(id, 1, id, 4)?;
            let commit = page.convert_block_flavour(id, id, spec.clone(), now)?;
            assert!(commit.is_some(), "step {step} should commit");
            assert!(
                !page.has_validation_shadow(),
                "step {step} should bypass validation shadow"
            );
            assert!(
                page.clean_topology.borrow().is_some(),
                "step {step} should keep clean_topology warm"
            );
            assert_eq!(
                page.resolve_selection_snapshot(&sel)?,
                Some(ResolvedSelection {
                    anchor: ((*id).to_owned(), 1),
                    focus: ((*id).to_owned(), 4),
                })
            );
            assert_matches_cold_read(&page)?;

            let snap = page.read_page_snapshot()?;
            let node = snap
                .root
                .as_ref()
                .unwrap()
                .walk()
                .find(|n| n.id == *id)
                .unwrap();
            match &node.content {
                BlockContent::Paragraph { kind, .. } => assert_eq!(kind.as_str(), *expected_type),
                BlockContent::List { kind, .. } => assert_eq!(kind.as_str(), *expected_type),
                other => panic!("unexpected content: {other:?}"),
            }
        }

        // Single-step undo/redo round-trip.
        let before_undo = page.read_page_snapshot()?;
        assert!(page.undo()?.is_some());
        assert_matches_cold_read(&page)?;
        assert!(page.redo()?.is_some());
        assert_eq!(page.read_page_snapshot()?, before_undo);
        assert_matches_cold_read(&page)?;
        Ok(())
    }

    #[test]
    fn direct_same_flavour_noop_writes_nothing() -> DocResult {
        let mut page = seeded_page()?;
        page.convert_block_flavour("p1", "p1", para(ParagraphType::H2, ""), 10)?;
        assert!(!page.has_validation_shadow());
        assert!(page.clean_topology.borrow().is_some());

        let before_bytes = page.encode_update_v1()?;
        let before_commits = page.local_commits();

        for (id, spec) in [
            ("p1", para(ParagraphType::H2, "")),
            ("l1", list(ListType::Bulleted, "", false, None)),
        ] {
            let commit = page.convert_block_flavour(id, id, spec, 20)?;
            assert!(commit.is_none());
            assert_eq!(page.encode_update_v1()?, before_bytes);
            assert_eq!(page.local_commits(), before_commits);
            assert!(!page.has_validation_shadow());
            assert!(page.clean_topology.borrow().is_some());
        }
        // Only the single real H2 conversion should be on the undo stack.
        assert!(page.undo()?.is_some());
        assert!(!page.can_undo());
        Ok(())
    }

    #[test]
    fn direct_same_flavour_noop_isolates_same_ms_typing_and_closes_history_group() -> DocResult {
        // 1. Same-ms typing around a same-value conversion stays split into two undo steps.
        let mut page = seeded_page()?;
        page.insert_text("p1", "prop:text", 11, "a", 100)?;
        let before_bytes = page.encode_update_v1()?;
        let before_commits = page.local_commits();
        assert!(
            page.convert_block_flavour("p1", "p1", para(ParagraphType::Text, ""), 100)?
                .is_none()
        );
        assert_eq!(page.encode_update_v1()?, before_bytes);
        assert_eq!(page.local_commits(), before_commits);
        assert!(!page.has_validation_shadow());
        page.insert_text("p1", "prop:text", 12, "b", 100)?;

        assert!(page.undo()?.is_some());
        assert_eq!(page.read_editable_text("p1")?.0.plain, "hello worlda");
        assert!(page.undo()?.is_some());
        assert_eq!(page.read_editable_text("p1")?.0.plain, "hello world");
        assert!(!page.can_undo());

        // 2. An open history group is closed by a same-value conversion without cloning a shadow.
        let mut page = seeded_page()?;
        let group = HistoryGroupId::next();
        page.structural_edit_checked(
            10,
            Some(group),
            |p| {
                p.insert_text("p1", "prop:text", 11, "a", 10)?;
                Ok(())
            },
            |_, _| Ok(()),
        )?;
        *page.validation_shadow.get_mut() = None;
        assert!(page.is_history_group_open(group));
        assert!(!page.has_validation_shadow());

        assert!(
            page.convert_block_flavour("p1", "p1", para(ParagraphType::Text, ""), 11)?
                .is_none()
        );
        assert!(!page.is_history_group_open(group));
        assert!(!page.has_validation_shadow());
        Ok(())
    }

    #[test]
    fn direct_conversion_rejects_orphan_and_missing_blocks() -> DocResult {
        let mut page = seeded_page()?;
        page.add_block("orphan", para(ParagraphType::H2, "detached"), None, None, 2)?;
        page.session
            .clear_stack_history(page.undo_stack_id, true, true)?;

        let before_bytes = page.encode_update_v1()?;
        let before_commits = page.local_commits();

        // Missing block -> BlockNotFound.
        assert!(matches!(
            page.convert_block_flavour("missing", "missing", para(ParagraphType::H2, ""), 10),
            Err(DocError::BlockNotFound(ref id)) if id == "missing"
        ));

        // Orphan block with cold clean_topology -> InvalidState("block orphan has no parent").
        assert!(matches!(
            page.convert_block_flavour("orphan", "orphan", para(ParagraphType::Quote, ""), 11),
            Err(DocError::InvalidState(ref msg)) if msg == "block orphan has no parent"
        ));
        // Orphan block with warm clean_topology, including same-value H2 -> H2.
        assert!(page.clean_topology.borrow().is_some());
        assert!(matches!(
            page.convert_block_flavour("orphan", "orphan", para(ParagraphType::H2, ""), 12),
            Err(DocError::InvalidState(ref msg)) if msg == "block orphan has no parent"
        ));

        assert_eq!(page.encode_update_v1()?, before_bytes);
        assert_eq!(page.local_commits(), before_commits);
        assert!(!page.can_undo());
        assert!(!page.has_validation_shadow());
        Ok(())
    }

    #[test]
    fn direct_conversion_with_children_and_adjacent_numbered_list() -> DocResult {
        let mut page = seeded_page()?;
        page.add_block(
            "child1",
            para(ParagraphType::Text, "nested"),
            Some("p1"),
            None,
            2,
        )?;
        page.add_block(
            "n1",
            list(ListType::Numbered, "first", false, Some(1)),
            Some("note"),
            None,
            2,
        )?;
        page.add_block(
            "p2",
            para(ParagraphType::Text, "between"),
            Some("note"),
            None,
            2,
        )?;
        page.add_block(
            "n2",
            list(ListType::Numbered, "second", false, Some(1)),
            Some("note"),
            None,
            2,
        )?;
        page.session
            .clear_stack_history(page.undo_stack_id, true, true)?;

        // Paragraph with children -> H2 takes direct path and preserves child subtree.
        assert!(
            page.convert_block_flavour("p1", "p1", para(ParagraphType::H2, ""), 10)?
                .is_some()
        );
        assert!(!page.has_validation_shadow());
        assert!(page.clean_topology.borrow().is_some());
        let snap = page.read_page_snapshot()?;
        let p1 = snap
            .root
            .as_ref()
            .unwrap()
            .walk()
            .find(|n| n.id == "p1")
            .unwrap();
        assert_eq!(p1.children.len(), 1);
        assert_eq!(p1.children[0].id, "child1");

        // Non-numbered block adjacent to numbered items takes direct path.
        assert!(
            page.convert_block_flavour("p2", "p2", para(ParagraphType::H2, ""), 20)?
                .is_some()
        );
        assert!(!page.has_validation_shadow());
        assert!(page.clean_topology.borrow().is_some());
        assert_matches_cold_read(&page)?;

        // Converting a numbered item itself or into numbered falls back to structural_edit.
        assert!(
            page.convert_block_flavour("n1", "n1", list(ListType::Bulleted, "", false, None), 30)?
                .is_some()
        );
        assert!(page.has_validation_shadow());
        assert_matches_cold_read(&page)?;

        assert!(
            page.convert_block_flavour("l1", "l1", list(ListType::Numbered, "", false, None), 40)?
                .is_some()
        );
        assert_matches_cold_read(&page)?;
        assert!(page.undo()?.is_some());
        assert_matches_cold_read(&page)?;
        Ok(())
    }

    #[test]
    fn fallback_paths_cross_flavour_todo_and_dirty_topology() -> DocResult {
        // 1. Cross-flavour: Paragraph -> Code and Paragraph -> List.
        let mut page = seeded_page()?;
        assert!(
            page.convert_block_flavour(
                "p1",
                "code1",
                BlockSpec::Code {
                    text: String::new(),
                    language: Some("rust".into()),
                    caption: String::new(),
                },
                10,
            )?
            .is_some()
        );
        assert!(page.has_validation_shadow());
        assert_matches_cold_read(&page)?;
        assert!(page.undo()?.is_some());
        assert_matches_cold_read(&page)?;

        // 2. Todo fallback: Bulleted -> Todo (and checked Todo -> Bulleted).
        let mut page = seeded_page()?;
        assert!(
            page.convert_block_flavour("l1", "l1", list(ListType::Todo, "", true, None), 20)?
                .is_some()
        );
        assert!(page.has_validation_shadow());
        assert!(
            page.convert_block_flavour("l1", "l1", list(ListType::Bulleted, "", false, None), 30)?
                .is_some()
        );
        assert_matches_cold_read(&page)?;

        // 3. Dirty topology (duplicate child ID in sys:children) falls back cleanly.
        let mut page = seeded_page()?;
        page.inner_mut().array_push(
            &children_target("note"),
            vec![SessionValue::Any(Any::String("p1".into()))],
        )?;
        assert!(
            page.convert_block_flavour("p1", "p1", para(ParagraphType::H2, ""), 40)?
                .is_some()
        );
        assert!(page.has_validation_shadow());
        assert_matches_cold_read(&page)?;
        Ok(())
    }
}
