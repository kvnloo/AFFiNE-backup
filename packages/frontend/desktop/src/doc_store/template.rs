//! Document template body cloning and workspace root name helpers for [`DesktopDocStore`].

use std::collections::HashSet;

use affine_store::{
    directory::{CreateDocId, CreateDocRequest, DocId},
    workspace_db::{WorkspaceDb, WorkspaceDbTableName, WorkspaceRootDoc},
};
use blocksuite_playground_doc::{
    crdt_v1::new_doc_session,
    read::{BlockContent, PageSnapshot},
    session::PageDocSession,
    try_random_client_id,
};
use serde_json::Value as JsonValue;
use y_octo::{
    Any, DocOptions, DocSession, SessionConfig, SessionReadValue, SessionTxOrigin,
    SessionUndoConfig, SessionValue, TypeTarget, YTypeKind,
};

use super::{
    DesktopDocMeta, DesktopDocStore, DocHydrationState, LiveDocEntry, PageWidth,
    build_basic_doc_session, populate_note_and_surface_ids,
    properties::encode_property_mirror_update,
};

const TEMPLATE_FALLBACK_SUMMARY: &str = "Document created from template.";

const DOC_PROPERTIES: WorkspaceDbTableName = WorkspaceDbTableName::DocProperties;

fn collect_used_ids(snapshot: &PageSnapshot, used_ids: &mut HashSet<String>) {
    for root in snapshot.root.iter().chain(&snapshot.detached) {
        for node in root.walk() {
            used_ids.insert(node.id.clone());
            if let BlockContent::Surface { elements, .. } = &node.content {
                for element in elements {
                    used_ids.insert(element.id.clone());
                }
            }
        }
    }
}

/// Clone visible body blocks from `tpl_doc` into `session`, distinguishing a valid empty template
/// (`Ok(None)`) from a clone failure (`Err`).
pub(super) fn clone_template_body_checked(
    tpl_doc: &LiveDocEntry,
    session: &mut PageDocSession,
    next_seq: &mut u64,
    now_ms: u64,
) -> Result<Option<(Vec<u8>, Option<String>)>, String> {
    if !matches!(tpl_doc.hydration, DocHydrationState::Hydrated) {
        return Err("template document is not hydrated yet".to_owned());
    }
    let Some(tpl_session) = tpl_doc.try_session() else {
        return Err("template document is not loaded".to_owned());
    };
    let source_snap = tpl_session
        .read_verified_page_snapshot()
        .map_err(|err| format!("failed to read source template snapshot: {err}"))?;
    let Some(source_root) = source_snap.snapshot().root.as_ref() else {
        return Err("template document has no affine:page root block".to_owned());
    };
    if source_root.children.is_empty() {
        return Ok(None);
    }

    let target_snap = session
        .read_verified_page_snapshot()
        .map_err(|err| format!("failed to read target snapshot: {err}"))?;
    let mut used_ids: HashSet<String> = HashSet::with_capacity(
        source_snap.snapshot().block_count() + target_snap.snapshot().block_count(),
    );
    collect_used_ids(source_snap.snapshot(), &mut used_ids);
    collect_used_ids(target_snap.snapshot(), &mut used_ids);
    let nonce = try_random_client_id().unwrap_or(*next_seq);
    let mut seq = *next_seq;
    let mut fresh_id = || loop {
        seq += 1;
        let candidate = format!("tpl-{:x}-{seq}", nonce & 0xffff_ffff);
        if used_ids.insert(candidate.clone()) {
            return candidate;
        }
    };
    let cloned = session
        .clone_body_blocks_from_snapshots(
            tpl_session,
            Some(&source_snap),
            Some(&target_snap),
            &mut fresh_id,
            now_ms,
        )
        .map_err(|err| format!("failed to clone template body blocks: {err}"))?;
    *next_seq = seq;
    if cloned.is_none() {
        return Err("non-empty template body clone produced no commit".to_owned());
    }
    let diff = session
        .encode_diff_v1(target_snap.state_vector())
        .map_err(|err| format!("failed to encode cloned body diff: {err}"))?;
    let summary = first_nonempty_block_text(source_snap.snapshot());
    Ok(Some((diff, summary)))
}

/// Clone visible body blocks from `tpl_doc` into `session`, advancing `next_seq` for fresh block
/// IDs. Used by default page/journal creation paths.
pub(super) fn clone_template_body(
    tpl_doc: &LiveDocEntry,
    session: &mut PageDocSession,
    next_seq: &mut u64,
    now_ms: u64,
) -> Option<(Vec<u8>, Option<String>)> {
    clone_template_body_checked(tpl_doc, session, next_seq, now_ms)
        .ok()
        .flatten()
}

/// Collect transferable `db$docProperties` fields from `template_id`, stripping `id`,
/// `isTemplate`, `journal`, and `$$DELETED` (matching `0.27.5` `docs.ts:390-396`).
fn copied_template_properties(
    db: &WorkspaceDb,
    template_id: &str,
) -> (serde_json::Map<String, JsonValue>, Option<PageWidth>) {
    let mut copied = serde_json::Map::new();
    let Some(JsonValue::Object(raw)) = db
        .db_table(DOC_PROPERTIES)
        .and_then(|table| table.get_raw_row(template_id))
    else {
        return (copied, None);
    };
    for (key, value) in raw {
        if matches!(key.as_str(), "id" | "isTemplate" | "journal" | "$$DELETED") {
            continue;
        }
        copied.insert(key, value);
    }
    let page_width = copied
        .get("pageWidth")
        .and_then(JsonValue::as_str)
        .and_then(|wire| PageWidth::from_wire(Some(wire)));
    (copied, page_width)
}

fn merge_copied_properties(
    target: &mut serde_json::Map<String, JsonValue>,
    copied_props: &serde_json::Map<String, JsonValue>,
) -> bool {
    let mut changed = false;
    for (key, value) in copied_props {
        if key == "journal" && target.contains_key("journal") {
            continue;
        }
        if target.get(key) != Some(value) {
            target.insert(key.clone(), value.clone());
            changed = true;
        }
    }
    changed
}

fn write_root_page_updated_date(
    root: &WorkspaceRootDoc,
    page_id: &str,
    now_ms: i64,
) -> affine_client::ClientResult<Option<Vec<u8>>> {
    let Some(page) = root
        .get_page(page_id)
        .map_err(|err| affine_client::ClientError::Store(err.to_string()))?
    else {
        return Ok(None);
    };
    if page.updated_date_ms == Some((now_ms as f64) as i64) {
        return Ok(None);
    }
    let client_id =
        try_random_client_id().map_err(|err| affine_client::ClientError::Store(err.to_string()))?;
    let bytes = root
        .encode_update_v1()
        .map_err(|err| affine_client::ClientError::Store(err.to_string()))?;
    let mut scratch = WorkspaceDb::new(root.space_id(), "", client_id);
    scratch
        .apply_remote_root_update(&bytes)
        .map_err(|err| affine_client::ClientError::Store(err.to_string()))?;
    scratch
        .edit_page_meta(page_id, None, Some(now_ms))
        .map_err(|err| affine_client::ClientError::Store(err.to_string()))
}

impl DesktopDocStore {
    /// Resolve the default template ID for a new document or journal, aligning with `0.27.5`
    /// `journal.ts:62` (dedicated `journalTemplateId`, falling back to `pageTemplateId` when
    /// `enablePageTemplate` is enabled).
    pub(super) fn resolve_default_template_id(&self, is_journal: bool) -> Option<String> {
        let tpl_settings = self.template_settings();
        let is_live = |tpl_id: &String| self.docs.get(tpl_id).is_some_and(|e| !e.meta.trashed);
        if is_journal {
            match tpl_settings.journal_template_id.filter(|id| !id.is_empty()) {
                Some(journal_id) => Some(journal_id).filter(is_live),
                None if tpl_settings.enable_page_template => tpl_settings
                    .page_template_id
                    .filter(|id| !id.is_empty())
                    .filter(is_live),
                None => None,
            }
        } else if tpl_settings.enable_page_template {
            tpl_settings
                .page_template_id
                .filter(|id| !id.is_empty())
                .filter(is_live)
        } else {
            None
        }
    }

