//! Extended Edgeless element toolbar actions: 4-level z-order (`BringForward`/`SendBackward`),
//! `ReleaseFromGroup`, `InsertGroupIntoPage`, nested `Y.Map` Note style mutations, and
//! precomputation helpers for floating element toolbar transactions.

use std::collections::{BTreeMap, HashSet};

use blocksuite_playground_doc::{
    fractional_index::{generate_key_between, generate_n_keys_between},
    read::{BlockContent, PageSnapshot, StrokeStyle, SurfaceElementKind},
    session::PageDocSession,
};
use ui::{Context, WindowTextSystem};
use y_octo::{AHashMap, Any, SessionValue};

use crate::PlaygroundView;

use super::{
    EdgelessElementAction, ElementColorSlot, SpatialItemInfo, SpatialItemKind,
    is_neutral_shape_text_color, measure_surface_text_xywh, next_index_after, note_collapse,
    note_collapsed_height, note_scale, prev_index_before,
    ungroup_ops::collect_direct_parent_groups,
};

fn note_border_style_wire(style: StrokeStyle) -> &'static str {
    match style {
        StrokeStyle::Solid => "solid",
        StrokeStyle::Dash => "dash",
        StrokeStyle::None => "none",
    }
}

fn generate_run_keys(
    lo: Option<&str>,
    hi: Option<&str>,
    count: usize,
    forward: bool,
) -> Option<Vec<String>> {
    if count == 0 {
        return Some(Vec::new());
    }
    if let Ok(keys) = generate_n_keys_between(lo, hi, count) {
        return Some(keys);
    }
    if forward {
        let mut out = Vec::with_capacity(count);
        let mut cursor = lo.map(str::to_string);
        for _ in 0..count {
            let next = next_index_after(cursor.as_deref()).ok()?;
            cursor = Some(next.clone());
            out.push(next);
        }
        Some(out)
    } else {
        let mut rev = Vec::with_capacity(count);
        let mut cursor = hi.map(str::to_string);
        for _ in 0..count {
            let prev = prev_index_before(cursor.as_deref()).ok()?;
            cursor = Some(prev.clone());
            rev.push(prev);
        }
        rev.reverse();
        Some(rev)
    }
}

