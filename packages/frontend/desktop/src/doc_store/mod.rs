//! Live workspace multi-document store backed by `affine-store` (`WorkspaceDirectory`)
//! and `blocksuite-playground-doc` (`PageDocSession`) CRDT document instances.
//!
//! Multiple panes (e.g. Left Page + Right Edgeless in Split View, or PeekView)
//! synchronize incrementally via Yjs V1 state-vector diffs (`encode_diff_v1`) through
//! `DesktopEditorHost::sync_all`.

use std::{cell::RefCell, collections::BTreeMap};

use affine_client::{FolderForestCache, LinkGraph, WeightedSearchEngine, domain::CollectionRule};

use affine_store::{
    directory::{DocMode, WorkspaceDirectory},
    workspace_db::{FolderRow, WorkspaceDb},
};
use blocksuite_playground_doc::{
    read::PageSnapshot, session::PageDocSession, try_random_client_id,
};
pub(crate) use load::{LoadedWorkspace, load_workspace};
pub(crate) use skeleton::{build_basic_doc_session, populate_note_and_surface_ids};
pub use views::DerivedWork;
pub(crate) use views::{DerivedCache, DocViews, SidebarFolderTree};
pub use writer::{PendingUpdates, SessionWriter, merge_pending_updates};

/// Local vs Cloud workspace sync flavour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceKind {
    Local,
    Cloud,
}

impl WorkspaceKind {
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Cloud => "Cloud",
        }
    }
}

/// Workspace selector entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopWorkspace {
    pub id: String,
    pub name: String,
    pub kind: WorkspaceKind,
    pub synced: bool,
}

/// Smart collection definition in the sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopCollection {
    pub id: String,
    pub name: String,
    pub rules: Vec<CollectionRule>,
}

impl DesktopCollection {
    pub fn matches(&self, doc: &DesktopDocMeta) -> bool {
        if doc.trashed {
            return false;
        }
        if self.rules.is_empty() {
            return false;
        }
        self.rules.iter().all(|rule| match rule {
            CollectionRule::HasTag(tag) => doc.tags.iter().any(|t| t == tag),
            CollectionRule::ModeIs(mode) => doc.default_mode.as_str() == mode,
            CollectionRule::TitleContains(needle) => doc
                .title
                .to_ascii_lowercase()
                .contains(&needle.to_ascii_lowercase()),
            CollectionRule::IncludeDocIds(ids) => ids.iter().any(|id| id == &doc.id),
        })
    }
}

/// Projected desktop metadata for a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopDocMeta {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub default_mode: DocMode,
    pub tags: Vec<String>,
    pub is_favorite: bool,
    pub trashed: bool,
    pub journal_date: Option<String>,
    pub updated_at_ms: i64,
    pub outgoing_refs: Vec<String>,
}

/// Heading item extracted for the DocInfo/Outline panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineHeading {
    pub block_id: String,
    pub level: u8,
    pub text: String,
}

/// Hydration status of a [`LiveDocEntry`], distinguishing confirmed local documents from
/// entries awaiting remote sync (`DocumentLoading`) so unhydrated docs are never rendered as
/// editable blank pages that overwrite remote content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocHydrationState {
    Unchecked,
    Hydrated,
    DocumentLoading,
}

/// Live document entry pairing metadata with the shared CRDT `PageDocSession`.
pub struct LiveDocEntry {
    pub meta: DesktopDocMeta,
    pub session: PageDocSession,
    pub note_id: String,
    pub surface_id: String,
    pub snapshot: PageSnapshot,
    pub revision: u64,
    pub hydration: DocHydrationState,
}

impl LiveDocEntry {
    pub fn is_hydrated(&self) -> bool {
        self.hydration == DocHydrationState::Hydrated
    }

    pub fn is_loading(&self) -> bool {
        self.hydration == DocHydrationState::DocumentLoading
    }
}

/// Per-workspace physically isolated document and directory state.
pub struct WorkspaceBucket {
    pub directory: WorkspaceDirectory,
    pub docs: BTreeMap<String, LiveDocEntry>,
    pub folder_rows: Vec<FolderRow>,
    pub folder_cache: FolderForestCache,
    pub collections: Vec<DesktopCollection>,
    pub tag_colors: BTreeMap<String, u32>,
    pub link_graph: LinkGraph,
}

