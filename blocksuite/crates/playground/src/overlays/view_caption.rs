//! In-place live `prop:caption` editing glue for all captioned blocks on [`PlaygroundView`].

use std::ops::Range;

use blocksuite_editor::{
    block_flow::{CaptionDraft, FlowLayout, FlowRect, PAGE_SURFACE_ID, PageViewport},
    inline_input::{TextSplice, utf16_len, utf16_to_byte},
    overlays::{InlineCaptionEditor, TableCellDragMode, block_caption_text, find_parent},
};
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use ui::{
    AnyElement, Bounds, ClipboardItem, Context, KeyDownEvent, Pixels, Point, Window, div, point,
    prelude::*, px, size,
};

use crate::{
    PlaygroundMode, PlaygroundView, TOPBAR_HEIGHT,
    editor_session::{DocPoint, DocumentSelection},
    overlays::InlineTargetEnd,
    theme::Palette,
};

impl PlaygroundView {
    /// Handle an action from the desktop code block `⋮` More menu.
    pub(super) fn handle_code_more_action(
        &mut self,
        block_id: String,
        action: blocksuite_editor::overlays::CodeMoreActionKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use blocksuite_editor::overlays::{BlockMenuAction, CodeMoreActionKind, OverlayEvent};
        match action {
            CodeMoreActionKind::Wrap => {
                self.dispatch_overlay_event(OverlayEvent::ToggleCodeWrap(block_id), window, cx);
            }
            CodeMoreActionKind::LineNumber => {
                self.dispatch_overlay_event(
                    OverlayEvent::ToggleCodeLineNumber(block_id),
                    window,
                    cx,
                );
            }
            CodeMoreActionKind::Duplicate => {
                let now_ms = self.now_ms(cx);
                self.overlays.close_code_more_menu(now_ms);
                self.dispatch_overlay_event(
                    OverlayEvent::BlockMenuAction {
                        block_id,
                        action: BlockMenuAction::Duplicate,
                    },
                    window,
                    cx,
                );
            }
            CodeMoreActionKind::Delete => {
                let now_ms = self.now_ms(cx);
                self.overlays.close_code_more_menu(now_ms);
                self.dispatch_overlay_event(
                    OverlayEvent::BlockMenuAction {
                        block_id,
                        action: BlockMenuAction::Delete,
                    },
                    window,
                    cx,
                );
            }
        }
    }

    /// Active in-place caption editor, if a captioned block's caption is currently focused.
    pub fn active_caption_editor(&self) -> Option<&InlineCaptionEditor> {
        self.caption_editor.as_ref()
    }

    /// Close the active in-place caption editor, optionally committing any in-flight IME preedit.
    pub(crate) fn finish_caption_editor(
        &mut self,
        end: InlineTargetEnd,
        cx: Option<&mut Context<Self>>,
    ) -> bool {
        let Some(mut ed) = self.caption_editor.take() else {
            return false;
        };
        let block_id = ed.block_id.clone();
        if end == InlineTargetEnd::CommitPreedit && ed.input.unmark().is_some() {
            let now_ms = cx.as_ref().map(|cx| self.now_ms(cx) as u64).unwrap_or(0);
            let text = ed.input.text.clone();
            if let Ok(page) = self.page_mut()
                && let Ok(commit) = page.set_block_caption(&block_id, &text, now_ms)
                && let Some(commit) = commit
            {
                if let Some(page_id) = self.page_id.clone() {
                    self.send_page_update(&page_id, commit.update);
                }
                self.refresh_document();
            }
        }
        self.flow.caption_draft = None;
        let mut dirty = self.dirty_text.take().unwrap_or_default();
        dirty.insert(block_id);
        self.dirty_text = Some(dirty);
        self.doc_rev += 1;
        true
    }

    /// Focus the in-place caption editor for `block_id` (from a toolbar Caption button or click).
    pub(crate) fn focus_caption(
        &mut self,
        block_id: String,
        screen_pos: Option<(f32, f32)>,
        click_count: usize,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mode == PlaygroundMode::Page && self.page_readonly {
            return;
        }
        let Some(initial) = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.block(&block_id))
            .and_then(|node| block_caption_text(&node.content))
            .map(str::to_string)
        else {
            return;
        };