    /// Copy transferable `db$docProperties` from `template_id` onto `target_id`, preserving any
    /// already-set `journal` / `primaryMode` fields on `target_id` and never inheriting `id`,
    /// `isTemplate`, `journal`, or `$$DELETED`.
    pub(super) fn apply_copied_template_properties(
        &mut self,
        template_id: &str,
        target_id: &str,
        now_ms: i64,
    ) -> bool {
        let local_sv = self
            .directory
            .db()
            .db_table(DOC_PROPERTIES)
            .and_then(|table| table.encode_state_vector_v1().ok());
        let synced = self.with_session(now_ms, |ws_session| {
            let (row_changed, copied_page_width, diff, pending, mirror) = {
                let mut dir = ws_session.directory().lock_directory();
                let (copied_props, copied_page_width) =
                    copied_template_properties(dir.db(), template_id);
                if copied_props.is_empty() {
                    return Ok((false, None, None));
                }
                let mut merged = dir
                    .db()
                    .db_table(DOC_PROPERTIES)
                    .and_then(|table| table.get_raw_row(target_id))
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                let (row_changed, diff, pending) =
                    if merge_copied_properties(&mut merged, &copied_props) {
                        merged.insert("id".to_owned(), JsonValue::String(target_id.to_owned()));
                        let diff = dir
                            .db_mut()
                            .upsert_db_row(DOC_PROPERTIES, &JsonValue::Object(merged))?;
                        let pending = dir.db_mut().drain_pending_updates();
                        (true, diff, pending)
                    } else {
                        (false, Vec::new(), Vec::new())
                    };
                let mirror = dir
                    .db()
                    .db_table(DOC_PROPERTIES)
                    .and_then(|table| encode_property_mirror_update(table, local_sv.as_deref()));
                (row_changed, copied_page_width, diff, pending, mirror)
            };
            if !diff.is_empty() && diff != [0, 0] {
                let table_doc_id = DOC_PROPERTIES.local_doc_id();
                let _ = ws_session.queue_doc_update(&table_doc_id, diff, now_ms);
            }
            if !pending.is_empty() {
                ws_session.enqueue_pending_persist_updates(pending);
            }
            Ok((row_changed, copied_page_width, mirror))
        });
        let (row_changed, copied_page_width, persisted) = match synced {
            Some(Ok((changed, page_width, Some(bytes)))) => {
                let _ = self
                    .directory
                    .db_mut()
                    .load_db_table(DOC_PROPERTIES, &bytes);
                (changed, page_width, true)
            }
            Some(Ok((changed, page_width, None))) => (changed, page_width, true),
            Some(Err(_)) => (false, None, false),
            None => {
                let (copied_props, copied_page_width) =
                    copied_template_properties(self.directory.db(), template_id);
                if copied_props.is_empty() {
                    return false;
                }
                let mut row = self
                    .directory
                    .db()
                    .db_table(DOC_PROPERTIES)
                    .and_then(|table| table.get_raw_row(target_id))
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                if merge_copied_properties(&mut row, &copied_props) {
                    row.insert("id".to_owned(), JsonValue::String(target_id.to_owned()));
                    let ok = self
                        .directory
                        .db_mut()
                        .upsert_db_row(DOC_PROPERTIES, &JsonValue::Object(row))
                        .is_ok();
                    (true, copied_page_width, ok)
                } else {
                    (false, copied_page_width, true)
                }
            }
        };
        if !persisted {
            return false;
        }
        if let Some(width) = copied_page_width
            && let Some(entry) = self.docs.get_mut(target_id)
        {
            entry.meta.page_width = Some(width);
        }
        row_changed
    }

    /// Create a fresh ordinary document by deep-cloning the body blocks and transferable
    /// `db$docProperties` of `template_id`.
    ///
    /// Performs body cloning and snapshot encoding in a single in-memory pass BEFORE mutating
    /// `WorkspaceSession` / `WorkspaceDirectory`, so a clone failure never leaves a half-baked
    /// document behind and a successful clone never duplicates work. The new document gets a fresh
    /// document ID and fresh block IDs, and never inherits `isTemplate` or `journal`.
    pub fn create_doc_from_template(&mut self, template_id: &str, now_ms: i64) -> Option<String> {
        let now_ms = self.doc_time_ms(now_ms);
        if self.is_readonly_sqlite()
            || !self
                .get_doc(template_id)
                .is_some_and(|entry| !entry.meta.trashed)
            || !self.ensure_doc_hydrated(template_id).ok()?
        {
            return None;
        }
        let (title, mode) = {
            let source = self.get_doc(template_id)?;
            let title = if source.meta.title.trim().is_empty() {
                "Untitled".to_owned()
            } else {
                source.meta.title.clone()
            };
            (title, source.meta.default_mode)
        };
        let client_id = try_random_client_id().ok()?;
        let id = loop {
            self.next_seq += 1;
            let candidate = format!("doc-tpl-{:x}-{}", client_id & 0xffff_ffff, self.next_seq);
            if candidate != template_id && !self.docs.contains_key(&candidate) {
                break candidate;
            }
        };
        let typed_id = DocId::new(id.clone()).ok()?;

        // Single-pass in-memory preparation: build the new page session, clone template body
        // blocks once, and encode the full CRDT update before touching WorkspaceSession/Directory.
        let (mut session, note_id, surface_id) =
            build_basic_doc_session(&id, &title, now_ms.max(0) as u64, client_id)?;
        let cloned_summary = {
            let tpl_entry = self.docs.get(template_id)?;
            match clone_template_body_checked(
                tpl_entry,
                &mut session,
                &mut self.next_seq,
                now_ms.max(0) as u64,
            ) {
                Ok(Some((_, summary))) => summary,
                Ok(None) => None,
                Err(_) => return None,
            }
        };
        let full_update = session.encode_update_v1().ok()?;
        let snapshot = session.read_page_snapshot_arc().ok()?;

        let local_sv = self
            .directory
            .db()
            .db_table(DOC_PROPERTIES)
            .and_then(|table| table.encode_state_vector_v1().ok());
        let connected = match self.with_session(now_ms, |ws_session| {
            let store_err =
                |err: &dyn std::fmt::Display| affine_client::ClientError::Store(err.to_string());
            let empty = PageDocSession::new(&id, client_id).map_err(|e| store_err(&e))?;
            ws_session.register_shell_page(typed_id.clone(), &title, mode, now_ms)?;
            ws_session.register_loaded_doc(id.clone(), empty);
            if !ws_session.merge_local_doc_update(&id, &full_update, now_ms)? {
                return Err(affine_client::ClientError::Store(
                    "failed to persist cloned template document".into(),
                ));
            }
            let (copied_page_width, diff, pending, mirror) = {
                let mut dir = ws_session.directory().lock_directory();
                let (mut copied_props, copied_page_width) =
                    copied_template_properties(dir.db(), template_id);
                if copied_props.is_empty() {
                    (copied_page_width, Vec::new(), Vec::new(), None)
                } else {
                    copied_props.insert("id".to_owned(), JsonValue::String(id.clone()));
                    let row_val = JsonValue::Object(copied_props);
                    let diff = dir.db_mut().upsert_db_row(DOC_PROPERTIES, &row_val)?;
                    let pending = dir.db_mut().drain_pending_updates();
                    let mirror = dir.db().db_table(DOC_PROPERTIES).and_then(|table| {
                        encode_property_mirror_update(table, local_sv.as_deref())
                    });
                    (copied_page_width, diff, pending, mirror)
                }
            };
            if !diff.is_empty() && diff != [0, 0] {
                let table_doc_id = DOC_PROPERTIES.local_doc_id();
                let _ = ws_session.queue_doc_update(&table_doc_id, diff, now_ms);
            }
            if !pending.is_empty() {
                ws_session.enqueue_pending_persist_updates(pending);
            }
            Ok((copied_page_width, mirror))
        }) {
            Some(Ok(result)) => {
                self.mark_writer_started(&id);
                Some(result)
            }
            Some(Err(_)) => return None,
            None => None,
        };
        if self
            .directory
            .create_live_doc(CreateDocRequest {
                id: CreateDocId::explicit(typed_id),
                title: title.clone(),
                mode,
                now_ms,
            })
            .is_err()
        {
            return None;
        }
        let copied_page_width = match connected {
            Some((page_width, Some(bytes))) => {
                let _ = self
                    .directory
                    .db_mut()
                    .load_db_table(DOC_PROPERTIES, &bytes);
                page_width
            }
            Some((page_width, None)) => page_width,
            None => {
                let (mut copied_props, page_width) =
                    copied_template_properties(self.directory.db(), template_id);
                if !copied_props.is_empty() {
                    copied_props.insert("id".to_owned(), JsonValue::String(id.clone()));
                    let _ = self
                        .directory
                        .db_mut()
                        .upsert_db_row(DOC_PROPERTIES, &JsonValue::Object(copied_props));
                }
                page_width
            }
        };
        let revision = session.revision();
        let updated_date_ms = self
            .directory
            .db()
            .root()
            .get_page(&id)
            .ok()
            .flatten()
            .and_then(|page| page.updated_date_ms);
        let mut entry = LiveDocEntry::loaded(
            DesktopDocMeta {
                id: id.clone(),
                title,
                summary: cloned_summary.unwrap_or_else(|| TEMPLATE_FALLBACK_SUMMARY.into()),
                default_mode: mode,
                page_width: copied_page_width,
                tags: Vec::new(),
                is_favorite: false,
                trashed: false,
                journal_date: None,
                updated_date_ms,
                updated_at_ms: now_ms,
                outgoing_refs: Vec::new(),
            },
            session,
            snapshot,
            DocHydrationState::Hydrated,
        );
        entry.note_id = note_id;
        entry.surface_id = surface_id;
        entry.revision = revision;
        let snap = entry.snapshot().clone();
        populate_note_and_surface_ids(&mut entry, &snap);
        let _ = super::mutations::sync_entry_links(&mut entry);
        self.docs.insert(id.clone(), entry);
        self.index_doc_links(&id);
        self.touch_meta();
        Some(id)
    }

