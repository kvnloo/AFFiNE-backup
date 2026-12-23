//! Bidirectional per-document sync event driver for [`WorkspaceSession`].

#[cfg(feature = "cloud-sync")]
use affine_store::{
    PeerFailureReason, PeerOperation, PeerSyncEvent, PeerSyncState, PushIntent,
    workspace_db::{PendingDocUpdate, TableDocId},
};
#[cfg(feature = "cloud-sync")]
use blocksuite_playground_doc::session::PageDocSession;

#[cfg(feature = "cloud-sync")]
use super::{LoadRepair, parse_table_doc_id};
#[cfg(feature = "cloud-sync")]
use crate::{
    ClientError, ClientResult,
    session::WorkspaceSession,
    session_ops::{RowStamp, page_apply_error},
};

pub(crate) fn is_non_empty_update(bin: &[u8]) -> bool {
    !bin.is_empty() && bin != [0, 0]
}

#[cfg(feature = "cloud-sync")]
enum ManagedDocKind {
    Root,
    Table(TableDocId),
    Page,
}

#[cfg(feature = "cloud-sync")]
impl WorkspaceSession {
    /// Ensure an already-hydrated local document has initiated its incremental document load
    /// handshake when connected (`Ready`). Marks `load_in_flight` only after dispatch succeeds.
    pub(crate) fn ensure_loaded_doc_synced(&mut self, doc_id: &str, now_ms: i64) {
        if !self.is_sync_ready()
            || self.doc_sync.is_permanently_deleted(doc_id)
            || self.doc_sync.is_synced(doc_id)
            || self.doc_sync.is_load_in_flight(doc_id)
            || self.doc_sync.is_load_repair_spent(doc_id)
            || (self.doc_sync.is_missing_on_server(doc_id)
                && !self.doc_sync.has_pending_push(doc_id))
        {
            return;
        }
        self.dispatch_incremental_load(doc_id, now_ms);
    }

