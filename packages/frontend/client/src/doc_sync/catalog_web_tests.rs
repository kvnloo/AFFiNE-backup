use affine_store::workspace_db::{FolderRow, PageIdSource, WorkspaceDb, WorkspaceDbTableName};
use affine_store::{CommitReceipt, LocalSeq, PeerSyncEvent};
use blocksuite_playground_doc::session::PageDocSession;

use super::{
    catalog::LoadOwner,
    realtime_tests::{
        ScriptedPeer, catalog_inventory, catalog_loaded, catalog_session, catalog_system_ready,
        typed_states,
    },
};
use crate::WorkspaceSession;

const PAGE: &str = "doc-00000";

#[test]
fn web_catalog_completion_waits_for_the_local_body_of_a_dirty_page() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    session.restore_web_replica_mutations([], []);
    let address = session.doc_address(PAGE).unwrap();
    catalog_inventory(&mut session, &peer, 1, 5);
    assert_eq!(
        peer.with(|s| s.loads.clone()),
        std::slice::from_ref(&address)
    );
    session.set_catalog_foreground(std::slice::from_ref(&address));
    session.set_web_local_read_barrier([PAGE.to_owned()].into_iter().collect());
    let remote = typed_states(&["server body"]).remove(0);
    catalog_loaded(&peer, address.clone(), &remote, 10);
    session.process_sync_events(6).unwrap();
    assert!(!session.is_doc_loaded(PAGE));
    assert!(session.pending_catalog_writes().is_empty());

    let local = typed_states(&["durable local changes"]).remove(0);
    let mut page = PageDocSession::new(PAGE, 12).unwrap();
    page.apply_remote_update_v1(&local).unwrap();
    session.register_loaded_doc(PAGE, page);
    session.set_web_local_read_barrier(Default::default());
    session.request_foreground_doc(&address, 7);
    assert!(matches!(
        session.doc_sync.catalog.loads.get(PAGE),
        Some(LoadOwner::Foreground { full: false })
    ));
    assert_eq!(peer.with(|s| s.loads.len()), 2);
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_release_frees_stored_receipts_so_the_next_unpushed_page_gets_its_turn() {
    const BATCH: usize = 16;
    let (mut session, peer) = catalog_session(BATCH + 1, None);
    catalog_system_ready(&mut session);
    let ids: Vec<_> = (0..=BATCH).map(|i| format!("doc-{i:05}")).collect();
    session.restore_web_replica_mutations(ids.clone(), []);
    session.set_web_local_read_barrier(ids.iter().cloned().collect());
    session.poll_web_reconciliation(ids.iter().map(String::as_str), 4);
    assert!(peer.with(|s| s.loads.is_empty()));

    let state = typed_states(&["local"]).remove(0);
    for id in &ids[..BATCH] {
        let mut page = PageDocSession::new(id, 7).unwrap();
        page.apply_remote_update_v1(&state).unwrap();
        session.merge_web_unopened_doc(id.clone(), page).unwrap();
    }
    assert!(session.unpushed_subdocs_to_hydrate(BATCH).is_empty());

    session.set_web_local_read_barrier([ids[BATCH].clone()].into_iter().collect());
    session.poll_web_reconciliation(ids.iter().map(String::as_str), 5);
    assert_eq!(peer.with(|s| s.diffs), BATCH);
    assert_eq!(peer.with(|s| s.loads.len()), BATCH);
    for id in &ids[..BATCH] {
        catalog_loaded(&peer, session.doc_address(id).unwrap(), &state, 6);
    }
    session.process_sync_events(6).unwrap();
    assert_eq!(peer.with(|s| s.pushes.len()), BATCH);
    let mark = session.doc_release_mark();
    session.release_settled_unopened_docs();
    assert_eq!(session.doc_release_mark(), mark);
    assert_eq!(
        session.unopened_unpushed_docs.len(),
        BATCH,
        "no receipt yet"
    );

    session.note_doc_write_queued(&ids[0], 1);
    for id in &ids[..BATCH] {
        let receipt = CommitReceipt {
            address: session.doc_address(id).unwrap(),
            seq: LocalSeq(1),
        };
        peer.with(|s| {
            s.events.push(PeerSyncEvent::Committed {
                receipt,
                timestamp_ms: 7,
            });
        });
    }
    session.process_sync_events(7).unwrap();
    assert!(
        ids[..BATCH]
            .iter()
            .all(|id| session.doc_sync.is_push_acked(id, 1))
    );
    assert!(!session.doc_sync.is_push_acked(&ids[BATCH], 1));
    // The host stores the changes that the answers brought.
    session.drain_persist_updates();
    session.release_settled_unopened_docs();
    assert_eq!(session.doc_release_mark(), mark + 1);
    let held: Vec<_> = session.unopened_unpushed_docs.keys().collect();
    assert_eq!(held, [&ids[0]], "its last write is not stored yet");
    assert_eq!(session.unpushed_subdocs_to_hydrate(BATCH), ids[BATCH..]);

    session.confirm_doc_write_persisted(&ids[0], 1);
    session.release_settled_unopened_docs();
    assert!(session.unopened_unpushed_docs.is_empty());

    let id = &ids[BATCH];
    let mut page = PageDocSession::new(id, 7).unwrap();
    page.apply_remote_update_v1(&state).unwrap();
    session.merge_web_unopened_doc(id.clone(), page).unwrap();
    assert!(!session.is_doc_loaded(id));
    session.set_web_local_read_barrier(Default::default());
    session.poll_web_reconciliation([id.as_str()], 8);
    assert_eq!(peer.with(|s| s.diffs), BATCH + 1);
    assert_eq!(
        peer.with(|s| s.loads.last().cloned()),
        session.doc_address(id)
    );
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_start_reconciles_one_unopened_page_and_managed_docs_after_their_reads() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    let root = session.space_id().to_owned();
    let table = session.managed_workspace_table_ids().remove(0);
    let ids = [root, table, PAGE.to_owned()];
    session.restore_web_replica_mutations(ids.clone(), []);
    session.set_web_local_read_barrier(ids.iter().cloned().collect());
    session.poll_web_reconciliation(ids.iter().map(String::as_str), 4);
    assert!(peer.with(|s| s.loads.is_empty()));

    let root_bytes = session.local_doc_state_v1(&ids[0]).unwrap();
    {
        use affine_store::workspace_db::WORKSPACE_DB_TABLE_NAMES;
        let mut directory = session.directory().lock_directory();
        directory
            .db_mut()
            .apply_remote_root_update(&root_bytes)
            .unwrap();
        directory
            .db_mut()
            .load_db_table(WORKSPACE_DB_TABLE_NAMES[0], &[0, 0])
            .unwrap();
    }
    let state = typed_states(&["pending local state"]).remove(0);
    let mut page = PageDocSession::new(PAGE, 7).unwrap();
    page.apply_remote_update_v1(&state).unwrap();
    session.merge_web_unopened_doc(PAGE.into(), page).unwrap();
    assert_eq!(session.unopened_loaded_doc_count(), 1);
    assert!(ids.iter().all(|id| !session.is_doc_loaded(id)));
    session.set_web_local_read_barrier(Default::default());
    session.poll_web_reconciliation(ids.iter().map(String::as_str), 5);
    assert_eq!(peer.with(|s| s.diffs), ids.len());
    for id in &ids {
        let address = session.doc_address(id).unwrap();
        let state = session.local_doc_state_v1(id).unwrap();
        catalog_loaded(&peer, address.clone(), &state, 6);
        peer.with(|s| {
            s.events.push(PeerSyncEvent::Committed {
                receipt: CommitReceipt {
                    address,
                    seq: LocalSeq(1),
                },
                timestamp_ms: 7,
            })
        });
    }
    session.process_sync_events(7).unwrap();
    assert!(ids.iter().all(|id| session.doc_sync.is_push_acked(id, 1)));
    session.drain_persist_updates();
    session.release_settled_unopened_docs();
    assert_eq!(session.unopened_loaded_doc_count(), 0);
}