    /// Returns `true` when `snapshot` has no authored body content (matching BlockSuite `doc.isEmpty`).
    pub fn is_snapshot_empty(snapshot: &PageSnapshot) -> bool {
        if !snapshot.detached.is_empty() {
            return false;
        }
        let Some(root) = snapshot.root.as_ref() else {
            return true;
        };
        for child in &root.children {
            match &child.content {
                BlockContent::Surface { element_count, .. } => {
                    if *element_count > 0 || !child.children.is_empty() {
                        return false;
                    }
                }
                BlockContent::Note { .. } => {
                    for note_child in &child.children {
                        match &note_child.content {
                            BlockContent::Paragraph { text, .. } => {
                                if !text.is_empty() || !note_child.children.is_empty() {
                                    return false;
                                }
                            }
                            _ => return false,
                        }
                    }
                }
                _ => return false,
            }
        }
        true
    }

    /// Returns `true` when `doc_id` exists and its authoritative snapshot has no authored content.
    pub fn is_doc_empty(&self, doc_id: &str) -> bool {
        let Some(entry) = self.get_doc(doc_id) else {
            return false;
        };
        let snapshot = entry
            .try_session()
            .and_then(|session| session.read_page_snapshot_arc().ok())
            .unwrap_or_else(|| entry.snapshot().clone());
        Self::is_snapshot_empty(&snapshot)
    }

    /// Apply `template_id` in place onto an existing empty document `target_id` without creating
    /// a new document ID (matching `0.27.5` `duplicateFromTemplate(templateId, doc.id)`).
    pub fn apply_template_to_empty_doc(
        &mut self,
        template_id: &str,
        target_id: &str,
        now_ms: i64,
    ) -> bool {
        let now_ms = self.doc_time_ms(now_ms);
        if self.is_readonly_sqlite()
            || template_id == target_id
            || !self
                .get_doc(template_id)
                .is_some_and(|entry| !entry.meta.trashed)
            || !self
                .get_doc(target_id)
                .is_some_and(|entry| !entry.meta.trashed)
            || !self.ensure_doc_hydrated(template_id).unwrap_or(false)
            || !self.ensure_doc_hydrated(target_id).unwrap_or(false)
        {
            return false;
        }
        let Some(snapshot) = self
            .get_doc(target_id)
            .and_then(|entry| entry.try_session())
            .and_then(|session| session.read_page_snapshot().ok())
        else {
            return false;
        };
        if !Self::is_snapshot_empty(&snapshot) {
            return false;
        }
        let tpl_title = self
            .get_doc(template_id)
            .map(|e| e.meta.title.clone())
            .unwrap_or_default();
        let mut target_entry = match self.docs.remove(target_id) {
            Some(entry) => entry,
            None => return false,
        };
        let cloned = {
            let Some(tpl_entry) = self.docs.get(template_id) else {
                self.docs.insert(target_id.to_owned(), target_entry);
                return false;
            };
            let Ok(target_session) = target_entry.ensure_session() else {
                self.docs.insert(target_id.to_owned(), target_entry);
                return false;
            };
            clone_template_body_checked(
                tpl_entry,
                target_session,
                &mut self.next_seq,
                now_ms.max(0) as u64,
            )
        };
        let Ok(cloned_opt) = cloned else {
            self.docs.insert(target_id.to_owned(), target_entry);
            return false;
        };
        let mut diff_bytes = Vec::new();
        if let Some((diff, summary)) = cloned_opt {
            diff_bytes = diff;
            if let Some(summary) = summary {
                target_entry.meta.summary = summary;
            }
        }
        let body_changed = !diff_bytes.is_empty();
        if let Some(session) = target_entry.try_session()
            && let Ok(snapshot) = session.read_page_snapshot_arc()
        {
            target_entry.set_snapshot(snapshot);
        }
        let _ = super::mutations::sync_entry_links(&mut target_entry);
        let current_title_empty = target_entry.meta.title.trim().is_empty()
            || target_entry
                .meta
                .title
                .trim()
                .eq_ignore_ascii_case("Untitled");
        let will_rename = current_title_empty
            && !tpl_title.trim().is_empty()
            && target_entry.meta.title.trim() != tpl_title.trim();
        target_entry.revision += 1;
        self.docs.insert(target_id.to_owned(), target_entry);
        self.index_doc_links(target_id);

        let local_root_sv = self.directory.db().root().encode_state_vector_v1().ok();
        let body_root_result = if body_changed {
            self.with_session(now_ms, |ws_session| {
                let _ = ws_session.merge_local_doc_update(target_id, &diff_bytes, now_ms)?;
                let dir = ws_session.directory().lock_directory();
                let root = dir.db().root();
                let page_dates = root
                    .get_page(target_id)
                    .ok()
                    .flatten()
                    .map(|p| (p.updated_date_ms, p.create_date_ms));
                let mirror = local_root_sv
                    .as_deref()
                    .and_then(|sv| root.encode_diff_v1(sv).ok())
                    .or_else(|| root.encode_update_v1().ok())
                    .filter(|bytes| !bytes.is_empty() && bytes != &[0, 0]);
                Ok((mirror, page_dates))
            })
        } else {
            None
        };
        let props_changed = self.apply_copied_template_properties(template_id, target_id, now_ms);
        let renamed = will_rename && self.rename_doc(target_id, &tpl_title, now_ms);
        if (body_changed || props_changed) && !renamed {
            let root_result = if !body_changed {
                self.with_session(now_ms, |ws_session| {
                    let mirror = ws_session.edit_workspace_root(now_ms, |root| {
                        write_root_page_updated_date(root, target_id, now_ms)
                    })?;
                    let dir = ws_session.directory().lock_directory();
                    let page_dates = dir
                        .db()
                        .root()
                        .get_page(target_id)
                        .ok()
                        .flatten()
                        .map(|p| (p.updated_date_ms, p.create_date_ms));
                    Ok((mirror, page_dates))
                })
            } else {
                body_root_result
            };
            match root_result {
                Some(Ok((mirror, page_dates))) => {
                    if let Some(bytes) = mirror {
                        let _ = self.directory.db_mut().apply_remote_root_update(&bytes);
                    }
                    if let Some((updated_date_ms, create_date_ms)) = page_dates
                        && let Some(entry) = self.docs.get_mut(target_id)
                    {
                        entry.meta.updated_date_ms = updated_date_ms;
                        entry.meta.updated_at_ms = updated_date_ms.unwrap_or(create_date_ms);
                    }
                }
                Some(Err(_)) => {}
                None => {
                    if let Some(entry) = self.docs.get_mut(target_id) {
                        entry.meta.updated_date_ms = Some(now_ms);
                        entry.meta.updated_at_ms = now_ms;
                    }
                    if self.directory.db().root().is_meta_initialized() {
                        let _ =
                            self.directory
                                .db_mut()
                                .edit_page_meta(target_id, None, Some(now_ms));
                    }
                }
            }
        }
        self.touch_meta();
        true
    }
}