impl PlaygroundView {
    /// Step selection forward or backward by one z-order layer (`BringForward` / `SendBackward`),
    /// moving each contiguous selected run within its parent sibling list as an atomic unit
    /// while treating runs already at the top/bottom boundary as a no-op.
    pub(crate) fn edgeless_step_reorder_selection(
        &mut self,
        forward: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_edgeless_write_readonly() || self.edgeless.authoring.selection.is_empty() {
            return;
        }
        let items = self.edgeless.authoring.painted_items.to_vec();
        let selected_ids: HashSet<String> = items
            .iter()
            .filter(|i| self.edgeless.authoring.selection.contains(&i.id) && !i.locked)
            .map(|i| i.id.clone())
            .collect();
        if selected_ids.is_empty() {
            return;
        }

        // Siblings share a parent group and a paint stream (blocks or canvas elements).
        let mut by_parent: BTreeMap<(Option<String>, bool), Vec<SpatialItemInfo>> = BTreeMap::new();
        for item in items {
            by_parent
                .entry((item.parent_group_id.clone(), item.kind.is_block()))
                .or_default()
                .push(item);
        }

        let mut updates: Vec<(SpatialItemInfo, String)> = Vec::new();
        for mut siblings in by_parent.into_values() {
            let mut runs: Vec<(usize, usize)> = Vec::new();
            let mut idx = 0usize;
            while idx < siblings.len() {
                if selected_ids.contains(siblings[idx].id.as_str()) {
                    let start = idx;
                    while idx + 1 < siblings.len()
                        && selected_ids.contains(siblings[idx + 1].id.as_str())
                    {
                        idx += 1;
                    }
                    runs.push((start, idx));
                }
                idx += 1;
            }
            if runs.is_empty() {
                continue;
            }

            if forward {
                for (start, end) in runs.into_iter().rev() {
                    if end + 1 >= siblings.len() {
                        continue;
                    }
                    let lo = siblings[end + 1].index.clone();
                    let hi = siblings.get(end + 2).map(|s| s.index.clone());
                    let run_len = end - start + 1;
                    let Some(keys) = generate_run_keys(Some(&lo), hi.as_deref(), run_len, true)
                    else {
                        continue;
                    };
                    // Move the run [start..=end] right after the unselected sibling at `end + 1`.
                    let jumped = siblings.remove(end + 1);
                    siblings.insert(start, jumped);
                    for (offset, key) in keys.into_iter().enumerate() {
                        let slot = start + 1 + offset;
                        siblings[slot].index = key.clone();
                        updates.push((siblings[slot].clone(), key));
                    }
                }
            } else {
                for (start, end) in runs {
                    if start == 0 {
                        continue;
                    }
                    let hi = siblings[start - 1].index.clone();
                    let lo = start
                        .checked_sub(2)
                        .and_then(|i| siblings.get(i))
                        .map(|s| s.index.clone());
                    let run_len = end - start + 1;
                    let Some(keys) = generate_run_keys(lo.as_deref(), Some(&hi), run_len, false)
                    else {
                        continue;
                    };
                    // Move the run [start..=end] right before the unselected sibling at `start - 1`.
                    let jumped = siblings.remove(start - 1);
                    siblings.insert(end, jumped);
                    for (offset, key) in keys.into_iter().enumerate() {
                        let slot = start - 1 + offset;
                        siblings[slot].index = key.clone();
                        updates.push((siblings[slot].clone(), key));
                    }
                }
            }
        }

        if updates.is_empty() {
            return;
        }
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                for (item, key) in &updates {
                    if item.kind.is_block() {
                        page.set_block_index(&item.id, key, now_ms)?;
                    } else if let Some(sid) = &item.surface_id {
                        page.set_surface_element_field(
                            sid,
                            &item.id,
                            "index",
                            SessionValue::Any(Any::String(key.clone())),
                            now_ms,
                        )?;
                    }
                }
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
        }
    }

    /// Release a single selected element from its direct parent `Group`, bounding its new
    /// fractional index before the group's immediate following sibling and removing the `Group`
    /// atomically when it becomes empty.
    pub(crate) fn edgeless_release_from_group(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_edgeless_write_readonly() {
            return false;
        }
        let Some(single) = self.edgeless.authoring.single_selected().cloned() else {
            return false;
        };
        if single.locked {
            return false;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return false;
        };
        let parent_map = collect_direct_parent_groups(&snapshot);
        let Some((group_sid, group_id)) = parent_map.get(&single.id).cloned() else {
            return false;
        };
        let grandparent = parent_map.get(&group_id).cloned();
        let gp_id_opt = grandparent.as_ref().map(|(_, gid)| gid.clone());

        let siblings: Vec<&SpatialItemInfo> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|i| i.parent_group_id == gp_id_opt)
            .collect();
        let group_el = super::find_surface_element(&snapshot, &group_id).map(|(_, el)| el);
        let group_index = group_el.map(|el| el.index.as_str());
        let after_group_index = siblings
            .iter()
            .position(|i| i.id == group_id)
            .and_then(|pos| siblings.get(pos + 1))
            .map(|s| s.index.as_str());
        let next_idx = group_index.and_then(|lo| {
            generate_key_between(Some(lo), after_group_index)
                .or_else(|_| next_index_after(Some(lo)))
                .ok()
        });
        let group_becomes_empty = group_el.is_some_and(|el| match &el.kind {
            SurfaceElementKind::Group { children, .. } => {
                !children.iter().any(|cid| cid != &single.id)
            }
            _ => false,
        });

        let item_id = single.id.clone();
        let is_block = single.kind.is_block();
        let item_sid = single.surface_id.clone();
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                page.update_group_children_delta(
                    &group_sid,
                    &group_id,
                    &[],
                    std::slice::from_ref(&item_id),
                    now_ms,
                )?;
                if let Some((gp_sid, gp_id)) = &grandparent {
                    let remove_from_gp: Vec<String> = if group_becomes_empty {
                        vec![group_id.clone()]
                    } else {
                        Vec::new()
                    };
                    page.update_group_children_delta(
                        gp_sid,
                        gp_id,
                        std::slice::from_ref(&item_id),
                        &remove_from_gp,
                        now_ms,
                    )?;
                }
                if group_becomes_empty {
                    let _ = page.remove_surface_element(&group_sid, &group_id, now_ms)?;
                }
                if let Some(idx) = &next_idx {
                    if is_block {
                        page.set_block_index(&item_id, idx, now_ms)?;
                    } else if let Some(sid) = &item_sid {
                        page.set_surface_element_field(
                            sid,
                            &item_id,
                            "index",
                            SessionValue::Any(Any::String(idx.clone())),
                            now_ms,
                        )?;
                    }
                }
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            return true;
        }
        false
    }

    /// Insert a `affine:surface-ref` block referencing the selected Group into the primary Page Note.
    pub(crate) fn edgeless_insert_group_into_page(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_edgeless_write_readonly() || self.is_page_write_readonly() {
            return false;
        }
        let Some(single) = self.edgeless.authoring.single_selected().cloned() else {
            return false;
        };
        if single.kind != SpatialItemKind::Group || single.locked {
            return false;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return false;
        };
        let Some(root) = snapshot.root.as_ref() else {
            return false;
        };
        let Some(note) = root.children.iter().find(|c| c.is_page_visible_note()) else {
            return false;
        };
        let caption = super::find_surface_element(&snapshot, &single.id)
            .and_then(|(_, el)| match &el.kind {
                SurfaceElementKind::Group { title, .. } => Some(title.plain.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let Some(cid) = self.page().map(|p| p.client_id()) else {
            return false;
        };
        let ref_id = self.edgeless.authoring.next_id("sref", cid);
        let note_id = note.id.clone();
        let group_id = single.id.clone();
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                page.add_block(
                    &ref_id,
                    blocksuite_playground_doc::schema::BlockSpec::SurfaceRef {
                        reference: group_id.clone(),
                        ref_flavour: "group".into(),
                        caption: caption.clone(),
                    },
                    Some(&note_id),
                    None,
                    now_ms,
                )?;
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            return true;
        }
        false
    }

    /// Apply Note style panel or canvas media/embed block actions; returns `true` if handled.
    pub(super) fn try_apply_extended_element_action(
        &mut self,
        action: &EdgelessElementAction,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            EdgelessElementAction::SetNoteBorderStyle(style) => {
                let ids = self.selected_unlocked_note_ids();
                if ids.is_empty() {
                    return true;
                }
                let wire = note_border_style_wire(*style).to_string();
                let now_ms = self.now_ms(cx) as u64;
                let commit = self.page_mut().ok().and_then(|page| {
                    page.structural_edit(now_ms, move |page| {
                        for id in &ids {
                            page.set_note_edgeless_prop(
                                id,
                                &["style", "borderStyle"],
                                SessionValue::Any(Any::String(wire.clone())),
                                now_ms,
                            )?;
                        }
                        Ok(())
                    })
                    .ok()
                    .flatten()
                });
                if let Some(c) = commit {
                    self.did_edgeless_doc_commit(c, cx);
                }
                true
            }
            EdgelessElementAction::SetNoteBorderSize(size) => {
                let ids = self.selected_unlocked_note_ids();
                if ids.is_empty() {
                    return true;
                }
                let size = *size;
                let now_ms = self.now_ms(cx) as u64;
                let commit = self.page_mut().ok().and_then(|page| {
                    page.structural_edit(now_ms, move |page| {
                        for id in &ids {
                            page.set_note_edgeless_prop(
                                id,
                                &["style", "borderSize"],
                                SessionValue::Any(Any::Float64(size.into())),
                                now_ms,
                            )?;
                        }
                        Ok(())
                    })
                    .ok()
                    .flatten()
                });
                if let Some(c) = commit {
                    self.did_edgeless_doc_commit(c, cx);
                }
                true
            }
            EdgelessElementAction::SetNoteBorderRadius(rad) => {
                let ids = self.selected_unlocked_note_ids();
                if ids.is_empty() {
                    return true;
                }
                let rad = *rad;
                let now_ms = self.now_ms(cx) as u64;
                let commit = self.page_mut().ok().and_then(|page| {
                    page.structural_edit(now_ms, move |page| {
                        for id in &ids {
                            page.set_note_edgeless_prop(
                                id,
                                &["style", "borderRadius"],
                                SessionValue::Any(Any::Float64(rad.into())),
                                now_ms,
                            )?;
                        }
                        Ok(())
                    })
                    .ok()
                    .flatten()
                });
                if let Some(c) = commit {
                    self.did_edgeless_doc_commit(c, cx);
                }
                true
            }
            EdgelessElementAction::ToggleNoteAutoHeight => {
                let Some(snapshot) = self.snapshot.clone() else {
                    return true;
                };
                let updates: Vec<(String, bool, Option<[f64; 4]>)> = self
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .filter(|i| {
                        self.edgeless.authoring.selection.contains(&i.id)
                            && !i.locked
                            && i.kind == SpatialItemKind::Note
                    })
                    .filter_map(|item| {
                        let node = snapshot.block(&item.id)?;
                        if note_collapse(node) {
                            Some((item.id.clone(), false, None))
                        } else {
                            let ch = note_collapsed_height(node).filter(|ch| *ch > 52.0)?;
                            let sc = note_scale(node) as f64;
                            let new_h = (ch * sc).max(40.0);
                            Some((
                                item.id.clone(),
                                true,
                                Some([
                                    item.rect.x as f64,
                                    item.rect.y as f64,
                                    item.rect.w as f64,
                                    new_h,
                                ]),
                            ))
                        }
                    })
                    .collect();
                if updates.is_empty() {
                    return true;
                }
                let now_ms = self.now_ms(cx) as u64;
                let commit = self.page_mut().ok().and_then(|page| {
                    page.structural_edit(now_ms, move |page| {
                        for (id, collapse, xywh) in &updates {
                            page.set_note_edgeless_prop(
                                id,
                                &["collapse"],
                                SessionValue::Any(if *collapse { Any::True } else { Any::False }),
                                now_ms,
                            )?;
                            if let Some(rect) = xywh {
                                page.set_block_xywh(id, *rect, now_ms)?;
                            }
                        }
                        Ok(())
                    })
                    .ok()
                    .flatten()
                });
                if let Some(c) = commit {
                    self.did_edgeless_doc_commit(c, cx);
                }
                true
            }
            EdgelessElementAction::SetNoteScale(scale) => {
                self.edgeless.authoring.open_sub_menu = None;
                let Some(snapshot) = self.snapshot.clone() else {
                    return true;
                };
                let target_scale = *scale;
                let updates: Vec<(String, [f64; 4])> = self
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .filter(|i| {
                        self.edgeless.authoring.selection.contains(&i.id)
                            && !i.locked
                            && i.kind == SpatialItemKind::Note
                    })
                    .filter_map(|item| {
                        let node = snapshot.block(&item.id)?;
                        let old_scale = (note_scale(node) as f64).max(0.1);
                        let ratio = (target_scale / old_scale).clamp(0.1, 10.0);
                        let new_w = (item.rect.w as f64 * ratio).max(40.0);
                        let new_h = (item.rect.h as f64 * ratio).max(40.0);
                        Some((
                            item.id.clone(),
                            [item.rect.x as f64, item.rect.y as f64, new_w, new_h],
                        ))
                    })
                    .collect();
                if updates.is_empty() {
                    return true;
                }
                let now_ms = self.now_ms(cx) as u64;
                let commit = self.page_mut().ok().and_then(|page| {
                    page.structural_edit(now_ms, move |page| {
                        for (id, xywh) in &updates {
                            page.set_note_edgeless_prop(
                                id,
                                &["scale"],
                                SessionValue::Any(Any::Float64(target_scale.into())),
                                now_ms,
                            )?;
                            page.set_block_xywh(id, *xywh, now_ms)?;
                        }
                        Ok(())
                    })
                    .ok()
                    .flatten()
                });
                if let Some(c) = commit {
                    self.did_edgeless_doc_commit(c, cx);
                }
                true
            }
            EdgelessElementAction::MediaToggleView
            | EdgelessElementAction::MediaSetCardStyle(_)
            | EdgelessElementAction::MediaOpenLink
            | EdgelessElementAction::MediaCopyLink
            | EdgelessElementAction::MediaDownload
            | EdgelessElementAction::MediaRotateCw
            | EdgelessElementAction::MediaSetScale(_)
            | EdgelessElementAction::MediaReload
            | EdgelessElementAction::MediaInfo => {
                self.apply_edgeless_media_action(action, None, cx);
                true
            }
            _ => false,
        }
    }

    fn selected_unlocked_note_ids(&self) -> Vec<String> {
        self.edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|i| {
                self.edgeless.authoring.selection.contains(&i.id)
                    && !i.locked
                    && i.kind == SpatialItemKind::Note
            })
            .map(|i| i.id.clone())
            .collect()
    }

    pub(super) fn precompute_font_size_updates(
        &self,
        snapshot: &PageSnapshot,
        action: &EdgelessElementAction,
        cx: &Context<Self>,
    ) -> (Vec<(String, Any)>, Vec<(String, String)>) {
        let mut connector_label_styles = Vec::new();
        let mut surface_text_xywhs = Vec::new();
        if let EdgelessElementAction::SetFontSize(fs) = action
            && let Some(root) = snapshot.root.as_ref()
        {
            let ts = WindowTextSystem::new(cx.text_system().clone());
            for node in root.walk() {
                if let BlockContent::Surface { elements, .. } = &node.content {
                    for el in elements {
                        if !self.edgeless.authoring.selection.contains(&el.id) {
                            continue;
                        }
                        match &el.kind {
                            SurfaceElementKind::Connector(conn) => {
                                let mut map = AHashMap::default();
                                let color_any = match &conn.label_style.color {
                                    blocksuite_playground_doc::read::ColorValue::Single(s) => {
                                        Any::String(s.clone())
                                    }
                                    blocksuite_playground_doc::read::ColorValue::Themed {
                                        light,
                                        dark,
                                    } => {
                                        let mut c = AHashMap::default();
                                        c.insert("light".into(), Any::String(light.clone()));
                                        c.insert("dark".into(), Any::String(dark.clone()));
                                        Any::Object(Box::new(c))
                                    }
                                };
                                map.insert("color".into(), color_any);
                                map.insert("fontSize".into(), Any::Float64((*fs).into()));
                                map.insert(
                                    "fontFamily".into(),
                                    Any::String(conn.label_style.font_family.clone()),
                                );
                                map.insert(
                                    "fontWeight".into(),
                                    Any::String(conn.label_style.font_weight.clone()),
                                );
                                map.insert(
                                    "fontStyle".into(),
                                    Any::String(conn.label_style.font_style.clone()),
                                );
                                map.insert(
                                    "textAlign".into(),
                                    Any::String(conn.label_style.text_align.as_str().into()),
                                );
                                connector_label_styles
                                    .push((el.id.clone(), Any::Object(Box::new(map))));
                            }
                            SurfaceElementKind::Text(t) => {
                                let xywh = measure_surface_text_xywh(t, *fs, self.theme, &ts);
                                surface_text_xywhs
                                    .push((el.id.clone(), PageDocSession::format_xywh(xywh)));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        (connector_label_styles, surface_text_xywhs)
    }

    pub(super) fn precompute_flipped_connectors(
        &self,
        snapshot: &PageSnapshot,
        action: &EdgelessElementAction,
    ) -> Vec<(String, Any, Any)> {
        let mut flipped = Vec::new();
        if matches!(action, EdgelessElementAction::FlipConnectorDirection)
            && let Some(root) = snapshot.root.as_ref()
        {
            for node in root.walk() {
                if let BlockContent::Surface { elements, .. } = &node.content {
                    for el in elements {
                        if !self.edgeless.authoring.selection.contains(&el.id) {
                            continue;
                        }
                        if let SurfaceElementKind::Connector(conn) = &el.kind {
                            let ep_to_any =
                                |ep: &blocksuite_playground_doc::read::ConnectorEndpoint| {
                                    let mut m = AHashMap::default();
                                    if let Some(id) = &ep.id {
                                        m.insert("id".into(), Any::String(id.clone()));
                                    }
                                    if let Some([x, y]) = ep.position {
                                        m.insert(
                                            "position".into(),
                                            Any::Array(vec![
                                                Any::Float64(x.into()),
                                                Any::Float64(y.into()),
                                            ]),
                                        );
                                    }
                                    Any::Object(Box::new(m))
                                };
                            flipped.push((
                                el.id.clone(),
                                ep_to_any(&conn.target),
                                ep_to_any(&conn.source),
                            ));
                        }
                    }
                }
            }
        }
        flipped
    }

    pub(super) fn precompute_auto_shape_text_ids(
        &self,
        snapshot: &PageSnapshot,
        action: &EdgelessElementAction,
    ) -> HashSet<String> {
        let mut out = HashSet::new();
        if matches!(
            action,
            EdgelessElementAction::SetColor {
                slot: ElementColorSlot::Fill,
                ..
            } | EdgelessElementAction::SetFillColor(_)
        ) && let Some(root) = snapshot.root.as_ref()
        {
            for node in root.walk() {
                if let BlockContent::Surface { elements, .. } = &node.content {
                    for el in elements {
                        if self.edgeless.authoring.selection.contains(&el.id)
                            && let SurfaceElementKind::Shape(s) = &el.kind
                            && is_neutral_shape_text_color(&s.color)
                        {
                            out.insert(el.id.clone());
                        }
                    }
                }
            }
        }
        out
    }
}
