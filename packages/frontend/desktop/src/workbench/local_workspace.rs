//! Local workspaces of the workbench, kept by a host document store such as the IndexedDB
//! store of Web Desktop.
//!
//! The store holds the AFFiNE documents of each workspace by document ID: the workspace root,
//! the `db$*` tables, and one document per page. At startup the shell decodes every workspace
//! into the [`DesktopDocStore`] and into a [`WorkspaceSession`] of its own. An empty workspace
//! gets its showcase content first. The session of the active workspace is the single writer
//! of that workspace. The shell writes the updates and deletions of every session back to the
//! store on the UI scheduler clock, at once when the document list or the open document
//! changes, and whenever the host asks with [`LocalWorkspaces::save`].

use std::{
    collections::BTreeMap,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use affine_client::{HostKind, WorkspaceSession};
use affine_store::{
    directory::WorkspaceDirectory,
    workspace_db::{PendingDocUpdate, WorkspaceDb, WorkspaceDbTableName},
};
use anyhow::{Context as _, Result, anyhow};
use blocksuite_playground_doc::{session::PageDocSession, try_random_client_id};
use ui::Context;
use ui_tokens::ThemeMode;

use super::{DesktopAppState, DesktopShellView};
use crate::{
    doc_store::{
        DesktopDocStore, LoadedWorkspace, PendingUpdates, SessionWriter, load_workspace,
        merge_pending_updates,
    },
    showcase::SHOWCASE_WORKSPACE_ID,
};

/// Stored update frames of each document of a workspace, in write order.
pub type StoredDocs = BTreeMap<String, Vec<Vec<u8>>>;

/// Stored documents of each local workspace, by workspace ID.
pub type StoredWorkspaces = BTreeMap<String, StoredDocs>;

const TABLES: [WorkspaceDbTableName; 3] = [
    WorkspaceDbTableName::Folders,
    WorkspaceDbTableName::DocProperties,
    WorkspaceDbTableName::DocCustomPropertyInfo,
];

/// Host document store of the local workspaces.
pub trait LocalDocStore {
    /// Append a CRDT update to document `doc_id` of workspace `workspace_id`. The store keeps
    /// the updates and deletions in call order until it has written them.
    fn push_update(&self, workspace_id: &str, doc_id: &str, update: &[u8]);
    /// Remove every update of document `doc_id` of workspace `workspace_id` that came before.
    fn delete_doc(&self, workspace_id: &str, doc_id: &str);
    /// Remember the active workspace and the document that its active pane shows.
    fn set_route(&self, workspace_id: &str, doc_id: Option<&str>);
}

struct LocalSession {
    session: Arc<Mutex<WorkspaceSession>>,
    pending: PendingUpdates,
}

/// The sessions of the local workspaces and the store that keeps them.
pub struct LocalWorkspaces {
    store: Rc<dyn LocalDocStore>,
    sessions: BTreeMap<String, LocalSession>,
    now_ms: Box<dyn Fn() -> i64>,
}

impl LocalWorkspaces {
    /// Write the queued updates and deletions of every workspace to the store. Updates of a
    /// workspace whose queued edits fail to merge stay queued for the next save.
    pub fn save(&self) {
        let now_ms = (self.now_ms)();
        for (workspace_id, local) in &self.sessions {
            let (updates, deleted) = {
                let mut session = local.session.lock().unwrap_or_else(|e| e.into_inner());
                if merge_pending_updates(&local.pending, &mut session, now_ms).is_err() {
                    continue;
                }
                (
                    session.drain_persist_updates(),
                    session.drain_pending_deleted_docs(),
                )
            };
            for update in &updates {
                self.store
                    .push_update(workspace_id, &update.doc_id, &update.update);
            }
            for doc_id in &deleted {
                self.store.delete_doc(workspace_id, doc_id);
            }
        }
    }

    fn writer(&self, workspace_id: &str) -> Option<SessionWriter> {
        let local = self.sessions.get(workspace_id)?;
        Some(SessionWriter::new(
            workspace_id,
            local.session.clone(),
            local.pending.clone(),
            (self.now_ms)(),
        ))
    }
}

/// What the shell last wrote: the active workspace, its document list revision, and the
/// open document.
type SavedView = (String, u64, Option<String>);

pub(super) struct LocalBinding {
    workspaces: Rc<LocalWorkspaces>,
    bound: Option<String>,
    saved: Option<SavedView>,
    _timer: ui::Task<()>,
}

/// Merge the stored frames of one document into one update.
fn merge_frames(frames: &[Vec<u8>]) -> Result<Vec<u8>> {
    match frames {
        [single] => Ok(single.clone()),
        many => y_octo::merge_updates_v1(many)
            .and_then(|update| update.encode_v1())
            .map_err(|err| anyhow!("{err}")),
    }
}

/// The documents of one workspace, merged: the root, the `db$*` tables, and the pages.
struct MergedWorkspace {
    root: Vec<u8>,
    tables: Vec<(WorkspaceDbTableName, Vec<u8>)>,
    pages: BTreeMap<String, Vec<u8>>,
}

impl MergedWorkspace {
    fn decode(space_id: &str, stored: &StoredDocs) -> Result<Self> {
        let mut merged = BTreeMap::new();
        for (doc_id, frames) in stored {
            let bytes = merge_frames(frames)
                .with_context(|| format!("failed to merge stored updates of `{doc_id}`"))?;
            merged.insert(doc_id.clone(), bytes);
        }
        let root = merged
            .remove(space_id)
            .ok_or_else(|| anyhow!("stored workspace has no root document `{space_id}`"))?;
        let tables = TABLES
            .into_iter()
            .filter_map(|table| merged.remove(&table.local_doc_id()).map(|b| (table, b)))
            .collect();
        Ok(Self {
            root,
            tables,
            pages: merged,
        })
    }

    /// The whole state of the active workspace of `store`: its root, `db$*` tables, and pages.
    fn encode(store: &DesktopDocStore) -> Result<Self> {
        let db = store.directory.db();
        let root = db.root().encode_update_v1()?;
        let mut tables = Vec::new();
        for table in TABLES {
            if let Some(doc) = db.db_table(table) {
                tables.push((table, doc.encode_update_v1()?));
            }
        }
        let mut pages = BTreeMap::new();
        for (id, entry) in &store.docs {
            pages.insert(id.clone(), entry.session.encode_update_v1()?);
        }
        Ok(Self {
            root,
            tables,
            pages,
        })
    }

    fn workspace_db(&self, space_id: &str, client_id: u64) -> Result<WorkspaceDb> {
        let tables: Vec<_> = self
            .tables
            .iter()
            .map(|(table, bytes)| (*table, bytes.as_slice()))
            .collect();
        WorkspaceDb::from_root_update_v1(space_id, "local-user", client_id, &self.root, &tables)
            .with_context(|| format!("failed to decode workspace root `{space_id}`"))
    }

    /// A session that holds the root, the tables, and every page.
    fn session(&self, space_id: &str, now_ms: i64) -> Result<WorkspaceSession> {
        let client_id = try_random_client_id()?;
        let db = self.workspace_db(space_id, client_id)?;
        let mut session =
            WorkspaceSession::from_workspace_db(db, client_id, HostKind::Web, "local", "", now_ms)?;
        for (id, bytes) in &self.pages {
            let mut page = PageDocSession::new(id, client_id)?;
            page.apply_remote_update_v1(bytes)?;
            session.register_loaded_doc(id.clone(), page);
        }
        Ok(session)
    }

    /// Every document as one update, for a store that holds nothing of the workspace yet.
    fn updates(self, space_id: &str) -> Vec<PendingDocUpdate> {
        let doc = |doc_id: String, update| PendingDocUpdate { doc_id, update };
        let mut out = vec![doc(space_id.to_owned(), self.root)];
        out.extend(
            self.tables
                .into_iter()
                .map(|(t, b)| doc(t.local_doc_id(), b)),
        );
        out.extend(self.pages.into_iter().map(|(id, b)| doc(id, b)));
        out
    }
}

/// Load the active workspace of `store` from `stored`, or queue its current content for the
/// store when `stored` holds none. Returns the session that writes the workspace.
fn open_active_workspace(
    store: &mut DesktopDocStore,
    stored: Option<&StoredDocs>,
    now_ms: i64,
) -> Result<WorkspaceSession> {
    let space_id = store.active_workspace().id.clone();
    let Some(stored) = stored.filter(|docs| !docs.is_empty()) else {
        let merged = MergedWorkspace::encode(store)?;
        let mut session = merged.session(&space_id, now_ms)?;
        session.enqueue_pending_persist_updates(merged.updates(&space_id));
        for row in &store.folder_rows {
            session.upsert_folder_row(row, now_ms)?;
        }
        for entry in store.docs.values() {
            if entry.meta.is_favorite {
                session.set_doc_favorite(&entry.meta.id, true, now_ms)?;
            }
            if let Some(date) = &entry.meta.journal_date {
                session.set_doc_journal_date(&entry.meta.id, date.as_str(), now_ms)?;
            }
            session.set_document_tags(&entry.meta.id, &entry.meta.tags, now_ms)?;
        }
        return Ok(session);
    };
    let merged = MergedWorkspace::decode(&space_id, stored)?;
    let client_id = try_random_client_id()?;
    let LoadedWorkspace {
        directory,
        docs,
        folder_rows,
    } = load_workspace(merged.workspace_db(&space_id, client_id)?, client_id)?;
    store.directory = directory;
    store.docs = docs;
    store.folder_rows = folder_rows;
    for (id, bytes) in &merged.pages {
        if store.docs.contains_key(id) {
            store
                .hydrate_doc(id, Some(bytes.clone()))
                .map_err(|err| anyhow!(err))?;
        }
    }
    store.reindex_all();
    merged.session(&space_id, now_ms)
}

impl DesktopAppState {
    /// Open every showcase workspace from `stored`. A workspace that `stored` does not hold
    /// gets its showcase content, which its session queues for the store.
    ///
    /// Returns the state on the first workspace with the session of each workspace.
    pub fn open_local(
        stored: &StoredWorkspaces,
        theme: ThemeMode,
        today_date: &str,
        now_ms: i64,
    ) -> Result<(Self, Vec<(String, WorkspaceSession)>)> {
        let seeded = stored
            .get(SHOWCASE_WORKSPACE_ID)
            .is_none_or(|docs| docs.is_empty());
        let mut store = if seeded {
            DesktopDocStore::seed_showcase(today_date)
        } else {
            let client_id = try_random_client_id()?;
            DesktopDocStore::showcase_shell(WorkspaceDirectory::new(WorkspaceDb::new(
                SHOWCASE_WORKSPACE_ID,
                "local-user",
                client_id,
            )))
        };
        let mut sessions = Vec::new();
        for index in 0..store.workspaces.len() {
            store.switch_workspace(index);
            let id = store.active_workspace().id.clone();
            let session = open_active_workspace(&mut store, stored.get(&id), now_ms)
                .with_context(|| format!("failed to open workspace `{id}`"))?;
            sessions.push((id, session));
        }
        store.switch_workspace(0);
        let mut state = Self::from_doc_store_in_memory(store, theme, today_date);
        if seeded {
            state.add_showcase_draft();
        }
        Ok((state, sessions))
    }
}

impl DesktopShellView {
    /// How often the shell writes the local workspaces to their store.
    pub const LOCAL_SAVE_INTERVAL: Duration = Duration::from_millis(250);

    /// Make each session the writer of its workspace and write their updates to `store`.
    /// `now_ms` is the host time at this call. The host calls [`LocalWorkspaces::save`] on
    /// the returned workspaces when it cannot wait for the next save, such as when its page
    /// goes away.
    pub fn bind_local_workspaces(
        &mut self,
        sessions: Vec<(String, WorkspaceSession)>,
        store: Rc<dyn LocalDocStore>,
        now_ms: i64,
        cx: &mut Context<Self>,
    ) -> Rc<LocalWorkspaces> {
        let clock = cx.background_executor().clone();
        let start = clock.now();
        let workspaces = Rc::new(LocalWorkspaces {
            store,
            sessions: sessions
                .into_iter()
                .map(|(id, session)| {
                    let local = LocalSession {
                        session: Arc::new(Mutex::new(session)),
                        pending: PendingUpdates::default(),
                    };
                    (id, local)
                })
                .collect(),
            now_ms: {
                let clock = clock.clone();
                Box::new(move || {
                    now_ms.saturating_add(
                        clock.now().saturating_duration_since(start).as_millis() as i64
                    )
                })
            },
        });
        self.local = Some(LocalBinding {
            workspaces: workspaces.clone(),
            bound: None,
            saved: None,
            _timer: cx.spawn(async move |view, cx| {
                loop {
                    clock.timer(Self::LOCAL_SAVE_INTERVAL).await;
                    if view
                        .update(cx, |view, _| view.save_local_workspaces())
                        .is_err()
                    {
                        break;
                    }
                }
            }),
        });
        self.save_local_workspaces();
        workspaces
    }

    /// Bind the session of the active workspace as its writer, write every queued update
    /// and deletion to the store, and remember the open document.
    pub(crate) fn save_local_workspaces(&mut self) {
        let Some(local) = &mut self.local else {
            return;
        };
        let store = &mut self.state.store;
        let active = store.active_workspace().id.clone();
        if local.bound.as_deref() != Some(active.as_str()) {
            match local.workspaces.writer(&active) {
                Some(writer) => store.bind_writer(writer),
                None => store.unbind_writer(),
            }
            local.bound = Some(active.clone());
        }
        local.workspaces.save();
        let doc = self.state.split.active().active_route().doc_id();
        let view = (active, store.derived.meta_rev, doc.map(str::to_owned));
        if local
            .saved
            .as_ref()
            .is_none_or(|saved| (&saved.0, &saved.2) != (&view.0, &view.2))
        {
            local.workspaces.store.set_route(&view.0, doc);
        }
        local.saved = Some(view);
    }

    /// Save at once when the active workspace, its document list, or the open document
    /// changed since the last save.
    pub(super) fn save_local_workspaces_if_changed(&mut self) {
        let Some(local) = &self.local else {
            return;
        };
        let store = &self.state.store;
        let doc = self.state.split.active().active_route().doc_id();
        let unchanged = local.saved.as_ref().is_some_and(|(id, rev, saved_doc)| {
            *id == store.active_workspace().id
                && *rev == store.derived.meta_rev
                && saved_doc.as_deref() == doc
        });
        if !unchanged {
            self.save_local_workspaces();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use affine_store::directory::DocMode;
    use blocksuite_playground_doc::read::BlockContent;
    use ui::{AppContext as _, Application, HeadlessPlatform};

    use super::*;
    use crate::showcase::SHOWCASE_WORKSPACE_IDS;

    const NOW_MS: i64 = 1_764_400_000_000;
    const SCRATCH: &str = SHOWCASE_WORKSPACE_IDS[1];

    #[derive(Default)]
    struct MemoryStore {
        workspaces: RefCell<StoredWorkspaces>,
        route: RefCell<Option<(String, Option<String>)>>,
    }

    impl LocalDocStore for MemoryStore {
        fn push_update(&self, workspace_id: &str, doc_id: &str, update: &[u8]) {
            let mut workspaces = self.workspaces.borrow_mut();
            let docs = workspaces.entry(workspace_id.to_owned()).or_default();
            docs.entry(doc_id.to_owned())
                .or_default()
                .push(update.to_vec());
        }

        fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
            if let Some(docs) = self.workspaces.borrow_mut().get_mut(workspace_id) {
                docs.remove(doc_id);
            }
        }

        fn set_route(&self, workspace_id: &str, doc_id: Option<&str>) {
            *self.route.borrow_mut() = Some((workspace_id.to_owned(), doc_id.map(str::to_owned)));
        }
    }

    impl MemoryStore {
        fn holds(&self, workspace_id: &str, doc_id: &str) -> bool {
            self.workspaces
                .borrow()
                .get(workspace_id)
                .is_some_and(|docs| docs.contains_key(doc_id))
        }
    }

    fn open(store: &MemoryStore) -> (DesktopAppState, Vec<(String, WorkspaceSession)>) {
        let stored = store.workspaces.borrow().clone();
        DesktopAppState::open_local(&stored, ThemeMode::Light, "2026-12-01", NOW_MS).unwrap()
    }

    fn doc_ids(docs: Vec<&crate::DesktopDocMeta>) -> Vec<String> {
        let mut ids: Vec<_> = docs.into_iter().map(|d| d.id.clone()).collect();
        ids.sort();
        ids
    }

    /// Tag counts and the document count of each collection.
    fn organized(store: &DesktopDocStore) -> (Vec<(String, u32, usize)>, Vec<(String, usize)>) {
        let collections = store
            .collections
            .iter()
            .map(|c| (c.id.clone(), store.docs_for_collection(&c.id).len()))
            .collect();
        (store.all_tags_with_counts(), collections)
    }

    fn body_texts(store: &DesktopDocStore, doc_id: &str) -> Vec<String> {
        let root = store
            .get_doc(doc_id)
            .unwrap()
            .snapshot
            .root
            .clone()
            .unwrap();
        root.walk()
            .filter_map(|n| match &n.content {
                BlockContent::Paragraph { text, .. } => Some(text.plain.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn local_store_reopens_created_edited_trashed_deleted_and_organized_docs_of_each_workspace() {
        let local = Rc::new(MemoryStore::default());
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let (state, sessions) = open(&local);
        let shell = app.update(|cx| {
            cx.new(|cx| {
                let mut shell = DesktopShellView::new(state, cx);
                shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                shell
            })
        });
        for id in SHOWCASE_WORKSPACE_IDS {
            assert!(local.holds(id, id), "binding writes the root of `{id}`");
        }

        let (page, board, folder, scratch, visible, trashed, tags) = app.update(|cx| {
            shell.update(cx, |view, _| {
                let state = &mut view.state;
                let page = state.create_new_doc(DocMode::Page);
                let now = state.logical_clock_ms;
                state
                    .store
                    .append_paragraph(&page, "Body kept across reloads", now)
                    .unwrap();
                assert!(state.store.rename_doc(&page, "Kept Page", now + 1));
                let board = state.create_new_doc(DocMode::Edgeless);
                assert!(state.store.toggle_favorite(&board));
                assert!(state.store.trash_doc("doc-sync", now + 2));
                assert!(state.store.permanently_delete_doc("doc-legacy-draft"));
                let folder = state.create_folder("Kept Folder", None);
                state.store.move_doc_to_folder(&page, Some(&folder));
                state.open_doc_in_active_pane(&page);
                let visible = doc_ids(state.store.visible_docs());
                let trashed = doc_ids(state.store.trashed_docs());
                let organized = organized(&state.store);
                view.save_local_workspaces_if_changed();
                assert!(local.holds(SHOWCASE_WORKSPACE_ID, &board));
                assert!(!local.holds(SHOWCASE_WORKSPACE_ID, "doc-legacy-draft"));

                view.state.switch_workspace(1);
                view.save_local_workspaces_if_changed();
                let state = &mut view.state;
                let scratch = state.create_new_doc(DocMode::Page);
                let now = state.logical_clock_ms;
                assert!(state.store.rename_doc(&scratch, "Scratch Note", now));
                view.save_local_workspaces_if_changed();
                (page, board, folder, scratch, visible, trashed, organized)
            })
        });
        assert_eq!(
            *local.route.borrow(),
            Some((SCRATCH.to_owned(), Some(scratch.clone())))
        );
        assert!(local.holds(SCRATCH, &scratch));

        let (mut reopened, _) = open(&local);
        let store = &reopened.store;
        assert_eq!(doc_ids(store.visible_docs()), visible);
        assert_eq!(doc_ids(store.trashed_docs()), trashed);
        assert_eq!(organized(store), tags);
        assert!(store.get_doc("doc-legacy-draft").is_none());
        assert!(store.get_doc(&scratch).is_none());
        let meta = |id: &str| &store.get_doc(id).unwrap().meta;
        assert_eq!(meta(&page).title, "Kept Page");
        assert!(body_texts(store, &page).contains(&"Body kept across reloads".to_owned()));
        assert_eq!(meta(&board).default_mode, DocMode::Edgeless);
        assert_eq!(meta("doc-board").default_mode, DocMode::Edgeless);
        assert!(meta(&board).is_favorite && meta("doc-arch").is_favorite);
        assert_eq!(
            meta("doc-journal-today").journal_date.as_deref(),
            Some("2026-12-01")
        );
        for (id, parent, data) in [
            (folder.as_str(), None, "Kept Folder"),
            ("f-desktop", Some("f-eng"), "Desktop Shell"),
            ("link-arch-1", Some("f-desktop"), "doc-arch"),
            ("", Some(folder.as_str()), page.as_str()),
        ] {
            assert!(
                store
                    .folder_rows
                    .iter()
                    .any(|r| (id.is_empty() || r.id == id)
                        && r.parent_id.as_deref() == parent
                        && r.data == data),
                "folder row `{id}` -> `{data}`"
            );
        }
        reopened.switch_workspace(1);
        let store = &reopened.store;
        assert_eq!(doc_ids(store.visible_docs()), vec![scratch.clone()]);
        assert_eq!(store.get_doc(&scratch).unwrap().meta.title, "Scratch Note");
    }

    #[test]
    fn two_first_opens_of_an_empty_store_reopen_with_the_documents_and_counts_of_one_seed() {
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        // Each tab reads the empty store, seeds every workspace, and writes it.
        let first_open = || {
            let local = Rc::new(MemoryStore::default());
            let (state, sessions) = open(&local);
            app.update(|cx| {
                cx.new(|cx| {
                    let mut shell = DesktopShellView::new(state, cx);
                    shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                    shell
                })
            });
            local
        };
        let tabs = [first_open(), first_open()];
        let (single, _) = open(&tabs[0]);
        let sidebar = |store: &DesktopDocStore| {
            (
                doc_ids(store.visible_docs()),
                doc_ids(store.favorite_docs()),
                doc_ids(store.journal_docs()),
                doc_ids(store.trashed_docs()),
                organized(store),
                store.folder_rows.len(),
            )
        };
        let seeded = sidebar(&single.store);
        let (tags, collections) = &seeded.4;
        let tag = |name: &str| tags.iter().find(|t| t.0 == name).map(|t| t.2);
        assert_eq!((tag("architecture"), tag("design")), (Some(2), Some(1)));
        assert_eq!(
            *collections,
            [
                ("col-rust-core".to_owned(), 2),
                ("col-whiteboards".to_owned(), 1)
            ]
        );
        assert_eq!((seeded.0.len(), seeded.2.len(), seeded.3.len()), (4, 1, 1));
        for order in [[0, 1], [1, 0]] {
            let both = MemoryStore::default();
            for tab in order.map(|i| &tabs[i]) {
                for (workspace_id, docs) in tab.workspaces.borrow().iter() {
                    for (doc_id, frames) in docs {
                        for frame in frames {
                            both.push_update(workspace_id, doc_id, frame);
                        }
                    }
                }
            }
            let (mut reopened, _) = open(&both);
            assert_eq!(sidebar(&reopened.store), seeded, "{order:?}");
            reopened.switch_workspace(1);
            assert!(reopened.store.visible_docs().is_empty(), "{order:?}");
        }
    }

    #[test]
    fn local_store_without_workspace_root_fails_to_open() {
        let stored = StoredWorkspaces::from([(
            SHOWCASE_WORKSPACE_ID.to_owned(),
            StoredDocs::from([("doc-arch".to_owned(), vec![vec![0, 0]])]),
        )]);
        let err = DesktopAppState::open_local(&stored, ThemeMode::Light, "2026-12-01", NOW_MS)
            .err()
            .unwrap();
        assert!(format!("{err:#}").contains(SHOWCASE_WORKSPACE_ID));
    }
}
