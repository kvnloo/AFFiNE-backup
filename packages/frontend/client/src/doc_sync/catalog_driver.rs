//! Connect the catalog scheduler to the document peer and the host's durable writer.

use std::collections::{BTreeMap, BTreeSet};

use affine_store::{DocAddress, PeerFailureReason, PeerOperation, PeerSyncState};
use blocksuite_playground_doc::crdt_v1::{
    DEFAULT_REMOTE_INTEGRATION_MAX_STEPS, validate_crdt_snapshot_v1_with_budget,
};

use super::{
    catalog::{CatalogDocWrite, CatalogInvalidation, LoadOwner, MAX_COLD_UPDATE_BYTES, READY_AT},
    is_non_empty_update, parse_table_doc_id,
};
use crate::{ClientResult, WorkspaceSession, remote::RemoteError};

impl WorkspaceSession {
    /// Enable catalog pulls with receipts read from this account and workspace's durable store.
    /// The host must install the writer before it enables the pulls.
    pub fn enable_catalog_sync(&mut self, committed: impl IntoIterator<Item = (String, i64)>) {
        self.doc_sync.catalog.initialize(committed);
    }

    /// Pause background dispatch. A cold request that still awaits an ACK must drain before it
    /// can be reused. A foreground request can still run.
    pub fn set_background_paused(&mut self, paused: bool) {
        let catalog = &mut self.doc_sync.catalog;
        if catalog.paused == paused {
            return;
        }
        catalog.paused = paused;
        if paused {
            catalog.pause_cold();
        } else {
            catalog.root_revision = None;
        }
    }

    /// Snapshot writes for one storage pass. A cold update and its receipt belong in the
    /// same transaction. A foreground receipt belongs with the session's normal document writes.
    pub fn pending_catalog_writes(&self) -> Vec<CatalogDocWrite> {
        self.doc_sync.catalog.writes().cloned().collect()
    }

    /// Call only after the transaction completed. A stale callback has no effect.
    pub fn confirm_cold_doc_persisted(&mut self, write: &CatalogDocWrite) {
        if !self.doc_sync.catalog.confirm(write) {
            return;
        }
        #[cfg(not(target_family = "wasm"))]
        self.seed_disk_baseline_docs([write.doc_id.clone()]);
        let id = write.doc_id.as_str();
        if !write.foreground
            && self.doc_sync.entry(id).is_some()
            && !self.doc_sync.is_load_in_flight(id)
            && !self.doc_sync.has_pending_push(id)
        {
            self.doc_sync.on_doc_loaded(id, write.timestamp_ms);
        }
    }

