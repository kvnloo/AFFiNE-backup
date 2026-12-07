#![cfg(not(target_arch = "wasm32"))]

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    io::Write as _,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    HostKind, WorkspaceSession,
    auth::AccountAccess,
    remote::{
        BlobManagementPort, BlobReceipt, BlobReceiptKind, DocumentPeer, ManagedBlob, PeerInput,
        PeerTransportAction, PushUpdate, RemoteFuture, RemoteResult, WorkspaceCapabilities,
    },
};
use affine_store::{AccountScope, DocAddress, PeerSyncEvent, PeerSyncState, directory::DocMode};
use ui::{
    AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, px,
    size,
};
use ui_tokens::ThemeMode;
use y_octo::{Any, DocOptions, Value};

use super::{backup_allowed, blobs::PAGE_SIZE};
use crate::{
    DesktopAppState, WorkspaceKind,
    cloud::{CloudBinding, DesktopCollabPorts},
    doc_store::{DesktopDocStore, DocHydrationState, SessionWriter},
    register_desktop_fonts,
    settings_modal::{file_save::replace_file, pages::Page, tests::Session},
    workbench::{DesktopShellView, LocalDocStore, StoredBlobs, StoredWorkspaces},
};

const NOW: i64 = 1_764_400_000_000;
const ROWS: &str = "desktop.settings.storage.unused_blobs.row";
const NOTICE: &str = "desktop.settings.storage.unused_blobs.notice";

/// A Yjs V1 update that adds block `block_id` with `prop` set to `value` to a page.
fn reference_update(client: u64, block_id: &str, flavour: &str, prop: &str, value: Any) -> Vec<u8> {
    let doc = DocOptions::from_identity(client, String::new()).build();
    let mut blocks = doc.get_or_create_map("blocks").unwrap();
    let mut block = doc.create_map().unwrap();
    block
        .insert("sys:id".into(), Any::String(block_id.into()))
        .unwrap();
    block
        .insert("sys:flavour".into(), Any::String(flavour.into()))
        .unwrap();
    block.insert(prop.into(), value).unwrap();
    blocks.insert(block_id.into(), Value::Map(block)).unwrap();
    doc.encode_update_v1().unwrap()
}

fn keys(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|key| (*key).to_owned()).collect()
}

#[test]
fn backup_requires_confirmed_ownership_for_cloud_workspaces() {
    use crate::WorkspaceKind::{Cloud, Local};
    for (kind, owner, expected) in [
        (Local, None, true),
        (Cloud, Some(true), true),
        (Cloud, Some(false), false),
        (Cloud, None, false),
    ] {
        assert_eq!(backup_allowed(kind, owner), expected);
    }
}