impl WorkspaceBucket {
    fn empty_for_workspace(workspace_id: &str) -> Option<Self> {
        let client_id = try_random_client_id().ok()?;
        let mut db = WorkspaceDb::new(workspace_id, "local-user", client_id);
        let _ = db.initialize_meta();
        let _ = db.drain_pending_updates();
        Some(Self {
            directory: WorkspaceDirectory::new(db),
            docs: BTreeMap::new(),
            folder_rows: Vec::new(),
            folder_cache: FolderForestCache::default(),
            collections: Vec::new(),
            tag_colors: BTreeMap::new(),
            link_graph: LinkGraph::default(),
        })
    }
}

/// Shared workspace document store owned by `DesktopAppState`.
pub struct DesktopDocStore {
    pub workspaces: Vec<DesktopWorkspace>,
    pub active_workspace_idx: usize,
    pub directory: WorkspaceDirectory,
    pub docs: BTreeMap<String, LiveDocEntry>,
    pub folder_rows: Vec<FolderRow>,
    pub folder_cache: RefCell<FolderForestCache>,
    pub collections: Vec<DesktopCollection>,
    pub tag_colors: BTreeMap<String, u32>,
    pub link_graph: LinkGraph,
    pub search_engine: WeightedSearchEngine,
    pub next_seq: u64,
    pub env_rev: u64,
    pub(crate) workspace_buckets: BTreeMap<usize, WorkspaceBucket>,
    pub(crate) derived: DerivedCache,
    pub(crate) writer: Option<SessionWriter>,
    #[cfg(not(target_family = "wasm"))]
    pub sqlite_backing: Option<crate::sqlite_loader::SqliteLazyBacking>,
}

impl DesktopDocStore {
    pub fn active_workspace(&self) -> &DesktopWorkspace {
        &self.workspaces[self.active_workspace_idx]
    }

    pub fn switch_workspace(&mut self, index: usize) {
        if index >= self.workspaces.len() || index == self.active_workspace_idx {
            return;
        }
        let old_idx = self.active_workspace_idx;
        let next_ws_id = self.workspaces[index].id.clone();
        let Some(mut incoming) = self
            .workspace_buckets
            .remove(&index)
            .or_else(|| WorkspaceBucket::empty_for_workspace(&next_ws_id))
        else {
            return;
        };
        std::mem::swap(&mut self.directory, &mut incoming.directory);
        std::mem::swap(&mut self.docs, &mut incoming.docs);
        std::mem::swap(&mut self.folder_rows, &mut incoming.folder_rows);
        std::mem::swap(self.folder_cache.get_mut(), &mut incoming.folder_cache);
        std::mem::swap(&mut self.collections, &mut incoming.collections);
        std::mem::swap(&mut self.tag_colors, &mut incoming.tag_colors);
        std::mem::swap(&mut self.link_graph, &mut incoming.link_graph);
        self.workspace_buckets.insert(old_idx, incoming);
        self.active_workspace_idx = index;
        self.folders_changed();
    }

    pub fn page_titles(&self) -> BTreeMap<String, String> {
        self.docs
            .iter()
            .map(|(id, entry)| (id.clone(), entry.meta.title.clone()))
            .collect()
    }

    pub fn get_doc(&self, doc_id: &str) -> Option<&LiveDocEntry> {
        self.docs.get(doc_id)
    }

    /// Non-trashed documents, most recently updated first.
    pub fn visible_docs(&self) -> Vec<&DesktopDocMeta> {
        self.metas(&self.views().visible)
    }

    pub fn favorite_docs(&self) -> Vec<&DesktopDocMeta> {
        self.metas(&self.views().favorites)
    }

    pub fn trashed_docs(&self) -> Vec<&DesktopDocMeta> {
        self.metas(&self.views().trashed)
    }

    pub fn journal_docs(&self) -> Vec<&DesktopDocMeta> {
        self.metas(&self.views().journals)
    }

    pub fn docs_for_collection(&self, col_id: &str) -> Vec<&DesktopDocMeta> {
        let Some(col) = self.collections.iter().find(|c| c.id == col_id) else {
            return Vec::new();
        };
        self.visible_docs()
            .into_iter()
            .filter(|d| col.matches(d))
            .collect()
    }

    pub fn docs_for_tag(&self, tag: &str) -> Vec<&DesktopDocMeta> {
        self.visible_docs()
            .into_iter()
            .filter(|d| d.tags.iter().any(|t| t == tag))
            .collect()
    }

    /// Non-trashed documents placed directly in `folder_id`, in sidebar tree order.
    pub fn docs_in_folder(&self, folder_id: &str) -> Vec<&DesktopDocMeta> {
        self.metas(self.views().folders.docs(folder_id))
    }

    pub fn all_tags_with_counts(&self) -> Vec<(String, u32, usize)> {
        self.views().tags.clone()
    }

