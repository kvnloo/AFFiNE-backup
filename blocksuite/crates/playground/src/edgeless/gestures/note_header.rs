//! Active Note dilated `20px` outer frame hit-testing, inline-edit retention,
//! Note collapse/expand CRDT mutations, lock guards, and Page-jump navigation helpers.

use std::collections::HashMap;

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot, SurfaceElementKind};
use ui::{Context, MouseDownEvent, Window};
use y_octo::{Any, SessionValue};

use crate::{
    PlaygroundMode, PlaygroundView, directory::EditorDocId, editor_session::DocumentSelection,
};

use super::{
    NOTE_CARD_PADDING, WorldRect, note_collapse, note_collapsed_height, note_scale,
    point_in_rotated_rect, prop_bool, rotate_point_around,
};

const TITLE_ONLY_COLLAPSED_HEIGHT: f64 = 48.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoteCollapseMode {
    TitleOnly,
    ContentClip,
    ExpandForEdit,
}

pub(super) fn dilated_active_note_rect(
    rect: WorldRect,
    scale: f32,
    extra_padding: f32,
) -> WorldRect {
    let pad = extra_padding * scale;
    WorldRect::new(
        rect.x - pad,
        rect.y - pad,
        rect.w + pad * 2.0,
        rect.h + pad * 2.0,
    )
}

fn snapshot_note_is_locked(snap: &PageSnapshot, note_id: &str) -> bool {
    let Some(root) = snap.root.as_ref() else {
        return false;
    };
    if snap
        .block(note_id)
        .is_some_and(|n| prop_bool(n, "prop:lockedBySelf", false))
    {
        return true;
    }
    let mut parent_group: HashMap<&str, (&str, bool)> = HashMap::new();
    for node in root.walk() {
        let BlockContent::Surface { elements, .. } = &node.content else {
            continue;
        };
        for el in elements {
            if let SurfaceElementKind::Group { children, .. } = &el.kind {
                for cid in children {
                    parent_group.insert(cid.as_str(), (el.id.as_str(), el.locked_by_self));
                }
            }
        }
    }
    let mut cur = note_id;
    for _ in 0..16 {
        let Some(&(gid, locked)) = parent_group.get(cur) else {
            break;
        };
        if locked {
            return true;
        }
        if gid == cur {
            break;
        }
        cur = gid;
    }
    false
}

impl PlaygroundView {
    pub(crate) const PAGE_NOTE_HEADER_HEIGHT: f32 = TITLE_ONLY_COLLAPSED_HEIGHT as f32;

    #[allow(clippy::too_many_arguments)]
    pub(super) fn handle_active_note_left_down(
        &mut self,
        editing_id: &str,
        is_note: bool,
        wx: f32,
        wy: f32,
        event: &MouseDownEvent,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(info) = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .find(|i| i.id == editing_id)
            .cloned()
        else {
            return false;
        };

        if point_in_rotated_rect(wx, wy, info.rect, info.rotate_deg) {
            let (cx_w, cy_w) = info.rect.center();
            let (lx, ly) = rotate_point_around(wx, wy, cx_w, cy_w, -info.rotate_deg);
            let pad = if is_note { NOTE_CARD_PADDING } else { 0.0 };
            let flow_x = (lx - info.rect.x) / info.scale - pad;
            let flow_y = (ly - info.rect.y) / info.scale - pad;
            if let Some(layout) = self.edgeless.cached_block_layout(editing_id, is_note)
                && let Some(pt) = Self::hit_test_flow_layout(&layout, flow_x, flow_y)
            {
                self.overlays.pointer_pressed(now_ms);
                self.editor.slash_trigger = None;
                let mut sel = DocumentSelection::caret(pt.clone());
                if event.click_count >= 2 {
                    let s = self.block_text(&pt.block_id).unwrap_or("");
                    let range = if event.click_count == 2 {
                        crate::editor_session::word_range(s, pt.offset())
                    } else {
                        0..s.encode_utf16().count() as u64
                    };
                    sel.anchor = crate::editor_session::DocPoint::new(&pt.block_id, range.start);
                    sel.focus = crate::editor_session::DocPoint::new(&pt.block_id, range.end);
                    self.editor.dragging = false;
                } else if event.modifiers.shift
                    && let Some(old) = &self.editor.selection
                {
                    sel.anchor = old.anchor.clone();
                    self.editor.dragging = true;
                } else {
                    self.editor.dragging = true;
                }
                self.change_selection(sel, window, cx);
                return true;
            }
            if is_note {
                self.overlays.pointer_pressed(now_ms);
                cx.notify();
                return true;
            }
            return false;
        }

        if is_note {
            let expanded =
                dilated_active_note_rect(info.rect, info.scale, Self::ACTIVE_NOTE_EXTRA_PADDING);
            if point_in_rotated_rect(wx, wy, expanded, info.rotate_deg) {
                self.overlays.pointer_pressed(now_ms);
                cx.notify();
                return true;
            }
        }
        false
    }

