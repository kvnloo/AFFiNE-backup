//! Desktop interactive mouse, drag, keyboard, and IME wiring between [`PlaygroundView`]
//! and `blocksuite_editor::database` authoring controllers.

mod dnd;
mod dnd_grouped;
mod dnd_table;
mod geometry;
mod inline;
mod keys;
mod paint;
mod paint_dnd;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_authoring_lifecycle;
#[cfg(test)]
mod tests_calendar_capsule_edit;
#[cfg(test)]
mod tests_dnd_grouped;
#[cfg(test)]
mod tests_dnd_lane_order;
#[cfg(test)]
mod tests_dnd_motion;
#[cfg(test)]
mod tests_inline_and_overflow;
#[cfg(test)]
mod tests_inline_and_popovers;
#[cfg(test)]
mod tests_kanban_and_richtext;
#[cfg(test)]
mod tests_scalar_edgeless_calendar;
#[cfg(test)]
mod tests_view_state_layout_reuse;

pub(crate) use dnd::DatabaseDropSettle;
pub(crate) use dnd_table::TableHoverState;
pub(crate) use inline::DatabaseInlineSession;

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{
        self, CalendarDragState, ColumnResizePreview, DatabaseAuthoringHitKind,
        ProgressScrubPreview,
    },
};
use blocksuite_playground_doc::read::{BlockContent, DatabaseData};
use ui::{Context, MouseButton, MouseMoveEvent, Window};

use crate::PlaygroundView;

/// Active pointer drag inside a writable desktop `affine:database` block.
#[derive(Clone, Debug)]
pub(crate) enum DatabaseDragState {
    ColumnResize {
        block_id: String,
        column_id: String,
        start_x: f32,
        start_width: f32,
    },
    ProgressScrub {
        block_id: String,
        row_id: String,
        column_id: String,
        bar_x: f32,
        bar_w: f32,
        scrolls_x: bool,
    },
    CalendarReschedule {
        block_id: String,
        row_id: String,
        origin_day: i64,
        target_day: i64,
        span_days: i64,
        source_chip_rect: FlowRect,
        grab_offset_x: f32,
        grab_offset_y: f32,
        pointer_screen: (f32, f32),
        start_screen: (f32, f32),
        event_title: String,
        promoted: bool,
    },
    KanbanMoveCard {
        block_id: String,
        row_id: String,
        column_id: String,
        origin_bucket_key: String,
        target_bucket_key: String,
        target_seed: Option<blocksuite_playground_doc::schema::DatabaseCellSpec>,
        target_before_row_id: Option<String>,
        drop_line_local: Option<(f32, f32, f32)>,
        source_card_rect: FlowRect,
        grab_offset_x: f32,
        grab_offset_y: f32,
        pointer_screen: (f32, f32),
        card_title: String,
        card_tags: Vec<String>,
        start_x: f32,
        start_y: f32,
        promoted: bool,
        pending_click: Option<(database::DatabaseAuthoringHit, f32)>,
    },
    TableRowReorder {
        block_id: String,
        row_id: String,
        origin_bucket_key: Option<String>,
        target_bucket_key: Option<String>,
        target_before_row_id: Option<String>,
        drop_line_local: Option<(f32, f32, f32)>,
        source_row_rect: FlowRect,
        grab_offset_x: f32,
        grab_offset_y: f32,
        pointer_screen: (f32, f32),
        row_title: String,
        start_y: f32,
        promoted: bool,
    },
    TableColumnReorder {
        block_id: String,
        column_id: String,
        origin_col_index: usize,
        target_col_index: usize,
        drop_line_local: Option<(f32, f32, f32)>,
        source_header_rect: FlowRect,
        grab_offset_x: f32,
        grab_offset_y: f32,
        pointer_screen: (f32, f32),
        col_name: String,
        start_x: f32,
        promoted: bool,
        pending_click: Option<(database::DatabaseAuthoringHit, f32)>,
    },
}