    fn metas(&self, ids: &[String]) -> Vec<&DesktopDocMeta> {
        ids.iter()
            .filter_map(|id| self.docs.get(id))
            .map(|e| &e.meta)
            .collect()
    }

    /// Compute the next fractional-index key after all existing sibling rows under `parent_id`.
    fn next_folder_index(&self, parent_id: Option<&str>, excluded_doc: Option<&str>) -> String {
        let max_idx = self
            .folder_rows
            .iter()
            .filter(|r| {
                r.parent_id.as_deref() == parent_id
                    && !(r.folder_type == "doc" && excluded_doc == Some(r.data.as_str()))
            })
            .map(|r| r.index.as_str())
            .max();
        blocksuite_playground_doc::fractional_index::generate_key_between(max_idx, None)
            .unwrap_or_else(|_| format!("{}V", max_idx.unwrap_or("a0")))
    }

    fn next_folder_row_id(&mut self, prefix: &str) -> String {
        loop {
            self.next_seq += 1;
            let id = format!("{prefix}-{}", self.next_seq);
            if !self.folder_rows.iter().any(|row| row.id == id) {
                return id;
            }
        }
    }

    fn change_folder_rows(
        &mut self,
        remove: impl Fn(&FolderRow) -> bool,
        insert: Option<FolderRow>,
    ) -> Vec<String> {
        let removed: Vec<_> = self
            .folder_rows
            .iter()
            .filter(|row| remove(row))
            .map(|row| row.id.clone())
            .collect();
        if removed.is_empty() && insert.is_none() {
            return removed;
        }

        let now = self.writer_now();
        if let Some(Err(_)) = self.with_session(now, |session| {
            for id in &removed {
                session.soft_delete_folder_row(id, now)?;
            }
            if let Some(row) = &insert {
                session.upsert_folder_row(row, now)?;
            }
            Ok(())
        }) {
            return Vec::new();
        }

        self.folder_rows.retain(|row| !remove(row));
        self.folder_rows.extend(insert);
        self.folders_changed();
        removed
    }

    /// Create a new folder node in the sidebar tree with a valid fractional index.
    pub fn create_folder(&mut self, name: impl Into<String>, parent_id: Option<String>) -> String {
        let row = FolderRow {
            id: self.next_folder_row_id("f"),
            index: self.next_folder_index(parent_id.as_deref(), None),
            parent_id,
            data: name.into(),
            folder_type: "folder".into(),
        };
        let now = self.writer_now();
        if let Some(Err(_)) = self.with_session(now, |session| session.upsert_folder_row(&row, now))
        {
            return String::new();
        }
        let id = row.id.clone();
        self.folder_rows.push(row);
        self.folders_changed();
        id
    }

    /// Move (or add) a document placement into a folder with a valid fractional index.
    pub fn move_doc_to_folder(&mut self, doc_id: &str, target_folder_id: Option<&str>) {
        let row = target_folder_id.map(|folder_id| FolderRow {
            id: self.next_folder_row_id("link"),
            index: self.next_folder_index(Some(folder_id), Some(doc_id)),
            parent_id: Some(folder_id.to_string()),
            data: doc_id.to_string(),
            folder_type: "doc".into(),
        });
        self.change_folder_rows(|row| row.folder_type == "doc" && row.data == doc_id, row);
    }

    /// Recursively delete a folder and every descendant folder and doc placement under it.
    pub fn delete_folder_subtree(&mut self, folder_id: &str) -> Vec<String> {
        let mut folders = std::collections::BTreeSet::new();
        folders.insert(folder_id.to_string());
        loop {
            let mut added = false;
            for row in &self.folder_rows {
                if row.folder_type == "folder"
                    && row
                        .parent_id
                        .as_deref()
                        .is_some_and(|pid| folders.contains(pid))
                    && folders.insert(row.id.clone())
                {
                    added = true;
                }
            }
            if !added {
                break;
            }
        }
        self.change_folder_rows(
            |row| {
                folders.contains(&row.id)
                    || row
                        .parent_id
                        .as_deref()
                        .is_some_and(|pid| folders.contains(pid))
            },
            None,
        )
    }

    /// Remove a document from a specific folder without trashing the document.
    pub fn remove_doc_from_folder(&mut self, doc_id: &str, folder_id: &str) -> bool {
        !self
            .change_folder_rows(
                |row| {
                    row.folder_type == "doc"
                        && row.data == doc_id
                        && row.parent_id.as_deref() == Some(folder_id)
                },
                None,
            )
            .is_empty()
    }
}

mod hydration;
mod load;
mod mutations;
mod skeleton;
mod views;
mod writer;