fn first_nonempty_block_text(snapshot: &PageSnapshot) -> Option<String> {
    let root = snapshot.root.as_ref()?;
    for child in &root.children {
        if !child.is_page_visible_note() {
            continue;
        }
        for node in child.walk() {
            let text = match &node.content {
                BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                    text.plain.trim()
                }
                BlockContent::Callout { text, .. } => text.plain.trim(),
                BlockContent::Code { text, .. } => text.trim(),
                _ => "",
            };
            if !text.is_empty() {
                return Some(text.to_owned());
            }
        }
    }
    None
}

fn open_root_y_doc(root: &WorkspaceRootDoc, client_id: u64) -> Option<DocSession<()>> {
    let bytes = root.encode_update_v1().ok()?;
    let mut doc = new_doc_session(
        DocOptions::from_identity(client_id, root.space_id().to_owned()),
        SessionConfig {
            undo: SessionUndoConfig::Disabled,
        },
    );
    if !bytes.is_empty() && bytes != [0, 0] {
        doc.apply_update_v1(&bytes).ok()?;
    }
    Some(doc)
}

pub(crate) fn read_root_workspace_name(root: &WorkspaceRootDoc) -> Option<String> {
    read_root_workspace_profile(root).name
}

pub(crate) struct RootWorkspaceProfile {
    pub name: Option<String>,
    pub avatar: Option<String>,
}

pub(crate) fn read_root_workspace_profile(root: &WorkspaceRootDoc) -> RootWorkspaceProfile {
    RootWorkspaceProfile {
        name: root.name(),
        avatar: root.meta_string("avatar").filter(|key| {
            let digest = key.strip_suffix('=').unwrap_or(key);
            digest.len() == 43
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        }),
    }
}

pub(super) fn write_root_workspace_name(root: &WorkspaceRootDoc, name: &str) -> Option<Vec<u8>> {
    write_root_workspace_field(root, "name", name)
        .ok()
        .flatten()
}

pub(super) fn write_root_workspace_field(
    root: &WorkspaceRootDoc,
    key: &str,
    value: &str,
) -> anyhow::Result<Option<Vec<u8>>> {
    let client_id = try_random_client_id().map_err(|err| anyhow::anyhow!("{err}"))?;
    let mut doc = open_root_y_doc(root, client_id)
        .ok_or_else(|| anyhow::anyhow!("Cannot read the workspace root."))?;
    let before_sv = doc.encode_state_vector_v1()?;
    let meta_id = doc.ensure_root("meta", YTypeKind::Map)?;
    let meta_target = TypeTarget::from(meta_id);
    if matches!(
        doc.get_map_value(&meta_target, key)?,
        Some(SessionReadValue::Any(Any::String(ref current))) if current == value
    ) {
        return Ok(None);
    }
    doc.begin_tx(SessionTxOrigin::Untracked)?;
    doc.map_set(
        &meta_target,
        key.to_owned(),
        SessionValue::Any(Any::String(value.to_owned())),
    )?;
    doc.commit_tx()?;
    let diff = doc.encode_diff_v1(&before_sv)?;
    Ok((!diff.is_empty() && diff != [0, 0]).then_some(diff))
}

