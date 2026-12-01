use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use affine_client::space_sync::{AwarenessWorkspace, BlobPrewarmBudget, snapshot_blob_keys};
use blocksuite_editor::directory::{
    DirectoryError, DocQueryPage, DocQueryRequest, EditorDocDisplay, EditorDocId, EditorDocMode,
    EditorDocPreview, EditorDocSummary, WorkspaceDocDirectory,
};
use blocksuite_playground_doc::{
    read::PageSnapshot,
    session::{PageDocSession, WorkspaceSession},
    try_random_client_id,
};
use playground::{PlaygroundMode, PlaygroundOptions, PlaygroundView, room_client::DocState};
use ui::{AppContext as _, Context, Entity};
use ui_tokens::ThemeMode;

use super::{
    DesktopEditorHost, MountedEditor, apply_update_to_playground, blobs::WorkspaceBlobs,
    configure_open_doc_host, directory, settings_sync, shell_state::EditorShellState,
};
use crate::{
    contributions::EditorViewState,
    doc_store::DesktopDocStore,
    playground_theme_for,
    split_view::{DocViewMode, PaneId},
    workbench::DesktopShellView,
};

pub(super) struct EditorInput {
    origin: Option<String>,
    pub(super) theme: playground::PlaygroundTheme,
    bounds: (f32, f32),
    awareness_name: Option<String>,
}

struct ReadonlyPreviewDirectory(directory::DesktopDirectory);

fn load_doc_into_playground(
    view: &mut PlaygroundView,
    doc_id: &str,
    store: &DesktopDocStore,
    source_session: &PageDocSession,
    initial_blobs: Option<std::collections::HashMap<String, Arc<Vec<u8>>>>,
    cx: &mut Context<PlaygroundView>,
) -> (u64, Vec<u8>) {
    view.cancel_media_pick();
    let workspace_id = &store.active_workspace().id;
    let initial_title = store
        .get_doc(doc_id)
        .map_or("", |entry| entry.meta.title.as_str());
    let update = source_session.encode_update_v1().unwrap_or_default();
    let host_manages_blobs =
        store.synced_session(workspace_id).is_some() || store.has_readonly_sqlite_backing();
    view.set_host_manages_blobs(host_manages_blobs, cx);
    view.edit_document(cx, |doc_state| {
        if let Ok(client_id) = try_random_client_id()
            && let Ok(mut ws) = WorkspaceSession::new(workspace_id, client_id)
        {
            let _ = ws.initialize_meta();
            let _ = ws.create_page(doc_id, initial_title, 0);
            if let Ok(page) = ws.ensure_page(doc_id)
                && !update.is_empty()
            {
                let _ = page.apply_remote_update_v1(&update);
                if page.inner().client_required()
                    && let Ok(cid) = try_random_client_id()
                {
                    page.inner_mut().set_client(cid);
                }
            }
            doc_state.workspace = ws;
            if store.has_readonly_sqlite_backing() {
                doc_state.blobs = Default::default();
            } else if let Some(blobs) = initial_blobs {
                doc_state.blobs.replace_synced(blobs);
            }
        }
    });
    view.set_active_page_id(doc_id, cx);
    view.document()
        .workspace
        .page(doc_id)
        .map_or((0, Vec::new()), |page| {
            (
                page.revision(),
                page.encode_state_vector_v1().unwrap_or_default(),
            )
        })
}

fn bind_awareness(
    view: &mut PlaygroundView,
    doc_id: &str,
    store: &DesktopDocStore,
    cx: &mut Context<PlaygroundView>,
) -> Option<AwarenessWorkspace> {
    let Some((workspace, wake, name)) = store.editor_awareness() else {
        view.clear_embedded_awareness(cx);
        return None;
    };
    let Ok(editor) = workspace.attach(doc_id, wake) else {
        view.clear_embedded_awareness(cx);
        return None;
    };
    let (client_id, publish, receive) = editor.into_io();
    view.set_embedded_awareness(doc_id, name, client_id, publish, receive, cx);
    Some(workspace.clone())
}

impl WorkspaceDocDirectory for ReadonlyPreviewDirectory {
    fn resolve_mention_user(
        &self,
        user_id: &str,
    ) -> blocksuite_editor::directory::MentionUserState {
        self.0.resolve_mention_user(user_id)
    }

    fn members_revision(&self) -> u64 {
        self.0.members_revision()
    }

    fn search_members(
        &self,
        query: &str,
    ) -> Vec<blocksuite_editor::directory::EditorMemberSummary> {
        self.0.search_members(query)
    }

    fn member_search_has_more(&self, query: &str) -> bool {
        self.0.member_search_has_more(query)
    }

    fn has_doc(&self, id: &EditorDocId) -> bool {
        self.0.has_doc(id)
    }

    fn query_linked_docs(&self, request: &DocQueryRequest) -> Result<DocQueryPage, DirectoryError> {
        self.0.query_linked_docs(request)
    }

    fn rename_doc_title(
        &mut self,
        _id: &EditorDocId,
        _title: &str,
    ) -> Result<EditorDocSummary, DirectoryError> {
        Err(DirectoryError::Other("Workspace is read-only.".into()))
    }

    fn create_linked_doc(
        &mut self,
        _title: &str,
        _mode: EditorDocMode,
        _intent_id: Option<&str>,
    ) -> Result<EditorDocSummary, DirectoryError> {
        Err(DirectoryError::Other("Workspace is read-only.".into()))
    }