impl PlaygroundView {
    /// Unified read-only gate for all `affine:database` write and authoring controls:
    /// true when either database-level readonly (mobile Stage-1) or Page-level readonly is active.
    pub(crate) fn is_database_write_readonly(&self) -> bool {
        self.database_readonly
            || self.flow.database_state.mobile_readonly
            || (self.mode == crate::PlaygroundMode::Page && self.page_readonly)
    }

    /// Dismiss open database popovers and drag previews on every database block except `keep_block`.
    pub(crate) fn dismiss_all_database_authoring(
        &mut self,
        keep_block: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        let ids: Vec<String> = self
            .flow
            .database_state
            .ui_states
            .keys()
            .filter(|id| keep_block != Some(id.as_str()))
            .cloned()
            .collect();
        for id in ids {
            let st = self.flow.database_state.state_for(&id);
            let a = &st.authoring;
            if st.more_views_open
                || a.column_menu.is_some()
                || a.active_cell.is_some()
                || a.toolbar_panel.is_some()
                || a.calendar_drag.is_some()
                || a.kanban_drag.is_some()
                || a.column_resize.is_some()
                || a.progress_preview.is_some()
            {
                let _ = self.flow.database_state.close_more_views(&id);
                let auth = self.flow.database_state.authoring_mut(&id);
                auth.dismiss_popovers();
                auth.calendar_drag = None;
                auth.kanban_drag = None;
                auth.column_resize = None;
                auth.progress_preview = None;
                changed = true;
            }
        }
        if keep_block.is_none() {
            changed |= self.database_drag.take().is_some();
            changed |= self.database_settle.take().is_some();
            changed |= self.database_hover_table.take().is_some();
        }
        if let Some(session) = self
            .database_input
            .take_if(|d| keep_block != Some(d.target.block_id()))
        {
            // The layout of the session's block can show the preedit of the session.
            self.flow
                .database_state
                .mark_dirty(session.target.block_id());
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    pub(super) fn database_snapshot_data(&self, block_id: &str) -> Option<DatabaseData> {
        let snap = self.snapshot.as_ref()?;
        match &snap.block(block_id)?.content {
            BlockContent::Database(db) => Some(db.clone()),
            _ => None,
        }
    }

    fn database_block_local_coords(
        &self,
        block_id: &str,
        pos_x: f32,
        pos_y: f32,
        window: &Window,
    ) -> Option<(f32, f32)> {
        let layout = self.flow_layout()?;
        let geometry = self.current_page_geometry(f32::from(window.viewport_size().width));
        let world_x = pos_x - geometry.column_x;
        let world_y = pos_y - crate::TOPBAR_HEIGHT + self.scroll_y;
        let block = layout.block(block_id)?;
        let r = block.rect();
        Some((world_x - r.x, world_y - r.y))
    }

    pub(super) fn sync_after_database_mutation(
        &mut self,
        before_sv: Option<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(sv) = before_sv
            && let Some(page_id) = self.page_id.clone()
            && let Some(page) = self.page()
            && let Ok(diff) = page.encode_diff_v1(&sv)
            && !diff.is_empty()
        {
            self.send_page_update(&page_id, diff);
        }
        self.refresh_document();
        cx.notify();
    }

    /// Dispatch a desktop writable click `(local_x, local_y)` against `block_id`'s authoring hit
    /// targets. Returns `true` when an authoring control consumed the click.
    pub(crate) fn try_click_database_authoring(
        &mut self,
        block_id: &str,
        local_x: f32,
        local_y: f32,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_database_write_readonly() {
            return false;
        }
        let hits = self.flow.database_authoring_hits(block_id);
        if hits.is_empty() {
            return false;
        }
        let code_scroll = self
            .flow_layout()
            .and_then(|l| l.block(block_id).and_then(|b| b.body.code_scroll));
        let scroll_x = code_scroll.map_or(0.0, |cs| self.overlays.code_scroll_x_for(block_id, cs));
        let hit = hits
            .iter()
            .rev()
            .find(|h| {
                if matches!(
                    h.kind,
                    DatabaseAuthoringHitKind::CalendarDayDropTarget { .. }
                        | DatabaseAuthoringHitKind::KanbanLaneDropTarget { .. }
                        | DatabaseAuthoringHitKind::KanbanCardDragRegion { .. }
                ) && self.database_drag.is_none()
                {
                    return false;
                }
                if h.scrolls_x
                    && let Some(cs) = code_scroll
                    && !cs.area.contains(local_x, local_y)
                {
                    return false;
                }
                let test_x = if h.scrolls_x {
                    local_x + scroll_x
                } else {
                    local_x
                };
                h.rect.contains(test_x, local_y)
            })
            .cloned();

        let (pos_x, pos_y) = window
            .as_deref()
            .and_then(|w| {
                self.database_local_rect_to_screen(
                    block_id,
                    FlowRect::new(local_x, local_y, 1.0, 1.0),
                    false,
                    w,
                )
            })
            .map_or((local_x, local_y), |r| (r.x, r.y));

        // Left-edge Table row drag handle takes priority over EditCell so dragging rows never
        // accidentally focuses an inline text editor.
        if self.database_drag.is_none()
            && self.maybe_start_table_row_drag(block_id, local_x, local_y, pos_x, pos_y)
        {
            let _ = self.flow.database_state.close_more_views(block_id);
            if let Some(w) = window {
                self.editor_focus.focus(w, cx);
            }
            cx.notify();
            return true;
        }

        let Some(hit) = hit else {
            let click_x = local_x + scroll_x;
            self.maybe_arm_kanban_card_drag(
                block_id, local_x, local_y, click_x, pos_x, pos_y, None,
            );
            let st = self.flow.database_state.state_for(block_id);
            let dismissed_calendar_inline = st
                .authoring
                .active_cell
                .as_ref()
                .is_some_and(|ed| ed.calendar_day_index.is_some());
            if st.authoring.column_menu.is_some()
                || st.authoring.active_cell.is_some()
                || st.authoring.toolbar_panel.is_some()
            {
                self.flow
                    .database_state
                    .authoring_mut(block_id)
                    .dismiss_popovers();
                self.sync_database_authoring_input(window, cx);
                cx.notify();
                if dismissed_calendar_inline {
                    return true;
                }
            }
            return false;
        };

        let _ = self.flow.database_state.close_more_views(block_id);

        let click_x = if hit.scrolls_x {
            local_x + scroll_x
        } else {
            local_x
        };

        // Start interactive drags directly on pointer down (zero CRDT writes until pointer up).
        match &hit.kind {
            DatabaseAuthoringHitKind::ResizeColumnHandle {
                column_id,
                current_width_px,
            } => {
                self.database_drag = Some(DatabaseDragState::ColumnResize {
                    block_id: block_id.to_string(),
                    column_id: column_id.clone(),
                    start_x: click_x,
                    start_width: *current_width_px as f32,
                });
                self.flow
                    .database_state
                    .authoring_mut(block_id)
                    .column_resize = Some(ColumnResizePreview {
                    column_id: column_id.clone(),
                    preview_width_px: *current_width_px,
                });
                if let Some(w) = window {
                    self.editor_focus.focus(w, cx);
                }
                cx.notify();
                return true;
            }
            DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, day_index } => {
                let (span_days, event_title) = self
                    .database_snapshot_data(block_id)
                    .map(|db| {
                        let active_view = self
                            .flow
                            .database_state
                            .state_for(block_id)
                            .active_view_id
                            .clone();
                        let span =
                            dnd::calendar_event_span_days(&db, active_view.as_deref(), row_id);
                        let title = db
                            .rows
                            .iter()
                            .find(|r| r.row_id == *row_id)
                            .map(|r| {
                                blocksuite_editor::database::resolve_rich_text_plain(
                                    &r.title,
                                    &self.page_titles,
                                )
                            })
                            .filter(|t| !t.trim().is_empty())
                            .unwrap_or_else(|| "Event".to_string());
                        (span, title)
                    })
                    .unwrap_or_else(|| (1, "Event".to_string()));
                self.database_drag = Some(DatabaseDragState::CalendarReschedule {
                    block_id: block_id.to_string(),
                    row_id: row_id.clone(),
                    origin_day: *day_index,
                    target_day: *day_index,
                    span_days,
                    source_chip_rect: hit.rect,
                    grab_offset_x: (local_x - hit.rect.x).clamp(0.0, hit.rect.w),
                    grab_offset_y: (local_y - hit.rect.y).clamp(0.0, hit.rect.h),
                    pointer_screen: (pos_x, pos_y),
                    start_screen: (pos_x, pos_y),
                    event_title,
                    promoted: false,
                });
                if let Some(w) = window {
                    self.editor_focus.focus(w, cx);
                }
                cx.notify();
                return true;
            }
            DatabaseAuthoringHitKind::CalendarDayDropTarget { .. } => {
                if self.database_drag.is_none() {
                    return false;
                }
            }
            DatabaseAuthoringHitKind::SetProgress { row_id, column_id } => {
                let value = database::progress_from_bar_x(click_x, hit.rect.x, hit.rect.w);
                self.database_drag = Some(DatabaseDragState::ProgressScrub {
                    block_id: block_id.to_string(),
                    row_id: row_id.clone(),
                    column_id: column_id.clone(),
                    bar_x: hit.rect.x,
                    bar_w: hit.rect.w,
                    scrolls_x: hit.scrolls_x,
                });
                self.flow
                    .database_state
                    .authoring_mut(block_id)
                    .progress_preview = Some(ProgressScrubPreview {
                    row_id: row_id.clone(),
                    column_id: column_id.clone(),
                    value,
                });
                if let Some(w) = window {
                    self.editor_focus.focus(w, cx);
                }
                cx.notify();
                return true;
            }
            DatabaseAuthoringHitKind::EditCell { .. } if self.database_drag.is_none() => {
                self.maybe_arm_kanban_card_drag(
                    block_id,
                    local_x,
                    local_y,
                    click_x,
                    pos_x,
                    pos_y,
                    Some((hit.clone(), click_x)),
                );
                if self.database_drag.is_some() {
                    if let Some(w) = window {
                        self.editor_focus.focus(w, cx);
                    }
                    cx.notify();
                    return true;
                }
            }
            DatabaseAuthoringHitKind::OpenColumnMenu { column_id }
                if self.database_drag.is_none() =>
            {
                self.maybe_arm_table_column_drag(
                    block_id,
                    column_id,
                    hit.rect,
                    click_x,
                    local_y,
                    pos_x,
                    pos_y,
                    Some((hit.clone(), click_x)),
                );
                if self.database_drag.is_some() {
                    if let Some(w) = window {
                        self.editor_focus.focus(w, cx);
                    }
                    cx.notify();
                    return true;
                }
            }
            _ => {}
        }

        self.dispatch_database_authoring_hit(block_id, &hit, click_x, window, cx)
    }

    pub(super) fn dispatch_database_authoring_hit(
        &mut self,
        block_id: &str,
        hit: &database::DatabaseAuthoringHit,
        click_x: f32,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(db_data) = self.database_snapshot_data(block_id) else {
            return false;
        };
        let keep_capturing = matches!(
            hit.kind,
            DatabaseAuthoringHitKind::KanbanAddRowInGroup { .. }
                | DatabaseAuthoringHitKind::CalendarAddRowOnDay { .. }
        );
        let before_sel = keep_capturing.then(|| self.selection_snapshot()).flatten();
        let now_ms = self.now_ms(cx) as u64;
        let offset_at = self.utc_offset_resolver();
        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
        let outcome = {
            let Some(page) = self
                .page_id
                .as_deref()
                .and_then(|id| self.state.workspace.page_mut(id))
            else {
                return false;
            };
            let _ = page.stop_capturing();
            let res = database::handle_authoring_hit(
                page,
                &mut self.flow.database_state,
                block_id,
                &db_data,
                &hit,
                click_x,
                &offset_at,
                now_ms,
            );
            if keep_capturing {
                if let (Ok(r), Some(before)) = (&res, before_sel)
                    && r.doc_mutated
                {
                    let _ = page.set_undo_selection_snapshot(before);
                }
            } else {
                let _ = page.stop_capturing();
            }
            res
        };
        match outcome {
            Ok(res) if res.handled => {
                let mut window = window;
                if let Some(w) = window.as_deref_mut() {
                    self.editor_focus.focus(w, cx);
                }
                if res.doc_mutated {
                    self.sync_after_database_mutation(before_sv, cx);
                } else {
                    cx.notify();
                }
                self.sync_database_authoring_input(window, cx);
                true
            }
            _ => false,
        }
    }

    /// Continue an active database column resize, progress scrub, or calendar reschedule drag,
    /// or update desktop Calendar day-cell hover (`+` button visibility) when idle.
    pub(crate) fn database_authoring_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_database_write_readonly() {
            self.database_drag = None;
            return false;
        }
        let pos_x = f32::from(event.position.x);
        let pos_y = f32::from(event.position.y);
        let Some(drag) = self.database_drag.clone() else {
            self.update_calendar_hover(pos_x, pos_y, window, cx);
            self.update_table_hover(pos_x, pos_y, window, cx);
            return false;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            return self.database_authoring_mouse_up(window, cx);
        }
        match drag {
            DatabaseDragState::ColumnResize {
                block_id,
                column_id,
                start_x,
                start_width,
            } => {
                let Some((local_x, _)) =
                    self.database_block_local_coords(&block_id, pos_x, pos_y, window)
                else {
                    return true;
                };
                let scroll_x = self
                    .flow_layout()
                    .and_then(|l| l.block(&block_id).and_then(|b| b.body.code_scroll))
                    .map_or(0.0, |cs| self.overlays.code_scroll_x_for(&block_id, cs));
                let cur_x = local_x + scroll_x;
                let next_w = (start_width + (cur_x - start_x)).max(65.0).round() as i32;
                self.flow
                    .database_state
                    .authoring_mut(&block_id)
                    .column_resize = Some(ColumnResizePreview {
                    column_id,
                    preview_width_px: next_w,
                });
                cx.notify();
                true
            }
            DatabaseDragState::ProgressScrub {
                block_id,
                row_id,
                column_id,
                bar_x,
                bar_w,
                scrolls_x,
            } => {
                let Some((local_x, _)) =
                    self.database_block_local_coords(&block_id, pos_x, pos_y, window)
                else {
                    return true;
                };
                let scroll_x = if scrolls_x {
                    self.flow_layout()
                        .and_then(|l| l.block(&block_id).and_then(|b| b.body.code_scroll))
                        .map_or(0.0, |cs| self.overlays.code_scroll_x_for(&block_id, cs))
                } else {
                    0.0
                };
                let value = database::progress_from_bar_x(local_x + scroll_x, bar_x, bar_w);
                self.flow
                    .database_state
                    .authoring_mut(&block_id)
                    .progress_preview = Some(ProgressScrubPreview {
                    row_id,
                    column_id,
                    value,
                });
                cx.notify();
                true
            }
            DatabaseDragState::CalendarReschedule {
                block_id,
                row_id,
                origin_day,
                target_day,
                span_days,
                source_chip_rect,
                grab_offset_x,
                grab_offset_y,
                start_screen,
                event_title,
                promoted,
                ..
            } => {
                if !promoted && (pos_x - start_screen.0).hypot(pos_y - start_screen.1) < 4.0 {
                    self.database_drag = Some(DatabaseDragState::CalendarReschedule {
                        block_id,
                        row_id,
                        origin_day,
                        target_day,
                        span_days,
                        source_chip_rect,
                        grab_offset_x,
                        grab_offset_y,
                        pointer_screen: (pos_x, pos_y),
                        start_screen,
                        event_title,
                        promoted: false,
                    });
                    return false;
                }
                if !promoted {
                    self.finish_inline_targets(
                        crate::overlays::InlineTargetEnd::DiscardPreedit,
                        Some(window),
                        Some(cx),
                    );
                    self.flow
                        .database_state
                        .authoring_mut(&block_id)
                        .dismiss_popovers();
                }
                let Some((local_x, local_y)) =
                    self.database_block_local_coords(&block_id, pos_x, pos_y, window)
                else {
                    return true;
                };
                let hovered_day = self
                    .flow
                    .database_authoring_hits(&block_id)
                    .iter()
                    .find_map(|h| match h.kind {
                        DatabaseAuthoringHitKind::CalendarDayDropTarget { day_index }
                            if h.rect.contains(local_x, local_y) =>
                        {
                            Some(day_index)
                        }
                        _ => None,
                    });
                let next_day = hovered_day.unwrap_or(target_day);
                self.database_drag = Some(DatabaseDragState::CalendarReschedule {
                    block_id: block_id.clone(),
                    row_id: row_id.clone(),
                    origin_day,
                    target_day: next_day,
                    span_days,
                    source_chip_rect,
                    grab_offset_x,
                    grab_offset_y,
                    pointer_screen: (pos_x, pos_y),
                    start_screen,
                    event_title,
                    promoted: true,
                });
                if !promoted || next_day != target_day {
                    self.flow
                        .database_state
                        .authoring_mut(&block_id)
                        .calendar_drag = Some(CalendarDragState {
                        row_id,
                        origin_day,
                        target_day: next_day,
                    });
                }
                cx.notify();
                true
            }
            drag @ DatabaseDragState::KanbanMoveCard { .. } => {
                self.update_kanban_card_drag(drag, pos_x, pos_y, window, cx)
            }
            drag @ DatabaseDragState::TableRowReorder { .. } => {
                self.update_table_row_drag(drag, pos_x, pos_y, window, cx)
            }
            drag @ DatabaseDragState::TableColumnReorder { .. } => {
                self.update_table_column_drag(drag, pos_x, pos_y, window, cx)
            }
        }
    }

