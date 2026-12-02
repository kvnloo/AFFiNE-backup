//! Live interactive `Entity<PlaygroundView>` host manager for workbench panes and `PeekView`.
//!
//! Mounts real editable `PlaygroundView` entities (Page + Edgeless, slash menu, `@` linked-doc
//! menu, IME input, tables, databases, and spatial authoring) with `hide_chrome: true` and
//! keeps multiple panes viewing the same `doc_id` bidirectionally synchronized via incremental
//! Yjs V1 state-vector diffs (`encode_diff_v1`).

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use blocksuite_playground_doc::{
    session::{PageDocSession, WorkspaceSession},
    try_random_client_id,
};
use playground::{PlaygroundMode, PlaygroundOptions, PlaygroundView};
use ui::{AppContext as _, Context, Entity};
use ui_tokens::ThemeMode;

use crate::{
    doc_store::DesktopDocStore,
    playground_theme_for,
    split_view::{DocViewMode, PaneId},
    workbench::DesktopShellView,
};

struct MountedEditor {
    workspace_id: String,
    doc_id: String,
    last_synced_store_rev: u64,
    last_synced_store_sv: Vec<u8>,
    last_seen_view_rev: u64,
    last_seen_view_sv: Vec<u8>,
    last_synced_mode: Rc<Cell<PlaygroundMode>>,
    entity: Entity<PlaygroundView>,
    _subscription: ui::Subscription,
}

/// Manages mounted interactive `Entity<PlaygroundView>` instances across split panes and `PeekView`.
#[derive(Default)]
pub struct DesktopEditorHost {
    pub(crate) workspace_origins: HashMap<String, String>,
    pane_editors: HashMap<PaneId, MountedEditor>,
    peek_editor: Option<MountedEditor>,
    rendered_panes_this_frame: Vec<PaneId>,
    peek_rendered_this_frame: bool,
    syncing: bool,
}

fn to_pg_mode(mode: DocViewMode) -> PlaygroundMode {
    match mode {
        DocViewMode::Page => PlaygroundMode::Page,
        DocViewMode::Edgeless => PlaygroundMode::Edgeless,
    }
}