    fn has_create_intent(&self, _intent_id: &str) -> bool {
        false
    }

    fn is_create_intent_linked(&self, _intent_id: &str) -> bool {
        false
    }

    fn mark_create_intent_linked(&mut self, _intent_id: &str) {}

    fn mark_doc_root_registered(&mut self, _id: &EditorDocId) {}

    fn doc_preview(&self, id: &EditorDocId) -> Option<EditorDocPreview> {
        self.0.doc_preview(id)
    }

    fn doc_display(&self, id: &EditorDocId) -> Option<EditorDocDisplay> {
        self.0.doc_display(id)
    }

    fn doc_snapshot(&self, id: &EditorDocId) -> Option<Arc<PageSnapshot>> {
        self.0.doc_snapshot(id)
    }

    fn snapshot_doc_ids(&self) -> Vec<EditorDocId> {
        self.0.snapshot_doc_ids()
    }

    fn ensure_journal_doc(
        &mut self,
        _date: &str,
        _relative: blocksuite_editor::directory::JournalDay,
    ) -> Result<EditorDocSummary, DirectoryError> {
        Err(DirectoryError::Other("Workspace is read-only.".into()))
    }
}

impl DesktopEditorHost {
    pub(crate) fn history_preview_context(
        &self,
        workspace_id: &str,
        store: &DesktopDocStore,
        doc: &mut DocState,
    ) -> impl FnOnce(&mut PlaygroundView, &mut Context<PlaygroundView>) + use<> {
        doc.blobs.replace_synced(Self::workspace_blob_entries(
            self.workspace_blobs.get(workspace_id),
        ));
        let directory = self
            .directories
            .get(workspace_id)
            .cloned()
            .unwrap_or_else(|| directory::DesktopDirectory::new(workspace_id.to_owned()));
        directory.refresh_before_mount(store);
        let settings = settings_sync::HostEditorSettings {
            editor_font: self.host_settings.editor_font.clone(),
            hide_code_line_numbers: self.host_settings.hide_code_line_numbers,
            edgeless_defaults: self.host_settings.edgeless_defaults.clone(),
            edgeless_scroll_zoom: self.host_settings.edgeless_scroll_zoom,
            doc_canvas_view: self.host_settings.doc_canvas_view,
            locale: self.host_settings.locale,
        };
        move |view, cx| {
            view.set_doc_directory(Box::new(ReadonlyPreviewDirectory(directory)));
            settings.apply_to_new_view(view, cx);
        }
    }

    fn workspace_blob_entries(
        blobs: Option<&WorkspaceBlobs>,
    ) -> std::collections::HashMap<String, Arc<Vec<u8>>> {
        blobs
            .into_iter()
            .flat_map(|blobs| blobs.entries.values())
            .cloned()
            .collect()
    }

    fn prewarm_doc_initial_blobs(
        workspace_id: &str,
        entry_session: &PageDocSession,
        store: &DesktopDocStore,
        initial_blobs: &mut std::collections::HashMap<String, Arc<Vec<u8>>>,
    ) {
        let Some((bound, _)) = store.synced_session(workspace_id) else {
            return;
        };
        let keys: Vec<String> = entry_session
            .read_page_snapshot_arc()
            .map(|snapshot| snapshot_blob_keys(&snapshot).into_iter().collect())
            .unwrap_or_default();
        if keys.is_empty() {
            return;
        }
        let budget = BlobPrewarmBudget::default();
        // Never hold the session mutex across blocking disk I/O on the UI thread.
        // Fall back to the async blob queue immediately if the session lock is busy.
        let plan = {
            let Ok(mut session) = bound.try_lock() else {
                return;
            };
            session.prepare_local_blob_prewarm(&keys, &budget)
        };
        if !plan.needs_disk_read() {
            for (key, bytes) in plan.already_loaded {
                initial_blobs.entry(key).or_insert(bytes);
            }
            return;
        }
        let outcome = plan.execute(&budget);
        let Ok(mut session) = bound.try_lock() else {
            return;
        };
        let prewarmed = session.commit_local_blob_prewarm(plan, outcome, &budget);
        for (key, bytes) in prewarmed.loaded {
            initial_blobs.entry(key).or_insert(bytes);
        }
    }

