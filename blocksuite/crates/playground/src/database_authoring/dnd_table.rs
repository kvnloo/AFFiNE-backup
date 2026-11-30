//! Table row drag-to-reorder, column header drag-to-reorder, and row/resize hover tracking
//! for `affine:database` Table views.

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{self, DatabaseAuthoringHitKind, DatabaseHitKind},
};
use blocksuite_playground_doc::session::DatabaseRowGroupUpdate;
use ui::{Context, Window};

use crate::{PlaygroundView, TOPBAR_HEIGHT};

use super::DatabaseDragState;

/// Width of the left-gutter Table row drag handle pill (px), placed inside `LEFT_TOOL_BAR_WIDTH`
/// (`[row.x - 20.0, row.x - 2.0]`) so it never overlaps the Title cell or its text.
pub(crate) const TABLE_ROW_HANDLE_WIDTH_PX: f32 = 16.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TableHoverState {
    pub block_id: String,
    pub row_id: Option<String>,
    pub resize_column_id: Option<String>,
}

/// Collect ordered Table row bounding boxes `(row_id, rect)` from `EditCell` authoring hits.
/// Keeps distinct rendered row bands separate (e.g. a `multi-select` row shown in two groups).
pub(crate) fn collect_table_row_rects(
    hits: &[database::DatabaseAuthoringHit],
) -> Vec<(String, FlowRect)> {
    if !hits
        .iter()
        .any(|h| matches!(h.kind, DatabaseAuthoringHitKind::OpenColumnMenu { .. }))
    {
        return Vec::new();
    }
    let mut rows: Vec<(String, FlowRect)> = Vec::new();
    for h in hits {
        if let DatabaseAuthoringHitKind::EditCell { row_id, .. } = &h.kind {
            if let Some((_, existing)) = rows
                .iter_mut()
                .find(|(id, r)| id == row_id && (r.y - h.rect.y).abs() < 2.0)
            {
                let left = existing.x.min(h.rect.x);
                let top = existing.y.min(h.rect.y);
                let right = existing.right().max(h.rect.right());
                let bottom = existing.bottom().max(h.rect.bottom());
                *existing = FlowRect::new(left, top, right - left, bottom - top);
            } else {
                rows.push((row_id.clone(), h.rect));
            }
        }
    }
    rows.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
    rows
}

fn table_group_headers(hits: &[database::DatabaseHitTarget]) -> Vec<(String, FlowRect)> {
    let mut groups: Vec<(String, FlowRect)> = hits
        .iter()
        .filter_map(|h| match &h.kind {
            DatabaseHitKind::ToggleGroup { group_key } => Some((group_key.clone(), h.rect)),
            _ => None,
        })
        .collect();
    groups.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
    groups
}

fn bucket_for_table_y(groups: &[(String, FlowRect)], y: f32) -> Option<String> {
    if groups.is_empty() {
        return None;
    }
    groups
        .iter()
        .rfind(|(_, r)| y >= r.y)
        .or_else(|| groups.first())
        .map(|(k, _)| k.clone())
}

/// Collect ordered Table column header boxes `(column_id, rect)` from `OpenColumnMenu` hits.
pub(crate) fn collect_table_column_rects(
    hits: &[database::DatabaseAuthoringHit],
) -> Vec<(String, FlowRect)> {
    let mut cols: Vec<(String, FlowRect)> = hits
        .iter()
        .filter_map(|h| match &h.kind {
            DatabaseAuthoringHitKind::OpenColumnMenu { column_id } => {
                Some((column_id.clone(), h.rect))
            }
            _ => None,
        })
        .collect();
    cols.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));
    cols
}

