//! Page tags in `meta.pages`, and journal binding, favorites, and folder placement in the
//! `db$docProperties` and `db$folders` workspace tables.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use affine_store::{
    sync::PushDocIntent,
    workspace_db::{DocPropertiesRow, FolderRow, WorkspaceDbTableName},
};

use crate::{
    ClientError, ClientResult, doc_sync::driver::is_non_empty_update, session::WorkspaceSession,
};

impl WorkspaceSession {
    /// Pushes a local `db$*` table delta through the per-document sync coordinator and stamps
    /// the drained directory updates with its watermark for SQLite WAL persistence.
    fn push_db_table_update(
        &mut self,
        table: WorkspaceDbTableName,
        diff: Vec<u8>,
        now_ms: i64,
    ) -> ClientResult<()> {
        if is_non_empty_update(&diff) {
            let wm = self.push_local_doc_update(
                table.local_doc_id(),
                diff,
                PushDocIntent::Update,
                now_ms,
            )?;
            self.drain_directory_updates_stamped(wm);
        }
        Ok(())
    }

    /// Set the tag set of `doc_id` in `meta.pages` and queue the root update for
    /// `SpaceSyncEngine` and SQLite WAL. Returns `false` when the tags are unchanged.
    pub fn set_document_tags(
        &mut self,
        doc_id: &str,
        tags: &[String],
        now_ms: i64,
    ) -> ClientResult<bool> {
        let root_update = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .set_page_tags(doc_id, tags)
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        let Some(bytes) = root_update else {
            return Ok(false);
        };
        let push = self.push_local_doc_update(
            self.space_id.clone(),
            bytes,
            PushDocIntent::Update,
            now_ms,
        )?;
        self.drain_directory_updates_stamped(push);
        Ok(true)
    }

    /// Bind `doc_id` to a journal `date` in `db$docProperties` while preserving any existing
    /// properties on that row, and queue the table update for `SpaceSyncEngine` and SQLite WAL.
    pub fn set_doc_journal_date<'a>(
        &mut self,
        doc_id: &str,
        date: impl Into<Option<&'a str>>,
        now_ms: i64,
    ) -> ClientResult<()> {
        self.set_doc_property(doc_id, "journal", date.into().map(Value::from), now_ms)?;
        Ok(())
    }

    fn set_doc_property(
        &mut self,
        doc_id: &str,
        field: &str,
        value: Option<Value>,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let table = WorkspaceDbTableName::DocProperties;
        let diff = {
            let mut dir = self.directory.lock_directory();
            let db = dir.db_mut();
            if db
                .db_table(table)
                .and_then(|t| t.get_raw_row(doc_id))
                .as_ref()
                .and_then(|row| row.get(field))
                == value.as_ref()
            {
                return Ok(false);
            }
            match db.patch_db_row_fields(table, doc_id, &[(field, value.clone())])? {
                Some(diff) => diff,
                None => match value {
                    Some(value) => db.upsert_db_row(
                        table,
                        &json!({"id": doc_id, "primaryMode": "page", (field): value}),
                    )?,
                    None => return Ok(false),
                },
            }
        };
        self.push_db_table_update(table, diff, now_ms)?;
        Ok(true)
    }

    /// Upsert a folder placement row in `db$folders` and queue the table update for
    /// `SpaceSyncEngine` and SQLite WAL persistence.
    pub fn upsert_folder_row(&mut self, row: &FolderRow, now_ms: i64) -> ClientResult<()> {
        let diff = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .upsert_db_row(WorkspaceDbTableName::Folders, row)
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        self.push_db_table_update(WorkspaceDbTableName::Folders, diff, now_ms)
    }

    /// Persist a document's favorite flag in `db$docProperties` (`custom_fields["favorite"]`)
    /// while preserving all existing properties on that row, and queue for sync/WAL.
    pub fn set_doc_favorite(
        &mut self,
        doc_id: &str,
        favorite: bool,
        now_ms: i64,
    ) -> ClientResult<bool> {
        self.set_doc_property(
            doc_id,
            "favorite",
            favorite.then_some(Value::Bool(true)),
            now_ms,
        )
    }

    /// Read whether `doc_id` is marked favorite in `db$docProperties`.
    pub fn is_doc_favorite(&self, doc_id: &str) -> bool {
        let dir = self.directory.lock_directory();
        dir.db()
            .db_table(WorkspaceDbTableName::DocProperties)
            .and_then(|table| table.get_row::<DocPropertiesRow>(doc_id).ok().flatten())
            .and_then(|row| row.custom_fields.get("favorite").and_then(|v| v.as_bool()))
            .unwrap_or(false)
    }

    /// Soft-delete a single row from `db$folders` and queue the table update for sync/WAL.
    pub fn soft_delete_folder_row(&mut self, row_id: &str, now_ms: i64) -> ClientResult<bool> {
        let diff = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .soft_delete_db_row(WorkspaceDbTableName::Folders, row_id)
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        let Some(bytes) = diff else {
            return Ok(false);
        };
        self.push_db_table_update(WorkspaceDbTableName::Folders, bytes, now_ms)?;
        Ok(true)
    }

    /// Recursively soft-delete `folder_id` and every descendant folder and doc-placement row
    /// under it in `db$folders`, queueing all resulting CRDT deltas for sync and SQLite WAL.
    pub fn delete_folder_subtree(
        &mut self,
        folder_id: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<String>> {
        let all_rows: Vec<FolderRow> = {
            let dir = self.directory.lock_directory();
            dir.db()
                .db_table(WorkspaceDbTableName::Folders)
                .and_then(|table| table.list_rows::<FolderRow>().ok())
                .unwrap_or_default()
        };
        let target_ids = subtree_row_ids(&all_rows, folder_id);
        let mut deleted = Vec::with_capacity(target_ids.len());
        for row_id in target_ids {
            if self.soft_delete_folder_row(&row_id, now_ms)? {
                deleted.push(row_id);
            }
        }
        Ok(deleted)
    }
}