#[test]
fn web_release_mark_changes_only_when_an_unopened_page_leaves() {
    let (mut session, _) = catalog_session(1, None);
    let mark = session.doc_release_mark();
    session.release_settled_unopened_docs();
    assert!(session.take_unopened_unpushed_doc(PAGE).is_none());
    assert_eq!(session.doc_release_mark(), mark);
    let page = PageDocSession::new(PAGE, 7).unwrap();
    session.merge_web_unopened_doc(PAGE.into(), page).unwrap();
    assert!(session.take_unopened_unpushed_doc(PAGE).is_some());
    assert_eq!(session.doc_release_mark(), mark + 1);
}

#[test]
fn web_catalog_confirmed_tombstone_discards_a_foreground_page_with_a_pending_write() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    let page = PageDocSession::new(PAGE, 7).unwrap();
    session.register_loaded_doc(PAGE, page);
    session.restore_web_replica_mutations([PAGE.to_owned()], []);
    let address = session.doc_address(PAGE).unwrap();
    session.set_catalog_foreground(std::slice::from_ref(&address));

    session.discard_web_replica_writes(PAGE, true);
    session.request_foreground_doc(&address, 5);
    session.poll_web_reconciliation([PAGE], 5);
    assert!(session.is_permanently_deleted(PAGE));
    assert!(!session.is_doc_loaded(PAGE));
    assert!(peer.with(|s| s.loads.is_empty() && s.pushes.is_empty()));
    assert!(session.drain_pending_deleted_docs().is_empty());
}

