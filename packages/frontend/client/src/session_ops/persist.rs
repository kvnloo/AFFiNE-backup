//! Queue of CRDT updates waiting for the next SQLite flush, with the event time and the sync
//! proof of each row.

use std::hash::{DefaultHasher, Hash, Hasher};

use affine_store::{sync::PushDocIntent, workspace_db::PendingDocUpdate};

use crate::{ClientResult, session::WorkspaceSession};

/// How the server can come to hold the content of a queued row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RowProof {
    /// Nothing ties the row to a push. Only a content check or a reconciliation settles it.
    Unproven,
    /// The content came from the server.
    Remote,
    /// The content went out in the local push with this sequence number.
    Pushed(u64),
}

/// Event time and sync proof of one queued row. SQLite gives the row its clock slot: the event
/// time or 1 ms after the document clock, whichever is later.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RowStamp {
    pub(crate) event_ms: Option<i64>,
    pub(crate) proof: RowProof,
}

impl RowStamp {
    pub(crate) const UNPROVEN: Self = Self {
        event_ms: None,
        proof: RowProof::Unproven,
    };

    pub(crate) const fn remote(event_ms: Option<i64>) -> Self {
        Self {
            event_ms,
            proof: RowProof::Remote,
        }
    }
}

fn update_digest(doc_id: &str, update: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    doc_id.hash(&mut hasher);
    update.hash(&mut hasher);
    hasher.finish()
}

/// A local update that the session handed to the sync engine.
#[derive(Clone, Debug)]
pub(crate) struct LocalPush {
    event_ms: i64,
    seq: u64,
    digest: u64,
}

impl LocalPush {
    /// Stamp for a row that holds exactly the pushed update.
    pub(crate) fn stamp(&self) -> RowStamp {
        RowStamp {
            event_ms: Some(self.event_ms),
            proof: RowProof::Pushed(self.seq),
        }
    }

    /// Stamp for `update`: proven by this push only when it is the pushed update.
    fn stamp_for(&self, update: &PendingDocUpdate) -> RowStamp {
        if update_digest(&update.doc_id, &update.update) == self.digest {
            self.stamp()
        } else {
            RowStamp {
                event_ms: Some(self.event_ms),
                proof: RowProof::Unproven,
            }
        }
    }
}

impl WorkspaceSession {
    pub(crate) fn push_local_doc_update(
        &mut self,
        doc_id: impl Into<String>,
        update: Vec<u8>,
        intent: PushDocIntent,
        now_ms: i64,
    ) -> ClientResult<LocalPush> {
        let doc_id = doc_id.into();
        let digest = update_digest(&doc_id, &update);
        self.sync
            .push_doc_update(doc_id.clone(), update, intent, now_ms)?;
        let seq = self.doc_sync.mark_local_write(&doc_id);
        Ok(LocalPush {
            event_ms: now_ms,
            seq,
            digest,
        })
    }

    /// Queue the pending directory updates for SQLite. An update that `push` sent is proven by
    /// it, and any other one stays unproven.
    pub(crate) fn drain_directory_updates_stamped(&mut self, push: LocalPush) {
        let updates = self
            .directory
            .lock_directory()
            .db_mut()
            .drain_pending_updates();
        for u in updates {
            let stamp = push.stamp_for(&u);
            self.pending_persist_updates.push((u, stamp));
        }
    }

    pub(crate) fn push_stamped_persist_update(
        &mut self,
        update: PendingDocUpdate,
        stamp: RowStamp,
    ) {
        self.pending_persist_updates.push((update, stamp));
    }

    /// Number of queued document updates waiting to be flushed to SQLite WAL.
    pub fn pending_persist_count(&self) -> usize {
        self.directory.lock_directory().db().pending_updates().len()
            + self.pending_persist_updates.len()
    }

    pub(crate) fn drain_stamped_persist_updates(&mut self) -> Vec<(PendingDocUpdate, RowStamp)> {
        let mut out: Vec<(PendingDocUpdate, RowStamp)> = self
            .directory
            .lock_directory()
            .db_mut()
            .drain_pending_updates()
            .into_iter()
            .map(|u| (u, RowStamp::UNPROVEN))
            .collect();
        out.append(&mut self.pending_persist_updates);
        out
    }

    /// Drain every queued document update for a host store that keeps no SQLite row stamps,
    /// such as the IndexedDB store of Web Desktop.
    pub fn drain_persist_updates(&mut self) -> Vec<PendingDocUpdate> {
        self.drain_stamped_persist_updates()
            .into_iter()
            .map(|(update, _)| update)
            .collect()
    }

    /// Enqueue externally returned `PendingDocUpdate`s so the next
    /// `SqliteWorkspaceStore::flush_session_mutations` persists them atomically to SQLite WAL.
    pub fn enqueue_pending_persist_updates(&mut self, updates: Vec<PendingDocUpdate>) {
        for u in updates {
            self.pending_persist_updates.push((u, RowStamp::UNPROVEN));
        }
    }

    /// Restore drained deletion, tombstone-clear, server-held, and update queues after a failed
    /// or cancelled atomic SQLite flush so a subsequent retry commits the exact same mutations
    /// without loss.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn restore_failed_flush(
        &mut self,
        mut deleted_docs: Vec<String>,
        acked_remote_deletes: Vec<String>,
        server_held_docs: Vec<String>,
        mut updates: Vec<(PendingDocUpdate, RowStamp)>,
    ) {
        for existing in std::mem::take(&mut self.pending_deleted_docs) {
            if !deleted_docs.iter().any(|d| d == &existing) {
                deleted_docs.push(existing);
            }
        }
        self.pending_deleted_docs = deleted_docs;
        self.doc_sync
            .restore_acked_deletes_after_failed_flush(acked_remote_deletes);
        self.doc_sync.restore_server_held_docs(server_held_docs);
        let mut tail = std::mem::take(&mut self.pending_persist_updates);
        updates.append(&mut tail);
        self.pending_persist_updates = updates;
    }

    /// Drain document IDs permanently deleted since the last SQLite flush.
    pub fn drain_pending_deleted_docs(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_deleted_docs)
    }
}