/// Returns, in table order, the IDs of `folder_id`, of every folder below it, and of every row
/// whose parent is one of those folders.
///
/// One pass indexes child folders by `parent_id`, and a walk from `folder_id` visits each folder
/// once, so cycles end and the cost is `O(N log N)` for any tree shape or row order.
fn subtree_row_ids(rows: &[FolderRow], folder_id: &str) -> Vec<String> {
    let mut child_folders: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for row in rows {
        if row.folder_type == "folder"
            && let Some(parent_id) = row.parent_id.as_deref()
        {
            child_folders
                .entry(parent_id)
                .or_default()
                .push(row.id.as_str());
        }
    }
    let mut folders = BTreeSet::from([folder_id]);
    let mut pending = vec![folder_id];
    while let Some(parent_id) = pending.pop() {
        for &child_id in child_folders.get(parent_id).into_iter().flatten() {
            if folders.insert(child_id) {
                pending.push(child_id);
            }
        }
    }
    rows.iter()
        .filter(|row| {
            folders.contains(row.id.as_str())
                || row
                    .parent_id
                    .as_deref()
                    .is_some_and(|parent_id| folders.contains(parent_id))
        })
        .map(|row| row.id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, parent_id: Option<&str>, folder_type: &str) -> FolderRow {
        FolderRow {
            id: id.into(),
            parent_id: parent_id.map(Into::into),
            data: if folder_type == "doc" { "doc-1" } else { id }.into(),
            folder_type: folder_type.into(),
            index: "a0".into(),
        }
    }

    #[test]
    fn subtree_row_ids_cover_cycles_orphans_repeated_placements_and_unknown_roots() {
        let cases: [(&str, Vec<FolderRow>, &str, &[&str]); 5] = [
            (
                "reverse-ordered chain",
                vec![
                    row("f3", Some("f2"), "folder"),
                    row("l3", Some("f3"), "doc"),
                    row("f2", Some("f1"), "folder"),
                    row("f1", None, "folder"),
                    row("other", None, "folder"),
                ],
                "f1",
                &["f3", "l3", "f2", "f1"],
            ),
            (
                "cycle",
                vec![
                    row("a", Some("b"), "folder"),
                    row("b", Some("a"), "folder"),
                    row("leaf", Some("b"), "doc"),
                ],
                "a",
                &["a", "b", "leaf"],
            ),
            (
                "orphan outside subtree",
                vec![
                    row("root", None, "folder"),
                    row("orphan", Some("missing"), "folder"),
                    row("orphan-leaf", Some("orphan"), "doc"),
                ],
                "root",
                &["root"],
            ),
            (
                "same doc placed in several folders",
                vec![
                    row("p", None, "folder"),
                    row("c1", Some("p"), "folder"),
                    row("c2", Some("p"), "folder"),
                    row("link-1", Some("c1"), "doc"),
                    row("link-2", Some("c2"), "doc"),
                    row("link-out", None, "doc"),
                    row("doc-child", Some("link-1"), "folder"),
                ],
                "p",
                &["p", "c1", "c2", "link-1", "link-2"],
            ),
            (
                "unknown start id",
                vec![
                    row("f1", None, "folder"),
                    row("stray", Some("ghost"), "doc"),
                ],
                "ghost",
                &["stray"],
            ),
        ];
        for (name, rows, start, expected) in cases {
            assert_eq!(subtree_row_ids(&rows, start), expected, "{name}");
        }
    }
}