    /// Discard the write from an aborted transaction and arrange a new pull.
    pub fn abort_cold_doc_persisted(&mut self, write: &CatalogDocWrite, now_ms: i64) {
        if self.doc_sync.catalog.remove_write(write) {
            self.doc_sync.catalog.retry(&write.doc_id, now_ms, None);
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn discard_deleted_catalog_write(&mut self, id: &str) {
        self.doc_sync.catalog.forget_deleted(id);
    }

    /// Invalidate these receipts in the same scoped store that supplied them.
    pub fn catalog_invalidation(&self) -> &CatalogInvalidation {
        self.doc_sync.catalog.invalidation()
    }

    pub fn confirm_catalog_invalidation(&mut self, committed: &CatalogInvalidation) {
        self.doc_sync.catalog.confirm_invalidation(committed);
    }

    /// Declare the pages that the host is following so a background completion keeps their
    /// subscriptions. Call before requesting the loads of newly visible pages.
    pub fn set_catalog_foreground(&mut self, addresses: &[DocAddress]) {
        let held: BTreeSet<_> = addresses
            .iter()
            .filter_map(|a| self.local_peer_id(a))
            .collect();
        let previous = std::mem::replace(&mut self.doc_sync.catalog.held, held);
        for id in previous {
            if self.doc_sync.catalog.held.contains(&id) {
                continue;
            }
            if !self.has_local_state(&id) && !self.doc_sync.has_pending_push(&id) {
                self.doc_sync.cancel_catalog_load(&id);
            }
            self.doc_sync.catalog.enqueue(&id, READY_AT);
        }
    }

    /// Queue a foreground load for an open editor or peek. It shares a request with the catalog.
    pub fn request_foreground_doc(&mut self, address: &DocAddress, now_ms: i64) {
        if let Some(id) = self.local_peer_id(address)
            && !self.doc_sync.is_load_in_flight(&id)
            && !self.doc_sync.is_permanently_deleted(&id)
        {
            if self.has_local_state(&id) {
                self.ensure_loaded_doc_synced(&id, now_ms);
            } else if self.doc_sync.begin_remote_load(&id) == Ok(true) {
                self.dispatch_incremental_load(&id, now_ms);
            }
        }
    }

    pub(crate) fn catalog_progress(&self) -> Option<(bool, usize, usize, bool)> {
        let catalog = &self.doc_sync.catalog;
        if catalog.enabled {
            let (settled, total) = catalog.counts();
            return Some((catalog.ready(), settled, total, catalog.failed()));
        }
        None
    }

    pub(crate) fn catalog_contains(&self, id: &str) -> bool {
        self.doc_sync.catalog.contains(id)
    }

    pub(crate) fn catalog_settled(&self, id: &str) -> bool {
        self.doc_sync.catalog.settled(id)
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn requeue_catalog_docs_after_release(&mut self, ids: Vec<String>) {
        for id in ids {
            self.doc_sync.catalog.enqueue(&id, READY_AT);
        }
    }

    pub(super) fn queue_foreground_load(&mut self, id: &str, now_ms: i64) -> bool {
        if !self.doc_sync.catalog.enabled {
            return false;
        }
        if self.doc_sync.is_permanently_deleted(id)
            || self.doc_sync.catalog.permission_blocked.contains(id)
        {
            return true;
        }
        let priority =
            u8::from(id != self.space_id && parse_table_doc_id(id, &self.user_id).is_none());
        let catalog = &mut self.doc_sync.catalog;
        match catalog.loads.get_mut(id) {
            Some(owner @ LoadOwner::Cold) => {
                *owner = LoadOwner::Promoted;
                self.doc_sync.mark_load_in_flight(id);
            }
            Some(LoadOwner::Promoted | LoadOwner::Foreground { .. }) => {}
            Some(LoadOwner::Cancelling) | None => {
                catalog.foreground.insert((priority, id.to_owned()));
            }
        }
        self.poll_foreground_loads(now_ms);
        true
    }

    fn poll_foreground_loads(&mut self, now_ms: i64) {
        if !self.is_sync_ready() {
            return;
        }
        // A cancellation only blocks its own ID. The catalog budget never delays an editor
        // or the workspace metadata that the editor needs.
        loop {
            let next = self
                .doc_sync
                .catalog
                .foreground
                .iter()
                .find(|(_, id)| !self.doc_sync.catalog.loads.contains_key(id))
                .cloned();
            let Some(next) = next else { break };
            self.doc_sync.catalog.foreground.remove(&next);
            let (priority, id) = next;
            if self.doc_sync.is_permanently_deleted(&id)
                || self.doc_sync.catalog.permission_blocked.contains(&id)
            {
                continue;
            }
            if priority != 0 && !self.catalog_foreground_held(&id) {
                self.doc_sync.catalog.enqueue(&id, READY_AT);
                continue;
            }
            if let Some(full) = self.send_foreground_load(&id, now_ms) {
                self.doc_sync.catalog.remove_queue(&id);
                self.doc_sync
                    .catalog
                    .loads
                    .insert(id, LoadOwner::Foreground { full });
            }
        }
    }

    pub(crate) fn poll_catalog(&mut self, now_ms: i64) -> ClientResult<()> {
        self.poll_foreground_loads(now_ms);
        if !self.is_sync_ready()
            || !self.doc_sync.catalog.enabled
            || !self.doc_sync.is_synced(self.space_id())
        {
            return Ok(());
        }
        self.refresh_catalog_targets()?;
        if self
            .doc_sync
            .catalog
            .loads
            .keys()
            .any(|id| id == self.space_id() || parse_table_doc_id(id, &self.user_id).is_some())
        {
            return Ok(());
        }
        // Each candidate leaves the queue. Dispatch stops when the load or write slots fill.
        while let Some(id) = self.doc_sync.catalog.next_cold(now_ms) {
            if self.doc_sync.is_permanently_deleted(&id) {
                continue;
            }
            if self.catalog_foreground_held(&id)
                || self.doc_sync.has_pending_push(&id)
                || self.doc_sync.is_load_in_flight(&id)
            {
                if self.has_local_state(&id) {
                    self.ensure_loaded_doc_synced(&id, now_ms);
                }
                continue;
            }
            let (Some(address), Some(peer)) = (self.doc_address(&id), &mut self.sync) else {
                break;
            };
            match peer.load(address, now_ms) {
                Ok(()) => {
                    self.doc_sync.catalog.loads.insert(id, LoadOwner::Cold);
                }
                Err(RemoteError::RateLimited { retry_after_ms }) => {
                    self.doc_sync
                        .catalog
                        .retry(&id, now_ms, Some(retry_after_ms.unwrap_or(0)));
                    break;
                }
                Err(RemoteError::TransientNetwork) => {
                    self.doc_sync.catalog.retry(&id, now_ms, None);
                    break;
                }
                Err(_) => self.doc_sync.catalog.fail(&id),
            }
        }
        Ok(())
    }

    fn refresh_catalog_targets(&mut self) -> ClientResult<()> {
        if self.doc_sync.catalog.inventory.is_none() || !self.doc_sync.is_synced(self.space_id()) {
            return Ok(());
        }
        let directory = self.directory.lock_directory();
        let root = directory.db().root();
        let revision = root.revision();
        if self.doc_sync.catalog.root_revision == Some(revision) {
            return Ok(());
        }
        let pages = root.list_pages_shared()?;
        drop(directory);
        let catalog = &self.doc_sync.catalog;
        let targets = pages
            .iter()
            .filter(|page| !page.trashed)
            .filter_map(|page| {
                let target = catalog.inventory.as_ref()?.get(&page.id)?;
                (!self.doc_sync.is_permanently_deleted(&page.id))
                    .then(|| (page.id.clone(), *target))
            })
            .collect();
        let catalog = &mut self.doc_sync.catalog;
        let trashed = pages
            .iter()
            .filter(|page| page.trashed)
            .map(|page| page.id.clone())
            .collect();
        catalog.replace_targets(targets, trashed);
        catalog.root_revision = Some(revision);
        Ok(())
    }

    fn catalog_foreground_held(&self, id: &str) -> bool {
        self.open_docs.contains_key(id)
            || self.unopened_unpushed_docs.contains_key(id)
            || self.doc_sync.catalog.held.contains(id)
            || self.doc_sync.is_loading(id)
    }

    pub(super) fn catalog_inventory(&mut self, timestamps: &BTreeMap<String, i64>, now_ms: i64) {
        if self.doc_sync.catalog.enabled {
            self.doc_sync
                .catalog
                .set_inventory(timestamps.clone(), now_ms);
        }
    }

    pub(super) fn catalog_connected(&mut self, now_ms: i64) {
        if self.doc_sync.catalog.enabled {
            let catalog = &mut self.doc_sync.catalog;
            catalog.disconnect();
            catalog.inventory_due_ms = Some(now_ms);
        }
    }

    pub(super) fn catalog_inventory_due(&mut self, now_ms: i64) {
        let already_repairing = self.doc_sync.is_repair_pending();
        let catalog = &mut self.doc_sync.catalog;
        if !catalog.paused && catalog.inventory_due_ms.is_some_and(|at| now_ms >= at) {
            catalog.inventory_due_ms = None;
            catalog.periodic_inventory = !already_repairing;
            self.doc_sync
                .on_doc_invalidated(now_ms.saturating_sub(super::INVALIDATION_COALESCE_WINDOW_MS));
        }
    }

    pub(crate) fn catalog_inventory_is_periodic(&self) -> bool {
        self.doc_sync.catalog.periodic_inventory
    }

    pub(super) fn catalog_doc_invalidated(&mut self, now_ms: i64) {
        self.doc_sync.catalog.periodic_inventory = false;
        self.doc_sync.on_doc_invalidated(now_ms);
    }

    pub(super) fn catalog_inventory_failed(&mut self, now_ms: i64) {
        if self.doc_sync.catalog.enabled {
            self.doc_sync.catalog.inventory_due_ms = Some(now_ms.saturating_add(1_000));
            self.doc_sync.catalog.inventory_failed = true;
        }
    }

    pub(crate) fn catalog_end_connection(&mut self, revoked: Option<bool>) {
        if !self.doc_sync.catalog.enabled {
            return;
        }
        if let Some(revoked) = revoked {
            self.doc_sync.catalog.invalidate_scope(revoked);
        } else {
            self.doc_sync.catalog.disconnect();
        }
    }

    pub(super) fn catalog_revoke_document(&mut self, id: &str) {
        if !self.doc_sync.catalog.enabled {
            return;
        }
        let catalog = &mut self.doc_sync.catalog;
        catalog.revoke_doc(id);
        if let Some(owner) = catalog.loads.get_mut(id) {
            // The denial may concern a concurrent push. Wait for the load to end.
            *owner = LoadOwner::Cancelling;
        }
    }

    fn release_catalog_subscription(&mut self, id: &str, now_ms: i64) {
        if !self.catalog_foreground_held(id)
            && let Some(address) = self.doc_address(id)
            && let Some(peer) = &mut self.sync
        {
            let _ = peer.unsubscribe(&[address], now_ms);
        }
    }

    /// True when the catalogue consumed the terminal response on its own.
    pub(super) fn catalog_terminal(
        &mut self,
        id: &str,
        response: Option<(&[u8], i64)>,
        failure: Option<&PeerFailureReason>,
        now_ms: i64,
    ) -> bool {
        let owner = self.doc_sync.catalog.loads.remove(id);
        if self.doc_sync.is_permanently_deleted(id) {
            return true;
        }
        if self.doc_sync.catalog.permission_blocked.contains(id) {
            if owner.is_some() {
                self.release_catalog_subscription(id, now_ms);
            }
            return true;
        }
        let Some(owner) = owner else {
            return self.doc_sync.catalog.enabled && !self.doc_sync.is_load_in_flight(id);
        };
        let held = self.catalog_foreground_held(id);
        let needs_push = self.doc_sync.has_pending_push(id);
        let managed = id == self.space_id || parse_table_doc_id(id, &self.user_id).is_some();
        match owner {
            LoadOwner::Cancelling => {}
            LoadOwner::Cold
                if held
                    && (response.is_some()
                        || self.doc_sync.is_load_in_flight(id)
                        || self.has_local_state(id)) =>
            {
                return false;
            }
            LoadOwner::Foreground { .. } | LoadOwner::Promoted if held || managed || needs_push => {
                return false;
            }
            _ => {}
        }
        self.release_catalog_subscription(id, now_ms);
        if owner != LoadOwner::Cancelling || !held {
            self.doc_sync.cancel_catalog_load(id);
        }
        let catalog = &mut self.doc_sync.catalog;
        if matches!(
            owner,
            LoadOwner::Cancelling | LoadOwner::Foreground { full: false }
        ) {
            catalog.enqueue(id, READY_AT);
            return true;
        }
        if needs_push {
            // SQLite hydrates the local edits for the normal reconcile path.
            return true;
        }
        if let Some((update, timestamp_ms)) = response {
            if is_non_empty_update(update)
                && update.len() <= MAX_COLD_UPDATE_BYTES
                && validate_crdt_snapshot_v1_with_budget(
                    update,
                    DEFAULT_REMOTE_INTEGRATION_MAX_STEPS,
                )
                .is_ok()
            {
                catalog.queue_write(id, timestamp_ms, update, false);
            } else {
                catalog.fail(id);
            }
        } else if let Some(PeerFailureReason::RateLimited { retry_after_ms }) = failure {
            catalog.retry(id, now_ms, Some(retry_after_ms.unwrap_or(0)));
        } else if matches!(failure, Some(PeerFailureReason::TransientNetwork)) {
            catalog.retry(id, now_ms, None);
        } else {
            catalog.fail(id);
        }
        true
    }

    pub(super) fn catalog_background_update(&mut self, id: &str, now_ms: i64) -> bool {
        if self.doc_sync.catalog.permission_blocked.contains(id) {
            return true;
        }
        if matches!(
            self.doc_sync.catalog.loads.get(id),
            Some(LoadOwner::Cold | LoadOwner::Cancelling)
        ) && !self.catalog_foreground_held(id)
        {
            self.catalog_doc_invalidated(now_ms);
            return true;
        }
        false
    }

    pub(super) fn catalog_foreground_applied(&mut self, id: &str, timestamp_ms: i64) {
        if id != self.space_id()
            && parse_table_doc_id(id, &self.user_id).is_none()
            && self.has_local_state(id)
            && self.doc_sync.is_entry_settled_on_server(id, true) == Some(true)
        {
            self.doc_sync
                .catalog
                .queue_write(id, timestamp_ms, &[], true);
        }
    }

    pub(super) fn catalog_permission_revoked(&self) -> bool {
        self.sync
            .as_ref()
            .is_some_and(|peer| peer.state() == PeerSyncState::PermissionRevoked)
    }
    pub(super) fn handle_doc_timestamps_loaded(
        &mut self,
        timestamps: &BTreeMap<String, i64>,
        now_ms: i64,
    ) {
        let space_id = &self.space_id;
        let user_id = &self.user_id;
        let open_docs = &self.open_docs;
        let unopened_unpushed_docs = &self.unopened_unpushed_docs;
        let advanced = self
            .doc_sync
            .on_doc_timestamps_loaded(timestamps, now_ms, |id| {
                id == space_id
                    || parse_table_doc_id(id, user_id).is_some()
                    || open_docs.contains_key(id)
                    || unopened_unpushed_docs.contains_key(id)
            });
        if !self.is_sync_ready() {
            return;
        }
        for doc_id in advanced {
            let is_managed = doc_id == self.space_id
                || parse_table_doc_id(&doc_id, &self.user_id).is_some()
                || self.open_docs.contains_key(&doc_id);
            if !is_managed || self.doc_sync.is_permanently_deleted(&doc_id) {
                continue;
            }
            if self.doc_sync.is_load_in_flight(&doc_id) {
                self.doc_sync.mark_stale_reload_needed(&doc_id);
                continue;
            }
            self.dispatch_incremental_load(&doc_id, now_ms);
        }
    }

    pub(super) fn handle_request_failed(
        &mut self,
        op: PeerOperation,
        doc_id: Option<&str>,
        reason: &PeerFailureReason,
        now_ms: i64,
    ) {
        if matches!(op, PeerOperation::Push | PeerOperation::Delete)
            && let Some(id) = doc_id
            && matches!(
                reason,
                PeerFailureReason::QuotaExceeded
                    | PeerFailureReason::ReadOnly
                    | PeerFailureReason::Protocol
            )
        {
            self.doc_sync.on_write_request_failed(id);
        }
        match op {
            PeerOperation::Load | PeerOperation::Subscribe => {
                if let Some(id) = doc_id {
                    self.doc_sync.on_load_request_failed(id);
                }
            }
            PeerOperation::InspectInventory => {
                self.doc_sync.on_load_timestamps_failed(now_ms);
                self.catalog_inventory_failed(now_ms);
            }
            PeerOperation::Delete => {
                if let Some(id) = doc_id {
                    self.doc_sync.mark_delete_failed(id);
                }
            }
            _ => {}
        }
    }
}