    pub(crate) fn is_note_locked(&self, note_id: &str) -> bool {
        self.edgeless
            .authoring
            .painted_items
            .iter()
            .any(|i| i.id == note_id && i.locked)
            || self
                .snapshot
                .as_deref()
                .is_some_and(|snap| snapshot_note_is_locked(snap, note_id))
    }

    pub(crate) fn handle_edgeless_header_bar_mouse_down(
        &mut self,
        block_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor_focus.focus(window, cx);
        if self.dismiss_edgeless_element_popovers() {
            cx.notify();
        }
        if self
            .edgeless
            .authoring
            .editing_spatial_block()
            .is_some_and(|(id, _)| id == block_id)
        {
            let now_ms = self.now_ms(cx);
            self.overlays.pointer_pressed(now_ms);
            cx.notify();
            return;
        }
        if self.edgeless.authoring.inline_edit.is_some() {
            self.edgeless_commit_inline_edit(window, cx);
        }
        let select_id = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .find(|i| i.id == block_id)
            .and_then(|i| i.parent_group_id.as_ref())
            .filter(|gid| {
                !self.edgeless.authoring.selection.contains(*gid)
                    && !self.edgeless.authoring.selection.contains(block_id)
            })
            .cloned()
            .unwrap_or_else(|| block_id.to_string());
        if !self.edgeless.authoring.selection.contains(&select_id) {
            self.edgeless_set_selection([select_id], cx);
        } else {
            cx.notify();
        }
    }

    pub(crate) fn toggle_note_header_collapse(
        &mut self,
        note_id: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.toggle_note_collapse_with_mode(note_id, NoteCollapseMode::TitleOnly, window, cx)
    }

    pub(crate) fn toggle_note_more_collapse(
        &mut self,
        note_id: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.toggle_note_collapse_with_mode(note_id, NoteCollapseMode::ContentClip, window, cx)
    }

    pub(crate) fn page_note_with_header(root: &BlockNode) -> Option<&BlockNode> {
        root.children.iter().find(|node| {
            matches!(node.content, BlockContent::Note { .. }) && !node.is_edgeless_only()
        })
    }

    pub(crate) fn expand_page_note_for_edit(
        &mut self,
        note_id: &str,
        snapshot: &PageSnapshot,
        cx: &mut Context<Self>,
    ) {
        if snapshot
            .root
            .as_ref()
            .and_then(Self::page_note_with_header)
            .is_some_and(|note| note.id == note_id && note_collapse(note))
        {
            self.toggle_note_collapse_with_mode(note_id, NoteCollapseMode::ExpandForEdit, None, cx);
        }
    }

    pub(crate) fn note_is_title_only(collapse: bool, height: Option<f64>) -> bool {
        collapse && height.is_some_and(|h| (h - TITLE_ONLY_COLLAPSED_HEIGHT).abs() < 1.0)
    }