impl PlaygroundView {
    /// Start a row drag when `(local_x, local_y)` lands on a row's grip. The grip sits in the
    /// fixed left gutter of the grid, so `local_x` is unscrolled block-local x.
    pub(super) fn maybe_start_table_row_drag(
        &mut self,
        block_id: &str,
        local_x: f32,
        local_y: f32,
        pos_x: f32,
        pos_y: f32,
    ) -> bool {
        let hits = self.flow.database_authoring_hits(block_id);
        let rows = collect_table_row_rects(&hits);
        let Some((row_id, row_rect)) = rows.into_iter().find(|(_, r)| {
            local_y >= r.y && local_y <= r.bottom() && local_x >= r.x - 20.0 && local_x <= r.x - 2.0
        }) else {
            return false;
        };
        let groups = table_group_headers(self.flow.database_hits(block_id));
        let origin_bucket_key = bucket_for_table_y(&groups, row_rect.y + 1.0);
        let row_title = self
            .database_snapshot_data(block_id)
            .and_then(|db| {
                db.rows.iter().find(|r| r.row_id == row_id).map(|r| {
                    blocksuite_editor::database::resolve_rich_text_plain(
                        &r.title,
                        &self.page_titles,
                    )
                })
            })
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "Untitled row".to_string());
        self.database_drag = Some(DatabaseDragState::TableRowReorder {
            block_id: block_id.to_string(),
            row_id,
            origin_bucket_key: origin_bucket_key.clone(),
            target_bucket_key: origin_bucket_key,
            target_before_row_id: None,
            drop_line_local: None,
            source_row_rect: row_rect,
            grab_offset_x: (local_x - row_rect.x).clamp(-20.0, row_rect.w),
            grab_offset_y: (local_y - row_rect.y).clamp(0.0, row_rect.h),
            pointer_screen: (pos_x, pos_y),
            row_title,
            start_y: local_y,
            promoted: false,
        });
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn maybe_arm_table_column_drag(
        &mut self,
        block_id: &str,
        column_id: &str,
        header_rect: FlowRect,
        click_x: f32,
        local_y: f32,
        pos_x: f32,
        pos_y: f32,
        pending_click: Option<(database::DatabaseAuthoringHit, f32)>,
    ) {
        let hits = self.flow.database_authoring_hits(block_id);
        let cols = collect_table_column_rects(&hits);
        let Some(origin_idx) = cols.iter().position(|(id, _)| id == column_id) else {
            return;
        };
        let col_name = self
            .database_snapshot_data(block_id)
            .and_then(|db| {
                db.columns
                    .iter()
                    .find(|c| c.id == column_id)
                    .map(|c| c.name.clone())
            })
            .unwrap_or_else(|| column_id.to_string());
        self.database_drag = Some(DatabaseDragState::TableColumnReorder {
            block_id: block_id.to_string(),
            column_id: column_id.to_string(),
            origin_col_index: origin_idx,
            target_col_index: origin_idx,
            drop_line_local: None,
            source_header_rect: header_rect,
            grab_offset_x: (click_x - header_rect.x).clamp(0.0, header_rect.w),
            grab_offset_y: (local_y - header_rect.y).clamp(0.0, header_rect.h),
            pointer_screen: (pos_x, pos_y),
            col_name,
            start_x: click_x,
            promoted: false,
            pending_click,
        });
    }