    /// Mount a new interactive editor for `doc_id`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn mount_editor(
        &mut self,
        pane_id: Option<PaneId>,
        doc_id: &str,
        pg_mode: PlaygroundMode,
        theme: ThemeMode,
        readonly: bool,
        width: f32,
        height: f32,
        store: &DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) -> Option<MountedEditor> {
        let entry = store.get_doc(doc_id)?;
        let entry_session = entry.try_session()?;
        let readonly = readonly || store.is_readonly_sqlite() || entry.meta.trashed;
        let directory = directory::resolve_workspace_directory(
            &mut self.directories,
            &mut self.today,
            &mut self.last_store_today,
            store,
        )
        .clone();
        directory.refresh_before_mount(store);
        let workspace_id = &store.active_workspace().id;
        let origin = self.workspace_origins.get(workspace_id).map(String::as_str);
        let blobs = self.workspace_blobs.get(workspace_id);
        let is_cloud = store.synced_session(workspace_id).is_some();
        let mut initial_blobs = if is_cloud {
            std::collections::HashMap::new()
        } else {
            Self::workspace_blob_entries(blobs)
        };
        if is_cloud {
            self.sync_pinned_blobs_for_target(store, workspace_id, pane_id, doc_id);
            Self::prewarm_doc_initial_blobs(workspace_id, entry_session, store, &mut initial_blobs);
        }
        let shell = cx.weak_entity();
        let last_synced_mode = Rc::new(Cell::new(pg_mode));
        let pending_open_doc = Rc::new(RefCell::new(None::<(String, bool)>));
        let reference_shift = self.reference_shift.clone();
        let effective_theme = settings_sync::effective_doc_theme(pg_mode, doc_id, theme, store);
        let host_manages_blobs =
            store.synced_session(workspace_id).is_some() || store.has_readonly_sqlite_backing();
        #[cfg(not(target_family = "wasm"))]
        let sqlite_media = super::sqlite_media::SqliteMedia::default();
        let entity = cx.new(|cx| {
            PlaygroundView::with_options(
                PlaygroundOptions {
                    theme: playground_theme_for(effective_theme),
                    mode: pg_mode,
                    hide_chrome: true,
                    page_readonly: readonly,
                    edgeless_readonly: readonly,
                    database_readonly: readonly,
                    host_manages_blobs,
                    ..PlaygroundOptions::default()
                },
                cx,
            )
        });
        let pending_open_cb = pending_open_doc.clone();
        let capture = Rc::new(Cell::new(false));
        let fullscreen = Rc::new(Cell::new(false));
        let fullscreen_callback = fullscreen.clone();
        let fullscreen_observer = fullscreen.clone();
        let pg_theme = playground_theme_for(effective_theme);
        let initial = entity.update(cx, |view, cx| {
            super::mentions::bind_mention_handler(
                view,
                shell.clone(),
                cx.weak_entity(),
                directory.clone(),
            );
            view.set_block_link_origin(origin);
            view.set_edgeless_capture_flag(capture.clone());
            view.set_web_desktop_link_mode(cfg!(target_arch = "wasm32"));
            view.set_embedded_bounds(width, height);
            self.host_settings.apply_to_new_view(view, cx);
            #[cfg(not(target_arch = "wasm32"))]
            {
                view.register_platform_file_pickers(cx);
                let editor = cx.weak_entity();
                view.set_on_blob_download(Some(Box::new(move |blob, origin, app| {
                    crate::import_export::save_blob(blob, origin, editor.clone(), app)
                })));
            }
            if let Some(pane_id) = pane_id {
                bind_doc_info(view, pane_id, workspace_id, shell.clone(), cx);
                view.set_on_presentation_fullscreen_change(move |value| {
                    fullscreen_callback.set(value)
                });
            }
            let import_shell = shell.clone();
            view.set_import_doc_handler(Some(Box::new(move |on_imported, window, app| {
                let shell = import_shell.clone();
                window.defer(app, move |window, app| {
                    let _ = shell.update(app, |shell, cx| {
                        shell.show_doc_import_with_callback(on_imported, window, cx);
                    });
                });
            })));
            view.set_doc_directory(Box::new(directory.clone()));
            crate::workbench::bind_editor_notices(view, pane_id, workspace_id, shell.clone(), cx);
            let settings_shell = shell.clone();
            view.set_on_doc_canvas_view_change(Some(Box::new(move |doc_canvas_view, app| {
                let shell = settings_shell.clone();
                app.defer(move |app| {
                    let _ = shell.update(app, |shell, cx| {
                        shell.state.editor_settings.doc_canvas_view = doc_canvas_view;
                        crate::workbench::editor_prefs::save_editor_settings_to(
                            shell.state.prefs_path.as_deref(),
                            &shell.state.editor_settings,
                        );
                        shell.editor_host.sync_doc_canvas_view(doc_canvas_view, cx);
                        cx.notify();
                    });
                });
            })));
            configure_open_doc_host(view, pane_id, shell.clone());
            view.set_on_active_doc_changed(Box::new(move |target_doc| {
                *pending_open_cb.borrow_mut() =
                    Some((target_doc.to_string(), reference_shift.get()));
            }));
            view.set_document_block_link_handler(move |target, url, app| {
                let shell = shell.clone();
                let url = url.to_owned();
                app.defer(move |app| {
                    if shell
                        .update(app, |shell, cx| shell.open_document_block_link(target, cx))
                        .ok()
                        != Some(true)
                    {
                        app.open_url(&url);
                    }
                });
            });
            let (rev, state) = load_doc_into_playground(
                view,
                doc_id,
                store,
                entry_session,
                Some(initial_blobs),
                cx,
            );
            #[cfg(not(target_family = "wasm"))]
            sqlite_media.load(view, store.sqlite_backing.as_ref(), cx);
            if let Some(blobs) = blobs {
                view.reconcile_host_failed_image_blobs(&blobs.failed, cx);
            }
            view.set_embedded_awareness_active(
                pane_id.is_none() || pane_id == self.focused_pane,
                cx,
            );
            let awareness = bind_awareness(view, doc_id, store, cx);
            let mut shell_state = EditorShellState::default();
            shell_state.sync(view);
            (
                rev,
                state,
                awareness,
                EditorViewState::from(&*view),
                shell_state,
            )
        });
        let (view_rev, view_sv, awareness, view_state, shell_state) = initial;
        let last_mode_obs = last_synced_mode.clone();
        let observed_workspace = workspace_id.clone();
        let was_presenting = Cell::new(false);
        let mut was_fullscreen = false;
        let mut last_frame_selection = std::collections::BTreeSet::new();
        let subscription = cx.observe(&entity, move |this: &mut DesktopShellView, view, cx| {
            if pane_id.is_some() {
                use blocksuite_editor::edgeless::{EdgelessTool, EdgelessToolbarHost};
                let presenting = view.read(cx).edgeless_active_tool() == EdgelessTool::Present;
                if presenting != was_presenting.replace(presenting) && presenting {
                    view.update(cx, |view, cx| view.set_presentation_fullscreen(true, cx));
                }
            }
            if pane_id.is_some() {
                let selection = view.read(cx).edgeless_selection();
                if &last_frame_selection != selection {
                    last_frame_selection.clone_from(selection);
                    if pane_id == Some(this.state.split.active().id)
                        && this.state.inspector_tab == Some(crate::DocInspectorTab::Frame)
                    {
                        cx.notify();
                    }
                }
            }
            let fullscreen = fullscreen_observer.get();
            if fullscreen != was_fullscreen {
                was_fullscreen = fullscreen;
                cx.notify();
            }
            if let Some((target_doc, peek)) = pending_open_doc.borrow_mut().take() {
                if observed_workspace == this.state.store.active_workspace().id {
                    this.open_editor_reference(pane_id, &target_doc, None, peek, cx);
                }
            }
            let editor = view.read(cx);
            let view_mode = editor.mode();
            let mounted = match pane_id {
                Some(id) => this.editor_host.pane_editors.get_mut(&id),
                None => this.editor_host.peek_editor.as_mut(),
            };
            if let Some(mounted) = mounted
                && mounted.entity == view
            {
                directory::PageFolds::sync(&mut mounted.page_folds, editor);
                let shell_changed = mounted.shell_state.sync(editor);
                let view_changed = mounted.view_state.refresh(editor);
                if shell_changed || view_changed {
                    cx.notify();
                }
            }
            if view_mode != last_mode_obs.get() {
                last_mode_obs.set(view_mode);
                let next_mode = match view_mode {
                    PlaygroundMode::Page => DocViewMode::Page,
                    PlaygroundMode::Edgeless => DocViewMode::Edgeless,
                };
                if let Some(pid) = pane_id {
                    if let Some(pane) = this.state.split.panes.iter_mut().find(|p| p.id == pid)
                        && pane.active_mode() != next_mode
                    {
                        pane.set_mode(next_mode);
                        cx.notify();
                    }
                } else if let Some(peek) = &this.editor_host().peek_editor
                    && peek.entity == view
                    && peek.workspace_id == this.state.store.active_workspace().id
                    && this.state.peek_view.doc_id.as_deref() == Some(peek.doc_id.as_str())
                {
                    this.state.peek_view.mode = Some(next_mode);
                    cx.notify();
                }
            }
            this.sync_editors_from_observer(cx);
            this.sync_inline_mentions(cx);
        });
        crate::DesktopShellView::defer_inline_mention_sync(cx);
        Some(MountedEditor {
            #[cfg(not(target_family = "wasm"))]
            sqlite_media,
            workspace_id: workspace_id.clone(),
            doc_id: doc_id.to_string(),
            page_folds: None,
            blob_cursor: blobs.map_or(0, |blobs| blobs.revision),
            seen_blob_seq: 0,
            resync_all_blobs: false,
            host_manages_blobs,
            last_synced_store_rev: entry.revision,
            last_synced_store_sv: entry
                .try_session()
                .and_then(|session| session.encode_state_vector_v1().ok())
                .unwrap_or_default(),
            last_seen_view_rev: view_rev,
            last_seen_view_sv: view_sv,
            last_synced_mode,
            last_slots_fingerprint: None,
            last_page_full_width: None,
            embeds_shielded: None,
            embedded_rect: Rc::default(),
            outline_rail: Default::default(),
            view_state,
            shell_state,
            host_input: EditorInput {
                origin: origin.map(str::to_owned),
                theme: pg_theme,
                bounds: (width, height),
                awareness_name: awareness
                    .as_ref()
                    .and_then(|_| store.editor_awareness().map(|(_, _, name)| name.to_owned())),
            },
            capture,
            fullscreen,
            entity,
            awareness,
            _subscription: subscription,
        })
    }

    pub(crate) fn pane_entity_and_state(
        &self,
        pane: PaneId,
    ) -> Option<(Entity<PlaygroundView>, EditorViewState)> {
        let mounted = self.pane_editors.get(&pane)?;
        Some((mounted.entity.clone(), mounted.view_state))
    }

    pub(super) fn flush_before_mount(
        &mut self,
        pane: Option<PaneId>,
        doc_id: &str,
        store: &mut DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) {
        let mounted = match pane {
            Some(pane) => self.pane_editors.get(&pane),
            None => self.peek_editor.as_ref(),
        };
        let switching = mounted.is_none_or(|mounted| {
            mounted.workspace_id != store.active_workspace().id || mounted.doc_id != doc_id
        });
        if mounted.is_some_and(|mounted| {
            mounted.workspace_id != store.active_workspace().id
                || mounted.doc_id != doc_id
                || store
                    .get_doc(doc_id)
                    .is_some_and(|entry| entry.revision > mounted.last_synced_store_rev)
        }) {
            self.sync_all(store, cx);
        }
        if switching {
            let workspace_id = store.active_workspace().id.clone();
            self.sync_pinned_blobs_for_target(store, &workspace_id, pane, doc_id);
        }
    }

    /// Update a mounted editor: sync bounds, theme, mode, and read-only state, then load a
    /// switched document or apply the store diff since the last synced revision.
    ///
    /// When the editor already shows `doc_id` at the current store revision, encodes no state
    /// vector and copies no buffer.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_mounted(
        mounted: &mut MountedEditor,
        origin: Option<&str>,
        doc_id: &str,
        pg_mode: PlaygroundMode,
        theme: ThemeMode,
        readonly: bool,
        width: f32,
        height: f32,
        store: &DesktopDocStore,
        failed_blobs: Option<&std::collections::BTreeSet<String>>,
        cx: &mut Context<DesktopShellView>,
    ) -> Option<Entity<PlaygroundView>> {
        let entry = store.get_doc(doc_id)?;
        let entry_session = entry.try_session()?;
        let readonly = readonly || store.is_readonly_sqlite() || entry.meta.trashed;
        let switched_doc = mounted.doc_id != doc_id;
        let awareness = store.editor_awareness();
        let awareness_changed = match (&mounted.awareness, &awareness) {
            (Some(before), Some((after, _, _))) => !before.same_replica(after),
            (None, None) => false,
            _ => true,
        };
        let stale = entry.revision > mounted.last_synced_store_rev;
        let pg_theme = playground_theme_for(theme);
        let entity = mounted.entity.clone();
        let name = awareness.as_ref().map(|(_, _, name)| *name);
        let input = &mounted.host_input;
        let bounds_changed =
            input.bounds != (width, height) || mounted.embedded_rect.get().is_none();
        if !switched_doc
            && !stale
            && !awareness_changed
            && input.awareness_name.as_deref() == name
            && input.origin.as_deref() == origin
            && input.theme == pg_theme
            && mounted.last_synced_mode.get() == pg_mode
            && mounted.view_state.page_readonly == readonly
            && mounted.view_state.edgeless_readonly == readonly
            && !bounds_changed
        {
            return Some(entity);
        }
        mounted.host_input = EditorInput {
            origin: origin.map(str::to_owned),
            theme: pg_theme,
            bounds: (width, height),
            awareness_name: name.map(str::to_owned),
        };
        if bounds_changed {
            mounted.embedded_rect.set(None);
        }
        let base_sv = if !mounted.last_seen_view_sv.is_empty() {
            &mounted.last_seen_view_sv
        } else {
            &mounted.last_synced_store_sv
        };
        mounted.last_synced_mode.set(pg_mode);
        let synced = entity.update(cx, |view, cx| {
            // Keep same-turn changes visible to the host actions.
            mounted.view_state.refresh(view);
            view.set_block_link_origin(origin);
            view.set_theme(pg_theme, cx);
            view.set_mode_immediate(pg_mode, cx);
            view.set_readonly_immediate(readonly, cx);
            if bounds_changed {
                view.set_embedded_bounds(width, height);
                cx.notify();
            }
            let sync = if switched_doc {
                view.clear_wasm_html_embeds();
                let is_cloud = store.synced_session(&mounted.workspace_id).is_some();
                let initial = if is_cloud {
                    let mut prewarmed = std::collections::HashMap::new();
                    Self::prewarm_doc_initial_blobs(
                        &mounted.workspace_id,
                        entry_session,
                        store,
                        &mut prewarmed,
                    );
                    Some(prewarmed)
                } else {
                    None
                };
                let res = load_doc_into_playground(view, doc_id, store, entry_session, initial, cx);
                #[cfg(not(target_family = "wasm"))]
                mounted
                    .sqlite_media
                    .load(view, store.sqlite_backing.as_ref(), cx);
                if let Some(failed) = failed_blobs {
                    view.reconcile_host_failed_image_blobs(failed, cx);
                }
                Some(res)
            } else if stale {
                let update = if base_sv.is_empty() {
                    entry_session.encode_update_v1()
                } else {
                    entry_session.encode_diff_v1(base_sv)
                };
                let res = apply_update_to_playground(
                    view,
                    doc_id,
                    &entry.meta.title,
                    &update.unwrap_or_default(),
                    cx,
                );
                if let Some(failed) = failed_blobs {
                    view.reconcile_host_failed_image_blobs(failed, cx);
                }
                Some(res)
            } else {
                None
            };
            if switched_doc || awareness_changed {
                mounted.awareness = bind_awareness(view, doc_id, store, cx);
            } else if let Some((_, _, name)) = awareness {
                view.set_embedded_awareness_name(name, cx);
            }
            mounted.view_state.refresh(view);
            mounted.shell_state.sync(view);
            directory::PageFolds::sync(&mut mounted.page_folds, view);
            sync
        });
        if let Some((view_rev, view_sv)) = synced {
            if switched_doc {
                mounted.doc_id = doc_id.to_string();
                mounted.host_manages_blobs = store.synced_session(&mounted.workspace_id).is_some()
                    || store.has_readonly_sqlite_backing();
                mounted.last_slots_fingerprint = None;
                mounted.last_page_full_width = None;
                mounted.outline_rail = Default::default();
            }
            mounted.last_synced_store_rev = entry.revision;
            mounted.last_synced_store_sv =
                entry_session.encode_state_vector_v1().unwrap_or_default();
            mounted.last_seen_view_rev = view_rev;
            mounted.last_seen_view_sv = view_sv;
        }
        Some(entity)
    }
}