#[test]
fn failed_backup_preserves_the_previous_file_and_removes_the_temp_file() {
    let nonce = blocksuite_playground_doc::try_random_client_id().unwrap();
    let dir = std::env::temp_dir().join(format!("affine-backup-test-{nonce:x}"));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("Demo.affine");
    std::fs::write(&path, b"old").unwrap();
    let result = replace_file(&path, |file| {
        file.write_all(b"partial")?;
        Err(std::io::Error::other("Injected write failure"))
    });
    assert!(result.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"old");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    replace_file(&path, |file| file.write_all(b"replacement")).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"replacement");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn blob_references_cover_trash_avatar_and_nested_props_and_fail_closed() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-02");
    let live = store.create_doc("Live", DocMode::Page, None, NOW);
    let trashed = store.create_doc("Trashed", DocMode::Page, None, NOW);
    let nested = Any::Array(vec![Any::Array(vec![Any::String("nested".into())])]);
    for (doc, client, block, flavour, prop, value) in [
        (
            &live,
            71,
            "att",
            "affine:attachment",
            "prop:sourceId",
            Any::String("live".into()),
        ),
        (
            &trashed,
            72,
            "img",
            "affine:image",
            "prop:sourceId",
            Any::String("trash".into()),
        ),
        (
            &live,
            73,
            "card",
            "affine:embed-custom",
            "prop:cover",
            nested,
        ),
    ] {
        let update = reference_update(client, block, flavour, prop, value);
        assert!(store.apply_remote_doc_update(doc, &update), "{block}");
    }
    assert!(store.trash_doc(&trashed, NOW + 1));
    let avatar = DocOptions::from_identity(74, String::new()).build();
    avatar
        .get_or_create_map("meta")
        .unwrap()
        .insert("avatar".into(), Any::String("avatar".into()))
        .unwrap();
    store
        .directory
        .db_mut()
        .apply_remote_root_update(&avatar.encode_update_v1().unwrap())
        .unwrap();

    let candidates = keys(&["live", "trash", "nested", "avatar", "orphan"]);
    let sources = store.blob_reference_sources().unwrap();
    assert_eq!(
        DesktopDocStore::referenced_blob_keys(&sources, &candidates).unwrap(),
        keys(&["live", "trash", "nested", "avatar"]),
    );

    store.docs.get_mut(&trashed).unwrap().hydration = DocHydrationState::DocumentLoading;
    let error = store.blob_reference_sources().unwrap_err().to_string();
    assert!(
        error.contains("1 documents have not finished loading"),
        "{error}"
    );

    let partial = {
        let doc = DocOptions::from_identity(75, String::new()).build();
        let mut blocks = doc.get_or_create_map("blocks").unwrap();
        blocks
            .insert("x".into(), Any::String("orphan".into()))
            .unwrap();
        let before = doc.get_state_vector();
        blocks
            .insert("x".into(), Any::String("orphan".into()))
            .unwrap();
        doc.encode_state_as_update_v1(&before).unwrap()
    };
    for (doc_id, bytes) in [("garbage", vec![1, 2, 3]), ("partial", partial)] {
        let sources = [(doc_id.to_owned(), bytes)];
        assert!(
            DesktopDocStore::referenced_blob_keys(&sources, &candidates).is_err(),
            "{doc_id} must fail the check"
        );
    }
}

#[test]
fn full_and_quick_backups_reopen_every_document_and_differ_only_in_blobs() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-02");
    let extra = BTreeMap::from([("blob-a".to_owned(), vec![7; 64 * 1024])]);
    let full = store
        .export_workspace_backup_with_blobs(&extra, NOW)
        .unwrap();
    let quick = store.export_quick_workspace_backup(NOW).unwrap();
    assert_eq!(full.filename, quick.filename);
    assert!(quick.bytes.len() < full.bytes.len());
    let titles: BTreeMap<String, String> = store
        .docs
        .iter()
        .map(|(id, entry)| (id.clone(), entry.meta.title.clone()))
        .collect();
    for (backup, blobs) in [(full, vec!["blob-a"]), (quick, vec![])] {
        let nonce = blocksuite_playground_doc::try_random_client_id().unwrap();
        let path = std::env::temp_dir().join(format!("affine-s1c-{nonce:x}.affine"));
        std::fs::write(&path, &backup.bytes).unwrap();
        let (mut reopened, _) = crate::sqlite_loader::open_sqlite_workspace(&path).unwrap();
        let backing = reopened.sqlite_backing.clone().unwrap();
        let stored: Vec<String> = backing
            .load_all_blobs()
            .unwrap()
            .into_iter()
            .map(|(key, _, _)| key)
            .collect();
        assert_eq!(stored, blobs);
        let ids: Vec<String> = reopened.docs.keys().cloned().collect();
        assert_eq!(ids, titles.keys().cloned().collect::<Vec<_>>());
        for id in ids {
            assert_eq!(reopened.ensure_doc_hydrated(&id), Ok(true), "{id}");
            assert_eq!(reopened.docs[&id].meta.title, titles[&id], "{id}");
        }
        drop(reopened);
        for suffix in ["", "-wal", "-shm"] {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            let _ = std::fs::remove_file(std::path::Path::new(&name));
        }
    }
}