#[cfg(test)]
mod tests {
    use affine_store::directory::DocMode;
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
    };
    use y_octo::TypePath;

    use super::*;

    #[test]
    fn workspace_avatar_changes_only_the_root_avatar_and_removal_writes_an_empty_string() {
        let mut root = WorkspaceRootDoc::new("workspace-1", 7);
        root.initialize_meta().unwrap();
        let name = write_root_workspace_name(&root, "Design Lab").unwrap();
        root.apply_remote_update(&name).unwrap();
        let key = affine_store::blob::compute_blob_key(b"synthetic photo");
        for value in [key.as_str(), ""] {
            let delta = write_root_workspace_field(&root, "avatar", value)
                .unwrap()
                .unwrap();
            root.apply_remote_update(&delta).unwrap();
            assert!(root.is_meta_initialized());
            assert_eq!(
                read_root_workspace_name(&root).as_deref(),
                Some("Design Lab")
            );
            let doc = open_root_y_doc(&root, 1).unwrap();
            let meta = TypeTarget::Path(TypePath::root("meta"));
            assert_eq!(
                doc.get_map_value(&meta, "avatar").unwrap(),
                Some(SessionReadValue::Any(Any::String(value.to_owned()))),
            );
        }
    }

    #[test]
    fn read_root_workspace_profile_reads_name_and_accepts_only_digest_avatars() {
        let key = affine_store::blob::compute_blob_key(b"synthetic photo");
        let unpadded = key.trim_end_matches('=').to_owned();
        let cases: [(Option<&str>, Option<&str>, Option<&str>); 5] = [
            (None, None, None),
            (Some("Design Lab"), Some(key.as_str()), Some(key.as_str())),
            (None, Some(unpadded.as_str()), Some(unpadded.as_str())),
            (Some("Design Lab"), Some("not-a-digest"), None),
            (None, Some(""), None),
        ];
        for (name, avatar, expected_avatar) in cases {
            let mut root = WorkspaceRootDoc::new("workspace-1", 7);
            root.initialize_meta().unwrap();
            for (field, value) in [("name", name), ("avatar", avatar)] {
                if let Some(value) = value
                    && let Some(delta) = write_root_workspace_field(&root, field, value).unwrap()
                {
                    root.apply_remote_update(&delta).unwrap();
                }
            }
            let profile = read_root_workspace_profile(&root);
            assert_eq!(profile.name.as_deref(), name);
            assert_eq!(profile.avatar.as_deref(), expected_avatar, "{avatar:?}");
        }
    }

    #[test]
    fn applying_template_requires_an_authoritative_empty_target() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-06");
        let template = store.create_doc("Template", DocMode::Page, None, 100);
        // A root-only template can still apply properties even if it has no body to clone.
        let mut root_only = PageDocSession::new(&template, 96).expect("template session");
        root_only
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Template".into(),
                },
                None,
                None,
                101,
            )
            .expect("template root");
        store
            .docs
            .get_mut(&template)
            .expect("template")
            .replace_session(root_only);
        assert!(store.set_doc_page_width(&template, PageWidth::Full));
        let target = store.create_doc("Target", DocMode::Page, None, 200);
        let entry = store.docs.get_mut(&target).expect("target");
        assert!(DesktopDocStore::is_snapshot_empty(entry.snapshot()));
        let mut broken = DocSession::with_config(
            DocOptions::from_identity(97, target.clone()),
            SessionConfig {
                undo: SessionUndoConfig::Custom,
            },
        );
        broken
            .ensure_root("blocks", YTypeKind::Text)
            .expect("text root");
        let target_session = entry.try_session_mut().expect("target session");
        *target_session.inner_mut() = broken;
        assert!(target_session.read_page_snapshot().is_err());
        let before = target_session.encode_update_v1().expect("target bytes");
        let revision = target_session.revision();
        let property_row = |store: &DesktopDocStore| {
            store
                .directory
                .db()
                .db_table(DOC_PROPERTIES)
                .and_then(|table| table.get_raw_row(&target))
        };
        let properties = property_row(&store);
        let _ = store.directory.db_mut().drain_pending_updates();
        assert!(!store.apply_template_to_empty_doc(&template, &target, 201));
        let entry = store.get_doc(&target).expect("target");
        let target_session = entry.try_session().expect("target session");
        assert_eq!(target_session.revision(), revision);
        assert_eq!(
            target_session.encode_update_v1().expect("target bytes"),
            before
        );
        assert_eq!(property_row(&store), properties);
        assert_eq!(entry.meta.title, "Target");
        assert!(store.directory.db_mut().drain_pending_updates().is_empty());
    }

    #[test]
    fn clone_template_body_checked_ignores_stale_entry_projection_and_uses_session_state() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-06");
        let tpl_id = store.create_doc("Projection Template", DocMode::Page, None, 100);
        store
            .append_paragraph(&tpl_id, "Stale projection text", 101)
            .expect("initial paragraph");

        // Mutate the underlying session directly without refreshing `LiveDocEntry.snapshot`,
        // keeping `entry.revision == entry.session.revision()` to prove the preflight does not
        // trust an unverified `LiveDocEntry` projection.
        let tpl_entry = store.docs.get_mut(&tpl_id).expect("tpl entry");
        let note_id = tpl_entry.note_id.clone();
        let tpl_session = tpl_entry.try_session_mut().expect("tpl session");
        tpl_session
            .add_block(
                "fresh-remote-p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Authoritative session text".into(),
                },
                Some(&note_id),
                Some(0),
                102,
            )
            .expect("add authoritative paragraph");
        tpl_entry.revision = tpl_session.revision();

        let (mut target, _, _) =
            build_basic_doc_session("target-checked", "Target", 200, 99).expect("target");
        let mut seq = 10u64;
        let (_, summary) = clone_template_body_checked(
            store.docs.get(&tpl_id).expect("tpl"),
            &mut target,
            &mut seq,
            201,
        )
        .expect("checked clone")
        .expect("non-empty");
        assert_eq!(summary.as_deref(), Some("Authoritative session text"));

        let snap = target.read_page_snapshot().expect("target snap");
        let texts: Vec<&str> = snap
            .root
            .as_ref()
            .expect("root")
            .walk()
            .filter_map(|n| match &n.content {
                BlockContent::Paragraph { text, .. } => Some(text.plain.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            texts,
            vec!["Authoritative session text", "", "Stale projection text"]
        );
    }

    #[test]
    fn template_creation_and_apply_sync_outgoing_refs_and_backlinks() {
        use y_octo::{TextAttributes, TextDeltaOp, TextInsert};

        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let target_mention = store.create_doc("Mention Target", DocMode::Page, None, 100);
        let target_embed = store.create_doc("Embed Target", DocMode::Page, None, 101);
        let tpl_id = store.create_doc("Linked Template", DocMode::Page, None, 102);

        {
            let tpl_entry = store.docs.get_mut(&tpl_id).expect("tpl");
            let note_id = tpl_entry.note_id.clone();
            let tpl_session = tpl_entry.try_session_mut().expect("tpl session");
            tpl_session
                .add_block(
                    "tpl-p-mention",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    },
                    Some(&note_id),
                    None,
                    103,
                )
                .expect("mention paragraph");
            let reference = Any::Object(Box::new(
                [
                    ("type".into(), Any::String("LinkedPage".into())),
                    ("pageId".into(), Any::String(target_mention.clone())),
                ]
                .into_iter()
                .collect(),
            ));
            tpl_session
                .apply_text_delta(
                    "tpl-p-mention",
                    "prop:text",
                    &[TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(TextAttributes::from([("reference".into(), reference)])),
                    }],
                    104,
                )
                .expect("mention delta");
            tpl_session
                .add_block(
                    "tpl-embed-synced",
                    BlockSpec::EmbedSyncedDoc {
                        page_id: target_embed.clone(),
                        caption: String::new(),
                    },
                    Some(&note_id),
                    None,
                    105,
                )
                .expect("embed synced doc");
            let tpl_snap = tpl_session.read_page_snapshot_arc().expect("tpl snap");
            let tpl_rev = tpl_session.revision();
            tpl_entry.set_snapshot(tpl_snap);
            tpl_entry.revision = tpl_rev;
            let _ = crate::doc_store::mutations::sync_entry_links(tpl_entry);
        }
        store.index_doc_links(&tpl_id);

        let expected_refs = vec![target_mention.clone(), target_embed.clone()];
        let assert_doc_synced = |store: &DesktopDocStore, doc_id: &str| {
            let entry = store.get_doc(doc_id).expect("doc");
            assert_eq!(entry.meta.outgoing_refs, expected_refs);
            assert!(
                store
                    .backlinks_for(&target_mention)
                    .iter()
                    .any(|m| m.id == doc_id),
                "{doc_id} missing from mention backlinks"
            );
            assert!(
                store
                    .backlinks_for(&target_embed)
                    .iter()
                    .any(|m| m.id == doc_id),
                "{doc_id} missing from embed backlinks"
            );
        };

        // 1. apply_template_to_empty_doc onto a titled empty doc (does not call rename_doc).
        let titled_target = store.create_doc("Existing Title", DocMode::Page, None, 200);
        assert!(store.apply_template_to_empty_doc(&tpl_id, &titled_target, 201));
        assert_eq!(
            store.get_doc(&titled_target).expect("titled").meta.title,
            "Existing Title"
        );
        assert_doc_synced(&store, &titled_target);

        // 2. apply_template_to_empty_doc onto an untitled empty doc (calls rename_doc).
        let untitled_target = store.create_doc("", DocMode::Page, None, 210);
        assert!(store.apply_template_to_empty_doc(&tpl_id, &untitled_target, 211));
        assert_eq!(
            store
                .get_doc(&untitled_target)
                .expect("untitled")
                .meta
                .title,
            "Linked Template"
        );
        assert_doc_synced(&store, &untitled_target);

        // 3. create_doc_from_template.
        let from_tpl = store
            .create_doc_from_template(&tpl_id, 220)
            .expect("create_doc_from_template");
        assert_doc_synced(&store, &from_tpl);

        // 4. Default page template via create_doc (mutations::create_doc_with_intent).
        assert!(store.set_doc_is_template(&tpl_id, true));
        assert!(
            store.set_template_settings(crate::doc_store::TemplateDocSettings {
                enable_page_template: true,
                page_template_id: Some(tpl_id.clone()),
                journal_template_id: None,
            })
        );
        let default_tpl_doc = store.create_doc("From Default Tpl", DocMode::Page, None, 230);
        assert_doc_synced(&store, &default_tpl_doc);
    }

    #[test]
    fn empty_template_without_changes_does_not_stamp_updated_date() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let empty_tpl = store.create_doc("Untitled", DocMode::Page, None, 100);
        {
            let tpl_entry = store.docs.get_mut(&empty_tpl).expect("empty_tpl");
            let session = tpl_entry.ensure_session().expect("tpl session");
            let snap = session.read_page_snapshot().expect("tpl snap");
            let root = snap.root.as_ref().expect("root");
            let root_id = root.id.clone();
            let child_ids: Vec<String> = root.children.iter().map(|c| c.id.clone()).collect();
            for child_id in child_ids {
                session
                    .delete_block_subtree(&root_id, &child_id, 101)
                    .expect("remove template child");
            }
            let updated_snap = session.read_page_snapshot_arc().expect("updated snap");
            tpl_entry.set_snapshot(updated_snap);
        }
        let target = store.create_doc("Untitled", DocMode::Page, None, 200);
        store.docs.get_mut(&target).unwrap().meta.updated_date_ms = None;

        assert!(store.apply_template_to_empty_doc(&empty_tpl, &target, 500));
        assert_eq!(store.get_doc(&target).unwrap().meta.updated_date_ms, None);
    }

    #[test]
    fn connected_session_template_apply_compares_authoritative_directory_and_updates_root_meta() {
        use std::sync::{Arc, Mutex};

        use affine_client::{HostKind, WorkspaceSession};

        use crate::doc_store::{PendingUpdates, SessionWriter};

        const T_INIT: i64 = 1_796_212_800_000;
        const T_APPLY: i64 = 1_796_472_000_000;

        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let space_id = store.active_workspace().id.clone();

        // Build a root-only (empty body) template with the same title as target so only properties
        // change when applied.
        let tpl = store.create_doc("Shared Title", DocMode::Page, None, T_INIT);
        {
            let tpl_entry = store.docs.get_mut(&tpl).expect("tpl");
            let session = tpl_entry.ensure_session().expect("tpl session");
            let snap = session.read_page_snapshot().expect("tpl snap");
            let root = snap.root.as_ref().expect("root");
            let root_id = root.id.clone();
            let child_ids: Vec<String> = root.children.iter().map(|c| c.id.clone()).collect();
            for child_id in child_ids {
                session
                    .delete_block_subtree(&root_id, &child_id, (T_INIT + 1) as u64)
                    .expect("remove template child");
            }
            let updated_snap = session.read_page_snapshot_arc().expect("updated snap");
            tpl_entry.set_snapshot(updated_snap);
        }
        let target = store.create_doc("Shared Title", DocMode::Page, None, T_INIT);

        // Template has custom:status = "ready"; local mirror of target also has "ready".
        store
            .directory
            .db_mut()
            .upsert_db_row(
                DOC_PROPERTIES,
                &serde_json::json!({ "id": tpl, "custom:status": "ready" }),
            )
            .expect("tpl property");
        store
            .directory
            .db_mut()
            .upsert_db_row(
                DOC_PROPERTIES,
                &serde_json::json!({ "id": target, "custom:status": "ready" }),
            )
            .expect("local target property");

        // Build connected WorkspaceSession whose authoritative directory has target's
        // custom:status = "draft" and target's updatedDate = None.
        let mut ws_db = affine_store::workspace_db::WorkspaceDb::new(&space_id, "local", 77);
        ws_db.initialize_meta().expect("init ws_db meta");
        ws_db
            .create_page(
                affine_store::workspace_db::PageIdSource::Explicit(&tpl),
                "Shared Title",
                T_INIT,
            )
            .expect("ws_db tpl page");
        ws_db
            .create_page(
                affine_store::workspace_db::PageIdSource::Explicit(&target),
                "Shared Title",
                T_INIT,
            )
            .expect("ws_db target page");
        ws_db
            .upsert_db_row(
                DOC_PROPERTIES,
                &serde_json::json!({ "id": tpl, "custom:status": "ready" }),
            )
            .expect("ws_db tpl property");
        ws_db
            .upsert_db_row(
                DOC_PROPERTIES,
                &serde_json::json!({ "id": target, "custom:status": "draft" }),
            )
            .expect("ws_db target draft property");
        ws_db.drain_pending_updates();

        let ws_session =
            WorkspaceSession::from_local_workspace_db(ws_db, 77, HostKind::Native, T_INIT)
                .expect("workspace session");
        let shared = Arc::new(Mutex::new(ws_session));
        let pending = PendingUpdates::default();
        store.bind_writer(SessionWriter::new(
            space_id.clone(),
            Arc::clone(&shared),
            Arc::clone(&pending),
            T_INIT,
        ));
        store.docs.get_mut(&target).unwrap().meta.updated_date_ms = None;

        // Apply template: authoritative ws_session has "draft" while local mirror has "ready".
        assert!(store.apply_template_to_empty_doc(&tpl, &target, T_APPLY));

        let table_doc_id = DOC_PROPERTIES.local_doc_id();
        {
            let mut guard = shared.lock().unwrap();
            let row = guard
                .directory()
                .lock_directory()
                .db()
                .db_table(DOC_PROPERTIES)
                .and_then(|table| table.get_raw_row(&target))
                .expect("authoritative target row");
            assert_eq!(row.get("custom:status"), Some(&serde_json::json!("ready")));
            assert_eq!(
                guard
                    .directory()
                    .lock_directory()
                    .db()
                    .root()
                    .get_page(&target)
                    .expect("get_page")
                    .expect("page meta")
                    .updated_date_ms,
                Some(T_APPLY)
            );
            let updates = guard.drain_persist_updates();
            let prop_updates = updates.iter().filter(|u| u.doc_id == table_doc_id).count();
            let root_updates = updates.iter().filter(|u| u.doc_id == space_id).count();
            assert_eq!(prop_updates, 1, "expected 1 docProperties persist update");
            assert_eq!(root_updates, 1, "expected 1 workspace root persist update");
        }
        assert_eq!(
            store.get_doc(&target).unwrap().meta.updated_date_ms,
            Some(T_APPLY)
        );

        // Re-applying when authoritative ws_session already matches "ready" must enqueue nothing
        // and must not advance updated_date_ms.
        assert!(store.apply_template_to_empty_doc(&tpl, &target, T_APPLY + 5_000));
        {
            let mut guard = shared.lock().unwrap();
            assert!(
                guard.drain_persist_updates().is_empty(),
                "zero-change re-apply must not enqueue persist updates"
            );
            assert_eq!(
                guard
                    .directory()
                    .lock_directory()
                    .db()
                    .root()
                    .get_page(&target)
                    .expect("get_page")
                    .expect("page meta")
                    .updated_date_ms,
                Some(T_APPLY)
            );
        }
        assert_eq!(
            store.get_doc(&target).unwrap().meta.updated_date_ms,
            Some(T_APPLY)
        );
    }

    #[test]
    fn connected_session_template_apply_reads_authoritative_template_row_without_reverting_target()
    {
        use std::sync::{Arc, Mutex};

        use affine_client::{HostKind, WorkspaceSession};

        use crate::doc_store::{PendingUpdates, SessionWriter};

        const T_INIT: i64 = 1_796_212_800_000;
        const T_APPLY: i64 = 1_796_472_000_000;

        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let space_id = store.active_workspace().id.clone();

        let tpl = store.create_doc("Shared Title", DocMode::Page, None, T_INIT);
        {
            let tpl_entry = store.docs.get_mut(&tpl).expect("tpl");
            let session = tpl_entry.ensure_session().expect("tpl session");
            let snap = session.read_page_snapshot().expect("tpl snap");
            let root = snap.root.as_ref().expect("root");
            let root_id = root.id.clone();
            let child_ids: Vec<String> = root.children.iter().map(|c| c.id.clone()).collect();
            for child_id in child_ids {
                session
                    .delete_block_subtree(&root_id, &child_id, (T_INIT + 1) as u64)
                    .expect("remove template child");
            }
            let updated_snap = session.read_page_snapshot_arc().expect("updated snap");
            tpl_entry.set_snapshot(updated_snap);
        }
        let target = store.create_doc("Shared Title", DocMode::Page, None, T_INIT);

        // Stale local mirror still holds "draft" for both template and target.
        store
            .directory
            .db_mut()
            .upsert_db_row(
                DOC_PROPERTIES,
                &serde_json::json!({ "id": tpl, "custom:status": "draft" }),
            )
            .expect("local tpl draft");
        store
            .directory
            .db_mut()
            .upsert_db_row(
                DOC_PROPERTIES,
                &serde_json::json!({ "id": target, "custom:status": "draft" }),
            )
            .expect("local target draft");

        // Authoritative connected session starts from the same baseline and then updates both
        // template and target from "draft" to "ready" before the local mirror refreshes.
        let initial_props = store
            .directory
            .db()
            .db_table(DOC_PROPERTIES)
            .and_then(|table| table.encode_update_v1().ok())
            .expect("encode initial docProperties");
        let mut ws_db = affine_store::workspace_db::WorkspaceDb::new(&space_id, "local", 78);
        ws_db.initialize_meta().expect("init ws_db meta");
        ws_db
            .load_db_table(DOC_PROPERTIES, &initial_props)
            .expect("seed ws_db docProperties");
        for id in [&tpl, &target] {
            ws_db
                .create_page(
                    affine_store::workspace_db::PageIdSource::Explicit(id),
                    "Shared Title",
                    T_INIT,
                )
                .expect("ws_db page");
            ws_db
                .upsert_db_row(
                    DOC_PROPERTIES,
                    &serde_json::json!({ "id": id, "custom:status": "ready" }),
                )
                .expect("ws_db ready property");
        }
        ws_db.drain_pending_updates();

        let ws_session =
            WorkspaceSession::from_local_workspace_db(ws_db, 78, HostKind::Native, T_INIT)
                .expect("workspace session");
        let shared = Arc::new(Mutex::new(ws_session));
        let pending = PendingUpdates::default();
        store.bind_writer(SessionWriter::new(
            space_id,
            Arc::clone(&shared),
            Arc::clone(&pending),
            T_INIT,
        ));
        store.docs.get_mut(&target).unwrap().meta.updated_date_ms = None;

        assert!(store.apply_template_to_empty_doc(&tpl, &target, T_APPLY));

        {
            let mut guard = shared.lock().unwrap();
            let row = guard
                .directory()
                .lock_directory()
                .db()
                .db_table(DOC_PROPERTIES)
                .and_then(|table| table.get_raw_row(&target))
                .expect("authoritative target row");
            assert_eq!(row.get("custom:status"), Some(&serde_json::json!("ready")));
            assert!(
                guard.drain_persist_updates().is_empty(),
                "matching authoritative rows must enqueue 0 persist updates"
            );
            assert_eq!(
                guard
                    .directory()
                    .lock_directory()
                    .db()
                    .root()
                    .get_page(&target)
                    .expect("get_page")
                    .expect("page meta")
                    .updated_date_ms,
                None
            );
        }
        assert_eq!(store.get_doc(&target).unwrap().meta.updated_date_ms, None);
        assert_eq!(
            store
                .directory
                .db()
                .db_table(DOC_PROPERTIES)
                .and_then(|table| table.get_raw_row(&target))
                .and_then(|row| row.get("custom:status").cloned()),
            Some(serde_json::json!("ready"))
        );
    }

    #[test]
    fn connected_session_template_apply_refreshes_local_page_width_without_stamping_updated_date() {
        use std::sync::{Arc, Mutex};

        use affine_client::{HostKind, WorkspaceSession};

        use crate::doc_store::{PendingUpdates, SessionWriter};

        const T_INIT: i64 = 1_796_212_800_000;
        const T_APPLY: i64 = 1_796_472_000_000;

        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let space_id = store.active_workspace().id.clone();

        let tpl = store.create_doc("Shared Title", DocMode::Page, None, T_INIT);
        {
            let tpl_entry = store.docs.get_mut(&tpl).expect("tpl");
            let session = tpl_entry.ensure_session().expect("tpl session");
            let snap = session.read_page_snapshot().expect("tpl snap");
            let root = snap.root.as_ref().expect("root");
            let root_id = root.id.clone();
            let child_ids: Vec<String> = root.children.iter().map(|c| c.id.clone()).collect();
            for child_id in child_ids {
                session
                    .delete_block_subtree(&root_id, &child_id, (T_INIT + 1) as u64)
                    .expect("remove template child");
            }
            let updated_snap = session.read_page_snapshot_arc().expect("updated snap");
            tpl_entry.set_snapshot(updated_snap);
        }
        let target = store.create_doc("Shared Title", DocMode::Page, None, T_INIT);

        // Authoritative connected session already has pageWidth = fullWidth on both rows, while
        // local entry.meta.page_width is still None and local directory mirror is behind.
        let mut ws_db = affine_store::workspace_db::WorkspaceDb::new(&space_id, "local", 79);
        ws_db.initialize_meta().expect("init ws_db meta");
        for id in [&tpl, &target] {
            ws_db
                .create_page(
                    affine_store::workspace_db::PageIdSource::Explicit(id),
                    "Shared Title",
                    T_INIT,
                )
                .expect("ws_db page");
            ws_db
                .upsert_db_row(
                    DOC_PROPERTIES,
                    &serde_json::json!({ "id": id, "pageWidth": "fullWidth" }),
                )
                .expect("ws_db pageWidth");
        }
        ws_db.drain_pending_updates();

        let ws_session =
            WorkspaceSession::from_local_workspace_db(ws_db, 79, HostKind::Native, T_INIT)
                .expect("workspace session");
        let shared = Arc::new(Mutex::new(ws_session));
        let pending = PendingUpdates::default();
        store.bind_writer(SessionWriter::new(
            space_id,
            Arc::clone(&shared),
            Arc::clone(&pending),
            T_INIT,
        ));
        {
            let target_meta = &mut store.docs.get_mut(&target).unwrap().meta;
            target_meta.page_width = None;
            target_meta.updated_date_ms = None;
        }

        assert!(store.apply_template_to_empty_doc(&tpl, &target, T_APPLY));

        assert_eq!(
            store.get_doc(&target).unwrap().meta.page_width,
            Some(PageWidth::Full)
        );
        assert_eq!(store.get_doc(&target).unwrap().meta.updated_date_ms, None);
        assert_eq!(
            store
                .directory
                .db()
                .db_table(DOC_PROPERTIES)
                .and_then(|table| table.get_raw_row(&target))
                .and_then(|row| row.get("pageWidth").cloned()),
            Some(serde_json::json!("fullWidth"))
        );
        let mut guard = shared.lock().unwrap();
        assert!(
            guard.drain_persist_updates().is_empty(),
            "local page_width refresh must enqueue 0 persist updates"
        );
        assert_eq!(
            guard
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page(&target)
                .expect("get_page")
                .expect("page meta")
                .updated_date_ms,
            None
        );
    }

    #[test]
    fn connected_session_create_doc_from_template_reads_authoritative_props_and_single_enqueues() {
        use std::sync::{Arc, Mutex};

        use affine_client::{HostKind, WorkspaceSession};

        use crate::doc_store::{PendingUpdates, SessionWriter};

        const T_INIT: i64 = 1_796_212_800_000;
        const T_CREATE: i64 = 1_796_472_000_000;

        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let space_id = store.active_workspace().id.clone();
        let tpl = store.create_doc("Authoritative Tpl", DocMode::Page, None, T_INIT);
        store
            .append_paragraph(&tpl, "Template body line", T_INIT)
            .expect("tpl body");

        // Stale local mirror has custom:status = "draft"; authoritative ws_session has "ready"
        // and pageWidth = "fullWidth".
        store
            .directory
            .db_mut()
            .upsert_db_row(
                DOC_PROPERTIES,
                &serde_json::json!({ "id": tpl, "custom:status": "draft" }),
            )
            .expect("local tpl draft");

        let mut ws_db = affine_store::workspace_db::WorkspaceDb::new(&space_id, "local", 80);
        ws_db.initialize_meta().expect("init ws_db meta");
        ws_db
            .create_page(
                affine_store::workspace_db::PageIdSource::Explicit(&tpl),
                "Authoritative Tpl",
                T_INIT,
            )
            .expect("ws_db tpl page");
        ws_db
            .upsert_db_row(
                DOC_PROPERTIES,
                &serde_json::json!({
                    "id": tpl,
                    "custom:status": "ready",
                    "pageWidth": "fullWidth"
                }),
            )
            .expect("ws_db tpl authoritative props");
        ws_db.drain_pending_updates();

        let ws_session =
            WorkspaceSession::from_local_workspace_db(ws_db, 80, HostKind::Native, T_INIT)
                .expect("workspace session");
        let shared = Arc::new(Mutex::new(ws_session));
        let pending = PendingUpdates::default();
        store.bind_writer(SessionWriter::new(
            space_id,
            Arc::clone(&shared),
            Arc::clone(&pending),
            T_INIT,
        ));

        let created = store
            .create_doc_from_template(&tpl, T_CREATE)
            .expect("create_doc_from_template");
        assert_eq!(
            store.get_doc(&created).unwrap().meta.page_width,
            Some(PageWidth::Full)
        );
        let table_doc_id = DOC_PROPERTIES.local_doc_id();
        let mut guard = shared.lock().unwrap();
        let row = guard
            .directory()
            .lock_directory()
            .db()
            .db_table(DOC_PROPERTIES)
            .and_then(|table| table.get_raw_row(&created))
            .expect("created docProperties row");
        assert_eq!(row.get("custom:status"), Some(&serde_json::json!("ready")));
        assert_eq!(row.get("pageWidth"), Some(&serde_json::json!("fullWidth")));
        let updates = guard.drain_persist_updates();
        let prop_updates = updates.iter().filter(|u| u.doc_id == table_doc_id).count();
        assert_eq!(prop_updates, 1, "expected 1 docProperties persist update");
    }

    #[test]
    fn connected_session_template_apply_respects_throttle_window_and_tail_flush() {
        use std::{
            collections::{BTreeMap, BTreeSet},
            sync::{Arc, Mutex},
        };

        use affine_client::{HostKind, WorkspaceSession};

        use crate::doc_store::{PendingUpdates, SessionWriter};

        const T_INIT: i64 = 1_796_212_800_000;
        const T_RENAME: i64 = 1_796_472_000_000;
        const T_OTHER: i64 = T_RENAME + 250;
        const T_APPLY: i64 = T_RENAME + 500;
        const T_FLUSH: i64 = T_RENAME + 1_000;

        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let space_id = store.active_workspace().id.clone();

        let tpl = store.create_doc("Body Template", DocMode::Page, None, T_INIT);
        store
            .append_paragraph(&tpl, "Template body line", T_INIT)
            .expect("tpl body");
        let target = store.create_doc("Untitled", DocMode::Page, None, T_INIT);
        let other = store.create_doc("Other Doc", DocMode::Page, None, T_INIT);

        let mut ws_db = affine_store::workspace_db::WorkspaceDb::new(&space_id, "local", 81);
        ws_db.initialize_meta().expect("init ws_db meta");
        for (id, title) in [
            (&tpl, "Body Template"),
            (&target, "Untitled"),
            (&other, "Other Doc"),
        ] {
            ws_db
                .create_page(
                    affine_store::workspace_db::PageIdSource::Explicit(id),
                    title,
                    T_INIT,
                )
                .expect("ws_db page");
        }
        ws_db.drain_pending_updates();

        let ws_session =
            WorkspaceSession::from_local_workspace_db(ws_db, 81, HostKind::Native, T_INIT)
                .expect("workspace session");
        let shared = Arc::new(Mutex::new(ws_session));
        let pending = PendingUpdates::default();
        store.bind_writer(SessionWriter::new(
            space_id.clone(),
            Arc::clone(&shared),
            Arc::clone(&pending),
            T_INIT,
        ));

        // 1. Rename target at T_RENAME -> leading edge writes updatedDate = T_RENAME.
        assert!(store.rename_doc(&target, "Kept", T_RENAME));
        // 2. Rename other at T_OTHER (T_RENAME + 250ms) -> updatedDate = T_OTHER.
        assert!(store.rename_doc(&other, "Other Updated", T_OTHER));
        shared.lock().unwrap().drain_persist_updates();

        // 3. Apply non-empty body template at T_APPLY (T_RENAME + 500ms, inside 1000ms throttle).
        //    Title is kept ("Kept"), so rename_doc is skipped; ws_session throttles updatedDate.
        assert!(store.apply_template_to_empty_doc(&tpl, &target, T_APPLY));

        let order_updated_desc = |store: &DesktopDocStore| -> Vec<String> {
            let mut docs = [
                store.get_doc(&target).unwrap().meta.clone(),
                store.get_doc(&other).unwrap().meta.clone(),
            ];
            docs.sort_by(|a, b| {
                b.updated_date_ms
                    .cmp(&a.updated_date_ms)
                    .then_with(|| a.id.cmp(&b.id))
            });
            docs.into_iter().map(|m| m.id).collect()
        };

        // At T_APPLY, authoritative root, entry.meta, and Updated desc order all agree on T_RENAME.
        {
            let guard = shared.lock().unwrap();
            let root_page = guard
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page(&target)
                .expect("get_page")
                .expect("page meta");
            assert_eq!(root_page.updated_date_ms, Some(T_RENAME));
        }
        assert_eq!(
            store.get_doc(&target).unwrap().meta.updated_date_ms,
            Some(T_RENAME)
        );
        assert_eq!(store.get_doc(&target).unwrap().meta.updated_at_ms, T_RENAME);
        assert_eq!(
            order_updated_desc(&store),
            vec![other.clone(), target.clone()]
        );

        // 4. Tail flush at T_FLUSH (T_RENAME + 1000ms) publishes updatedDate = T_FLUSH; syncing
        //    the root update refreshes entry.meta and flips Updated desc order.
        let root_update = {
            let mut guard = shared.lock().unwrap();
            guard
                .flush_page_edits(T_FLUSH, false)
                .expect("flush_page_edits");
            let root_page = guard
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page(&target)
                .expect("get_page")
                .expect("page meta");
            assert_eq!(root_page.updated_date_ms, Some(T_FLUSH));
            guard
                .drain_persist_updates()
                .into_iter()
                .find(|u| u.doc_id == space_id)
                .expect("tail flush root update")
                .update
        };
        {
            let mut guard = shared.lock().unwrap();
            let mut deleted = BTreeSet::new();
            assert!(store.merge_stored_workspace(
                &mut guard,
                BTreeMap::from([(space_id.clone(), Some(root_update))]),
                &mut deleted,
            ));
        }
        assert_eq!(
            store.get_doc(&target).unwrap().meta.updated_date_ms,
            Some(T_FLUSH)
        );
        assert_eq!(store.get_doc(&target).unwrap().meta.updated_at_ms, T_FLUSH);
        assert_eq!(
            order_updated_desc(&store),
            vec![target.clone(), other.clone()]
        );
    }
}