fn bind_doc_info(
    view: &mut PlaygroundView,
    pane_id: PaneId,
    workspace: &str,
    shell: ui::WeakEntity<DesktopShellView>,
    cx: &Context<PlaygroundView>,
) {
    let workspace = workspace.to_owned();
    let editor = cx.weak_entity();
    let app = cx.to_async();
    view.set_on_open_doc_info(Box::new(move |target| {
        let (workspace, shell, editor) = (workspace.clone(), shell.clone(), editor.clone());
        let target = target.to_owned();
        app.spawn(async move |cx| {
            cx.update(|app| {
                app.defer(move |app| {
                    let _ = app.with_window(editor.entity_id(), |window, app| {
                        let _ = shell.update(app, |shell, cx| {
                            if shell.state.store.active_workspace().id != workspace
                                || editor.upgrade() != shell.editor_host().pane_entity(pane_id)
                                || shell.has_open_shell_overlay()
                            {
                                return;
                            }
                            let Some(index) = shell
                                .state
                                .split
                                .panes
                                .iter()
                                .position(|pane| pane.id == pane_id)
                            else {
                                return;
                            };
                            shell.state.split.focus_pane(index);
                            shell.show_sidebar_doc_dialog(&target, false, window, cx);
                        });
                    });
                })
            });
        })
        .detach();
    }));
}