#[derive(Default)]
struct BlobStore {
    blobs: RefCell<BTreeMap<String, StoredBlobs>>,
    deleted: RefCell<Vec<String>>,
}

impl LocalDocStore for BlobStore {
    fn push_update(&self, _: &str, _: &str, _: Vec<u8>) {}
    fn delete_doc(&self, _: &str, _: &str) {}
    fn set_route(&self, _: &str, _: Option<&str>) {}
    fn load_blobs(&self, workspace_id: &str) -> StoredBlobs {
        self.blobs
            .borrow()
            .get(workspace_id)
            .cloned()
            .unwrap_or_default()
    }
    fn delete_blob(&self, workspace_id: &str, blob_id: &str) -> anyhow::Result<()> {
        if let Some(blobs) = self.blobs.borrow_mut().get_mut(workspace_id) {
            blobs.remove(blob_id);
        }
        self.deleted.borrow_mut().push(blob_id.to_owned());
        Ok(())
    }
}

fn open_session(state: DesktopAppState) -> Session {
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let handle = app.update(|cx| {
        register_desktop_fonts(cx).expect("desktop fonts");
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(1280.0), px(800.0)),
                ))),
                ..WindowOptions::default()
            },
            |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
        )
        .expect("desktop window")
    });
    let window = platform
        .windows()
        .into_iter()
        .next()
        .expect("headless window");
    window.request_frame();
    Session {
        platform,
        app,
        window,
        handle,
    }
}

fn scroll_to_end(session: &Session) {
    let position = session.bounds("desktop.settings.scroll").center();
    session
        .window
        .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
            position,
            delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-4000.0))),
            modifiers: ui::Modifiers::default(),
            touch_phase: ui::TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        }));
    session.window.request_frame();
    session.run_until_parked();
}

fn listed_rows(session: &Session) -> Vec<String> {
    session.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        (0..PAGE_SIZE)
            .filter_map(|index| elements.get(format!("{ROWS}.{index}").as_str()))
            .filter_map(|row| row.text.clone())
            .map(|text| text.lines().next().unwrap_or_default().to_owned())
            .collect()
    })
}

fn notice(session: &Session) -> Option<String> {
    session.shell(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .get(NOTICE)
            .and_then(|notice| notice.text.clone())
    })
}

/// A local workspace with three stored blobs, one of them used by a trashed page, and the
/// Storage settings page open.
fn local_storage_session(theme: ThemeMode) -> (Session, Rc<BlobStore>, String, String) {
    let (mut state, sessions) =
        DesktopAppState::open_local(&StoredWorkspaces::new(), theme, "2026-12-02", NOW).unwrap();
    state.open_settings();
    let workspace_id = state.store.active_workspace().id.clone();
    let store = Rc::new(BlobStore::default());
    store.blobs.borrow_mut().insert(
        workspace_id.clone(),
        ["orphan-a", "orphan-b", "trash"]
            .into_iter()
            .map(|key| (key.to_owned(), Arc::new(b"\x89PNG".to_vec())))
            .collect(),
    );
    let session = open_session(state);
    let live = session.shell(|view, _, cx| {
        view.bind_local_workspaces(sessions, store.clone(), NOW, cx);
        let store = &mut view.state_mut().store;
        let live = store.create_doc("Live", DocMode::Page, None, NOW);
        let trashed = store.create_doc("Trashed", DocMode::Page, None, NOW);
        let update = reference_update(
            81,
            "img",
            "affine:image",
            "prop:sourceId",
            Any::String("trash".into()),
        );
        assert!(store.apply_remote_doc_update(&trashed, &update));
        assert!(store.trash_doc(&trashed, NOW + 1));
        live
    });
    session.run_until_parked();
    session.click(Page::Storage.id());
    session.run_until_parked();
    (session, store, workspace_id, live)
}

