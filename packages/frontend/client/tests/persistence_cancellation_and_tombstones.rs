//! Deterministic integration tests for `flush_session_mutations` future-cancellation safety,
//! cross-restart permanent-delete tombstones, stale `create_document(..., Some(op_id))` replay
//! rejection, skeletonless partial-row baseline guard, read-only backup compatibility, and
//! `WorkspaceRootDoc` reused-`client_id` rotation.

#![cfg(not(target_family = "wasm"))]

use std::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

use affine_client::{
    ClientError, EditorDocMode, HostKind, MemoryHostBridge, SqliteWorkspaceStore, WorkspaceSession,
    WsHandle,
};
use affine_store::{
    sqlite::{SqliteDocStorage, resolve_workspace_db_path},
    sync::SpaceSyncEvent,
    workspace_db::{PageIdSource, WorkspaceRootDoc},
};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};

fn encode_base64_std(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map(u32::from).unwrap_or(0);
        let b2 = chunk.get(2).copied().map(u32::from).unwrap_or(0);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

const WS_URL: &str = "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket";

fn sent_frames(host: &MemoryHostBridge) -> Vec<String> {
    let mut out = Vec::new();
    for h in 0..16u64 {
        if let Some(frames) = host.ws_sent(WsHandle(h)) {
            out.extend(frames.iter().cloned());
        }
    }
    out
}

fn extract_ack_id(frame: &str) -> Option<String> {
    frame
        .strip_prefix("42")
        .and_then(|rest| rest.split('[').next())
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_string)
}