fn broadcast_behind_disk_barrier(
    session: &mut WorkspaceSession,
    peer: &ScriptedPeer,
    updates: &[(&str, &[u8])],
) {
    let events = updates
        .iter()
        .map(|(id, update)| PeerSyncEvent::Updated {
            address: session.doc_address(id).unwrap(),
            updates_v1: vec![update.to_vec()],
            timestamp_ms: 5,
        })
        .collect::<Vec<_>>();
    session.set_web_local_read_barrier(updates.iter().map(|(id, _)| (*id).to_owned()).collect());
    peer.with(|script| script.events.extend(events));
    session.process_sync_events(5).unwrap();
    assert!(session.drain_persist_updates().is_empty());
    assert!(
        updates
            .iter()
            .all(|(id, _)| session.doc_sync.has_subscription_gap(id))
    );
    session.set_web_local_read_barrier(Default::default());
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_barrier_release_repairs_the_root_and_a_managed_table() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    session.restore_web_replica_mutations([], []);
    let root = session.space_id().to_owned();
    let folders = WorkspaceDbTableName::Folders;
    let table = folders.local_doc_id();
    let root_before = session.local_doc_state_v1(&root).unwrap();
    let mut remote =
        WorkspaceDb::from_root_update_v1(&root, "alice", 18, &root_before, &[]).unwrap();
    let added = "added-behind-barrier";
    let root_update = remote
        .create_page(PageIdSource::Explicit(added), "Remote page", 5)
        .unwrap()
        .update
        .unwrap();
    let table_update = remote
        .upsert_db_row(
            folders,
            &FolderRow {
                id: "remote-folder".into(),
                parent_id: None,
                data: "Remote folder".into(),
                folder_type: "folder".into(),
                index: "a0".into(),
            },
        )
        .unwrap();
    session
        .directory()
        .lock_directory()
        .db_mut()
        .load_db_table(folders, &[0, 0])
        .unwrap();
    session.doc_sync.on_doc_loaded(&table, 3);
    assert!(session.doc_sync.is_synced(&root) && session.doc_sync.is_synced(&table));

    broadcast_behind_disk_barrier(
        &mut session,
        &peer,
        &[(&root, &root_update), (&table, &table_update)],
    );
    assert!(peer.with(|s| s.loads.is_empty()));
    session.process_sync_events(6).unwrap();
    let root_address = session.doc_address(&root).unwrap();
    let table_address = session.doc_address(&table).unwrap();
    assert_eq!(peer.with(|s| s.diffs), 2);
    assert_eq!(
        peer.with(|s| s.loads.clone()),
        [table_address.clone(), root_address.clone()]
    );
    catalog_loaded(&peer, root_address, &root_update, 5);
    catalog_loaded(&peer, table_address, &table_update, 5);
    session.process_sync_events(7).unwrap();
    let persisted = session.drain_persist_updates();
    assert_eq!(
        persisted
            .iter()
            .map(|update| update.doc_id.as_str())
            .collect::<Vec<_>>(),
        [root.as_str(), table.as_str()]
    );
    let directory = session.directory().lock_directory();
    assert!(
        directory
            .db()
            .root()
            .list_pages()
            .unwrap()
            .iter()
            .any(|page| page.id == added)
    );
    assert!(
        directory
            .db()
            .has_db_row_entry(folders, "remote-folder")
            .unwrap()
    );
    assert_eq!(peer.with(|s| s.loads.len()), 2);
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_barrier_release_repairs_the_root_after_an_in_flight_load() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    session.restore_web_replica_mutations([], []);
    let root = session.space_id().to_owned();
    session.dispatch_incremental_load(&root, 4);
    assert!(matches!(
        session.doc_sync.catalog.loads.get(&root),
        Some(LoadOwner::Foreground { full: false })
    ));
    let root_before = session.local_doc_state_v1(&root).unwrap();
    let mut remote =
        WorkspaceDb::from_root_update_v1(&root, "alice", 18, &root_before, &[]).unwrap();
    let update = remote
        .create_page(PageIdSource::Explicit("remote-page"), "Remote page", 5)
        .unwrap()
        .update
        .unwrap();
    broadcast_behind_disk_barrier(&mut session, &peer, &[(&root, &update)]);
    session.process_sync_events(6).unwrap();
    assert_eq!(peer.with(|s| s.diffs), 1);
    let address = session.doc_address(&root).unwrap();
    catalog_loaded(&peer, address.clone(), &[0, 0], 4);
    session.process_sync_events(7).unwrap();
    assert_eq!(peer.with(|s| s.diffs), 2);
    assert_eq!(peer.with(|s| s.loads.clone()), [address.clone(), address]);
}