fn load_doc_into_playground(
    view: &mut PlaygroundView,
    doc_id: &str,
    workspace_id: &str,
    source_session: &PageDocSession,
    cx: &mut Context<PlaygroundView>,
) -> (u64, Vec<u8>) {
    let update = source_session.encode_update_v1().unwrap_or_default();
    view.edit_document(cx, |doc_state| {
        if let Ok(client_id) = try_random_client_id()
            && let Ok(mut ws) = WorkspaceSession::new(workspace_id, client_id)
        {
            let _ = ws.initialize_meta();
            let _ = ws.create_page(doc_id, "", 0);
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
            doc_state.blobs.clear();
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

fn apply_update_to_playground(
    view: &mut PlaygroundView,
    doc_id: &str,
    update: &[u8],
    cx: &mut Context<PlaygroundView>,
) -> (u64, Vec<u8>) {
    if update.is_empty() || update == [0, 0] {
        return view
            .document()
            .workspace
            .page(doc_id)
            .map_or((0, Vec::new()), |page| {
                (
                    page.revision(),
                    page.encode_state_vector_v1().unwrap_or_default(),
                )
            });
    }
    view.edit_document(cx, |doc_state| {
        if let Ok(page) = doc_state.workspace.ensure_page(doc_id) {
            let _ = page.apply_remote_update_v1(update);
            if page.inner().client_required()
                && let Ok(cid) = try_random_client_id()
            {
                page.inner_mut().set_client(cid);
            }
        }
    });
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

impl DesktopEditorHost {
    pub fn new() -> Self {
        Self::default()
    }

    /// Synchronize any local edits made in any mounted `Entity<PlaygroundView>` back into
    /// `DesktopDocStore` and broadcast incremental diffs (`encode_diff_v1`) to all other mounted
    /// views sharing the same `doc_id`.
    ///
    /// Returns `true` if any document update was applied or fanned out. Guarded against
    /// re-entrant observer notifications.
    pub fn sync_all(
        &mut self,
        store: &mut DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) -> bool {
        if self.syncing {
            return false;
        }
        self.syncing = true;
        let mut changed = false;

        // 1. Collect incremental view-originated edits (`O(delta)` via `encode_diff_v1`).
        let mut dirty_updates: Vec<(String, Vec<u8>)> = Vec::new();
        for mounted in self
            .pane_editors
            .values_mut()
            .chain(self.peek_editor.iter_mut())
        {
            if mounted.workspace_id != store.active_workspace().id {
                continue;
            }
            let doc_id = mounted.doc_id.clone();
            let prev_sv = &mounted.last_seen_view_sv;
            let (view_rev, next_sv, maybe_update) = mounted
                .entity
                .read(cx)
                .document()
                .workspace
                .page(&doc_id)
                .map_or((mounted.last_seen_view_rev, None, None), |page| {
                    let rev = page.revision();
                    if rev > mounted.last_seen_view_rev {
                        let diff = if prev_sv.is_empty() {
                            page.encode_update_v1().ok()
                        } else {
                            page.encode_diff_v1(prev_sv).ok()
                        };
                        let sv = page.encode_state_vector_v1().ok();
                        (rev, sv, diff)
                    } else {
                        (rev, None, None)
                    }
                });
            if let Some(bytes) = maybe_update {
                mounted.last_seen_view_rev = view_rev;
                if let Some(sv) = next_sv {
                    mounted.last_seen_view_sv = sv;
                }
                if !bytes.is_empty() && bytes.as_slice() != [0, 0] {
                    dirty_updates.push((doc_id, bytes));
                }
            }
        }

        // 2. Apply view-originated incremental edits into `DesktopDocStore`.
        for (doc_id, bytes) in dirty_updates {
            if store.apply_remote_doc_update(&doc_id, &bytes) {
                changed = true;
            }
        }

        // 3. Fan out incremental `DesktopDocStore` diffs (`O(delta)`) to mounted views of `doc_id`.
        for mounted in self
            .pane_editors
            .values_mut()
            .chain(self.peek_editor.iter_mut())
        {
            if mounted.workspace_id != store.active_workspace().id {
                continue;
            }
            let doc_id = mounted.doc_id.clone();
            if let Some(entry) = store.get_doc(&doc_id)
                && entry.revision > mounted.last_synced_store_rev
            {
                let diff_res = if mounted.last_synced_store_sv.is_empty() {
                    entry.session.encode_update_v1()
                } else {
                    entry.session.encode_diff_v1(&mounted.last_synced_store_sv)
                };
                if let Ok(update) = diff_res {
                    let (new_view_rev, new_view_sv) = mounted.entity.update(cx, |view, cx| {
                        apply_update_to_playground(view, &doc_id, &update, cx)
                    });
                    mounted.last_synced_store_rev = entry.revision;
                    mounted.last_synced_store_sv =
                        entry.session.encode_state_vector_v1().unwrap_or_default();
                    mounted.last_seen_view_rev = new_view_rev;
                    mounted.last_seen_view_sv = new_view_sv;
                    if !update.is_empty() && update.as_slice() != [0, 0] {
                        changed = true;
                    }
                }
            }
        }

        self.syncing = false;
        changed
    }

    /// Mount a new interactive editor for `doc_id`.
    #[allow(clippy::too_many_arguments)]
    fn mount_editor(
        pane_id: Option<PaneId>,
        origin: Option<&str>,
        doc_id: &str,
        pg_mode: PlaygroundMode,
        theme: ThemeMode,
        width: f32,
        height: f32,
        store: &DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) -> Option<MountedEditor> {
        let readonly = store.is_readonly_sqlite();
        let entry = store.get_doc(doc_id)?;
        let shell = cx.weak_entity();
        let last_synced_mode = Rc::new(Cell::new(pg_mode));
        let pending_open_doc: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let entity = cx.new(|cx| {
            PlaygroundView::with_options(
                PlaygroundOptions {
                    theme: playground_theme_for(theme),
                    mode: pg_mode,
                    hide_chrome: true,
                    page_readonly: readonly,
                    edgeless_readonly: readonly,
                    database_readonly: readonly,
                    ..PlaygroundOptions::default()
                },
                cx,
            )
        });
        let pending_open_cb = pending_open_doc.clone();
        let (view_rev, view_sv) = entity.update(cx, |view, cx| {
            view.set_block_link_origin(origin);
            view.set_embedded_bounds(width, height);
            view.set_on_active_doc_changed(Box::new(move |target_doc| {
                *pending_open_cb.borrow_mut() = Some(target_doc.to_string());
            }));
            view.set_block_link_handler(move |target, url, app| {
                let shell = shell.clone();
                let url = url.to_owned();
                app.defer(move |app| {
                    if shell
                        .update(app, |shell, cx| shell.open_block_link(target, cx))
                        .ok()
                        != Some(true)
                    {
                        app.open_url(&url);
                    }
                });
            });
            load_doc_into_playground(
                view,
                doc_id,
                &store.active_workspace().id,
                &entry.session,
                cx,
            )
        });
        let last_mode_obs = last_synced_mode.clone();
        let subscription = cx.observe(&entity, move |this: &mut DesktopShellView, view, cx| {
            if let Some(target_doc) = pending_open_doc.borrow_mut().take() {
                if this.state.store.ensure_doc_hydrated(&target_doc) == Ok(true) {
                    if let Some(pid) = pane_id
                        && let Some(idx) = this.state.split.panes.iter().position(|p| p.id == pid)
                    {
                        this.state.split.focus_pane(idx);
                    }
                    this.state.peek_view.close();
                    this.state.open_doc_in_active_pane(&target_doc);
                    cx.notify();
                } else {
                    view.update(cx, |v, cx| {
                        v.open_linked_doc(&target_doc, None, cx);
                    });
                }
            }
            let view_mode = view.read(cx).mode();
            if view_mode != last_mode_obs.get() {
                last_mode_obs.set(view_mode);
                if let Some(pid) = pane_id
                    && let Some(pane) = this.state.split.panes.iter_mut().find(|p| p.id == pid)
                {
                    let next_mode = match view_mode {
                        PlaygroundMode::Page => DocViewMode::Page,
                        PlaygroundMode::Edgeless => DocViewMode::Edgeless,
                    };
                    if pane.active_mode() != next_mode {
                        pane.set_mode(next_mode);
                        cx.notify();
                    }
                }
            }
            this.sync_editors_from_observer(cx);
        });
        Some(MountedEditor {
            workspace_id: store.active_workspace().id.clone(),
            doc_id: doc_id.to_string(),
            last_synced_store_rev: entry.revision,
            last_synced_store_sv: entry.session.encode_state_vector_v1().unwrap_or_default(),
            last_seen_view_rev: view_rev,
            last_seen_view_sv: view_sv,
            last_synced_mode,
            entity,
            _subscription: subscription,
        })
    }

    /// Update a mounted editor: sync bounds, theme, mode, and read-only state, then load a
    /// switched document or apply the store diff since the last synced revision.
    ///
    /// When the editor already shows `doc_id` at the current store revision, encodes no state
    /// vector and copies no buffer.
    #[allow(clippy::too_many_arguments)]
    fn update_mounted(
        mounted: &mut MountedEditor,
        origin: Option<&str>,
        doc_id: &str,
        pg_mode: PlaygroundMode,
        theme: ThemeMode,
        width: f32,
        height: f32,
        store: &DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) -> Option<Entity<PlaygroundView>> {
        let readonly = store.is_readonly_sqlite();
        let entry = store.get_doc(doc_id)?;
        let workspace_id = &store.active_workspace().id;
        let switched_doc = mounted.doc_id != doc_id || &mounted.workspace_id != workspace_id;
        let stale = entry.revision > mounted.last_synced_store_rev;
        let pg_theme = playground_theme_for(theme);
        let entity = mounted.entity.clone();
        let base_sv = &mounted.last_synced_store_sv;
        mounted.last_synced_mode.set(pg_mode);
        let synced = entity.update(cx, |view, cx| {
            view.set_block_link_origin(origin);
            view.set_theme(pg_theme, cx);
            view.set_mode_immediate(pg_mode, cx);
            view.set_readonly_immediate(readonly, cx);
            view.set_embedded_bounds(width, height);
            if switched_doc {
                view.clear_wasm_html_embeds();
                Some(load_doc_into_playground(
                    view,
                    doc_id,
                    workspace_id,
                    &entry.session,
                    cx,
                ))
            } else if stale {
                let update = if base_sv.is_empty() {
                    entry.session.encode_update_v1()
                } else {
                    entry.session.encode_diff_v1(base_sv)
                };
                Some(apply_update_to_playground(
                    view,
                    doc_id,
                    &update.unwrap_or_default(),
                    cx,
                ))
            } else {
                None
            }
        });
        if let Some((view_rev, view_sv)) = synced {
            if switched_doc {
                mounted.workspace_id = workspace_id.clone();
                mounted.doc_id = doc_id.to_string();
            }
            mounted.last_synced_store_rev = entry.revision;
            mounted.last_synced_store_sv =
                entry.session.encode_state_vector_v1().unwrap_or_default();
            mounted.last_seen_view_rev = view_rev;
            mounted.last_seen_view_sv = view_sv;
        }
        Some(entity)
    }

    /// Ensure an interactive `Entity<PlaygroundView>` is mounted for `pane_id` showing `doc_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn ensure_pane_editor(
        &mut self,
        pane_id: PaneId,
        doc_id: &str,
        mode: DocViewMode,
        theme: ThemeMode,
        _origin_x: f32,
        _origin_y: f32,
        pane_width: f32,
        pane_height: f32,
        store: &mut DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) -> Option<Entity<PlaygroundView>> {
        if store.ensure_doc_hydrated(doc_id).is_err() {
            return None;
        }
        let origin = self
            .workspace_origins
            .get(&store.active_workspace().id)
            .map(String::as_str);
        let pg_mode = to_pg_mode(mode);
        if let Some(mounted) = self.pane_editors.get_mut(&pane_id) {
            let entity = Self::update_mounted(
                mounted,
                origin,
                doc_id,
                pg_mode,
                theme,
                pane_width,
                pane_height,
                store,
                cx,
            );
            if entity.is_some() {
                self.rendered_panes_this_frame.push(pane_id);
            }
            return entity;
        }
        let mounted = Self::mount_editor(
            Some(pane_id),
            origin,
            doc_id,
            pg_mode,
            theme,
            pane_width,
            pane_height,
            store,
            cx,
        )?;
        let entity = mounted.entity.clone();
        self.pane_editors.insert(pane_id, mounted);
        self.rendered_panes_this_frame.push(pane_id);
        Some(entity)
    }

    /// Ensure an interactive `Entity<PlaygroundView>` is mounted for the centered `PeekView`.
    #[allow(clippy::too_many_arguments)]
    pub fn ensure_peek_editor(
        &mut self,
        doc_id: &str,
        theme: ThemeMode,
        _origin_x: f32,
        _origin_y: f32,
        width: f32,
        height: f32,
        store: &mut DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) -> Option<Entity<PlaygroundView>> {
        if store.ensure_doc_hydrated(doc_id).is_err() {
            return None;
        }
        let origin = self
            .workspace_origins
            .get(&store.active_workspace().id)
            .map(String::as_str);
        if let Some(mounted) = self.peek_editor.as_mut() {
            let entity = Self::update_mounted(
                mounted,
                origin,
                doc_id,
                PlaygroundMode::Page,
                theme,
                width,
                height,
                store,
                cx,
            );
            if entity.is_some() {
                self.peek_rendered_this_frame = true;
            }
            return entity;
        }
        let mounted = Self::mount_editor(
            None,
            origin,
            doc_id,
            PlaygroundMode::Page,
            theme,
            width,
            height,
            store,
            cx,
        )?;
        let entity = mounted.entity.clone();
        self.peek_editor = Some(mounted);
        self.peek_rendered_this_frame = true;
        Some(entity)
    }

    /// Reset per-frame render tracking before building workbench panes and modals.
    pub(crate) fn begin_html_embed_frame(&mut self) {
        self.rendered_panes_this_frame.clear();
        self.peek_rendered_this_frame = false;
    }

    /// Clear HTML embeds for unrendered panes / closed `PeekView` and shield rendered panes
    /// whenever a top-level workbench modal covers the canvas.
    pub(crate) fn sync_html_embeds(
        &self,
        panes_shielded: bool,
        cx: &mut Context<DesktopShellView>,
    ) {
        for (pane_id, mounted) in &self.pane_editors {
            if self.rendered_panes_this_frame.contains(pane_id) {
                mounted.entity.update(cx, |view, cx| {
                    view.set_host_embeds_shielded(panes_shielded, cx)
                });
            } else {
                mounted.entity.read(cx).clear_wasm_html_embeds();
            }
        }
        if let Some(mounted) = &self.peek_editor {
            if self.peek_rendered_this_frame {
                mounted
                    .entity
                    .update(cx, |view, cx| view.set_host_embeds_shielded(false, cx));
            } else {
                mounted.entity.read(cx).clear_wasm_html_embeds();
            }
        }
    }

    /// Drop any mounted pane editors for panes that have been closed.
    pub fn retain_panes(&mut self, active_ids: &[PaneId], cx: &Context<DesktopShellView>) {
        self.pane_editors.retain(|id, mounted| {
            let keep = active_ids.contains(id);
            if !keep {
                mounted.entity.read(cx).clear_wasm_html_embeds();
            }
            keep
        });
    }

    /// Return the mounted `Entity<PlaygroundView>` for `pane_id`, if any.
    pub fn pane_entity(&self, pane_id: PaneId) -> Option<Entity<PlaygroundView>> {
        self.pane_editors.get(&pane_id).map(|m| m.entity.clone())
    }

    /// Return the mounted `Entity<PlaygroundView>` for `PeekView`, if any.
    pub fn peek_entity(&self) -> Option<Entity<PlaygroundView>> {
        self.peek_editor.as_ref().map(|m| m.entity.clone())
    }
}

#[cfg(test)]
mod tests {
    #![cfg(not(target_family = "wasm"))]
    use std::{cell::RefCell, rc::Rc};

    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use ui::{
        Application, Bounds, HeadlessPlatform, MouseButton, MouseDownEvent, MouseUpEvent,
        PlatformInput, WindowBounds, WindowHandle, WindowOptions, point, prelude::*, px, size,
    };
    use ui_tokens::ThemeMode;

    use crate::{DesktopAppState, DesktopShellView, register_desktop_fonts};

    fn open_test_shell(
        state: DesktopAppState,
        width: u32,
        height: u32,
    ) -> (
        Rc<HeadlessPlatform>,
        ui::ApplicationHandle,
        WindowHandle<DesktopShellView>,
        ui::HeadlessWindow,
    ) {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let handle_cell: Rc<RefCell<Option<WindowHandle<DesktopShellView>>>> =
            Rc::new(RefCell::new(None));
        let handle_out = handle_cell.clone();
        let state_cell = RefCell::new(Some(state));
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            let _ = register_desktop_fonts(cx);
            let initial = state_cell.borrow_mut().take().unwrap();
            let wh = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(height as f32)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(initial, cx)),
                )
                .unwrap();
            *handle_out.borrow_mut() = Some(wh);
        });
        let wh = handle_cell.borrow_mut().take().unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        (platform, app, wh, hw)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mounted_typing_survives_sidebar_switch_and_reaches_transport_on_tick() {
        use affine_client::{
            HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore, WsHandle,
        };
        use affine_store::sync::EngineIoPacket;
        use blocksuite_playground_doc::{read::BlockContent, session::PageDocSession};
        use playground::overlays::{ActiveSelection, OverlayEvent};
        use std::sync::{Arc, Mutex};
        const URL: &str = "wss://example.com/socket.io/?EIO=4&transport=websocket";
        const DOC: &str = "doc-arch";
        const SPACE: &str = "ws-affine-desktop";
        const BODY: &str = "Typed in the mounted editor. ";
        for tick in [false, true] {
            let dir =
                std::env::temp_dir().join(format!("desktop-mounted-{}-{tick}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let store = Arc::new(
                SqliteWorkspaceStore::open(&dir, "workspace", "local", SPACE)
                    .await
                    .unwrap(),
            );
            let session = Arc::new(Mutex::new(
                store
                    .load_workspace_session(
                        "test",
                        41,
                        HostKind::Native,
                        "local",
                        "https://example.com",
                        1000,
                    )
                    .await
                    .unwrap(),
            ));
            let bridge = Arc::new(Mutex::new(MemoryHostBridge::new(HostKind::Native, "test")));
            let host = SqliteSyncHost::new(
                store.clone(),
                bridge.clone(),
                URL.into(),
                tokio::runtime::Handle::current(),
            );
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
            let (platform, app, window, hw) = open_test_shell(state, 1280, 800);
            hw.request_frame();
            platform.run_until_parked();
            let (tx, rx) = tokio::sync::oneshot::channel();
            let mut tx = Some(tx);
            let switch = app.update(|cx| {
                window
                    .update(cx, |shell, w, cx| {
                        shell
                            .connect_workspace(
                                session.clone(),
                                host,
                                1000,
                                move |res| {
                                    if let Some(tx) = tx.take() {
                                        tx.send(res).unwrap();
                                    }
                                },
                                cx,
                            )
                            .unwrap();
                        let pane = shell.state.split.panes[0].id;
                        shell
                            .editor_host()
                            .pane_entity(pane)
                            .unwrap()
                            .update(cx, |pg, cx| {
                                pg.dispatch_overlay(
                                    OverlayEvent::SetSelection(Some(ActiveSelection::caret(
                                        "p-1", 0,
                                    ))),
                                    w,
                                    cx,
                                );
                                ui::EntityInputHandler::replace_text_in_range(
                                    pg, None, BODY, w, cx,
                                );
                            });
                        let rect =
                            w.frame_snapshot().elements["desktop.sidebar.workspace_switcher"]
                                .bounds;
                        point(
                            px(rect.x + rect.width / 2.0),
                            px(rect.y + rect.height / 2.0),
                        )
                    })
                    .unwrap()
            });
            platform.run_until_parked();
            let read_body = |page: &PageDocSession| {
                let snap = page.read_page_snapshot().unwrap();
                let BlockContent::Paragraph { text, .. } = &snap.block("p-1").unwrap().content
                else {
                    panic!("expected paragraph")
                };
                text.plain.clone()
            };
            if tick {
                {
                    let mut ws = session.lock().unwrap();
                    let mut transport = bridge.lock().unwrap();
                    ws.on_ws_open(&mut *transport, URL, 1000).unwrap();
                    for frame in [
                        r#"0{"sid":"engine","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
                        r#"40{"sid":"socket"}"#,
                    ] {
                        ws.on_ws_text(&mut *transport, URL, frame, 1000).unwrap();
                    }
                    let join = transport
                        .ws_sent(WsHandle(1))
                        .unwrap()
                        .iter()
                        .find(|f| f.contains("space:join-batch"))
                        .unwrap();
                    let ack = join.strip_prefix("42").unwrap().split_once('[').unwrap().0;
                    let frame = format!(
                        r#"43{ack}[{{"data":{{"clientId":"test","success":true,"protocolVersion":1}}}}]"#
                    );
                    ws.on_ws_text(&mut *transport, URL, &frame, 1000).unwrap();
                }
                platform.advance_clock(SqliteSyncHost::INTERVAL);
                platform.run_until_parked();
                platform.scheduler().allow_parking();
                let mut completed = std::pin::pin!(async {
                    rx.await.unwrap().unwrap();
                });
                assert!(ui::Scheduler::block(
                    platform.scheduler().as_ref(),
                    None,
                    completed.as_mut(),
                    None
                ));
                let mut peer = PageDocSession::new(DOC, 42).unwrap();
                for frame in bridge.lock().unwrap().ws_sent(WsHandle(1)).unwrap() {
                    if let Some((_, body)) = frame.split_once('[') {
                        let data: serde_json::Value =
                            serde_json::from_str(&format!("[{body}")).unwrap();
                        if data[0] == "space:push-doc-update" && data[1]["docId"] == DOC {
                            let payload = data[1]["update"].as_str().unwrap();
                            let EngineIoPacket::Binary(bytes) =
                                EngineIoPacket::decode_text(&format!("b{payload}")).unwrap()
                            else {
                                panic!("expected binary update")
                            };
                            peer.apply_remote_update_v1(&bytes).unwrap();
                        }
                    }
                }
                assert!(read_body(&peer).starts_with(BODY));
            }
            hw.simulate_click(switch);
            platform.run_until_parked();
            app.update(|cx| {
                window
                    .update(cx, |shell, _, _| {
                        assert_ne!(shell.state.store.active_workspace().id, SPACE)
                    })
                    .unwrap()
            });
            store.close().await;
            let reopened = SqliteWorkspaceStore::open(&dir, "workspace", "local", SPACE)
                .await
                .unwrap();
            let page = reopened.load_doc_session(DOC, 43).await.unwrap().unwrap();
            assert!(read_body(&page).starts_with(BODY));
            reopened.close().await;
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn clicking_peek_body_moves_keyboard_input_to_the_peek_editor() {
        use blocksuite_playground_doc::read::BlockContent;
        use ui::PlatformWindow as _;
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.open_peek_view("doc-sync");
        let (platform, app, wh, hw) = open_test_shell(state, 1440, 900);
        hw.request_frame();
        platform.run_until_parked();
        let text_of = |shell: &DesktopShellView, doc: &str| -> Vec<String> {
            let snap = &shell.state().store.get_doc(doc).unwrap().snapshot;
            snap.root
                .as_ref()
                .unwrap()
                .walk()
                .filter_map(|n| match &n.content {
                    BlockContent::Paragraph { text, .. } => Some(text.plain.clone()),
                    _ => None,
                })
                .collect()
        };
        let (click, arch_before, sync_before) = app
            .update(|cx| {
                wh.update(cx, |shell, window, cx| {
                    let pg = shell.editor_host().peek_entity().unwrap();
                    let pg = pg.read(cx);
                    let layout = pg.flow_layout().expect("peek flow layout");
                    let block = layout.block("p-sync").expect("peek text block");
                    let (origin, canvas) = pg.canvas_rect(window);
                    let geom = playground::block_flow::page_geometry(f32::from(canvas.width));
                    let x = f32::from(origin.x) + geom.column_x + block.x + 12.0;
                    let y = f32::from(origin.y) + block.y - pg.scroll_offset()
                        + block.body.height * 0.5;
                    (
                        point(px(x), px(y)),
                        text_of(shell, "doc-arch"),
                        text_of(shell, "doc-sync"),
                    )
                })
            })
            .unwrap();
        hw.simulate_click(click);
        hw.request_frame();
        platform.run_until_parked();
        let mut platform_window = hw.clone();
        let mut handler = platform_window
            .take_input_handler()
            .expect("focused editor input handler");
        handler.replace_text_in_range(None, "Z");
        platform_window.set_input_handler(handler);
        hw.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            wh.update(cx, |shell, _, _| {
                assert_eq!(text_of(shell, "doc-arch"), arch_before);
                let sync_after = text_of(shell, "doc-sync");
                assert_ne!(
                    sync_after, sync_before,
                    "typing must reach the peek document"
                );
                assert!(sync_after.iter().any(|t| t.contains('Z')));
            })
        })
        .unwrap();
    }

    #[test]
    fn cross_workspace_block_link_keeps_split_panes_on_their_own_workspace() {
        use blocksuite_playground_doc::read::BlockContent;
        const DOC: &str = "doc-arch";
        let marker = |index: usize| format!("Only in workspace {index}");
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let mut other = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        state.store.switch_workspace(1);
        state
            .store
            .docs
            .insert(DOC.into(), other.store.docs.remove(DOC).unwrap());
        for index in [1, 0] {
            state.store.switch_workspace(index);
            state
                .store
                .append_paragraph(DOC, &marker(index), 1_764_302_000)
                .unwrap();
        }
        state.open_split_edgeless_for_active_doc();
        let (platform, app, wh, hw) = open_test_shell(state, 1280, 680);
        let frame = || {
            for _ in 0..2 {
                hw.request_frame();
                platform.run_until_parked();
            }
        };
        // Every mounted pane shows its workspace's room and that workspace's copy of `DOC`.
        let assert_panes = |expected_panes: usize, index: usize| {
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    let workspace = shell.state.store.workspaces[index].id.clone();
                    assert_eq!(shell.state.store.active_workspace().id, workspace);
                    assert_eq!(shell.state.split.panes.len(), expected_panes);
                    for pane in &shell.state.split.panes {
                        assert_eq!(pane.tabs.len(), 1, "{workspace}: tab count");
                        assert_eq!(pane.active_route().doc_id(), Some(DOC));
                        let pg = shell.editor_host().pane_entity(pane.id).unwrap();
                        let pg = pg.read(cx);
                        assert_eq!(pg.document().workspace.room(), workspace);
                        let snap = pg
                            .document()
                            .workspace
                            .page(DOC)
                            .unwrap()
                            .read_page_snapshot()
                            .unwrap();
                        let texts: Vec<String> = snap
                            .root
                            .unwrap()
                            .walk()
                            .filter_map(|n| match &n.content {
                                BlockContent::Paragraph { text, .. } => Some(text.plain.clone()),
                                _ => None,
                            })
                            .collect();
                        assert!(texts.contains(&marker(index)), "{workspace}: content");
                        assert!(!texts.contains(&marker(1 - index)), "{workspace}: leak");
                    }
                })
                .unwrap()
            });
        };
        frame();
        assert_panes(2, 0);
        let opened = app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let target = playground::BlockLink {
                    origin: playground::default_block_link_origin(),
                    workspace_id: shell.state.store.workspaces[1].id.clone(),
                    doc_id: DOC.into(),
                    block_id: "p-1".into(),
                };
                shell.open_block_link(target, cx)
            })
            .unwrap()
        });
        assert!(opened);
        frame();
        assert_panes(1, 1);
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state.switch_workspace(0);
                cx.notify();
            })
            .unwrap()
        });
        frame();
        assert_panes(2, 0);
    }

    #[test]
    fn short_window_contains_peek_close_and_split_actions() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.open_peek_view("doc-sync");
        let (platform, app, wh, hw) = open_test_shell(state, 720, 520);
        hw.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            wh.update(cx, |_, window, _| {
                let frame = window.frame_snapshot();
                for id in [
                    "desktop.peek.modal",
                    "desktop.peek.close",
                    "desktop.peek.open_split",
                ] {
                    let b = &frame.elements[id].bounds;
                    assert!(b.width > 0.0 && b.height > 0.0);
                    assert!(b.x >= 0.0 && b.x + b.width <= 720.0, "{id}: {b:?}");
                    assert!(b.y >= 0.0 && b.y + b.height <= 520.0, "{id}: {b:?}");
                }
            })
            .unwrap()
        });
    }

    #[test]
    fn copied_code_links_open_their_workspace_document_and_block() {
        use playground::overlays::{ActiveSelection, OverlayEvent};
        use y_octo::{Any, TextAttributes};
        const DOC: &str = "doc-arch";
        const BLOCK: &str = "code &/行";
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        state.store.switch_workspace(1);
        let mut other = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        state
            .store
            .docs
            .insert(DOC.into(), other.store.docs.remove(DOC).unwrap());
        for index in [1, 0] {
            state.store.switch_workspace(index);
            let entry = state.store.docs.get_mut(DOC).unwrap();
            for n in 0..24 {
                entry
                    .session
                    .add_block(
                        &format!("body-{n}"),
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: format!("Line {n}"),
                        },
                        Some(&entry.note_id),
                        None,
                        1,
                    )
                    .unwrap();
            }
            entry
                .session
                .add_block(
                    BLOCK,
                    BlockSpec::Code {
                        language: Some("rust".into()),
                        text: format!("// workspace {index}"),
                        caption: String::new(),
                    },
                    Some(&entry.note_id),
                    None,
                    2,
                )
                .unwrap();
        }
        let (platform, app, wh, hw) = open_test_shell(state, 1280, 680);
        let frame = || {
            hw.request_frame();
            platform.run_until_parked();
            platform.advance_clock(std::time::Duration::from_millis(200));
            hw.request_frame();
        };
        let click = |id: &str| {
            frame();
            let b = app.update(|cx| {
                wh.update(cx, |_, w, _| w.frame_snapshot().elements[id].bounds)
                    .unwrap()
            });
            hw.simulate_click(point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5)));
            platform.run_until_parked();
        };
        let mut links = Vec::new();
        for index in [0, 1] {
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    shell.state.switch_workspace(index);
                    cx.notify();
                })
                .unwrap()
            });
            frame();
            app.update(|cx| {
                wh.update(cx, |shell, w, cx| {
                    let workspace_id = &shell.state.store.active_workspace().id;
                    let pane = shell
                        .editor_host()
                        .pane_entity(shell.state.split.active().id)
                        .unwrap();
                    pane.update(cx, |pg, cx| {
                        assert_eq!(pg.document().workspace.room(), workspace_id);
                        pg.dispatch_overlay(
                            OverlayEvent::ToggleCodeMoreMenu {
                                block_id: BLOCK.into(),
                                anchor: playground::block_flow::FlowRect::new(
                                    320.0, 120.0, 28.0, 28.0,
                                ),
                            },
                            w,
                            cx,
                        );
                    });
                })
                .unwrap()
            });
            click("overlay.code_more_menu.copy_block_link");
            links.push(app.update(|cx| cx.read_from_clipboard().unwrap().text().unwrap()));
        }
        assert_ne!(links[0], links[1]);
        for (index, link) in links.iter().enumerate() {
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    let source = shell
                        .state
                        .create_new_doc(affine_store::directory::DocMode::Page);
                    let entry = shell.state.store.docs.get_mut(&source).unwrap();
                    entry
                        .session
                        .add_block(
                            "source",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "Open code".into(),
                            },
                            Some(&entry.note_id),
                            None,
                            3,
                        )
                        .unwrap();
                    entry
                        .session
                        .format_text(
                            "source",
                            "prop:text",
                            0,
                            9,
                            TextAttributes::from([("link".into(), Any::String(link.clone()))]),
                            4,
                        )
                        .unwrap();
                    cx.notify();
                })
                .unwrap()
            });
            frame();
            app.update(|cx| {
                wh.update(cx, |shell, w, cx| {
                    let pane = shell.state.split.active();
                    assert_ne!(pane.active_route().doc_id(), Some(DOC));
                    let editor = shell.editor_host().pane_entity(pane.id).unwrap();
                    editor.update(cx, |pg, cx| {
                        pg.dispatch_overlay(
                            OverlayEvent::SetSelection(Some(ActiveSelection::caret("source", 2))),
                            w,
                            cx,
                        )
                    });
                })
                .unwrap()
            });
            click("overlay.link_popup.open");
            frame();
            app.update(|cx| {
                wh.update(cx, |shell, w, cx| {
                    assert_eq!(shell.state.store.active_workspace_idx, index);
                    let pane = shell.state.split.active();
                    assert_eq!(pane.active_route().doc_id(), Some(DOC));
                    let entity = shell.editor_host().pane_entity(pane.id).unwrap();
                    let pg = entity.read(cx);
                    assert_eq!(
                        pg.document().workspace.room(),
                        shell.state.store.workspaces[index].id
                    );
                    assert_eq!(pg.active_page_id(), Some(DOC));
                    assert!(pg.scroll_offset() > 0.0);
                    assert!(
                        w.frame_snapshot()
                            .elements
                            .contains_key(&format!("page.block.{BLOCK}"))
                    );
                })
                .unwrap()
            });
        }
    }

    #[test]
    fn split_view_live_observer_sync_and_close_pane_preserves_edits() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.open_split_edgeless_for_active_doc();
        let (platform, app, wh, hw) = open_test_shell(state, 1440, 900);

        // Initial frame mounts both Left Page and Right Edgeless PlaygroundView entities.
        hw.request_frame();
        platform.run_until_parked();

        let (left_id, right_id, note_id) = app
            .update(|cx| {
                wh.update(cx, |shell, _, _| {
                    let left_id = shell.state().split.panes[0].id;
                    let right_id = shell.state().split.panes[1].id;
                    let note_id = shell
                        .state()
                        .store
                        .get_doc("doc-arch")
                        .unwrap()
                        .note_id
                        .clone();
                    (left_id, right_id, note_id)
                })
            })
            .unwrap();

        // 1. Edit directly inside Left pane's PlaygroundView -> cx.observe must sync to store + Right pane.
        app.update(|cx| {
            let left_pg = wh
                .update(cx, |shell, _, _| {
                    shell.editor_host().pane_entity(left_id).unwrap()
                })
                .unwrap();
            left_pg.update(cx, |pg, cx| {
                pg.edit_document(cx, |doc| {
                    let page = doc.workspace.ensure_page("doc-arch").unwrap();
                    let _ = page.add_block(
                        "p-live-sync",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Live observer sync check".into(),
                        },
                        Some(&note_id),
                        None,
                        1_764_320_000,
                    );
                });
            });
        });
        platform.run_until_parked();

        let (store_has_block, right_has_block) = app
            .update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    let store_snap = shell
                        .state()
                        .store
                        .get_doc("doc-arch")
                        .unwrap()
                        .snapshot
                        .clone();
                    let store_has = store_snap.block("p-live-sync").is_some();
                    let right_pg = shell.editor_host().pane_entity(right_id).unwrap();
                    let right_snap = right_pg
                        .read(cx)
                        .document()
                        .workspace
                        .page("doc-arch")
                        .unwrap()
                        .read_page_snapshot()
                        .unwrap();
                    (store_has, right_snap.block("p-live-sync").is_some())
                })
            })
            .unwrap();
        assert!(
            store_has_block,
            "cx.observe must sync left edit into DesktopDocStore"
        );
        assert!(
            right_has_block,
            "cx.observe must fan out left edit to right Edgeless pane"
        );

        // 2. Edit inside Right pane and immediately close split pane -> sync before retain_panes preserves edit.
        app.update(|cx| {
            let right_pg = wh
                .update(cx, |shell, _, _| {
                    shell.editor_host().pane_entity(right_id).unwrap()
                })
                .unwrap();
            right_pg.update(cx, |pg, cx| {
                pg.edit_document(cx, |doc| {
                    let page = doc.workspace.ensure_page("doc-arch").unwrap();
                    let _ = page.add_block(
                        "p-before-close",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Edit before split close".into(),
                        },
                        Some(&note_id),
                        None,
                        1_764_320_100,
                    );
                });
            });
            let _ = wh.update(cx, |shell, _, cx| {
                shell.state_mut().split.close_pane(1);
                cx.notify();
            });
        });
        hw.request_frame();
        platform.run_until_parked();

        let preserved = app
            .update(|cx| {
                wh.update(cx, |shell, _, _| {
                    shell
                        .state()
                        .store
                        .get_doc("doc-arch")
                        .unwrap()
                        .snapshot
                        .block("p-before-close")
                        .is_some()
                })
            })
            .unwrap();
        assert!(
            preserved,
            "closing a split pane must sync its PlaygroundView edits before pruning"
        );
    }

    #[test]
    fn split_right_pane_and_peek_view_embedded_origin_hit_testing() {
        // 1. Single-pane: click exact screen coordinates of `h1-1` (computed from canvas_rect +
        //    flow layout), type 'Z', and assert ONLY `h1-1` mutates while `p-1` stays untouched.
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        let (platform, app, wh, hw) = open_test_shell(state, 1440, 900);
        hw.request_frame();
        platform.run_until_parked();

        let (h1_click, p1_before) = app
            .update(|cx| {
                wh.update(cx, |shell, window, cx| {
                    let left_id = shell.state().split.panes[0].id;
                    let pg_entity = shell.editor_host().pane_entity(left_id).unwrap();
                    let pg = pg_entity.read(cx);
                    let layout = pg.flow_layout().expect("flow layout ready");
                    let h1 = layout.block("h1-1").expect("h1-1 in layout");
                    let (origin, canvas_size) = pg.canvas_rect(window);
                    let geom = playground::block_flow::page_geometry(f32::from(canvas_size.width));
                    let click_x = f32::from(origin.x) + geom.column_x + h1.x + 12.0;
                    let click_y = f32::from(origin.y) + h1.y + h1.body.height * 0.5;
                    let p1_text = shell
                        .state()
                        .store
                        .get_doc("doc-arch")
                        .unwrap()
                        .snapshot
                        .block("p-1")
                        .and_then(|b| match &b.content {
                            blocksuite_playground_doc::read::BlockContent::Paragraph {
                                text,
                                ..
                            } => Some(text.plain.clone()),
                            _ => None,
                        })
                        .unwrap();
                    (point(px(click_x), px(click_y)), p1_text)
                })
            })
            .unwrap();

        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            position: h1_click,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Default::default(),
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            position: h1_click,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Default::default(),
        }));
        app.update(|cx| {
            let _ = wh.update(cx, |shell, window, cx| {
                let left_id = shell.state().split.panes[0].id;
                let pg = shell.editor_host().pane_entity(left_id).unwrap();
                pg.update(cx, |view, cx| {
                    ui::EntityInputHandler::replace_text_in_range(view, None, "Z", window, cx);
                });
            });
        });
        hw.request_frame();
        platform.run_until_parked();

        let (h1_after, p1_after) = app
            .update(|cx| {
                wh.update(cx, |shell, _, _| {
                    let snap = &shell.state().store.get_doc("doc-arch").unwrap().snapshot;
                    let h1_t = match &snap.block("h1-1").unwrap().content {
                        blocksuite_playground_doc::read::BlockContent::Paragraph {
                            text, ..
                        } => text.plain.clone(),
                        other => panic!("expected paragraph for h1-1, got {other:?}"),
                    };
                    let p1_t = match &snap.block("p-1").unwrap().content {
                        blocksuite_playground_doc::read::BlockContent::Paragraph {
                            text, ..
                        } => text.plain.clone(),
                        other => panic!("expected paragraph for p-1, got {other:?}"),
                    };
                    (h1_t, p1_t)
                })
            })
            .unwrap();
        assert!(
            h1_after.contains('Z'),
            "clicking h1-1 screen coords and typing 'Z' must edit h1-1, got `{h1_after}`"
        );
        assert_eq!(
            p1_after, p1_before,
            "neighboring block p-1 must NOT be edited when clicking h1-1"
        );

        // 2. Open Split View (Left Page + Right Edgeless) and verify Right Edgeless pane click + PeekView click.
        let _ = app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state_mut().open_split_edgeless_for_active_doc();
                cx.notify();
            })
        });
        hw.request_frame();
        platform.run_until_parked();

        let pos = point(px(1100.0), px(420.0));
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            position: pos,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Default::default(),
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            position: pos,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Default::default(),
        }));
        hw.request_frame();

        let _ = app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state_mut().open_peek_view("doc-sync");
                cx.notify();
            })
        });
        hw.request_frame();
        platform.run_until_parked();

        let peek_mounted = app
            .update(|cx| {
                wh.update(cx, |shell, _, _| {
                    shell.editor_host().peek_entity().is_some()
                })
            })
            .unwrap();
        assert!(
            peek_mounted,
            "PeekView must mount an interactive PlaygroundView"
        );

        let peek_pos = point(px(720.0), px(420.0));
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            position: peek_pos,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Default::default(),
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            position: peek_pos,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Default::default(),
        }));
        hw.request_frame();
    }

    #[test]
    fn pane_switch_back_to_previously_edited_doc_avoids_client_id_collision() {
        let platform = HeadlessPlatform::new(1440, 900, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            playground::register_bundled_fonts(cx).unwrap();
        });
        let wh = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1440.0), px(900.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        DesktopShellView::new(
                            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28"),
                            cx,
                        )
                    })
                },
            )
            .unwrap()
        });
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        platform.run_until_parked();

        let (pane_id, note_id) = app
            .update(|cx| {
                wh.update(cx, |shell, _, _| {
                    let pane_id = shell.state().split.panes[0].id;
                    let note_id = shell
                        .state()
                        .store
                        .get_doc("doc-arch")
                        .unwrap()
                        .note_id
                        .clone();
                    (pane_id, note_id)
                })
            })
            .unwrap();

        // 1. Edit doc-arch in Pane 1.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let entity = shell.editor_host().pane_entity(pane_id).unwrap();
                entity.update(cx, |view, cx| {
                    view.edit_document(cx, |ds| {
                        let page = ds.workspace.ensure_page("doc-arch").unwrap();
                        page.add_block(
                            "p-first-pane",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "FIRST".into(),
                            },
                            Some(&note_id),
                            None,
                            1_764_360_000,
                        )
                        .unwrap();
                    });
                });
                shell.sync_editors_from_observer(cx);
            })
            .unwrap();
        });
        platform.run_until_parked();

        // 2. Switch Pane 1 to doc-sync, then switch back to doc-arch.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state_mut().open_doc_in_active_pane("doc-sync");
                cx.notify();
            })
            .unwrap();
        });
        hw.request_frame();
        platform.run_until_parked();

        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state_mut().open_doc_in_active_pane("doc-arch");
                cx.notify();
            })
            .unwrap();
        });
        hw.request_frame();
        platform.run_until_parked();

        // 3. Edit doc-arch AGAIN in Pane 1 — must NOT be rejected by y-octo client_required().
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let entity = shell.editor_host().pane_entity(pane_id).unwrap();
                entity.update(cx, |view, cx| {
                    let page = view.document().workspace.page("doc-arch").unwrap();
                    assert!(
                        !page.inner().client_required(),
                        "reopened doc-arch must never have client_required() == true"
                    );
                    view.edit_document(cx, |ds| {
                        let page = ds.workspace.ensure_page("doc-arch").unwrap();
                        page.add_block(
                            "p-second-pane",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "SECOND".into(),
                            },
                            Some(&note_id),
                            None,
                            1_764_360_100,
                        )
                        .unwrap();
                    });
                });
                shell.sync_editors_from_observer(cx);
            })
            .unwrap();
        });
        platform.run_until_parked();

        let (has_first, has_second) = app
            .update(|cx| {
                wh.update(cx, |shell, _, _| {
                    let snap = &shell.state().store.get_doc("doc-arch").unwrap().snapshot;
                    (
                        snap.block("p-first-pane").is_some(),
                        snap.block("p-second-pane").is_some(),
                    )
                })
            })
            .unwrap();
        assert!(has_first, "first edit must persist in DesktopDocStore");
        assert!(
            has_second,
            "second edit after switching away and back must succeed and sync"
        );
    }

    #[test]
    fn desktop_route_switches_peek_close_and_modals_reconcile_html_embeds() {
        use crate::{
            DesktopModal,
            peek_view::PeekAction,
            split_view::{DesktopRoute, DocViewMode},
        };
        use affine_store::directory::DocMode;

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let doc_a = state.create_new_doc(DocMode::Page);
        let doc_b = state.create_new_doc(DocMode::Page);
        for (doc_id, html_id, html) in [
            (&doc_a, "html-a", "<h1>Pane A</h1>"),
            (&doc_b, "html-b", "<h1>Pane B</h1>"),
        ] {
            let entry = state.store.docs.get_mut(doc_id).unwrap();
            let note_id = entry.note_id.clone();
            entry
                .session
                .add_block(
                    html_id,
                    BlockSpec::Code {
                        language: Some("html".into()),
                        text: html.into(),
                        caption: String::new(),
                    },
                    Some(&note_id),
                    None,
                    1_764_400_000,
                )
                .unwrap();
        }
        state.open_doc_in_active_pane(&doc_a);
        state.open_doc_in_split(&doc_b);
        let pane_0 = state.split.panes[0].id;
        let pane_1 = state.split.panes[1].id;
        state.split.panes[1].set_mode(DocViewMode::Page);

        let (platform, app, wh, hw) = open_test_shell(state, 1440, 900);
        let frame = || {
            hw.request_frame();
            platform.run_until_parked();
        };
        let reconcile_pane = |cx: &mut ui::App, pane_id: crate::split_view::PaneId| {
            wh.update(cx, |shell, window, cx| {
                let pg = shell.editor_host().pane_entity(pane_id).unwrap();
                pg.read(cx).reconcile_wasm_html_embeds(
                    f32::from(window.viewport_size().width) * 0.5,
                    814.0,
                );
            })
            .unwrap();
        };
        frame();

        // Enable HTML code previews in both split panes and verify initial mounts.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                for (pane_id, block_id) in [(pane_0, "html-a"), (pane_1, "html-b")] {
                    let pg = shell.editor_host().pane_entity(pane_id).unwrap();
                    pg.update(cx, |view, cx| {
                        view.set_html_code_preview_active(block_id, true, cx);
                    });
                }
            })
            .unwrap();
        });
        frame();
        app.update(|cx| {
            reconcile_pane(cx, pane_0);
            reconcile_pane(cx, pane_1);
            wh.update(cx, |shell, _, cx| {
                let m0 = shell
                    .editor_host()
                    .pane_entity(pane_0)
                    .unwrap()
                    .read(cx)
                    .wasm_html_embed_mounts();
                let m1 = shell
                    .editor_host()
                    .pane_entity(pane_1)
                    .unwrap()
                    .read(cx)
                    .wasm_html_embed_mounts();
                assert_eq!(m0.len(), 1);
                assert!(m0[0].1, "pane 0 mount must start visible");
                assert_eq!(m1.len(), 1);
                assert!(m1[0].1, "pane 1 mount must start visible");
            })
            .unwrap();
        });

        // 1. Switching pane 0 to non-doc routes or missing docs clears ONLY pane 0's embeds.
        for route in [
            DesktopRoute::AllDocs,
            DesktopRoute::Favorites,
            DesktopRoute::Journals,
            DesktopRoute::Trash,
            DesktopRoute::Doc("nonexistent-doc".into()),
        ] {
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    shell.state_mut().split.focus_pane(0);
                    shell.state_mut().navigate_active_pane(route.clone());
                    cx.notify();
                })
                .unwrap();
            });
            frame();
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    let m0 = shell
                        .editor_host()
                        .pane_entity(pane_0)
                        .unwrap()
                        .read(cx)
                        .wasm_html_embed_mounts();
                    let m1 = shell
                        .editor_host()
                        .pane_entity(pane_1)
                        .unwrap()
                        .read(cx)
                        .wasm_html_embed_mounts();
                    assert!(
                        m0.is_empty(),
                        "route {route:?} must clear pane 0 HTML embeds, got {m0:?}"
                    );
                    assert_eq!(m1.len(), 1);
                    assert!(m1[0].1, "pane 1 mount must stay intact across pane 0 nav");
                })
                .unwrap();
            });
        }

        // Navigate pane 0 back to doc_a and re-enable HTML preview.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state_mut().split.focus_pane(0);
                shell
                    .state_mut()
                    .navigate_active_pane(DesktopRoute::Doc(doc_a.clone()));
                cx.notify();
            })
            .unwrap();
        });
        frame();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let pg = shell.editor_host().pane_entity(pane_0).unwrap();
                pg.update(cx, |view, cx| {
                    view.set_html_code_preview_active("html-a", true, cx);
                });
            })
            .unwrap();
        });
        frame();
        app.update(|cx| reconcile_pane(cx, pane_0));

        // 2. Top-level modals (QuickSearch, Settings) shield background panes and restore on close.
        for open_modal in [
            |s: &mut DesktopAppState| s.open_quick_search(),
            |s: &mut DesktopAppState| s.open_settings(),
        ] {
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    open_modal(shell.state_mut());
                    cx.notify();
                })
                .unwrap();
            });
            frame();
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    for pid in [pane_0, pane_1] {
                        let mounts = shell
                            .editor_host()
                            .pane_entity(pid)
                            .unwrap()
                            .read(cx)
                            .wasm_html_embed_mounts();
                        assert_eq!(mounts.len(), 1);
                        assert!(
                            !mounts[0].1,
                            "modal must shield pane {pid} HTML embed visibility"
                        );
                    }
                })
                .unwrap();
            });

            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    shell.state_mut().quick_search.close();
                    shell.state_mut().close_modal();
                    assert!(shell.state().modal.is_none());
                    cx.notify();
                })
                .unwrap();
            });
            frame();
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    for pid in [pane_0, pane_1] {
                        let mounts = shell
                            .editor_host()
                            .pane_entity(pid)
                            .unwrap()
                            .read(cx)
                            .wasm_html_embed_mounts();
                        assert_eq!(mounts.len(), 1);
                        assert!(mounts[0].1, "closing modal must restore pane {pid} embed");
                    }
                })
                .unwrap();
            });
        }

        // 3. PeekView shields background panes while rendering its own HTML embed, and closing
        //    PeekView (or covering it with QuickSearch) clears peek_editor's scope and restores panes.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state_mut().open_peek_view(&doc_b);
                cx.notify();
            })
            .unwrap();
        });
        frame();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let peek = shell.editor_host().peek_entity().unwrap();
                peek.update(cx, |view, cx| {
                    view.set_html_code_preview_active("html-b", true, cx);
                });
            })
            .unwrap();
        });
        frame();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let peek = shell.editor_host().peek_entity().unwrap();
                peek.read(cx).reconcile_wasm_html_embeds(744.0, 444.0);
                let peek_mounts = peek.read(cx).wasm_html_embed_mounts();
                assert_eq!(peek_mounts.len(), 1);
                assert!(
                    peek_mounts[0].1,
                    "PeekView own HTML embed must stay visible"
                );
                for pid in [pane_0, pane_1] {
                    let mounts = shell
                        .editor_host()
                        .pane_entity(pid)
                        .unwrap()
                        .read(cx)
                        .wasm_html_embed_mounts();
                    assert!(!mounts[0].1, "PeekView must shield background pane {pid}");
                }
            })
            .unwrap();
        });

        // Opening QuickSearch while peek_view.doc_id is still set clears peek_editor's scope.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state_mut().quick_search.open();
                cx.notify();
            })
            .unwrap();
        });
        frame();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let peek = shell.editor_host().peek_entity().unwrap();
                assert!(peek.read(cx).wasm_html_embed_mounts().is_empty());
                shell.state_mut().quick_search.close();
                shell.state_mut().apply_peek_action(PeekAction::Close);
                shell.state_mut().modal = Some(DesktopModal::Settings);
                shell.state_mut().close_modal();
                cx.notify();
            })
            .unwrap();
        });
        frame();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let peek = shell.editor_host().peek_entity().unwrap();
                assert!(
                    peek.read(cx).wasm_html_embed_mounts().is_empty(),
                    "closing PeekView must clear peek_editor HTML embeds"
                );
                for pid in [pane_0, pane_1] {
                    let mounts = shell
                        .editor_host()
                        .pane_entity(pid)
                        .unwrap()
                        .read(cx)
                        .wasm_html_embed_mounts();
                    assert!(
                        mounts[0].1,
                        "closing PeekView must restore pane {pid} HTML embed"
                    );
                }
                // 4. Closing split pane 1 clears its scope without affecting pane 0.
                shell.state_mut().split.close_pane(1);
                cx.notify();
            })
            .unwrap();
        });
        frame();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                assert!(shell.editor_host().pane_entity(pane_1).is_none());
                let m0 = shell
                    .editor_host()
                    .pane_entity(pane_0)
                    .unwrap()
                    .read(cx)
                    .wasm_html_embed_mounts();
                assert_eq!(m0.len(), 1);
                assert!(m0[0].1);
            })
            .unwrap();
        });
    }

    #[test]
    fn desktop_shell_embed_synced_open_and_note_open_in_page_survive_redraw() {
        use crate::{DocViewMode, split_view::DesktopRoute};
        use affine_store::directory::DocMode;
        use playground::PlaygroundMode;

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let doc_101 = state.create_new_doc(DocMode::Page);
        let doc_102 = state.create_new_doc(DocMode::Edgeless);
        let note_id = {
            let entry = state.store.docs.get_mut(&doc_102).unwrap();
            let note_1 = entry.note_id.clone();
            let surf_id = entry
                .snapshot
                .root
                .as_ref()
                .unwrap()
                .children
                .iter()
                .find(|n| {
                    matches!(
                        n.content,
                        blocksuite_playground_doc::read::BlockContent::Surface { .. }
                    )
                })
                .unwrap()
                .id
                .clone();
            let commit = entry
                .session
                .structural_edit(1_764_400_000, |page| {
                    page.add_block(
                        "note-jump-p1",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::H3,
                            text: "Jump Target Heading".into(),
                        },
                        Some(&note_1),
                        Some(0),
                        1_764_400_101,
                    )?;
                    page.add_block(
                        "embed-101",
                        BlockSpec::EmbedSyncedDoc {
                            page_id: doc_101.clone(),
                            caption: String::new(),
                        },
                        Some(&surf_id),
                        None,
                        1_764_400_102,
                    )?;
                    page.set_block_xywh("embed-101", [580.0, 90.0, 420.0, 220.0], 1_764_400_103)?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            entry.revision = entry.session.revision();
            entry.snapshot = entry.session.read_page_snapshot().unwrap();
            let _ = commit;
            note_1
        };
        state.open_doc_in_active_pane(&doc_102);

        let (platform, app, wh, hw) = open_test_shell(state, 1280, 800);
        let pump = || {
            for _ in 0..3 {
                hw.request_frame();
                platform.run_until_parked();
            }
        };
        pump();

        // 1. Click EmbedSyncedDoc header Open -> switches DesktopShellView active pane to doc_101.
        let embed_open_pt = app.update(|cx| {
            wh.update(cx, |shell, window, cx| {
                let pane_id = shell.state().split.active().id;
                let pg = shell.editor_host().pane_entity(pane_id).unwrap();
                pg.update(cx, |v, cx| v.set_edgeless_camera(-20.0, 0.0, 1.0, cx));
                let _ = window;
                point(px(0.0), px(0.0))
            })
            .unwrap()
        });
        let _ = embed_open_pt;
        pump();
        let open_pt = app.update(|cx| {
            wh.update(cx, |_, window, _| {
                let b =
                    window.frame_snapshot().elements["edgeless.block.embed-101.header.open"].bounds;
                point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
            })
            .unwrap()
        });
        hw.simulate_click(open_pt);
        pump();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                assert_eq!(
                    shell.state().split.active().active_route(),
                    &DesktopRoute::Doc(doc_101.clone()),
                    "EmbedSyncedDoc Open must route active pane to doc-101"
                );
                let pane_id = shell.state().split.active().id;
                let pg = shell.editor_host().pane_entity(pane_id).unwrap();
                assert_eq!(pg.read(cx).active_doc_id(), Some(doc_101.as_str()));
                // Switch back to doc_102 in Edgeless mode for Open in Page check.
                shell.state_mut().open_doc_in_active_pane(&doc_102);
                cx.notify();
            })
            .unwrap()
        });
        pump();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let pane_id = shell.state().split.active().id;
                let pg = shell.editor_host().pane_entity(pane_id).unwrap();
                pg.update(cx, |v, cx| v.set_edgeless_camera(-20.0, 0.0, 1.0, cx));
            })
            .unwrap()
        });
        pump();

        // 2. Click EdgelessNoteHeader `Open in Page` -> switches pane to Page and stays Page after redraws.
        let view_in_page_pt = app.update(|cx| {
            wh.update(cx, |_, window, _| {
                let header = format!("edgeless.note.{note_id}.header.view_in_page");
                let b = window.frame_snapshot().elements[&header].bounds;
                point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
            })
            .unwrap()
        });
        hw.simulate_click(view_in_page_pt);
        pump();
        app.update(|cx| {
            wh.update(cx, |shell, window, cx| {
                assert_eq!(
                    shell.state().split.active().active_mode(),
                    DocViewMode::Page,
                    "DesktopShellView pane mode must sync to Page"
                );
                let pane_id = shell.state().split.active().id;
                let pg = shell.editor_host().pane_entity(pane_id).unwrap();
                let view = pg.read(cx);
                assert_eq!(
                    view.mode(),
                    PlaygroundMode::Page,
                    "PlaygroundView must remain in Page mode across DesktopShellView redraws"
                );
                assert!(
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("page.block.note-jump-p1"),
                    "Open in Page must show the first block of the Page Note"
                );
            })
            .unwrap()
        });
    }
}