    /// Commit any active database drag on pointer release in a single CRDT undo step.
    pub(crate) fn database_authoring_mouse_up(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = self.database_drag.take() else {
            return false;
        };
        if self.is_database_write_readonly() {
            self.dismiss_all_database_authoring(None, cx);
            return false;
        }
        let now_ms = self.now_ms(cx) as u64;
        match drag {
            DatabaseDragState::ColumnResize {
                block_id,
                column_id,
                ..
            } => self.commit_column_resize_drag(block_id, column_id, now_ms, cx),
            DatabaseDragState::ProgressScrub { block_id, .. } => {
                self.commit_progress_scrub_drag(block_id, now_ms, cx)
            }
            drag @ DatabaseDragState::CalendarReschedule { .. } => {
                self.commit_calendar_reschedule_drag(drag, now_ms, window, cx)
            }
            drag @ DatabaseDragState::KanbanMoveCard { .. } => {
                self.commit_kanban_card_drag(drag, now_ms, window, cx)
            }
            drag @ DatabaseDragState::TableRowReorder { .. } => {
                self.commit_table_row_drag(drag, now_ms, cx)
            }
            drag @ DatabaseDragState::TableColumnReorder { .. } => {
                self.commit_table_column_drag(drag, now_ms, window, cx)
            }
        }
    }
}