#[test]
fn local_unused_blob_delete_rechecks_references_and_keeps_a_blob_taken_up_meanwhile() {
    let (session, store, workspace_id, live) = local_storage_session(ThemeMode::Light);
    scroll_to_end(&session);
    assert_eq!(listed_rows(&session), ["orphan-a", "orphan-b"]);

    session.click(&format!("{ROWS}.0"));
    session.click(&format!("{ROWS}.1"));
    session.run_until_parked();
    // Another view refers to `orphan-a` while the confirmation is open.
    session.click("desktop.settings.storage.unused_blobs.delete");
    session.shell(|view, _, _| {
        let update = reference_update(
            82,
            "late",
            "affine:attachment",
            "prop:sourceId",
            Any::String("orphan-a".into()),
        );
        assert!(
            view.state_mut()
                .store
                .apply_remote_doc_update(&live, &update)
        );
    });
    scroll_to_end(&session);
    session.click("desktop.settings.storage.unused_blobs.confirm_delete");
    session.run_until_parked();

    assert_eq!(*store.deleted.borrow(), ["orphan-b"]);
    assert!(store.blobs.borrow()[&workspace_id].contains_key("orphan-a"));
    assert!(store.blobs.borrow()[&workspace_id].contains_key("trash"));
    assert_eq!(
        notice(&session).as_deref(),
        Some("Deleted 1 blobs. 1 blobs are in use again and stay.")
    );
    assert!(listed_rows(&session).is_empty());
}

struct ReadyPeer;