fn join_room_on(session: &mut WorkspaceSession, host: &mut MemoryHostBridge, t: i64) -> bool {
    let before = sent_frames(host).len();
    session.connect_sync(&mut *host, WS_URL, t).unwrap();
    session.on_ws_open(&mut *host, WS_URL, t + 50).unwrap();
    session
        .on_ws_text(
            &mut *host,
            WS_URL,
            r#"0{"sid":"eio-1","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
            t + 100,
        )
        .unwrap();
    session
        .on_ws_text(&mut *host, WS_URL, r#"40{"sid":"sio-1"}"#, t + 150)
        .unwrap();
    let frames = sent_frames(host);
    let join_id = frames[before..]
        .iter()
        .find(|f| f.contains("\"space:join\"") || f.contains("space:join-batch"))
        .and_then(|f| extract_ack_id(f))
        .expect("initial join frame must have ack id");
    let ack = format!(
        r#"43{join_id}[{{"data":{{"clientId":"c-1","success":true,"protocolVersion":1}}}}]"#
    );
    let events = session
        .on_ws_text(&mut *host, WS_URL, &ack, t + 200)
        .unwrap();
    events
        .iter()
        .any(|e| matches!(e, SpaceSyncEvent::Joined { .. }))
}

async fn open_session(store: &SqliteWorkspaceStore, client: u64, t: i64) -> WorkspaceSession {
    store
        .load_workspace_session(
            "u-sync",
            client,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            t,
        )
        .await
        .unwrap()
}

#[test]
fn root_doc_rotates_client_id_when_reopened_with_previously_used_client_id() {
    let mut initial = WorkspaceRootDoc::new("ws-reused-cid", 901);
    initial.initialize_meta().unwrap();
    initial
        .create_page(PageIdSource::Explicit("p-first"), "First", 1_000)
        .unwrap();
    let v1 = initial.encode_update_v1().unwrap();

    let mut reopened = WorkspaceRootDoc::from_update_v1("ws-reused-cid", 901, &v1).unwrap();
    reopened
        .create_page(PageIdSource::Explicit("p-second"), "Second", 2_000)
        .expect("reopened root doc must rotate client_id instead of failing local writes");
    assert_eq!(reopened.list_pages().unwrap().len(), 2);
}

#[tokio::test]
async fn flush_session_mutations_cancellation_preserves_deletes_and_updates_for_retry() {
    let base_dir = std::env::temp_dir().join(format!("affine-flush-cancel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&base_dir).unwrap();

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", "ws-cancel")
        .await
        .unwrap();
    let mut session = open_session(&store, 810, 1_000).await;

    let (doc_del, pending_del_create) = session
        .create_document("To Delete", EditorDocMode::Page, None, 1_100)
        .unwrap();
    store
        .persist_pending_updates(&pending_del_create, None, 1_100)
        .await
        .unwrap();
    let del_id = doc_del.id.as_str().to_string();

    assert!(session.delete_document_permanently(&del_id, 1_200).unwrap());
    let (doc_keep, pending_keep) = session
        .create_document("Keep Me", EditorDocMode::Page, None, 1_250)
        .unwrap();
    let keep_id = doc_keep.id.as_str().to_string();
    session.enqueue_pending_persist_updates(pending_keep);

    let db_path = resolve_workspace_db_path(&base_dir, "workspace", "local", "ws-cancel").unwrap();
    let locker = SqliteDocStorage::new(db_path.to_string_lossy().to_string());
    let write_lock = locker.acquire_immediate_write_lock().await.unwrap();

    {
        let mut cx = Context::from_waker(Waker::noop());
        let mut fut = pin!(store.flush_session_mutations(&mut session, None, 1_300));
        let poll_res = fut.as_mut().poll(&mut cx);
        assert!(
            matches!(poll_res, Poll::Pending),
            "expected flush future to suspend on locked SQLite WAL, got {poll_res:?}"
        );
    }

    write_lock.release().await.unwrap();
    locker.close().await;

    let written = store
        .flush_session_mutations(&mut session, None, 1_400)
        .await
        .unwrap();
    assert!(
        written > 0,
        "cancelled flush must restore batch so retry writes > 0 rows"
    );
    assert!(
        store
            .storage()
            .get_doc_readonly(&del_id)
            .await
            .unwrap()
            .is_none(),
        "retried flush after cancellation must delete target doc from SQLite"
    );
    assert!(
        store
            .storage()
            .get_doc_readonly(&keep_id)
            .await
            .unwrap()
            .is_some(),
        "retried flush after cancellation must persist kept doc updates"
    );

    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn permanent_delete_tombstone_survives_restart_and_blocks_stale_op_id_or_broadcast_resurrection()
 {
    let base_dir =
        std::env::temp_dir().join(format!("affine-delete-tombstone-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&base_dir).unwrap();

    let (deleted_id, stale_payload) = {
        let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-tomb")
            .await
            .unwrap();
        let mut session = open_session(&store, 820, 1_000).await;
        let (d1, p1) = session
            .create_document(
                "Offline Deleted",
                EditorDocMode::Page,
                Some("intent-del-1"),
                1_100,
            )
            .unwrap();
        store
            .persist_pending_updates(&p1, None, 1_100)
            .await
            .unwrap();

        let id1 = d1.id.as_str().to_string();
        let payload = session.doc_update_v1(&id1).unwrap();
        assert!(session.delete_document_permanently(&id1, 1_200).unwrap());
        store
            .flush_session_mutations(&mut session, None, 1_250)
            .await
            .unwrap();
        assert_eq!(
            store
                .storage()
                .list_pending_remote_delete_tombstones()
                .await
                .unwrap(),
            vec![id1.clone()]
        );
        store.checkpoint().await.unwrap();
        store.close().await;
        (id1, payload)
    };

    // 1. Verify read-only open of the workspace succeeds cleanly without mutating tombstones.
    let db_path =
        resolve_workspace_db_path(&base_dir, "workspace", "affine-cloud", "ws-tomb").unwrap();
    {
        let ro_store = SqliteWorkspaceStore::open_existing_file(&db_path)
            .await
            .unwrap();
        let mut ro_session = open_session(&ro_store, 821, 1_800).await;
        assert_eq!(
            ro_store
                .open_or_hydrate_document(&mut ro_session, &deleted_id, 1_850)
                .await
                .err(),
            Some(ClientError::DocNotFound(deleted_id.clone()))
        );
        ro_store.close().await;
    }

    // 2. Restart writable session: tombstone seeds `permanently_deleted_docs`, blocking both
    //    stale `create_document(..., Some("intent-del-1"))` replay and late broadcast updates.
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-tomb")
        .await
        .unwrap();
    let mut restarted = open_session(&store, 822, 2_000).await;
    assert_eq!(
        restarted
            .create_document(
                "Stale Replay",
                EditorDocMode::Page,
                Some("intent-del-1"),
                2_050,
            )
            .err(),
        Some(ClientError::DocNotFound(deleted_id.clone())),
        "stale create_document replay with permanently-deleted op_id must be rejected"
    );
    assert_eq!(
        store
            .open_or_hydrate_document(&mut restarted, &deleted_id, 2_100)
            .await
            .err(),
        Some(ClientError::DocNotFound(deleted_id.clone()))
    );

    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-tomb");
    assert!(join_room_on(&mut restarted, &mut host, 2_150));
    let b64 = encode_base64_std(&stale_payload);
    let broadcast = format!(
        r#"42["space:broadcast-doc-updates",{{"spaceType":"workspace","spaceId":"ws-tomb","docId":"{deleted_id}","updates":["{b64}"],"timestamp":2200,"editor":"peer-1"}}]"#
    );
    restarted
        .on_ws_text(&mut host, WS_URL, &broadcast, 2_200)
        .unwrap();
    store
        .flush_session_mutations(&mut restarted, None, 2_250)
        .await
        .unwrap();
    assert!(
        store
            .storage()
            .get_doc_readonly(&deleted_id)
            .await
            .unwrap()
            .is_none(),
        "late broadcast for tombstoned doc must never resurrect SQLite rows"
    );

    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn skeletonless_partial_row_on_disk_never_hydrates_as_complete_document() {
    let base_dir =
        std::env::temp_dir().join(format!("affine-skeletonless-guard-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&base_dir).unwrap();

    let mut remote_peer = PageDocSession::new("doc-partial", 830).unwrap();
    remote_peer
        .add_block(
            "root",
            BlockSpec::Page {
                title: "Cloud Doc".into(),
            },
            None,
            None,
            1_000,
        )
        .unwrap();
    remote_peer
        .add_block(
            "note-1",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1_000,
        )
        .unwrap();
    remote_peer
        .add_block(
            "p-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Baseline text".into(),
            },
            Some("note-1"),
            None,
            1_000,
        )
        .unwrap();
    let sv_after_base = remote_peer.encode_state_vector_v1().unwrap();
    remote_peer
        .insert_text("p-1", "prop:text", 13, " + Delta", 1_100)
        .unwrap();
    let delta_only = remote_peer.encode_diff_v1(&sv_after_base).unwrap();

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-partial")
        .await
        .unwrap();
    let _ = open_session(&store, 831, 1_200).await;
    store
        .storage()
        .push_update("doc-partial", &delta_only, 1_300)
        .await
        .unwrap();

    let mut session = open_session(&store, 832, 2_000).await;
    assert_eq!(
        store
            .open_or_hydrate_document(&mut session, "doc-partial", 2_100)
            .await
            .err(),
        Some(ClientError::DocumentLoading("doc-partial".into())),
        "skeletonless delta row lacking root block must return DocumentLoading instead of empty doc"
    );
    assert!(!session.is_doc_loaded("doc-partial"));

    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}