#[cfg(test)]
mod mention_preview_tests {
    use affine_client::{
        mention_members::{MentionMembers, MentionReadResult, MentionScope},
        remote::{PublicUser, PublicUserLookup},
    };
    use affine_store::{AccountScope, CanonicalOrigin};

    use super::*;

    #[test]
    fn readonly_preview_reads_member_state_and_revision_from_shared_directory() {
        let source = directory::DesktopDirectory::new("workspace".into());
        let preview = ReadonlyPreviewDirectory(source.clone());
        let mut members = MentionMembers::default();
        source.set_mention_directory(Some(members.directory_ref()));
        members.set_scope(
            Some(MentionScope {
                account: AccountScope {
                    origin: CanonicalOrigin::parse("https://team.example.com").unwrap(),
                    user_id: "actor".into(),
                },
                workspace: "workspace".into(),
                account_generation: Some(1),
                workspace_generation: 1,
                workspace_readonly: false,
            }),
            None,
        );
        members.set_demand(["recipient".to_owned()].into(), Default::default());
        let revision = preview.members_revision();
        let read = members.next_read().unwrap();
        members.complete(
            &read,
            MentionReadResult::Identity(PublicUserLookup::Found(PublicUser {
                id: "recipient".into(),
                name: Some("Maya".into()),
                avatar_url: None,
            })),
        );
        assert!(members.publish());
        assert!(preview.members_revision() > revision);
        assert_eq!(
            preview.resolve_mention_user("recipient"),
            source.resolve_mention_user("recipient")
        );
        assert_eq!(
            preview.resolve_mention_user("recipient"),
            blocksuite_editor::directory::MentionUserState::Found {
                name: "Maya".into()
            }
        );
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn mount_prewarms_cached_image_into_initial_blobs_with_zero_http_and_defers_oversized() {
        use std::collections::BTreeMap;
        use std::sync::Mutex;

        use affine_client::{
            HostKind, WorkspaceSession as ClientWorkspaceSession,
            space_sync::{LocalBlobBatchOutcome, LocalBlobBatchReader},
        };
        use affine_store::blob::compute_blob_key;
        use blocksuite_playground_doc::schema::BlockSpec;

        use crate::{
            DesktopAppState, doc_store::SessionWriter, editor_host::tests::open_test_shell,
        };
        mod memory_peer {
            include!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../client/tests/support/document_peer.rs"
            ));
        }

