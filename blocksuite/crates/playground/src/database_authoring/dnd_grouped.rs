//! Grouped-view (`Kanban` & grouped `Table`) `manuallyCardSort` card/row commit and scalar drag
//! commit helpers (`ColumnResize`, `ProgressScrub`) for [`PlaygroundView`].

use blocksuite_editor::database;
use blocksuite_playground_doc::{
    read::{DatabaseData, DatabaseGroupBy},
    schema::DatabaseCellSpec,
    session::DatabaseRowGroupUpdate,
};
use ui::Context;

use crate::PlaygroundView;

impl PlaygroundView {
    pub(super) fn commit_grouped_database_row_move(
        &mut self,
        block_id: &str,
        row_id: &str,
        origin_bucket_key: &str,
        target_bucket_key: &str,
        target_before_row_id: Option<&str>,
        now_ms: u64,
    ) -> (Option<Vec<u8>>, bool) {
        let Some(db_data) = self.database_snapshot_data(block_id) else {
            return (None, false);
        };
        let Some((view_id, group_by, visible_buckets, full_buckets)) =
            self.resolve_grouped_buckets(block_id, &db_data)
        else {
            return (None, false);
        };
        let ordered_group_keys: Vec<String> = full_buckets.iter().map(|b| b.key.clone()).collect();
        let current_target_row_ids: Vec<String> = full_buckets
            .iter()
            .find(|b| b.key == target_bucket_key)
            .map(|b| b.rows.iter().map(|r| r.row_id.clone()).collect())
            .unwrap_or_default();
        let last_visible_other: Option<String> = visible_buckets
            .iter()
            .find(|b| b.key == target_bucket_key)
            .and_then(|b| {
                b.rows
                    .iter()
                    .rev()
                    .find(|r| r.row_id != row_id)
                    .map(|r| r.row_id.clone())
            });
        let next_target_row_ids: Vec<String> = if target_before_row_id == Some(row_id)
            && current_target_row_ids.iter().any(|id| id == row_id)
        {
            current_target_row_ids.clone()
        } else {
            let mut rem: Vec<String> = current_target_row_ids
                .iter()
                .filter(|id| id.as_str() != row_id)
                .cloned()
                .collect();
            match target_before_row_id {
                Some(tid) => {
                    if let Some(pos) = rem.iter().position(|id| id == tid) {
                        rem.insert(pos, row_id.to_string());
                    } else {
                        return (None, false);
                    }
                }
                None => match last_visible_other
                    .as_deref()
                    .and_then(|lv| rem.iter().position(|id| id == lv))
                {
                    Some(pos) => rem.insert(pos + 1, row_id.to_string()),
                    None => rem.push(row_id.to_string()),
                },
            }
            rem
        };
        let group_update = if target_bucket_key != origin_bucket_key {
            let is_multi_select = db_data
                .columns
                .iter()
                .find(|c| c.id == group_by.column_id)
                .is_some_and(|c| c.column_type == "multi-select");
            if is_multi_select {
                DatabaseRowGroupUpdate::MoveMultiSelect {
                    column_id: group_by.column_id.clone(),
                    remove: (origin_bucket_key != "Ungroups")
                        .then(|| origin_bucket_key.to_string()),
                    add: (target_bucket_key != "Ungroups").then(|| target_bucket_key.to_string()),
                }
            } else {
                let seed = if target_bucket_key == "Ungroups" {
                    Some(DatabaseCellSpec::Null)
                } else {
                    full_buckets
                        .iter()
                        .find(|b| b.key == target_bucket_key)
                        .and_then(|b| b.seed_value.clone())
                };
                match seed {
                    Some(value) => DatabaseRowGroupUpdate::SetCell {
                        column_id: group_by.column_id.clone(),
                        value,
                    },
                    None => DatabaseRowGroupUpdate::None,
                }
            }
        } else {
            DatabaseRowGroupUpdate::None
        };
        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
        let mutated = if let Ok(page) = self.page_mut() {
            let _ = page.stop_capturing();
            let ok = page
                .move_database_grouped_card(
                    block_id,
                    &view_id,
                    row_id,
                    &ordered_group_keys,
                    Some(origin_bucket_key),
                    target_bucket_key,
                    &current_target_row_ids,
                    &next_target_row_ids,
                    group_update,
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
        (before_sv, mutated)
    }

    #[allow(clippy::type_complexity)]
    fn resolve_grouped_buckets(
        &self,
        block_id: &str,
        db_data: &DatabaseData,
    ) -> Option<(
        String,
        DatabaseGroupBy,
        Vec<database::DatabaseGroupBucket>,
        Vec<database::DatabaseGroupBucket>,
    )> {
        let ui_state = self.flow.database_state.state_for(block_id);
        let view = ui_state
            .active_view_id
            .as_deref()
            .and_then(|id| db_data.views.iter().find(|v| v.id == id))
            .or_else(|| db_data.views.first())?;
        let offset_at = self.utc_offset_resolver();
        let (group_by, visible_buckets, full_buckets) = database::resolve_grouped_view_buckets(
            view,
            db_data,
            self.flow.database_state.clock_ms,
            &offset_at,
            &self.page_titles,
        )?;
        Some((view.id.clone(), group_by, visible_buckets, full_buckets))
    }

    pub(super) fn commit_column_resize_drag(
        &mut self,
        block_id: String,
        column_id: String,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let preview = self
            .flow
            .database_state
            .state_for(&block_id)
            .authoring
            .column_resize
            .map(|r| r.preview_width_px as f32);
        let Some(width_px) = preview else {
            return true;
        };
        let Some(db_data) = self.database_snapshot_data(&block_id) else {
            return true;
        };
        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
        let mutated = {
            let Some(page) = self
                .page_id
                .as_deref()
                .and_then(|id| self.state.workspace.page_mut(id))
            else {
                return true;
            };
            let _ = page.stop_capturing();
            let res = database::commit_column_resize(
                page,
                &mut self.flow.database_state,
                &block_id,
                &db_data,
                &column_id,
                width_px,
                now_ms,
            )
            .unwrap_or(false);
            let _ = page.stop_capturing();
            res
        };
        if mutated {
            self.sync_after_database_mutation(before_sv, cx);
        } else {
            cx.notify();
        }
        true
    }

    pub(super) fn commit_progress_scrub_drag(
        &mut self,
        block_id: String,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let preview = self
            .flow
            .database_state
            .authoring_mut(&block_id)
            .progress_preview
            .take();
        if let Some(p) = preview {
            let before_sv = self.page().and_then(|pg| pg.encode_state_vector_v1().ok());
            let mutated = if let Ok(page) = self.page_mut() {
                let _ = page.stop_capturing();
                let ok = page
                    .set_database_cell_value(
                        &block_id,
                        &p.row_id,
                        &p.column_id,
                        DatabaseCellSpec::Integer(p.value),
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
            } else {
                cx.notify();
            }
        }
        true
    }
}