        let same_block = self
            .caption_editor
            .as_ref()
            .is_some_and(|ed| ed.block_id == block_id);
        let apply_pointer_sel = |ed: &mut InlineCaptionEditor, off: usize, allow_shift: bool| {
            if click_count >= 3 {
                let len = utf16_len(&ed.input.text);
                ed.input.select(0..len);
                ed.drag_mode = TableCellDragMode::All;
            } else if click_count == 2 {
                let r = crate::editor_session::word_range(&ed.input.text, off as u64);
                let (s, e) = (r.start as usize, r.end as usize);
                ed.input.select(s..e);
                ed.drag_mode = TableCellDragMode::Word(s, e);
            } else if allow_shift && shift {
                ed.input.move_caret(off, true);
                ed.drag_mode = TableCellDragMode::Character;
            } else {
                ed.input.select(off..off);
                ed.drag_mode = TableCellDragMode::Character;
            }
            ed.dragging = true;
            ed.goal_x = None;
        };

        if same_block {
            if self
                .caption_editor
                .as_ref()
                .is_some_and(|ed| ed.input.composing())
            {
                let _ = self.caption_editor_edit(window, cx, |ed| ed.input.unmark());
            }
            if let Ok(page) = self.page_mut() {
                let _ = page.stop_capturing();
            }
            if let Some((sx, sy)) = screen_pos {
                let geom = self.current_page_geometry(f32::from(window.viewport_size().width));
                if let Some(layout) = self.ensure_layout(geom.column_width, window)
                    && let Some(block) = layout.block(&block_id)
                    && let Some(slot) = block.body.caption_slot.as_ref()
                    && let Some(ed) = self.caption_editor.as_mut()
                {
                    let local_x = sx - geom.column_x - block.x;
                    let local_y = sy - TOPBAR_HEIGHT + self.scroll_y - block.y;
                    let off = slot.hit_text(local_x, local_y, &ed.input.text).utf16_offset as usize;
                    apply_pointer_sel(ed, off, true);
                }
            } else if let Some(ed) = self.caption_editor.as_mut() {
                ed.dragging = false;
            }
        } else {
            self.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(window), Some(cx));
            let now_ms = self.now_ms(cx);
            self.overlays.pointer_pressed(now_ms);
            self.equation_snapshot = None;
            self.clear_body_selection(window, cx);