#[test]
fn web_catalog_barrier_release_repairs_a_synced_unopened_page() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    session.restore_web_replica_mutations([], []);
    let updates = typed_states(&["stored", "remote change"]);
    let mut page = PageDocSession::new(PAGE, 12).unwrap();
    page.apply_remote_update_v1(&updates[0]).unwrap();
    session
        .merge_web_unopened_doc(PAGE.to_owned(), page)
        .unwrap();
    session.doc_sync.on_doc_loaded(PAGE, 3);
    assert!(!session.is_doc_loaded(PAGE));
    assert!(session.doc_sync.is_synced(PAGE));
    assert!(!session.doc_sync.needs_reconcile_push(PAGE));
    broadcast_behind_disk_barrier(&mut session, &peer, &[(PAGE, &updates[1])]);
    assert!(peer.with(|s| s.loads.is_empty()));
    session.process_sync_events(6).unwrap();
    let address = session.doc_address(PAGE).unwrap();
    assert_eq!(peer.with(|s| s.diffs), 1);
    assert_eq!(
        peer.with(|s| s.loads.clone()),
        std::slice::from_ref(&address)
    );
    catalog_loaded(&peer, address, &updates[1], 5);
    session.process_sync_events(7).unwrap();
    assert_eq!(session.drain_persist_updates().len(), 1);
    assert!(!session.is_doc_loaded(PAGE));
    assert_eq!(peer.with(|s| s.loads.len()), 1);
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_barrier_release_requeues_root_gap_during_spent_repair() {
    let (mut session, peer, before) = root_repair_in_flight();
    let root = session.space_id().to_owned();
    let address = session.doc_address(&root).unwrap();
    let mut remote = WorkspaceDb::from_root_update_v1(&root, "alice", 18, &before, &[]).unwrap();
    let update = remote
        .create_page(PageIdSource::Explicit("missed-page"), "Remote", 5)
        .unwrap()
        .update
        .unwrap();
    session.drain_persist_updates();
    broadcast_behind_disk_barrier(&mut session, &peer, &[(&root, &update)]);
    session.poll_web_reconciliation([root.as_str()], 6);
    session.process_sync_events(6).unwrap();
    assert_eq!(peer.with(|s| s.loads.len()), 2);
    catalog_loaded(&peer, address.clone(), &before, 4);
    session.poll_web_reconciliation([root.as_str()], 7);
    session.process_sync_events(7).unwrap();
    assert_eq!(peer.with(|s| s.pushes.len()), 1);
    peer.with(|s| {
        s.events.push(PeerSyncEvent::Committed {
            receipt: CommitReceipt {
                address: address.clone(),
                seq: LocalSeq(1),
            },
            timestamp_ms: 8,
        })
    });
    session.poll_web_reconciliation([root.as_str()], 8);
    session.process_sync_events(8).unwrap();
    assert!(session.doc_sync.is_push_acked(&root, 1));
    session.process_sync_events(60003).unwrap();
    peer.with(|s| {
        s.events.push(PeerSyncEvent::Inventory {
            timestamps: [(address.clone(), 8)].into_iter().collect(),
        })
    });
    session.process_sync_events(60004).unwrap();
    assert!(
        session
            .directory()
            .lock_directory()
            .db()
            .root()
            .get_page("missed-page")
            .unwrap()
            .is_none()
    );
    assert_eq!(peer.with(|s| (s.loads.len(), s.diffs)), (3, 2));
    catalog_loaded(&peer, address, &update, 8);
    session.process_sync_events(60005).unwrap();
    for page in ["local-page", "missed-page"] {
        assert!(
            session
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page(page)
                .unwrap()
                .is_some()
        );
    }
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_receives_a_valid_root_repair_before_the_disk_read_finishes() {
    let (mut session, peer, before) = root_repair_in_flight();
    let root = session.space_id().to_owned();
    let address = session.doc_address(&root).unwrap();

    // A new local read starts before the full answer comes in.
    session.set_web_local_read_barrier([root.clone()].into_iter().collect());
    catalog_loaded(&peer, address.clone(), &before, 3);
    session.process_sync_events(5).unwrap();
    assert!(peer.with(|s| s.pushes.is_empty()));
    assert_eq!(peer.with(|s| (s.loads.len(), s.diffs)), (2, 1));

    session.set_web_local_read_barrier(Default::default());
    session.poll_web_reconciliation([root.as_str()], 6);
    session.process_sync_events(6).unwrap();
    // The server still holds version 3. Only this replica has a new page.
    peer.with(|s| {
        s.events.push(PeerSyncEvent::Inventory {
            timestamps: [(address.clone(), 3)].into_iter().collect(),
        })
    });
    session.process_sync_events(60004).unwrap();
    session.poll_web_reconciliation([root.as_str()], 60005);
    session.process_sync_events(60005).unwrap();
    let (loads, diffs, pushes) = peer.with(|s| (s.loads.len(), s.diffs, s.pushes.len()));
    assert_eq!(loads - diffs, 1, "only one full repair");
    if pushes == 0 {
        assert_eq!((loads, diffs), (3, 2), "the dirty root must resume");
        catalog_loaded(&peer, address, &before, 3);
        session.process_sync_events(60006).unwrap();
    }
    assert_eq!(peer.with(|s| s.pushes.len()), 1);
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_keeps_repair_spent_for_rejected_replies_behind_the_disk_barrier() {
    use affine_store::{DocDiff, PeerFailureReason};

    for (case, blocked, owned) in [
        ("malformed update", false, true),
        ("protocol failure", false, true),
        ("permission blocked", true, true),
        ("unowned late reply", false, false),
    ] {
        let (mut session, peer) = catalog_session(1, None);
        catalog_system_ready(&mut session);
        catalog_inventory(&mut session, &peer, 0, 2);
        let root = session.space_id().to_owned();
        let valid = session.local_doc_state_v1(&root).unwrap();
        session.restore_web_replica_mutations([root.clone()], []);
        assert!(session.doc_sync.take_load_repair(&root));
        session.doc_sync.spend_due_load_repair(&root);
        if owned {
            session.doc_sync.mark_load_in_flight(&root);
            session
                .doc_sync
                .catalog
                .loads
                .insert(root.clone(), LoadOwner::Foreground { full: true });
        }
        if blocked {
            session
                .doc_sync
                .catalog
                .permission_blocked
                .insert(root.clone());
        }
        session.set_web_local_read_barrier([root.clone()].into_iter().collect());

        let diff = DocDiff {
            update_v1: if case == "malformed update" {
                vec![0xff]
            } else {
                valid
            },
            state_vector_v1: vec![0],
        };
        let (response, failure) = if case == "protocol failure" {
            (None, Some(&PeerFailureReason::Protocol))
        } else {
            (Some((&diff, 3)), None)
        };
        assert!(
            session.catalog_terminal(&root, response, failure, 4),
            "{case}"
        );
        assert!(session.doc_sync.is_load_repair_spent(&root), "{case}");
        assert!(peer.with(|s| s.pushes.is_empty()), "{case}");

        session.set_web_local_read_barrier(Default::default());
        session.poll_web_reconciliation([root.as_str()], 5);
        session.process_sync_events(5).unwrap();
        assert!(session.doc_sync.is_load_repair_spent(&root), "{case}");
        assert_eq!(
            peer.with(|s| (s.loads.len(), s.diffs, s.pushes.len())),
            (0, 0, 0),
            "{case}"
        );
    }
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_bad_vector_full_repair_keeps_repair_spent() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    catalog_inventory(&mut session, &peer, 0, 2);
    let root = session.space_id().to_owned();
    let address = session.doc_address(&root).unwrap();
    let before = session.local_doc_state_v1(&root).unwrap();
    session
        .directory()
        .lock_directory()
        .db_mut()
        .create_page(PageIdSource::Explicit("local-page"), "Local", 3)
        .unwrap();
    session.restore_web_replica_mutations([root.clone()], []);
    session.poll_web_reconciliation([root.as_str()], 3);
    let damaged = || {
        peer.with(|s| {
            s.events.push(PeerSyncEvent::Loaded {
                address: address.clone(),
                diff: affine_store::DocDiff {
                    update_v1: before.clone(),
                    state_vector_v1: vec![0xff; 12],
                },
                timestamp_ms: 3,
            })
        })
    };
    damaged();
    assert!(session.process_sync_events(4).is_err());
    assert_eq!(peer.with(|s| (s.loads.len(), s.diffs)), (2, 1));
    assert!(session.doc_sync.is_load_repair_spent(&root));
    session.set_web_local_read_barrier([root.clone()].into_iter().collect());
    damaged();
    session.process_sync_events(5).unwrap();
    let spent = session.doc_sync.is_load_repair_spent(&root);
    session.set_web_local_read_barrier(Default::default());
    session.poll_web_reconciliation([root.as_str()], 6);
    session.process_sync_events(6).unwrap();
    if session.doc_sync.is_load_in_flight(&root) {
        damaged();
        assert!(session.process_sync_events(7).is_err());
    }
    let counts = peer.with(|s| (s.loads.len(), s.diffs, s.pushes.len()));
    assert_eq!(counts, (2, 1, 0));
    assert!(spent);
}

#[cfg(not(target_family = "wasm"))]
fn root_repair_in_flight() -> (WorkspaceSession, ScriptedPeer, Vec<u8>) {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    catalog_inventory(&mut session, &peer, 0, 2);
    let root = session.space_id().to_owned();
    let address = session.doc_address(&root).unwrap();
    let before = session.local_doc_state_v1(&root).unwrap();
    session
        .directory()
        .lock_directory()
        .db_mut()
        .create_page(PageIdSource::Explicit("local-page"), "Local", 3)
        .unwrap();
    session.restore_web_replica_mutations([root.clone()], []);
    session.poll_web_reconciliation([root.as_str()], 3);
    peer.with(|s| {
        s.events.push(PeerSyncEvent::RequestFailed {
            operation: affine_store::PeerOperation::Load,
            address: Some(address.clone()),
            reason: affine_store::PeerFailureReason::Protocol,
        })
    });
    session.poll_web_reconciliation([root.as_str()], 4);
    session.process_sync_events(4).unwrap();
    assert_eq!(peer.with(|s| (s.loads.len(), s.diffs)), (2, 1));
    assert!(matches!(
        session.doc_sync.catalog.loads.get(&root),
        Some(LoadOwner::Foreground { full: true })
    ));
    assert!(session.doc_sync.is_load_repair_spent(&root));
    (session, peer, before)
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_a_bad_vector_behind_the_disk_barrier_cannot_buy_another_full_load() {
    let (mut session, peer, before) = root_repair_in_flight();
    let root = session.space_id().to_owned();
    let address = session.doc_address(&root).unwrap();
    let answer = |update: Vec<u8>| {
        peer.with(|s| {
            s.events.push(PeerSyncEvent::Loaded {
                address: address.clone(),
                diff: affine_store::DocDiff {
                    state_vector_v1: vec![0xff; 12],
                    update_v1: update,
                },
                timestamp_ms: 3,
            })
        });
    };
    session.set_web_local_read_barrier([root.clone()].into_iter().collect());
    answer(before);
    let _ = session.process_sync_events(5);
    assert!(peer.with(|s| s.pushes.is_empty()));
    session.set_web_local_read_barrier(Default::default());
    session.poll_web_reconciliation([root.as_str()], 6);
    session.process_sync_events(6).unwrap();
    if session.doc_sync.is_load_in_flight(&root) {
        answer(vec![0, 0]);
        let _ = session.process_sync_events(7);
    }
    assert_eq!(
        peer.with(|s| (s.loads.len(), s.diffs, s.pushes.len())),
        (2, 1, 0)
    );
    assert!(session.doc_sync.has_pending_push(&root));
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_barrier_diff_failure_keeps_full_repair_spent() {
    for transient in [false, true] {
        let (mut session, peer, before) = root_repair_in_flight();
        let root = session.space_id().to_owned();
        let address = session.doc_address(&root).unwrap();
        session.set_web_local_read_barrier([root.clone()].into_iter().collect());
        catalog_loaded(&peer, address.clone(), &before, 3);
        session.process_sync_events(5).unwrap();
        assert!(peer.with(|s| s.pushes.is_empty()));

        session.set_web_local_read_barrier(Default::default());
        session.poll_web_reconciliation([root.as_str()], 6);
        session.process_sync_events(6).unwrap();
        assert_eq!(peer.with(|s| (s.loads.len(), s.diffs)), (3, 2));

        let event = if transient {
            PeerSyncEvent::RequestFailed {
                operation: affine_store::PeerOperation::Load,
                address: Some(address),
                reason: affine_store::PeerFailureReason::TransientNetwork,
            }
        } else {
            PeerSyncEvent::Loaded {
                address,
                diff: affine_store::DocDiff {
                    update_v1: vec![0, 0],
                    state_vector_v1: vec![0xff; 12],
                },
                timestamp_ms: 3,
            }
        };
        peer.with(|s| s.events.push(event));
        assert_eq!(session.process_sync_events(7).is_ok(), transient);
        session.poll_web_reconciliation([root.as_str()], 8);
        session.process_sync_events(8).unwrap();
        assert_eq!(
            peer.with(|s| (s.loads.len(), s.diffs, s.pushes.len())),
            (3, 2, 0)
        );
        assert!(session.doc_sync.is_load_repair_spent(&root));
    }
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_a_second_disk_scan_does_not_strand_a_dirty_root() {
    use affine_store::DocDiff;
    use blocksuite_playground_doc::crdt_v1::validate_crdt_snapshot_v1;

    for case in ["empty diff", "incremental diff", "bad update", "bad vector"] {
        let (mut session, peer, before) = root_repair_in_flight();
        let root = session.space_id().to_owned();
        let address = session.doc_address(&root).unwrap();
        let mut remote =
            WorkspaceDb::from_root_update_v1(&root, "alice", 18, &before, &[]).unwrap();
        let baseline = remote
            .create_page(PageIdSource::Explicit("first-remote-page"), "Remote", 3)
            .unwrap()
            .update
            .unwrap();
        session
            .directory()
            .lock_directory()
            .db_mut()
            .apply_remote_root_update(&baseline)
            .unwrap();
        let update = remote
            .create_page(PageIdSource::Explicit("next-remote-page"), "Remote", 3)
            .unwrap()
            .update
            .unwrap();
        assert!(validate_crdt_snapshot_v1(&update).is_err());
        session.set_web_local_read_barrier([root.clone()].into_iter().collect());
        catalog_loaded(&peer, address.clone(), &before, 3);
        session.process_sync_events(5).unwrap();
        session.set_web_local_read_barrier(Default::default());
        session.poll_web_reconciliation([root.as_str()], 6);
        session.process_sync_events(6).unwrap();
        assert_eq!(peer.with(|s| (s.loads.len(), s.diffs)), (3, 2));

        let mut diff = DocDiff {
            update_v1: match case {
                "empty diff" => vec![0, 0],
                "bad update" => vec![0xff],
                _ => update,
            },
            state_vector_v1: remote.root().encode_state_vector_v1().unwrap(),
        };
        if case == "bad vector" {
            diff.state_vector_v1 = vec![0xff; 12];
        }
        let reply = PeerSyncEvent::Loaded {
            address,
            diff,
            timestamp_ms: 3,
        };
        session.set_web_local_read_barrier([root.clone()].into_iter().collect());
        peer.with(|s| s.events.push(reply.clone()));
        session.process_sync_events(7).unwrap();
        assert!(peer.with(|s| s.pushes.is_empty()));
        session.set_web_local_read_barrier(Default::default());
        session.poll_web_reconciliation([root.as_str()], 8);
        session.process_sync_events(8).unwrap();

        let accepted = matches!(case, "empty diff" | "incremental diff");
        let expected = if accepted { (4, 3) } else { (3, 2) };
        assert_eq!(peer.with(|s| (s.loads.len(), s.diffs)), expected, "{case}");
        assert!(session.doc_sync.is_load_repair_spent(&root), "{case}");
        if accepted {
            peer.with(|s| s.events.push(reply));
            session.process_sync_events(9).unwrap();
        }
        assert_eq!(
            peer.with(|s| s.pushes.len()),
            usize::from(accepted),
            "{case}"
        );
    }
}