        struct TestBatchReader {
            blobs: BTreeMap<String, Vec<u8>>,
            calls: std::sync::atomic::AtomicUsize,
        }

        impl LocalBlobBatchReader for TestBatchReader {
            fn read_blobs_batch(
                &self,
                keys: &[String],
                _budget: &BlobPrewarmBudget,
            ) -> LocalBlobBatchOutcome {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                LocalBlobBatchOutcome {
                    blobs: keys
                        .iter()
                        .filter_map(|k| self.blobs.get(k).map(|v| (k.clone(), v.clone())))
                        .collect(),
                    timed_out: false,
                }
            }
        }

        let png = {
            let img = image::RgbaImage::from_pixel(12, 12, image::Rgba([20, 160, 90, 255]));
            let mut out = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
                .unwrap();
            out
        };
        let key_small = compute_blob_key(&png);
        let huge = vec![0xABu8; 3 * 1024 * 1024]; // 3 MiB > 2 MiB single-blob prewarm cap
        let key_huge = compute_blob_key(&huge);

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let doc_id = state.store.create_doc(
            "Cached Image Doc",
            affine_store::directory::DocMode::Page,
            None,
            10,
        );
        {
            let entry = state.store.docs.get_mut(&doc_id).unwrap();
            let sess = entry.ensure_session().unwrap();
            let note_id = sess
                .read_page_snapshot()
                .unwrap()
                .root
                .and_then(|r| {
                    r.children
                        .iter()
                        .find(|c| c.flavour == "affine:note")
                        .map(|c| c.id.clone())
                })
                .unwrap();
            sess.add_block(
                "blk-small",
                BlockSpec::Image {
                    source_id: key_small.clone(),
                    caption: "Cached".into(),
                    width: 120.0,
                    height: 120.0,
                    xywh: None,
                },
                Some(&note_id),
                None,
                11,
            )
            .unwrap();
            sess.add_block(
                "blk-huge",
                BlockSpec::Attachment {
                    source_id: key_huge.clone(),
                    name: "huge.bin".into(),
                    size: huge.len() as i64,
                    mime_type: "application/octet-stream".into(),
                    caption: String::new(),
                    embed: false,
                },
                Some(&note_id),
                None,
                12,
            )
            .unwrap();
            entry.revision += 1;
        }