    fn toggle_note_collapse_with_mode(
        &mut self,
        note_id: &str,
        mode: NoteCollapseMode,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_edgeless_write_readonly() || self.is_note_locked(note_id) {
            return false;
        }
        let Some((xywh, scale, collapse, saved_collapsed_h)) = self
            .snapshot
            .as_deref()
            .and_then(|s| s.root.as_ref())
            .and_then(|r| r.children.iter().find(|n| n.id == note_id))
            .and_then(|node| {
                let xywh = node
                    .props
                    .get("prop:xywh")
                    .and_then(|v| v.as_str())
                    .and_then(|xywh| serde_json::from_str::<[f64; 4]>(xywh).ok())?;
                Some((
                    xywh,
                    note_scale(node),
                    note_collapse(node),
                    note_collapsed_height(node),
                ))
            })
        else {
            return false;
        };

        let (clip_height, write_height) = match mode {
            NoteCollapseMode::TitleOnly
                if Self::note_is_title_only(collapse, saved_collapsed_h) =>
            {
                (None, false)
            }
            NoteCollapseMode::TitleOnly => (Some(TITLE_ONLY_COLLAPSED_HEIGHT), true),
            NoteCollapseMode::ContentClip if !collapse => {
                let Some(height) = saved_collapsed_h else {
                    return false;
                };
                (Some(height), false)
            }
            NoteCollapseMode::ContentClip | NoteCollapseMode::ExpandForEdit => (None, false),
        };
        let next_collapse = clip_height.is_some();
        let now_ms = self.now_ms(cx) as u64;
        if next_collapse
            && self
                .edgeless
                .authoring
                .editing_spatial_block()
                .is_some_and(|(id, _)| id == note_id)
        {
            self.edgeless_commit_inline_edit_inner(window, cx);
        }

        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, |page| {
                page.set_note_edgeless_prop(
                    note_id,
                    &["collapse"],
                    SessionValue::Any(Any::from(next_collapse)),
                    now_ms,
                )?;
                if let Some(height) = clip_height {
                    let [x, y, w, _] = xywh;
                    let xywh = [x, y, w, height * f64::from(scale)];
                    page.set_block_xywh(note_id, xywh, now_ms)?;
                    if write_height {
                        page.set_note_edgeless_prop(
                            note_id,
                            &["collapsedHeight"],
                            SessionValue::Any(Any::Float64(height.into())),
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
            if next_collapse || mode == NoteCollapseMode::ContentClip {
                self.edgeless_set_selection([], cx);
            }
            self.did_edgeless_doc_commit(commit, cx);
            cx.notify();
            true
        } else {
            false
        }
    }

    pub(crate) fn open_note_in_page(
        &mut self,
        note_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let anchor_id = self
            .snapshot
            .as_deref()
            .and_then(|snap| snap.root.as_ref())
            .and_then(|root| {
                root.children
                    .iter()
                    .find(|n| n.id == note_id)
                    .and_then(|note| note.children.first().map(|c| c.id.clone()))
                    .or_else(|| Some(root.id.clone()))
            });
        self.edgeless_commit_inline_edit(window, cx);
        self.set_mode(PlaygroundMode::Page, window, cx);
        self.reading_anchor = anchor_id.map(|id| (id, 72.0));
        cx.notify();
        true
    }

    pub(crate) fn compute_page_note_header_bounds(
        rect: (f32, f32, f32, f32),
        scale: f32,
        zoom: f32,
        flags: (bool, bool, bool),
        frame_pills: &[(f32, f32, f32, f32)],
    ) -> Option<(f32, f32, f32, f32)> {
        let (sx, sy, sw, sh) = rect;
        if !(sw.is_finite() && sh.is_finite() && sw > 0.0 && sh > 0.0) {
            return None;
        }

        let (folded_only, is_active, is_selected) = flags;
        let unit = scale * zoom;
        let hh = (Self::PAGE_NOTE_HEADER_HEIGHT * unit).min(sh).min(sw);
        if folded_only {
            return Some((sx, sy, sw, hh));
        }

        let extra_top = if is_active {
            Self::ACTIVE_NOTE_EXTRA_PADDING * unit
        } else {
            0.0
        };
        let gap = 4.0 * unit;
        let hy = sy - extra_top - hh - gap;
        let right = sx + sw;
        let mut hx = sx;
        if is_selected && !is_active && sw >= 24.0 + hh {
            hx += 24.0;
        }
        for &(px0, py0, pw, ph) in frame_pills {
            let shifted = px0 + pw + gap;
            if hy < py0 + ph + gap
                && hy + hh + gap > py0
                && hx < shifted
                && right > px0
                && right - shifted >= hh
            {
                hx = shifted;
            }
        }
        Some((hx, hy, right - hx, hh))
    }

    pub(crate) fn resolve_embed_doc_title(&self, page_id: &str) -> String {
        let doc_id = EditorDocId::from(page_id);
        self.doc_directory()
            .doc_preview(&doc_id)
            .map(|p| p.title)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.page_titles
                    .get(page_id)
                    .filter(|s| !s.trim().is_empty())
                    .cloned()
            })
            .or_else(|| {
                self.snapshot
                    .as_deref()
                    .filter(|_| self.page_id.as_deref() == Some(page_id))
                    .and_then(|s| s.root.as_ref())
                    .and_then(|r| match &r.content {
                        BlockContent::Page { title } => Some(title.plain.clone()),
                        _ => None,
                    })
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "Untitled".to_string())
    }
}