    /// Request a remote full-document load for an absent local document, deduplicating in-flight
    /// requests while `LoadingRemote` and returning `DocNotFound` when confirmed absent on server.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn request_remote_doc_load<T>(
        &mut self,
        doc_id: &str,
        now_ms: i64,
    ) -> ClientResult<T> {
        if self.doc_address(doc_id).is_none() {
            return Err(ClientError::DocNotFound(doc_id.to_string()));
        }
        let Ok(can_dispatch) = self.doc_sync.begin_remote_load(doc_id) else {
            return Err(ClientError::DocNotFound(doc_id.to_string()));
        };
        if self.doc_sync.is_load_repair_spent(doc_id) && can_dispatch {
            return Err(ClientError::Store(format!(
                "the server sent no valid content of `{doc_id}`"
            )));
        }
        if can_dispatch {
            self.dispatch_incremental_load(doc_id, now_ms);
        }
        Err(ClientError::DocumentLoading(doc_id.to_string()))
    }

    pub(crate) fn poll_invalidation_repair(&mut self, now_ms: i64) {
        self.catalog_inventory_due(now_ms);
        if let Some(sync) = &mut self.sync
            && sync.state() == PeerSyncState::Ready
            && self.doc_sync.take_due_invalidation_repair(now_ms)
        {
            if sync.request_inventory(now_ms).is_ok() {
                self.doc_sync.on_invalidation_repair_started();
            } else {
                self.doc_sync.on_doc_invalidated(now_ms);
            }
        }
    }

    pub(crate) fn process_sync_events(&mut self, now_ms: i64) -> ClientResult<Vec<PeerSyncEvent>> {
        let Some(sync) = &mut self.sync else {
            return Ok(Vec::new());
        };
        let events = sync.drain_events();
        let mut first_err: Option<ClientError> = None;
        for ev in &events {
            if let Some(peer) = self.sync.as_deref_mut() {
                self.awareness.on_event(peer, ev, now_ms);
            }
            let res: ClientResult<()> = match ev {
                PeerSyncEvent::Ready => {
                    self.catalog_connected(now_ms);
                    self.handle_joined(now_ms);
                    Ok(())
                }
                PeerSyncEvent::Loaded {
                    address,
                    diff,
                    timestamp_ms,
                } => {
                    let Some(id) = self.local_peer_id(address) else {
                        continue;
                    };
                    if self.catalog_terminal(&id, Some((diff, *timestamp_ms)), None, now_ms) {
                        continue;
                    }
                    let applied = self.handle_doc_loaded(
                        &id,
                        &diff.update_v1,
                        &diff.state_vector_v1,
                        *timestamp_ms,
                        now_ms,
                    );
                    if applied.is_ok() {
                        self.catalog_foreground_applied(&id, *timestamp_ms);
                    }
                    applied
                }
                PeerSyncEvent::Missing { address } => {
                    let Some(id) = self.local_peer_id(address) else {
                        continue;
                    };
                    if self.catalog_terminal(&id, None, None, now_ms) {
                        continue;
                    }
                    self.handle_doc_not_found(&id, now_ms)
                }
                PeerSyncEvent::Committed {
                    receipt,
                    timestamp_ms,
                } => {
                    let Some(id) = self.local_peer_id(&receipt.address) else {
                        continue;
                    };
                    let pending = self
                        .doc_sync
                        .entry(&id)
                        .is_some_and(|entry| entry.in_flight_pushes.contains(&receipt.seq.0));
                    self.doc_sync
                        .on_doc_update_pushed(&id, receipt.seq.0, *timestamp_ms);
                    if pending && !self.doc_sync.has_pending_push(&id) {
                        self.catalog_foreground_applied(&id, *timestamp_ms);
                        self.doc_sync.catalog.enqueue(&id, super::catalog::READY_AT);
                    }
                    Ok(())
                }
                PeerSyncEvent::Inventory { timestamps } => {
                    let timestamps = timestamps
                        .iter()
                        .filter_map(|(address, time)| {
                            self.local_peer_id(address).map(|id| (id, *time))
                        })
                        .collect();
                    self.catalog_inventory(&timestamps, now_ms);
                    self.handle_doc_timestamps_loaded(&timestamps, now_ms);
                    Ok(())
                }
                PeerSyncEvent::Deleted { addresses } => {
                    for address in addresses {
                        if let Some(id) = self.local_peer_id(address) {
                            self.doc_sync.mark_delete_acked(&id);
                        }
                    }
                    Ok(())
                }
                PeerSyncEvent::Updated {
                    address,
                    updates_v1,
                    timestamp_ms,
                } => {
                    let Some(id) = self.local_peer_id(address) else {
                        continue;
                    };
                    if self.doc_sync.catalog.web_waiting_for_disk.contains(&id) {
                        self.doc_sync.entry_mut(&id).subscription_gap = true;
                        continue;
                    }
                    if self.catalog_background_update(&id, now_ms) {
                        continue;
                    }
                    let applied =
                        self.handle_remote_doc_updates(&id, updates_v1, *timestamp_ms, now_ms);
                    if applied.is_ok() {
                        self.catalog_foreground_applied(&id, *timestamp_ms);
                    }
                    applied
                }
                PeerSyncEvent::Invalidated { inventory_changed } => {
                    if self.doc_sync.catalog.enabled || !*inventory_changed {
                        self.catalog_doc_invalidated(now_ms);
                    }
                    Ok(())
                }
                PeerSyncEvent::RequestFailed {
                    operation,
                    address,
                    reason,
                } => {
                    let id = address
                        .as_ref()
                        .and_then(|address| self.local_peer_id(address));
                    if matches!(operation, PeerOperation::Load | PeerOperation::Subscribe)
                        && let Some(id) = &id
                    {
                        self.doc_sync.on_load_failed(id, reason, now_ms);
                        if (*operation == PeerOperation::Load
                            || !self.doc_sync.catalog.permission_blocked.contains(id))
                            && self.catalog_terminal(id, None, Some(reason), now_ms)
                        {
                            continue;
                        }
                    }
                    // An adapter reports an answer that it cannot decode as a failed load. Such
                    // an answer to a diff gets the same one full load as other bad answers.
                    let damaged = id.as_deref().filter(|id| {
                        *operation == PeerOperation::Load
                            && *reason == PeerFailureReason::Protocol
                            && self.doc_sync.is_load_in_flight(id)
                    });
                    let repair = damaged.is_some_and(|id| {
                        !self.doc_sync.is_load_repair_spent(id)
                            && self.local_state_vector_for_doc(id).is_some()
                    });
                    self.handle_request_failed(*operation, id.as_deref(), reason, now_ms);
                    if let Some(id) = damaged {
                        self.doc_sync.take_load_repair(id);
                        if repair {
                            self.trigger_reconcile_after_remote_error(id, now_ms);
                        } else {
                            self.doc_sync.spend_due_load_repair(id);
                        }
                    }
                    Ok(())
                }
                PeerSyncEvent::PermissionRevoked { address } => {
                    if address.is_none() || self.catalog_permission_revoked() {
                        self.catalog_end_connection(Some(true));
                    }
                    // The connection can be gone already when the event comes.
                    if let Some(id) = address
                        .as_ref()
                        .and_then(|address| self.local_peer_id(address))
                    {
                        self.catalog_revoke_document(&id);
                        self.unopened_unpushed_docs.remove(&id);
                    }
                    if !self.is_sync_ready() {
                        self.doc_sync.on_disconnected();
                    }
                    Ok(())
                }
                PeerSyncEvent::Disconnected | PeerSyncEvent::AuthRequired { .. } => {
                    self.catalog_end_connection(
                        matches!(ev, PeerSyncEvent::AuthRequired { .. }).then_some(false),
                    );
                    self.doc_sync.on_disconnected();
                    Ok(())
                }
                PeerSyncEvent::Unsubscribed { addresses } => {
                    for address in addresses {
                        if let Some(id) = self.local_peer_id(address) {
                            self.doc_sync.on_unsubscribed(&id);
                        }
                    }
                    Ok(())
                }
                PeerSyncEvent::Subscribed { .. }
                | PeerSyncEvent::AwarenessRequested { .. }
                | PeerSyncEvent::Awareness { .. } => Ok(()),
            };
            if let Err(err) = res
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        if let Some(peer) = self.sync.as_deref_mut() {
            self.awareness.tick(peer, now_ms);
        }
        // A receipt lets the updates that waited for it go out in the same flush.
        self.release_held_pushes(now_ms);
        self.poll_limited_loads(now_ms);
        let catalog = self.poll_catalog(now_ms);
        if let Some(err) = first_err {
            return Err(err);
        }
        catalog?;
        Ok(events)
    }

    pub(super) fn dispatch_pending_deletes(&mut self, now_ms: i64, retry_failed: bool) {
        for doc_id in self.doc_sync.pending_delete_doc_ids_to_dispatch() {
            if (retry_failed || !self.doc_sync.progress_write_failed(&doc_id))
                && let Some(address) = self.doc_address(&doc_id)
                && let Some(peer) = &mut self.sync
                && peer.delete(address, now_ms).is_ok()
            {
                self.doc_sync.mark_delete_in_flight(&doc_id);
            }
        }
    }

    fn handle_joined(&mut self, now_ms: i64) {
        self.dispatch_pending_deletes(now_ms, true);
        let root_id = self.space_id.clone();
        if !self.doc_sync.is_load_in_flight(&root_id) {
            self.dispatch_incremental_load(&root_id, now_ms);
        }
        for table_doc_id in self.managed_workspace_table_ids() {
            if !self.doc_sync.is_load_in_flight(&table_doc_id)
                && !self.doc_sync.is_synced(&table_doc_id)
            {
                self.dispatch_incremental_load(&table_doc_id, now_ms);
            }
        }
        for doc_id in self.doc_sync.loading_doc_ids_to_dispatch() {
            if !self.doc_sync.is_load_in_flight(&doc_id) {
                self.dispatch_incremental_load(&doc_id, now_ms);
            }
        }
        let open_ids: Vec<String> = self.open_docs.keys().cloned().collect();
        for doc_id in open_ids {
            self.ensure_loaded_doc_synced(&doc_id, now_ms);
        }
        // An unopened subdoc reconciles once `SqliteWorkspaceStore::flush_session_mutations`
        // loads it.
        for doc_id in self.doc_sync.pending_push_doc_ids() {
            if self.has_local_state(&doc_id) {
                self.ensure_loaded_doc_synced(&doc_id, now_ms);
            }
        }
    }

    pub(super) fn dispatch_incremental_load(&mut self, doc_id: &str, now_ms: i64) {
        if !self.queue_foreground_load(doc_id, now_ms) {
            let _ = self.send_foreground_load(doc_id, now_ms);
        }
    }

    pub(super) fn send_foreground_load(&mut self, doc_id: &str, now_ms: i64) -> Option<bool> {
        if self.doc_sync.is_load_blocked(doc_id, now_ms) {
            if doc_id == self.space_id {
                self.doc_sync.retry_after_limit(doc_id);
            }
            return None;
        }
        let state_vector = match self.doc_sync.entry(doc_id).map(|e| e.load_repair) {
            Some(LoadRepair::Spent | LoadRepair::DiffSpent) => return None,
            Some(LoadRepair::Due) => None,
            Some(LoadRepair::DiffOnly) => Some(self.local_state_vector_for_doc(doc_id)?),
            _ => self.local_state_vector_for_doc(doc_id),
        };
        let full = state_vector.is_none();
        if let Some(address) = self.doc_address(doc_id)
            && let Some(peer) = &mut self.sync
        {
            let request = match state_vector {
                Some(vector) => peer.diff(address, vector, now_ms),
                None => peer.load(address, now_ms),
            };
            if let Err(crate::remote::RemoteError::RateLimited { retry_after_ms }) = &request {
                self.doc_sync.limit_load(doc_id, *retry_after_ms, now_ms);
            }
            if request.is_ok() {
                self.doc_sync.mark_load_in_flight(doc_id);
                self.doc_sync.spend_due_load_repair(doc_id);
                return Some(full);
            } else if doc_id == self.space_id {
                self.doc_sync.mark_load_failed(doc_id);
            }
        }
        None
    }

    fn classify_doc(&self, doc_id: &str) -> ManagedDocKind {
        if doc_id == self.space_id {
            ManagedDocKind::Root
        } else if let Some(table) = parse_table_doc_id(doc_id, &self.user_id) {
            ManagedDocKind::Table(table)
        } else {
            ManagedDocKind::Page
        }
    }

    fn doc_exists_locally(&self, doc_id: &str) -> bool {
        match self.classify_doc(doc_id) {
            ManagedDocKind::Root => true,
            ManagedDocKind::Table(table) => self
                .directory
                .lock_directory()
                .db()
                .table_doc(table)
                .is_some(),
            ManagedDocKind::Page => {
                self.open_docs.contains_key(doc_id)
                    || self.unopened_unpushed_docs.contains_key(doc_id)
            }
        }
    }

    pub(super) fn local_state_vector_for_doc(&self, doc_id: &str) -> Option<Vec<u8>> {
        match self.classify_doc(doc_id) {
            ManagedDocKind::Root => self
                .directory
                .lock_directory()
                .db()
                .root()
                .encode_state_vector_v1()
                .ok(),
            ManagedDocKind::Table(table) => self
                .directory
                .lock_directory()
                .db()
                .table_doc(table)
                .and_then(|t| t.encode_state_vector_v1().ok()),
            ManagedDocKind::Page => self
                .open_docs
                .get(doc_id)
                .or_else(|| self.unopened_unpushed_docs.get(doc_id))
                .and_then(|p| p.encode_state_vector_v1().ok()),
        }
    }

    fn local_diff_for_doc(&self, doc_id: &str, remote_sv: &[u8]) -> ClientResult<Option<Vec<u8>>> {
        match self.classify_doc(doc_id) {
            ManagedDocKind::Root => self
                .directory
                .lock_directory()
                .db()
                .root()
                .encode_diff_v1(remote_sv)
                .map(Some)
                .map_err(|e| ClientError::Store(e.to_string())),
            ManagedDocKind::Table(table) => self
                .directory
                .lock_directory()
                .db()
                .table_doc(table)
                .map(|t| {
                    t.encode_diff_v1(remote_sv)
                        .map_err(|e| ClientError::Store(e.to_string()))
                })
                .transpose(),
            ManagedDocKind::Page => self
                .open_docs
                .get(doc_id)
                .or_else(|| self.unopened_unpushed_docs.get(doc_id))
                .map(|p| {
                    p.encode_diff_v1(remote_sv)
                        .map_err(|e| ClientError::Store(e.to_string()))
                })
                .transpose(),
        }
    }

    fn local_full_state_for_doc(&self, doc_id: &str) -> ClientResult<Option<Vec<u8>>> {
        match self.classify_doc(doc_id) {
            ManagedDocKind::Root => self
                .directory
                .lock_directory()
                .db()
                .root()
                .encode_update_v1()
                .map(Some)
                .map_err(|e| ClientError::Store(e.to_string())),
            ManagedDocKind::Table(table) => self
                .directory
                .lock_directory()
                .db()
                .table_doc(table)
                .map(|t| {
                    t.encode_update_v1()
                        .map_err(|e| ClientError::Store(e.to_string()))
                })
                .transpose(),
            ManagedDocKind::Page => Ok(self.local_doc_update_v1(doc_id)),
        }
    }

    fn reconcile_loaded_doc(
        &mut self,
        doc_id: &str,
        remote_sv: &[u8],
        should_reconcile: bool,
        applied_remote: bool,
        now_ms: i64,
    ) -> ClientResult<()> {
        if should_reconcile {
            // An encoded empty vector (`[0]`) says that the server holds nothing. Here the answer
            // has none. The diff below decodes the vector, so damaged bytes are an error.
            if !is_non_empty_update(remote_sv) {
                self.doc_sync.clear_reconcile_push(doc_id);
                return Ok(());
            }
            match self.local_diff_for_doc(doc_id, remote_sv)? {
                Some(diff) if is_non_empty_update(&diff) => {
                    // Updates that wait for a receipt go out before the reconciliation push.
                    self.release_held_push_of(doc_id, now_ms);
                    self.push_reconcile_doc_update(doc_id, diff, PushIntent::Update, now_ms)?;
                }
                Some(_) if self.web_replica => {
                    // A cold replica needs a receipt even if the server already has its state.
                    if let Some(full) = self.local_full_state_for_doc(doc_id)? {
                        // Updates that wait for a receipt go out before the reconciliation push.
                        self.release_held_push_of(doc_id, now_ms);
                        self.push_reconcile_doc_update(doc_id, full, PushIntent::Update, now_ms)?;
                    }
                }
                Some(_) => {
                    self.doc_sync.mark_push_clean_after_load(doc_id);
                }
                None => {
                    self.doc_sync.clear_reconcile_push(doc_id);
                }
            }
        } else if applied_remote {
            self.doc_sync.mark_synced_with_remote_if_clean(doc_id);
        }
        Ok(())
    }

    pub(crate) fn handle_doc_loaded(
        &mut self,
        doc_id: &str,
        missing: &[u8],
        state: &[u8],
        timestamp: i64,
        now_ms: i64,
    ) -> ClientResult<()> {
        // A revoked permission or a delete ended the request, so its late answer asks nothing.
        let requested = self.doc_sync.is_load_in_flight(doc_id);
        let res = self.apply_doc_loaded(doc_id, missing, state, timestamp, now_ms);
        // An answer that stopped at the step budget goes on from the part that it applied. Any
        // other bad answer gets one full load.
        let unfinished = matches!(res, Err(ClientError::UpdateUnfinished(_)))
            && !self
                .doc_sync
                .entry(doc_id)
                .is_some_and(|entry| entry.load_repair == LoadRepair::DiffSpent);
        if res.is_ok() || unfinished {
            self.doc_sync.allow_load_repair(doc_id);
        }
        if res.is_err() {
            if !requested || !(unfinished || self.doc_sync.take_load_repair(doc_id)) {
                self.doc_sync.on_remote_apply_failed(doc_id);
                self.doc_sync.take_stale_reload_needed(doc_id);
                return res;
            }
            self.trigger_reconcile_after_remote_error(doc_id, now_ms);
        }
        if res.is_err() && doc_id == self.space_id {
            self.doc_sync.mark_load_failed(doc_id);
        }
        if self.doc_sync.take_stale_reload_needed(doc_id)
            && self.is_sync_ready()
            && !self.doc_sync.is_permanently_deleted(doc_id)
            && !self.doc_sync.is_load_in_flight(doc_id)
        {
            self.dispatch_incremental_load(doc_id, now_ms);
        }
        res
    }

    fn apply_doc_loaded(
        &mut self,
        doc_id: &str,
        missing: &[u8],
        state: &[u8],
        timestamp: i64,
        now_ms: i64,
    ) -> ClientResult<()> {
        if self.doc_sync.is_permanently_deleted(doc_id) {
            return Ok(());
        }
        let needs_reconcile_push = self.doc_sync.needs_reconcile_push(doc_id);
        let staged_deltas = self.doc_sync.on_doc_loaded(doc_id, timestamp);
        let unacked_pushes = self
            .doc_sync
            .entry(doc_id)
            .map_or(0, |e| e.unacked_pushes());
        let needs_push = self.doc_sync.has_pending_push(doc_id);
        let should_reconcile = needs_push && (needs_reconcile_push || unacked_pushes == 0);

        match self.classify_doc(doc_id) {
            ManagedDocKind::Root => {
                let (applied, first_err) = if is_non_empty_update(missing) {
                    match self.apply_remote_update_bytes(doc_id, missing, now_ms) {
                        Ok(applied) => (applied, None),
                        Err(err) => (false, Some(err)),
                    }
                } else {
                    (false, None)
                };
                if let Some(err) = first_err {
                    if should_reconcile {
                        self.reconcile_loaded_doc(doc_id, state, true, false, now_ms)?;
                    }
                    return Err(err);
                }
                return self.reconcile_loaded_doc(doc_id, state, should_reconcile, applied, now_ms);
            }
            ManagedDocKind::Table(_) => {
                let (applied, first_err) = if is_non_empty_update(missing) {
                    match self.apply_remote_db_table_update(doc_id, missing, now_ms) {
                        Ok(applied) => (applied, None),
                        Err(err) => (false, Some(err)),
                    }
                } else {
                    (false, None)
                };
                if let Some(err) = first_err {
                    if should_reconcile {
                        self.reconcile_loaded_doc(doc_id, state, true, false, now_ms)?;
                    }
                    return Err(err);
                }
                return self.reconcile_loaded_doc(doc_id, state, should_reconcile, applied, now_ms);
            }
            ManagedDocKind::Page => {
                if self.doc_exists_locally(doc_id) {
                    let (mut applied, mut first_err) = if is_non_empty_update(missing) {
                        match self.apply_remote_update_bytes(doc_id, missing, now_ms) {
                            Ok(applied) => (applied, None),
                            Err(err) => (false, Some(err)),
                        }
                    } else {
                        (false, None)
                    };
                    for delta in &staged_deltas {
                        if !is_non_empty_update(delta) {
                            continue;
                        }
                        match self.apply_remote_update_bytes(doc_id, delta, now_ms) {
                            Ok(delta_applied) => applied |= delta_applied,
                            Err(err) => {
                                if first_err.is_none() {
                                    first_err = Some(err);
                                }
                            }
                        }
                    }
                    if let Some(err) = first_err {
                        if should_reconcile {
                            self.reconcile_loaded_doc(doc_id, state, true, false, now_ms)?;
                        }
                        return Err(err);
                    }
                    return self.reconcile_loaded_doc(
                        doc_id,
                        state,
                        should_reconcile,
                        applied,
                        now_ms,
                    );
                }
            }
        }

        if is_non_empty_update(missing) {
            let budget = self.remote_integration_max_steps();
            let mut page = PageDocSession::new(doc_id, self.client_id())
                .map_err(|e| ClientError::Store(e.to_string()))?;
            let mut first_err: Option<ClientError> = None;
            let mut has_committed_state = false;
            for update in std::iter::once(missing.to_vec()).chain(staged_deltas) {
                if !is_non_empty_update(&update) {
                    continue;
                }
                match page.apply_remote_update_v1_with_budget(&update, budget) {
                    Ok(applied) => {
                        if let Err(err) = crate::session::rotate_page_client_if_required(&mut page)
                        {
                            first_err.get_or_insert(err);
                            continue;
                        }
                        self.push_stamped_persist_update(
                            PendingDocUpdate {
                                doc_id: doc_id.to_string(),
                                update,
                            },
                            RowStamp::remote(Some(now_ms)),
                        );
                        for cleanup in applied.outbound_updates {
                            self.persist_and_broadcast_cleanup_update(doc_id, cleanup, now_ms);
                        }
                        has_committed_state = true;
                    }
                    Err(err) => {
                        let partial = page.drain_unclaimed_commits();
                        first_err.get_or_insert(page_apply_error(&err, &partial.commits));
                        if !partial.commits.is_empty() {
                            let _ = crate::session::rotate_page_client_if_required(&mut page);
                            self.persist_and_broadcast_commits(doc_id, &partial.commits, now_ms);
                            has_committed_state = true;
                        }
                    }
                }
            }
            if has_committed_state {
                if let Err(err) = self.install_loaded_doc(doc_id, page) {
                    first_err.get_or_insert(err);
                }
            }
            if let Some(err) = first_err {
                return Err(err);
            }
            self.doc_sync.mark_synced_with_remote_if_clean(doc_id);
        } else {
            self.doc_sync.on_empty_remote_load(doc_id);
        }
        Ok(())
    }

    fn handle_doc_not_found(&mut self, doc_id: &str, now_ms: i64) -> ClientResult<()> {
        let exists_locally = self.doc_exists_locally(doc_id);
        let should_create = self.doc_sync.on_doc_not_found(doc_id, exists_locally);
        if should_create
            && self.doc_sync.has_pending_push(doc_id)
            && let Some(full) = self.local_full_state_for_doc(doc_id)?
            && is_non_empty_update(&full)
        {
            // Updates that wait for a receipt go out before the reconciliation push.
            self.release_held_push_of(doc_id, now_ms);
            self.push_reconcile_doc_update(doc_id, full, PushIntent::Create, now_ms)?;
        }
        Ok(())
    }

    pub(crate) fn trigger_reconcile_after_remote_error(&mut self, doc_id: &str, now_ms: i64) {
        self.doc_sync.on_remote_apply_failed(doc_id);
        if !self.is_sync_ready() || self.doc_sync.is_permanently_deleted(doc_id) {
            return;
        }
        if self.doc_sync.is_load_in_flight(doc_id) {
            self.doc_sync.mark_stale_reload_needed(doc_id);
        } else {
            self.dispatch_incremental_load(doc_id, now_ms);
        }
    }

    fn handle_remote_doc_updates(
        &mut self,
        doc_id: &str,
        updates: &[Vec<u8>],
        timestamp: i64,
        now_ms: i64,
    ) -> ClientResult<()> {
        if self.doc_sync.is_permanently_deleted(doc_id) {
            return Ok(());
        }
        let mut applied = false;
        let mut first_err: Option<ClientError> = None;
        for bin in updates {
            if !is_non_empty_update(bin) {
                continue;
            }
            if self.doc_sync.stage_remote_delta_if_loading(doc_id, bin) {
                continue;
            }
            match self.apply_remote_update_bytes(doc_id, bin, now_ms) {
                Ok(update_applied) => {
                    applied |= update_applied;
                }
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        if let Some(err) = first_err {
            if self.doc_sync.is_load_repair_spent(doc_id)
                && !self.doc_sync.is_load_in_flight(doc_id)
            {
                self.doc_sync.on_remote_apply_failed(doc_id);
            } else {
                self.trigger_reconcile_after_remote_error(doc_id, now_ms);
            }
            return Err(err);
        }
        self.doc_sync.record_remote_timestamp(doc_id, timestamp);
        if applied {
            self.doc_sync.mark_synced_with_remote_if_clean(doc_id);
        }
        Ok(())
    }
}