        let reader = Arc::new(TestBatchReader {
            blobs: BTreeMap::from([(key_small.clone(), png.clone()), (key_huge.clone(), huge)]),
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let (platform, app, wh, hw) = open_test_shell(state, 1280, 680);
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let workspace_id = shell.state.store.active_workspace().id.clone();
                let mut session = ClientWorkspaceSession::new(
                    &workspace_id,
                    "alice",
                    7,
                    HostKind::Native,
                    "affine-cloud",
                    "https://app.affine.pro",
                    0,
                )
                .unwrap();
                session
                    .bind_document_peer(Box::new(memory_peer::MemoryDocumentPeer::default()))
                    .unwrap();
                session.set_local_blob_batch_reader(reader.clone());
                shell.state.store.bind_writer(SessionWriter::new(
                    &workspace_id,
                    Arc::new(Mutex::new(session)),
                    Arc::default(),
                    15,
                ));

                let mut host = DesktopEditorHost::new();
                let mounted = host
                    .mount_editor(
                        None,
                        &doc_id,
                        PlaygroundMode::Page,
                        ThemeMode::Light,
                        false,
                        640.0,
                        480.0,
                        &shell.state.store,
                        cx,
                    )
                    .unwrap();
                // 1) Local batch prewarm injected small image into initial_blobs in 1 batch call,
                //    while deferring oversized 3 MiB attachment without blocking mount.
                assert_eq!(reader.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
                let doc_blobs = &mounted.entity.read(cx).document().blobs;
                assert_eq!(
                    doc_blobs.get(&key_small).map(|b| b.as_slice()),
                    Some(png.as_slice())
                );
                assert!(doc_blobs.get(&key_huge).is_none());
            })
            .unwrap();
        });
        // 2) First-frame render verification kept distinct from initial_blobs injection.
        platform.run_until_parked();
        hw.request_frame();
        platform.run_until_parked();
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn cloud_mount_prewarms_with_distinct_shell_id_and_cross_page_switch_drops_evicted_arcs() {
        use std::collections::BTreeMap;
        use std::sync::{Arc, Mutex};

        use affine_client::{
            HostKind, WorkspaceSession as ClientWorkspaceSession,
            space_sync::{BlobPrewarmBudget, LocalBlobBatchOutcome, LocalBlobBatchReader},
        };
        use affine_store::blob::compute_blob_key;
        use blocksuite_playground_doc::schema::BlockSpec;
        use ui_tokens::ThemeMode;

        use crate::{
            DesktopAppState, doc_store::SessionWriter, editor_host::tests::open_test_shell,
        };

        mod memory_peer {
            include!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../client/tests/support/document_peer.rs"
            ));
        }

        struct TestBatchReader {
            blobs: BTreeMap<String, Vec<u8>>,
            calls: std::sync::atomic::AtomicUsize,
        }

        impl LocalBlobBatchReader for TestBatchReader {
            fn read_blobs_batch(
                &self,
                keys: &[String],
                _budget: &BlobPrewarmBudget,
            ) -> LocalBlobBatchOutcome {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                LocalBlobBatchOutcome {
                    blobs: keys
                        .iter()
                        .filter_map(|k| self.blobs.get(k).map(|v| (k.clone(), v.clone())))
                        .collect(),
                    timed_out: false,
                }
            }
        }

        let bytes_a = vec![0x11u8; 64];
        let bytes_b = vec![0x22u8; 64];
        let key_a = compute_blob_key(&bytes_a);
        let key_b = compute_blob_key(&bytes_b);

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let doc_a = state.store.create_doc(
            "Cloud Page A",
            affine_store::directory::DocMode::Page,
            None,
            10,
        );
        let doc_b = state.store.create_doc(
            "Cloud Page B",
            affine_store::directory::DocMode::Page,
            None,
            11,
        );
        for (doc_id, key) in [(&doc_a, &key_a), (&doc_b, &key_b)] {
            let entry = state.store.docs.get_mut(doc_id).unwrap();
            let sess = entry.ensure_session().unwrap();
            let note_id = sess
                .read_page_snapshot()
                .unwrap()
                .root
                .and_then(|r| {
                    r.children
                        .iter()
                        .find(|c| c.flavour == "affine:note")
                        .map(|c| c.id.clone())
                })
                .unwrap();
            sess.add_block(
                "blk-img",
                BlockSpec::Image {
                    source_id: key.clone(),
                    caption: String::new(),
                    width: 64.0,
                    height: 64.0,
                    xywh: None,
                },
                Some(&note_id),
                None,
                12,
            )
            .unwrap();
            entry.revision += 1;
        }

        let reader = Arc::new(TestBatchReader {
            blobs: BTreeMap::from([
                (key_a.clone(), bytes_a.clone()),
                (key_b.clone(), bytes_b.clone()),
            ]),
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let (platform, app, wh, _) = open_test_shell(state, 1280, 680);
        let weak_a = app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                // Real desktop cloud workspaces bind a `shell_id` distinct from remote `space_id`.
                let shell_id = shell.state.store.active_workspace().id.clone();
                let remote_space_id = "ws-remote-cloud-99";
                assert_ne!(shell_id, remote_space_id);

                let mut session = ClientWorkspaceSession::new(
                    remote_space_id,
                    "alice",
                    9,
                    HostKind::Native,
                    "affine-cloud",
                    "https://app.affine.pro",
                    0,
                )
                .unwrap();
                session
                    .bind_document_peer(Box::new(memory_peer::MemoryDocumentPeer::default()))
                    .unwrap();
                session.set_fetched_blob_budget(64);
                session.set_local_blob_batch_reader(reader.clone());
                let shared_session = Arc::new(Mutex::new(session));
                shell.state.store.bind_writer(SessionWriter::new(
                    &shell_id,
                    shared_session.clone(),
                    Arc::default(),
                    20,
                ));

                let mut host = DesktopEditorHost::new();
                // Mount doc_a via ensure_pane_editor: prewarm hits local batch reader despite
                // `shell_id != remote_space_id`.
                let entity_a = host
                    .ensure_pane_editor(
                        0,
                        &doc_a,
                        DocViewMode::Page,
                        ThemeMode::Light,
                        false,
                        0.0,
                        0.0,
                        640.0,
                        480.0,
                        &mut shell.state.store,
                        cx,
                    )
                    .unwrap();
                assert_eq!(reader.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
                let weak_a = Arc::downgrade(
                    entity_a
                        .read(cx)
                        .document()
                        .blobs
                        .get(&key_a)
                        .expect("doc_a initial_blobs hit"),
                );
                host.sync_blobs(&shell.state.store, false, cx);

                // Real switch in the same pane (`ensure_pane_editor(0, doc_b)`) with zero manual
                // pin overrides: host updates pins before prewarm so key_b survives 64 B LRU and
                // key_a is evicted.
                let entity_b = host
                    .ensure_pane_editor(
                        0,
                        &doc_b,
                        DocViewMode::Page,
                        ThemeMode::Light,
                        false,
                        0.0,
                        0.0,
                        640.0,
                        480.0,
                        &mut shell.state.store,
                        cx,
                    )
                    .unwrap();
                assert_eq!(reader.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
                assert!(
                    entity_b.read(cx).document().blobs.get(&key_b).is_some(),
                    "doc_b initial_blobs must hit on first frame without manual pin override"
                );
                host.sync_blobs(&shell.state.store, false, cx);

                let view_blobs = &host.pane_editors[&0].entity.read(cx).document().blobs;
                assert!(view_blobs.get(&key_b).is_some());
                assert!(view_blobs.get(&key_a).is_none());
                assert!(
                    shared_session
                        .lock()
                        .unwrap()
                        .displayable_blob(&key_a)
                        .is_none()
                );

                // Split/peek protection: switching pane 0 back to doc_a while pane 1 holds doc_b
                // must keep doc_b pinned in the session (neither pane unpins the other).
                let _ = host
                    .ensure_pane_editor(
                        1,
                        &doc_b,
                        DocViewMode::Page,
                        ThemeMode::Light,
                        false,
                        0.0,
                        0.0,
                        640.0,
                        480.0,
                        &mut shell.state.store,
                        cx,
                    )
                    .unwrap();
                let _ = host
                    .ensure_pane_editor(
                        0,
                        &doc_a,
                        DocViewMode::Page,
                        ThemeMode::Light,
                        false,
                        0.0,
                        0.0,
                        640.0,
                        480.0,
                        &mut shell.state.store,
                        cx,
                    )
                    .unwrap();
                assert!(
                    shared_session
                        .lock()
                        .unwrap()
                        .displayable_blob(&key_b)
                        .is_some(),
                    "switching pane 0 must not evict sibling pane 1's pinned blob"
                );
                // Close both panes and re-open doc_b alone so weak_a drops cleanly.
                host.pane_editors.remove(&0);
                let _ = host
                    .ensure_pane_editor(
                        1,
                        &doc_b,
                        DocViewMode::Page,
                        ThemeMode::Light,
                        false,
                        0.0,
                        0.0,
                        640.0,
                        480.0,
                        &mut shell.state.store,
                        cx,
                    )
                    .unwrap();
                host.sync_blobs(&shell.state.store, false, cx);
                weak_a
            })
            .unwrap()
        });
        // Flush deferred UI entity release so the unmounted doc_a PlaygroundView drops.
        platform.run_until_parked();
        assert!(
            weak_a.upgrade().is_none(),
            "evicted Arc must be released everywhere"
        );
    }
}