impl DocumentPeer for ReadyPeer {
    fn state(&self) -> PeerSyncState {
        PeerSyncState::Ready
    }
    fn pending_pushes(&self) -> usize {
        0
    }
    fn load(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn diff(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn push(&mut self, _: PushUpdate, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn subscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn unsubscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn delete(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn discard(&mut self, _: &DocAddress) {}
    fn request_inventory(&mut self, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn request_awareness(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn publish_awareness(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
        Vec::new()
    }
    fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
        None
    }
}

#[derive(Default)]
struct ServerBlobs {
    listed: Vec<ManagedBlob>,
    lists: usize,
    purged: Vec<String>,
}

struct FakeBlobPort(Rc<RefCell<ServerBlobs>>);

impl BlobManagementPort for FakeBlobPort {
    fn list_workspace_blobs<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Vec<ManagedBlob>> {
        let mut server = self.0.borrow_mut();
        server.lists += 1;
        let listed = server.listed.clone();
        Box::pin(async move { Ok(listed) })
    }

    fn purge_blob<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt> {
        let mut server = self.0.borrow_mut();
        server.purged.push(key.to_owned());
        server.listed.retain(|blob| blob.key != key);
        Box::pin(async move {
            Ok(BlobReceipt {
                scope: scope.clone(),
                workspace_id: workspace_id.to_owned(),
                key: key.to_owned(),
                kind: BlobReceiptKind::Deleted,
            })
        })
    }
}

fn managed(key: &str) -> ManagedBlob {
    ManagedBlob {
        key: key.into(),
        mime: "image/png".into(),
        size_bytes: 2048,
        created_at_ms: NOW,
    }
}

#[test]
fn cloud_unused_blobs_list_purge_and_stop_after_the_account_generation_changes() {
    const REMOTE: &str = "remote-ws";
    let scope = AccountScope {
        origin: "https://example.com".parse().unwrap(),
        user_id: "lin".into(),
    };
    let server = Rc::new(RefCell::new(ServerBlobs {
        listed: ["used", "unused-1", "unused-2"].map(managed).to_vec(),
        ..Default::default()
    }));
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.open_settings();
    let session = open_session(state);
    session.shell(|view, _, cx| {
        let idx = view.state().store.active_workspace_idx;
        view.state_mut().store.workspaces[idx].kind = WorkspaceKind::Cloud;
        let shell_id = view.state().store.active_workspace().id.clone();
        let mut replica = WorkspaceSession::new(
            REMOTE,
            "lin",
            1,
            HostKind::Native,
            "demo",
            "https://example.com",
            NOW,
        )
        .unwrap();
        replica.bind_document_peer(Box::new(ReadyPeer)).unwrap();
        let replica = Arc::new(Mutex::new(replica));
        let editor_updates = crate::doc_store::PendingUpdates::default();
        let store = &mut view.state_mut().store;
        for entry in store.docs.values_mut() {
            entry.hydration = DocHydrationState::Hydrated;
        }
        let doc = store.docs.keys().next().unwrap().clone();
        let update = reference_update(
            91,
            "img",
            "affine:image",
            "prop:sourceId",
            Any::String("used".into()),
        );
        assert!(store.apply_stored_doc_update(&doc, &update));
        store.bind_writer(SessionWriter::new(
            shell_id.clone(),
            replica.clone(),
            editor_updates.clone(),
            NOW,
        ));
        view.cloud.active_scope = Some(scope.clone());
        view.cloud
            .access
            .insert(scope.clone(), AccountAccess::Active);
        view.cloud.auth_generations.insert(scope.clone(), 1);
        view.cloud.binding = Some(CloudBinding {
            scope: scope.clone(),
            remote_id: REMOTE.into(),
            shell_id,
            session: replica,
            editor_updates,
            doc_id: None,
            collaborators: Vec::new(),
        });
        view.collab.members.workspace = Some((scope.clone(), REMOTE.into()));
        view.collab.members.capabilities = Some(WorkspaceCapabilities {
            users_read: true,
            users_manage: true,
            administrators_manage: true,
            transfer_owner: true,
            is_owner: true,
            is_admin: false,
            seat_limit: None,
            member_count: 1,
            is_selfhosted: false,
        });
        view.attach_collab_ports(
            DesktopCollabPorts {
                blob_management: Some(Box::new(FakeBlobPort(server.clone()))),
                ..Default::default()
            },
            cx,
        );
    });
    session.run_until_parked();
    session.click(Page::Storage.id());
    session.run_until_parked();
    scroll_to_end(&session);
    assert_eq!(listed_rows(&session), ["unused-1", "unused-2"]);

    session.click(&format!("{ROWS}.0"));
    session.click("desktop.settings.storage.unused_blobs.delete");
    scroll_to_end(&session);
    session.click("desktop.settings.storage.unused_blobs.confirm_delete");
    session.run_until_parked();
    assert_eq!(server.borrow().purged, ["unused-1"]);
    assert_eq!(notice(&session).as_deref(), Some("Deleted 1 blobs."));
    assert_eq!(listed_rows(&session), ["unused-2"]);

    // A sign-out and a new sign-in of the account between the list and the delete.
    session.click(&format!("{ROWS}.0"));
    session.click("desktop.settings.storage.unused_blobs.delete");
    scroll_to_end(&session);
    let lists = server.borrow().lists;
    session.shell(|view, _, _| {
        view.cloud.auth_generations.insert(scope.clone(), 2);
    });
    session.click("desktop.settings.storage.unused_blobs.confirm_delete");
    session.run_until_parked();
    assert_eq!(server.borrow().purged, ["unused-1"]);
    // The list of the earlier sign-in is dropped and read again.
    assert!(server.borrow().lists > lists);
    assert_eq!(listed_rows(&session), ["unused-2"]);
}

/// Writes the Storage page in both themes to the directory of `S1C_STORAGE_SHOTS`:
/// `cargo test -p affine-desktop --lib storage_page_gallery -- --ignored`.
#[test]
#[ignore = "writes evidence images"]
fn storage_page_gallery() {
    let out = std::path::PathBuf::from(std::env::var("S1C_STORAGE_SHOTS").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let (session, _, _, _) = local_storage_session(theme);
        let capture = |file: &str| {
            session.shell(|_, window, _| {
                window
                    .render_to_image()
                    .unwrap()
                    .save(out.join(format!("storage-{file}-{name}.png")))
                    .unwrap();
            });
        };
        capture("export");
        scroll_to_end(&session);
        session.click(&format!("{ROWS}.0"));
        session.click("desktop.settings.storage.unused_blobs.delete");
        scroll_to_end(&session);
        capture("unused");
    }
}