            let mut ed = InlineCaptionEditor::new(block_id.clone(), initial.clone());
            let end = utf16_len(&ed.input.text);
            ed.input.select(end..end);
            if let Some((sx, sy)) = screen_pos
                && let Some(layout) = self.flow_layout()
                && let Some(block) = layout.block(&block_id)
                && let Some(slot) = block.body.caption_slot.as_ref()
            {
                let geom = self.current_page_geometry(f32::from(window.viewport_size().width));
                let local_x = sx - geom.column_x - block.x;
                let local_y = sy - TOPBAR_HEIGHT + self.scroll_y - block.y;
                let off = slot.hit_text(local_x, local_y, &initial).utf16_offset as usize;
                apply_pointer_sel(&mut ed, off, false);
            }
            self.flow.caption_draft = Some(CaptionDraft {
                block_id: block_id.clone(),
                text: ed.input.display_text(),
            });
            self.caption_editor = Some(ed);
            let mut dirty = self.dirty_text.take().unwrap_or_default();
            dirty.insert(block_id);
            self.dirty_text = Some(dirty);
            self.doc_rev += 1;
        }
        self.reset_caret_blink(cx);
        self.editor_focus.focus(window, cx);
        window.request_virtual_keyboard();
        window.notify_text_input_changed(&self.editor_focus);
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
    }

    /// Apply a live edit to the focused caption editor, immediately writing `prop:caption`
    /// (untrimmed, `""` when empty) within the 500 ms undo coalescing window and re-laying out
    /// only the single captioned block.
    pub(crate) fn caption_editor_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut InlineCaptionEditor) -> Option<TextSplice>,
    ) -> Option<()> {
        let ed = self.caption_editor.as_mut()?;
        let splice = edit(ed);
        let block_id = ed.block_id.clone();
        let new_text = ed.input.text.clone();
        let display_text = ed.input.display_text();
        ed.goal_x = None;

        self.flow.caption_draft = Some(CaptionDraft {
            block_id: block_id.clone(),
            text: display_text,
        });

        if splice.is_some() {
            let now_ms = self.now_ms(cx) as u64;
            let commit = self
                .page_mut()
                .ok()
                .and_then(|page| page.set_block_caption(&block_id, &new_text, now_ms).ok())
                .flatten();
            if let Some(commit) = commit {
                if let Some(page_id) = self.page_id.clone() {
                    self.send_page_update(&page_id, commit.update);
                }
                self.refresh_document();
            }
        }
        let mut dirty = self.dirty_text.take().unwrap_or_default();
        dirty.insert(block_id);
        self.dirty_text = Some(dirty);
        self.doc_rev += 1;
        self.reset_caret_blink(cx);
        window.notify_text_input_changed(&self.editor_focus);
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
        Some(())
    }

    /// Apply a selection or IME preedit update on the focused caption editor without writing CRDT.
    pub(crate) fn caption_editor_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        op: impl FnOnce(&mut InlineCaptionEditor),
    ) -> Option<()> {
        let ed = self.caption_editor.as_mut()?;
        op(ed);
        let block_id = ed.block_id.clone();
        let display_text = ed.input.display_text();
        self.flow.caption_draft = Some(CaptionDraft {
            block_id: block_id.clone(),
            text: display_text,
        });
        let mut dirty = self.dirty_text.take().unwrap_or_default();
        dirty.insert(block_id);
        self.dirty_text = Some(dirty);
        self.doc_rev += 1;
        self.reset_caret_blink(cx);
        window.notify_text_input_changed(&self.editor_focus);
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
        Some(())
    }

    /// Reconcile the focused caption editor against the latest document snapshot.
    /// Keeps the field open during remote edits unless the block itself was deleted.
    pub(crate) fn sync_caption_editor_from_snapshot(&mut self) {
        let Some(ed) = self.caption_editor.as_mut() else {
            return;
        };
        let live = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.block(&ed.block_id))
            .and_then(|node| block_caption_text(&node.content))
            .map(str::to_string);
        match live {
            Some(live_text) => {
                if !ed.input.composing() && ed.input.text != live_text {
                    let len = utf16_len(&live_text);
                    ed.input.text = live_text;
                    let s = ed.input.selection.start.min(len);
                    let e = ed.input.selection.end.min(len);
                    ed.input.select(s..e);
                }
                self.flow.caption_draft = Some(CaptionDraft {
                    block_id: ed.block_id.clone(),
                    text: ed.input.display_text(),
                });
            }
            None => {
                self.finish_caption_editor(InlineTargetEnd::DiscardPreedit, None);
            }
        }
    }

    /// Handle keyboard events while an in-place caption editor is focused.
    /// Returns `true` when the key was handled (stopping propagation to editor hotkeys).
    pub(crate) fn caption_editor_key_down(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(composing) = self.caption_editor.as_ref().map(|ed| ed.input.composing()) else {
            return false;
        };
        if composing {
            return false;
        }
        let m = e.keystroke.modifiers;
        let cmd = m.secondary(cx);
        let shift = m.shift;
        let key = e.keystroke.key.as_str();

        if cmd && key == "z" {
            let redo = shift;
            if let Ok(page) = self.page_mut() {
                let res = if redo { page.redo() } else { page.undo() };
                if let Ok(Some(commit)) = res {
                    if let Some(page_id) = self.page_id.clone() {
                        self.send_page_update(&page_id, commit.update);
                    }
                    self.refresh_document();
                    self.sync_caption_editor_from_snapshot();
                    window.notify_text_input_changed(&self.editor_focus);
                    window.notify_text_selection_changed(&self.editor_focus);
                    cx.notify();
                }
            }
            return true;
        }
        if cmd && key == "y" {
            if let Ok(page) = self.page_mut()
                && let Ok(Some(commit)) = page.redo()
            {
                if let Some(page_id) = self.page_id.clone() {
                    self.send_page_update(&page_id, commit.update);
                }
                self.refresh_document();
                self.sync_caption_editor_from_snapshot();
                window.notify_text_input_changed(&self.editor_focus);
                window.notify_text_selection_changed(&self.editor_focus);
                cx.notify();
            }
            return true;
        }
        if cmd && key == "a" {
            let _ = self.caption_editor_input(window, cx, |ed| {
                let len = utf16_len(&ed.input.text);
                ed.input.select(0..len);
            });
            return true;
        }
        if cmd && (key == "c" || key == "x") {
            let selected = self.caption_editor.as_ref().map(|ed| {
                let r = ed.input.selection.clone();
                let s = utf16_to_byte(&ed.input.text, r.start);
                let e = utf16_to_byte(&ed.input.text, r.end);
                ed.input.text[s..e].to_string()
            });
            if let Some(text) = selected
                && !text.is_empty()
            {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                if key == "x" {
                    let _ = self.caption_editor_edit(window, cx, |ed| ed.input.replace(None, ""));
                }
            }
            return true;
        }

        match key {
            "escape" => {
                self.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(window), Some(cx));
                true
            }
            "enter" => {
                if self.mode == PlaygroundMode::Page {
                    self.split_caption_into_paragraph(window, cx);
                }
                true
            }
            "backspace" => {
                let _ = self.caption_editor_edit(window, cx, |ed| ed.input.delete_backward());
                true
            }
            "delete" => {
                let _ = self.caption_editor_edit(window, cx, |ed| ed.input.delete_forward());
                true
            }
            "left" => {
                let _ = self.caption_editor_input(window, cx, |ed| {
                    ed.input.step_caret(true, shift);
                    ed.goal_x = None;
                });
                true
            }
            "right" => {
                let _ = self.caption_editor_input(window, cx, |ed| {
                    ed.input.step_caret(false, shift);
                    ed.goal_x = None;
                });
                true
            }
            "home" | "up" => {
                let _ = self.caption_editor_input(window, cx, |ed| {
                    ed.input.move_caret(0, shift);
                    ed.goal_x = None;
                });
                true
            }
            "end" | "down" => {
                let _ = self.caption_editor_input(window, cx, |ed| {
                    let len = utf16_len(&ed.input.text);
                    ed.input.move_caret(len, shift);
                    ed.goal_x = None;
                });
                true
            }
            _ => {
                // Allow printable text input through to EntityInputHandler; swallow editor hotkeys.
                cmd || m.control || m.alt
            }
        }
    }

    fn split_caption_into_paragraph(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ed) = self.caption_editor.as_ref() else {
            return;
        };
        let block_id = ed.block_id.clone();
        let r = ed.input.selection.clone();
        let before_byte = utf16_to_byte(&ed.input.text, r.start);
        let after_byte = utf16_to_byte(&ed.input.text, r.end);
        let before_caption = ed.input.text[..before_byte].to_string();
        let after_text = ed.input.text[after_byte..].to_string();

        let Some((parent_id, insert_idx)) = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.root.as_ref())
            .and_then(|root| find_parent(root, &block_id))
            .map(|(parent, idx)| (parent.id.clone(), idx + 1))
        else {
            self.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(window), Some(cx));
            return;
        };

        let new_id = self.fresh_block_id();
        let now_ms = self.now_ms(cx) as u64;
        let before_sel = self.selection_snapshot();
        let bid = block_id.clone();
        let pid = parent_id.clone();
        let nid = new_id.clone();
        let cap_before = before_caption.clone();
        let para_after = after_text.clone();

        let commit = self.page_mut().ok().and_then(|page| {
            let c = page
                .structural_edit(now_ms, move |page| {
                    page.set_block_caption(&bid, &cap_before, now_ms)?;
                    let spec = BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: para_after.clone(),
                    };
                    page.add_block(
                        nid.clone(),
                        spec,
                        Some(&pid),
                        Some(insert_idx as u64),
                        now_ms,
                    )?;
                    Ok(())
                })
                .ok()
                .flatten();
            if c.is_some()
                && let Some(before_sel) = before_sel
            {
                let _ = page.set_undo_selection_snapshot(before_sel);
            }
            c
        });

        self.caption_editor = None;
        self.flow.caption_draft = None;
        self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(&new_id, 0)));
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        window.notify_text_input_changed(&self.editor_focus);
        window.notify_text_selection_changed(&self.editor_focus);
    }

    /// Map a screen-space pointer location to a UTF-16 offset inside the focused caption slot.
    pub(crate) fn caption_character_index_for_point(
        &self,
        p: Point<Pixels>,
        w: &Window,
    ) -> Option<usize> {
        let ed = self.caption_editor.as_ref()?;
        let layout = self.flow_layout()?;
        let block = layout.block(&ed.block_id)?;
        let slot = block.body.caption_slot.as_ref()?;
        let geom = self.current_page_geometry(f32::from(w.viewport_size().width));
        let local_x = f32::from(p.x) - geom.column_x - block.x;
        let local_y = f32::from(p.y) - TOPBAR_HEIGHT + self.scroll_y - block.y;
        Some(slot.hit_text(local_x, local_y, &ed.input.text).utf16_offset as usize)
    }

    /// Screen-space bounds for a UTF-16 range inside the focused caption slot (IME / selection).
    pub(crate) fn caption_selection_bounds(
        &self,
        r: Range<usize>,
        layout: &FlowLayout,
        w: &Window,
    ) -> Vec<Bounds<Pixels>> {
        let Some(ed) = self.caption_editor.as_ref() else {
            return Vec::new();
        };
        let Some(block) = layout.block(&ed.block_id) else {
            return Vec::new();
        };
        let Some(slot) = block.body.caption_slot.as_ref() else {
            return Vec::new();
        };
        let geom = self.current_page_geometry(f32::from(w.viewport_size().width));
        let origin_x = geom.column_x + block.x + slot.text_origin.0;
        let origin_y = TOPBAR_HEIGHT - self.scroll_y + block.y + slot.text_origin.1;
        let lh = slot.layout.line_height;
        if slot.is_placeholder || r.start == r.end {
            let (cx, line) = if slot.is_placeholder {
                (slot.rect.w * 0.5, 0)
            } else {
                slot.layout.caret(r.start)
            };
            return vec![Bounds::new(
                point(px(origin_x + cx), px(origin_y + line as f32 * lh)),
                size(px(1.5), px(lh)),
            )];
        }
        slot.layout
            .selection_spans(r.start, r.end)
            .into_iter()
            .map(|(line, x0, x1)| {
                Bounds::new(
                    point(px(origin_x + x0), px(origin_y + line as f32 * lh)),
                    size(px((x1 - x0).max(1.0)), px(lh)),
                )
            })
            .collect()
    }

    /// Paint the focused caption slot's selection highlight, IME preedit underline, and blinking caret.
    pub(crate) fn caption_selection_elements(
        &self,
        layout: &FlowLayout,
        viewport: PageViewport,
        palette: &Palette,
        caret_alpha: f32,
    ) -> Vec<AnyElement> {
        let Some(ed) = self.caption_editor.as_ref() else {
            return Vec::new();
        };
        let Some(block) = layout.block(&ed.block_id) else {
            return Vec::new();
        };
        let Some(slot) = block.body.caption_slot.as_ref() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let slot_world = slot.rect.translated(block.x, block.y);
        if !viewport.intersects(&slot_world) {
            return out;
        }
        let local_slot = viewport.to_local(&slot_world);
        let focus_el = div()
            .absolute()
            .left(px(local_slot.x))
            .top(px(local_slot.y))
            .w(px(local_slot.w))
            .h(px(local_slot.h))
            .snapshot("page.caption_focus", Some(PAGE_SURFACE_ID))
            .snapshot_focused(true)
            .snapshot_text(ed.input.display_text());
        out.push(focus_el.into_any_element());

        let (sel, _) = ed.input.shown_selection();
        let lh = slot.layout.line_height;
        let text_world_x = block.x + slot.text_origin.0;
        let text_world_y = block.y + slot.text_origin.1;

        if !slot.is_placeholder && sel.start < sel.end {
            for (line, x0, x1) in slot.layout.selection_spans(sel.start, sel.end) {
                let r = FlowRect::new(
                    text_world_x + x0,
                    text_world_y + line as f32 * lh,
                    (x1 - x0).max(1.0),
                    lh,
                );
                if viewport.intersects(&r) {
                    let loc = viewport.to_local(&r);
                    out.push(
                        div()
                            .absolute()
                            .left(px(loc.x))
                            .top(px(loc.y))
                            .w(px(loc.w))
                            .h(px(loc.h))
                            .bg(palette.brand.opacity(0.22))
                            .into_any_element(),
                    );
                }
            }
        }

        if let Some(marked) = ed.input.marked_range()
            && !slot.is_placeholder
        {
            for (line, x0, x1) in slot.layout.selection_spans(marked.start, marked.end) {
                let r = FlowRect::new(
                    text_world_x + x0,
                    text_world_y + (line + 1) as f32 * lh - 2.0,
                    (x1 - x0).max(1.0),
                    1.5,
                );
                if viewport.intersects(&r) {
                    let loc = viewport.to_local(&r);
                    out.push(
                        div()
                            .absolute()
                            .left(px(loc.x))
                            .top(px(loc.y))
                            .w(px(loc.w))
                            .h(px(loc.h))
                            .bg(palette.brand)
                            .into_any_element(),
                    );
                }
            }
        }

        if sel.start == sel.end && caret_alpha > 0.01 {
            let (cx, line) = if slot.is_placeholder {
                (slot.rect.w * 0.5, 0)
            } else {
                slot.layout.caret(sel.end)
            };
            let caret_h = 16.0_f32.min(lh);
            let caret_y = text_world_y + line as f32 * lh + (lh - caret_h) * 0.5;
            let caret_world = FlowRect::new(text_world_x + cx, caret_y, 1.5, caret_h);
            if viewport.intersects(&caret_world) {
                let loc = viewport.to_local(&caret_world);
                out.push(
                    div()
                        .absolute()
                        .left(px(loc.x))
                        .top(px(loc.y))
                        .w(px(loc.w))
                        .h(px(loc.h))
                        .bg(palette.brand.opacity(caret_alpha))
                        .snapshot("page.caption_caret", Some(PAGE_SURFACE_ID))
                        .into_any_element(),
                );
            }
        }

        out
    }
}