    pub(super) fn update_table_row_drag(
        &mut self,
        drag: DatabaseDragState,
        pos_x: f32,
        pos_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let DatabaseDragState::TableRowReorder {
            block_id,
            row_id,
            origin_bucket_key,
            target_bucket_key: prev_target_bucket,
            target_before_row_id: prev_before,
            drop_line_local: prev_line,
            source_row_rect,
            grab_offset_x,
            grab_offset_y,
            row_title,
            start_y,
            promoted,
            ..
        } = drag
        else {
            return false;
        };
        if promoted {
            // A row moves vertically only: a pointer in the left gutter must not scroll the
            // grid back to its start.
            self.auto_scroll_database_drag(&block_id, pos_x, pos_y, false, window);
        }
        let Some((_, local_y)) = self.database_block_local_coords(&block_id, pos_x, pos_y, window)
        else {
            self.database_drag = Some(DatabaseDragState::TableRowReorder {
                block_id,
                row_id,
                origin_bucket_key,
                target_bucket_key: prev_target_bucket,
                target_before_row_id: prev_before,
                drop_line_local: prev_line,
                source_row_rect,
                grab_offset_x,
                grab_offset_y,
                pointer_screen: (pos_x, pos_y),
                row_title,
                start_y,
                promoted,
            });
            return promoted;
        };
        if !promoted {
            if (local_y - start_y).abs() < 4.0 {
                self.database_drag = Some(DatabaseDragState::TableRowReorder {
                    block_id,
                    row_id,
                    origin_bucket_key,
                    target_bucket_key: prev_target_bucket,
                    target_before_row_id: prev_before,
                    drop_line_local: prev_line,
                    source_row_rect,
                    grab_offset_x,
                    grab_offset_y,
                    pointer_screen: (pos_x, pos_y),
                    row_title,
                    start_y,
                    promoted: false,
                });
                return false;
            }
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
        let hits = self.flow.database_authoring_hits(&block_id);
        let all_rows = collect_table_row_rects(&hits);
        let groups = table_group_headers(self.flow.database_hits(&block_id));
        let next_bucket = bucket_for_table_y(&groups, local_y);
        let same_group = next_bucket == origin_bucket_key;
        let rows: Vec<(String, FlowRect)> = match &next_bucket {
            Some(bk) => all_rows
                .into_iter()
                .filter(|(_, r)| bucket_for_table_y(&groups, r.y + 1.0).as_ref() == Some(bk))
                .collect(),
            None => all_rows,
        };
        let insert_pos = rows
            .iter()
            .position(|(_, r)| (r.y + r.bottom()) * 0.5 > local_y);
        let (target_before_row_id, drop_line_local) = match insert_pos {
            Some(idx) => {
                let (ref rid, rect) = rows[idx];
                let prev_is_self = idx > 0 && rows[idx - 1].0 == row_id;
                if rid == &row_id || prev_is_self {
                    (
                        Some(row_id.clone()),
                        (!same_group).then_some((rect.x, rect.y - 1.0, rect.w)),
                    )
                } else {
                    (Some(rid.clone()), Some((rect.x, rect.y - 1.0, rect.w)))
                }
            }
            None => {
                let last_is_self = rows.last().is_some_and(|(id, _)| id == &row_id);
                if last_is_self {
                    (
                        Some(row_id.clone()),
                        (!same_group)
                            .then(|| rows.last().map(|(_, lr)| (lr.x, lr.bottom() - 1.0, lr.w)))
                            .flatten(),
                    )
                } else if let Some((_, last_r)) = rows.last() {
                    (None, Some((last_r.x, last_r.bottom() - 1.0, last_r.w)))
                } else if let Some((_, gr)) = next_bucket
                    .as_ref()
                    .and_then(|bk| groups.iter().find(|(k, _)| k == bk))
                {
                    (None, Some((gr.x, gr.bottom() - 1.0, gr.w)))
                } else {
                    (None, None)
                }
            }
        };
        self.database_drag = Some(DatabaseDragState::TableRowReorder {
            block_id,
            row_id,
            origin_bucket_key,
            target_bucket_key: next_bucket,
            target_before_row_id,
            drop_line_local,
            source_row_rect,
            grab_offset_x,
            grab_offset_y,
            pointer_screen: (pos_x, pos_y),
            row_title,
            start_y,
            promoted: true,
        });
        cx.notify();
        true
    }

    pub(super) fn update_table_column_drag(
        &mut self,
        drag: DatabaseDragState,
        pos_x: f32,
        pos_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let DatabaseDragState::TableColumnReorder {
            block_id,
            column_id,
            origin_col_index,
            target_col_index: prev_target_idx,
            drop_line_local: prev_line,
            source_header_rect,
            grab_offset_x,
            grab_offset_y,
            col_name,
            start_x,
            promoted,
            pending_click,
            ..
        } = drag
        else {
            return false;
        };
        if promoted {
            self.auto_scroll_database_drag(&block_id, pos_x, pos_y, true, window);
        }
        let Some((local_x, _)) = self.database_block_local_coords(&block_id, pos_x, pos_y, window)
        else {
            self.database_drag = Some(DatabaseDragState::TableColumnReorder {
                block_id,
                column_id,
                origin_col_index,
                target_col_index: prev_target_idx,
                drop_line_local: prev_line,
                source_header_rect,
                grab_offset_x,
                grab_offset_y,
                pointer_screen: (pos_x, pos_y),
                col_name,
                start_x,
                promoted,
                pending_click,
            });
            return promoted;
        };
        let scroll_x = self
            .flow_layout()
            .and_then(|l| l.block(&block_id).and_then(|b| b.body.code_scroll))
            .map_or(0.0, |cs| self.overlays.code_scroll_x_for(&block_id, cs));
        let cur_x = local_x + scroll_x;
        if !promoted {
            if (cur_x - start_x).abs() < 6.0 {
                self.database_drag = Some(DatabaseDragState::TableColumnReorder {
                    block_id,
                    column_id,
                    origin_col_index,
                    target_col_index: prev_target_idx,
                    drop_line_local: prev_line,
                    source_header_rect,
                    grab_offset_x,
                    grab_offset_y,
                    pointer_screen: (pos_x, pos_y),
                    col_name,
                    start_x,
                    promoted: false,
                    pending_click,
                });
                return false;
            }
            self.flow
                .database_state
                .authoring_mut(&block_id)
                .dismiss_popovers();
            self.sync_database_authoring_input(Some(window), cx);
        }
        let hits = self.flow.database_authoring_hits(&block_id);
        let cols = collect_table_column_rects(&hits);
        let rows = collect_table_row_rects(&hits);
        let table_top = cols.first().map_or(source_header_rect.y, |(_, r)| r.y);
        let table_bottom = rows
            .last()
            .map_or(source_header_rect.bottom(), |(_, r)| r.bottom());
        let table_h = (table_bottom - table_top).max(source_header_rect.h);

        let mut target_idx = cols.len().saturating_sub(1);
        let mut line_x = cols
            .last()
            .map_or(source_header_rect.right(), |(_, r)| r.right());
        for (i, (_, r)) in cols.iter().enumerate() {
            if cur_x < r.x + r.w * 0.5 {
                target_idx = i;
                line_x = r.x;
                break;
            }
        }
        let effective_idx = if target_idx > origin_col_index
            && cur_x >= cols[target_idx].1.x + cols[target_idx].1.w * 0.5
        {
            target_idx
        } else if target_idx > origin_col_index {
            target_idx.saturating_sub(1)
        } else {
            target_idx
        };
        let drop_line_local = if effective_idx == origin_col_index {
            None
        } else {
            Some((line_x - 1.0, table_top, table_h))
        };

        self.database_drag = Some(DatabaseDragState::TableColumnReorder {
            block_id,
            column_id,
            origin_col_index,
            target_col_index: effective_idx,
            drop_line_local,
            source_header_rect,
            grab_offset_x,
            grab_offset_y,
            pointer_screen: (pos_x, pos_y),
            col_name,
            start_x,
            promoted: true,
            pending_click: None,
        });
        cx.notify();
        true
    }

    pub(super) fn commit_table_row_drag(
        &mut self,
        drag: DatabaseDragState,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let DatabaseDragState::TableRowReorder {
            block_id,
            row_id,
            origin_bucket_key,
            target_bucket_key,
            target_before_row_id,
            promoted,
            ..
        } = drag
        else {
            return false;
        };
        if !promoted {
            return false;
        }
        let (before_sv, mutated) = if let (Some(orig_bk), Some(tgt_bk)) =
            (origin_bucket_key.as_deref(), target_bucket_key.as_deref())
        {
            self.commit_grouped_database_row_move(
                &block_id,
                &row_id,
                orig_bk,
                tgt_bk,
                target_before_row_id.as_deref(),
                now_ms,
            )
        } else {
            let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
            let ok = if let Ok(page) = self.page_mut() {
                let _ = page.stop_capturing();
                let res = page
                    .move_database_row(
                        &block_id,
                        &row_id,
                        target_before_row_id.as_deref(),
                        DatabaseRowGroupUpdate::None,
                        now_ms,
                    )
                    .ok()
                    .flatten()
                    .is_some();
                let _ = page.stop_capturing();
                res
            } else {
                false
            };
            (before_sv, ok)
        };
        if mutated {
            self.sync_after_database_mutation(before_sv, cx);
            return true;
        }
        cx.notify();
        true
    }

    pub(super) fn commit_table_column_drag(
        &mut self,
        drag: DatabaseDragState,
        now_ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let DatabaseDragState::TableColumnReorder {
            block_id,
            column_id,
            origin_col_index,
            target_col_index,
            promoted,
            pending_click,
            ..
        } = drag
        else {
            return false;
        };
        if !promoted {
            if let Some((hit, click_x)) = pending_click {
                return self.dispatch_database_authoring_hit(
                    &block_id,
                    &hit,
                    click_x,
                    Some(window),
                    cx,
                );
            }
            return false;
        }
        if target_col_index == origin_col_index {
            return false;
        }
        let Some(db_data) = self.database_snapshot_data(&block_id) else {
            return true;
        };
        let ui_state = self.flow.database_state.state_for(&block_id);
        let view_id = ui_state
            .active_view_id
            .clone()
            .or_else(|| db_data.views.first().map(|v| v.id.clone()));
        let Some(view_id) = view_id else {
            return true;
        };
        let Some(view) = db_data.views.iter().find(|v| v.id == view_id) else {
            return true;
        };
        let hits = self.flow.database_authoring_hits(&block_id);
        let cols = collect_table_column_rects(&hits);
        let target_visible_id = cols.get(target_col_index).map(|(id, _)| id.clone());
        let mut ordered_ids: Vec<String> = view.columns.iter().map(|c| c.id.clone()).collect();
        for schema_col in &db_data.columns {
            if !ordered_ids.contains(&schema_col.id) {
                ordered_ids.push(schema_col.id.clone());
            }
        }
        let ordered_target_index = target_visible_id
            .as_ref()
            .and_then(|tid| ordered_ids.iter().position(|id| id == tid))
            .unwrap_or(target_col_index);
        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
        let mutated = if let Ok(page) = self.page_mut() {
            let _ = page.stop_capturing();
            let ok = page
                .reorder_database_view_column(
                    &block_id,
                    &view_id,
                    &column_id,
                    ordered_target_index,
                    now_ms,
                )
                .ok()
                .flatten()
                .is_some();
            let _ = page.stop_capturing();
            ok
        } else {
            false
        };
        if mutated {
            self.sync_after_database_mutation(before_sv, cx);
            return true;
        }
        cx.notify();
        true
    }

    pub(super) fn update_table_hover(
        &mut self,
        pos_x: f32,
        pos_y: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let mut next_hover: Option<TableHoverState> = None;
        if pos_y >= TOPBAR_HEIGHT
            && let Some(layout) = self.flow_layout()
        {
            let geom = self.current_page_geometry(f32::from(window.viewport_size().width));
            let world_x = pos_x - geom.column_x;
            let world_y = pos_y - TOPBAR_HEIGHT + self.scroll_y;
            for block in &layout.blocks {
                let br = block.rect();
                if block.body.kind == crate::block_flow::FlowKind::Database
                    && world_y >= br.y
                    && world_y <= br.bottom()
                    && world_x >= br.x - 20.0
                    && world_x <= br.right()
                {
                    let lx = world_x - block.x;
                    let ly = world_y - block.y;
                    let scroll_x = block.body.code_scroll.map_or(0.0, |cs| {
                        self.overlays.code_scroll_x_for(&block.block_id, cs)
                    });
                    let sx = lx + scroll_x;
                    let hits = self.flow.database_authoring_hits(&block.block_id);
                    let resize_col = hits.iter().find_map(|h| match &h.kind {
                        DatabaseAuthoringHitKind::ResizeColumnHandle { column_id, .. }
                            if h.rect.contains(sx, ly) =>
                        {
                            Some(column_id.clone())
                        }
                        _ => None,
                    });
                    let row_id = collect_table_row_rects(&hits)
                        .into_iter()
                        .find(|(_, r)| {
                            // The grip gutter left of the row is fixed (unscrolled `lx`); the
                            // row itself scrolls (`sx`).
                            ly >= r.y && ly <= r.bottom() && lx >= r.x - 22.0 && sx <= r.right()
                        })
                        .map(|(id, _)| id);
                    if resize_col.is_some() || row_id.is_some() {
                        next_hover = Some(TableHoverState {
                            block_id: block.block_id.clone(),
                            row_id,
                            resize_column_id: resize_col,
                        });
                    }
                    break;
                }
            }
        }
        if self.database_hover_table != next_hover {
            self.database_hover_table = next_hover;
            cx.notify();
        }
    }
}
