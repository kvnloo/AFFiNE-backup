//! Root `DesktopShellView` (`Workbench`, topbar, multi-tab strip, split-view panes,
//! keyboard shortcuts, and modal layers).

#[cfg(not(target_family = "wasm"))]
mod connected_workspace;
mod local_workspace;
mod topbar;

pub use local_workspace::{LocalDocStore, LocalWorkspaces, StoredDocs, StoredWorkspaces};

use ui::{
    Context, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_tokens::FONT_SANS;

pub use crate::state::{DesktopAppState, DesktopModal, DocInspectorTab};

use crate::{
    CLOSE_ICON_SVG, DOC_ICON_SVG, DesktopFlexExt, EDGELESS_ICON_SVG,
    editor_host::DesktopEditorHost, palette_for, pane_render::render_pane_content,
    peek_view::render_peek_view_modal, quick_search::render_quick_search_modal,
    settings_modal::render_settings_modal, sidebar::render_sidebar, sidebar_tree::SidebarRowIndex,
    split_view::DocViewMode, views_extra::render_doc_inspector,
};

/// Interactive GPU UI root view for AFFiNE Web Desktop & Electron shell.
pub struct DesktopShellView {
    pub state: DesktopAppState,
    editor_host: DesktopEditorHost,
    pending_block: Option<playground::BlockLink>,
    pub(crate) sidebar_rows: SidebarRowIndex,
    focus_handle: FocusHandle,
    #[cfg(not(target_family = "wasm"))]
    connection: Option<connected_workspace::ConnectedWorkspace>,
    local: Option<local_workspace::LocalBinding>,
}

impl DesktopShellView {
    pub fn new(state: DesktopAppState, cx: &mut Context<Self>) -> Self {
        Self {
            state,
            editor_host: DesktopEditorHost::new(),
            pending_block: None,
            sidebar_rows: SidebarRowIndex::default(),
            #[cfg(not(target_family = "wasm"))]
            connection: None,
            local: None,
            focus_handle: cx.focus_handle(),
        }
    }

    pub fn state(&self) -> &DesktopAppState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut DesktopAppState {
        &mut self.state
    }

    pub fn editor_host(&self) -> &DesktopEditorHost {
        &self.editor_host
    }

    /// Flattened sidebar tree rows and the window the last frame mounted.
    pub fn sidebar_rows(&self) -> &SidebarRowIndex {
        &self.sidebar_rows
    }

    /// Synchronize live CRDT edits across all mounted `Entity<PlaygroundView>` panes.
    pub fn sync_editors(&mut self, cx: &mut Context<Self>) {
        self.editor_host.sync_all(&mut self.state.store, cx);
    }

    pub(crate) fn open_block_link(
        &mut self,
        target: playground::BlockLink,
        cx: &mut Context<Self>,
    ) -> bool {
        let store = &mut self.state.store;
        let Some(index) = store
            .workspaces
            .iter()
            .position(|ws| ws.id == target.workspace_id)
        else {
            return false;
        };
        if target.origin
            != self
                .editor_host
                .workspace_origins
                .get(&target.workspace_id)
                .cloned()
                .unwrap_or_else(playground::default_block_link_origin)
        {
            return false;
        }
        self.editor_host.sync_all(store, cx);
        let previous = store.active_workspace_idx;
        self.state.switch_workspace(index);
        let store = &mut self.state.store;
        if store.active_workspace_idx != index
            || store.ensure_doc_hydrated(&target.doc_id) != Ok(true)
        {
            self.state.switch_workspace(previous);
            return false;
        }
        #[cfg(not(target_family = "wasm"))]
        if previous != index && self.disconnect_workspace().is_err() {
            self.state.switch_workspace(previous);
            return false;
        }
        self.state.peek_view.close();
        self.state.open_doc_in_active_pane(&target.doc_id);
        self.state.split.active_mut().set_mode(DocViewMode::Page);
        self.pending_block = Some(target);
        cx.notify();
        true
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let cmd_or_ctrl = event.keystroke.modifiers.platform || event.keystroke.modifiers.control;

        if self.state.quick_search.open {
            let total = self.state.quick_search.items(&self.state.store).len();
            match key {
                "escape" => self.state.quick_search.close(),
                "down" => self.state.quick_search.move_selection(1, total),
                "up" => self.state.quick_search.move_selection(-1, total),
                "enter" => {
                    self.state.confirm_quick_search(cmd_or_ctrl);
                }
                "backspace" => {
                    self.state.quick_search.query.pop();
                    self.state.quick_search.selected_index = 0;
                }
                _ => {
                    if let Some(ch) = &event.keystroke.key_char
                        && !cmd_or_ctrl
                        && !ch.chars().any(char::is_control)
                    {
                        self.state.quick_search.query.push_str(ch);
                        self.state.quick_search.selected_index = 0;
                    }
                }
            }
            cx.notify();
            return;
        }

        if key == "escape" {
            if self.state.peek_view.is_open() {
                self.state.peek_view.close();
                cx.notify();
                return;
            }
            if self.state.modal.is_some() {
                self.state.close_modal();
                cx.notify();
                return;
            }
        }

        if cmd_or_ctrl {
            match key {
                "k" => {
                    self.state.open_quick_search();
                    cx.notify();
                }
                "\\" => {
                    self.state.open_split_edgeless_for_active_doc();
                    cx.notify();
                }
                "[" => {
                    self.state.split.active_mut().go_back();
                    cx.notify();
                }
                "]" => {
                    self.state.split.active_mut().go_forward();
                    cx.notify();
                }
                "/" => {
                    self.state.sidebar.toggle_open();
                    cx.notify();
                }
                _ => {}
            }
        }
    }
    /// Flush any mounted `Entity<PlaygroundView>` edits into `DesktopDocStore` and fan out
    /// to sibling panes/outline/topbar immediately when an observed editor changes.
    pub(crate) fn sync_editors_from_observer(&mut self, cx: &mut Context<Self>) {
        if self.editor_host.sync_all(&mut self.state.store, cx) {
            cx.notify();
        }
    }
}

impl Focusable for DesktopShellView {
    fn focus_handle(&self, _cx: &ui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DesktopShellView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(not(target_family = "wasm"))]
        if let Some(connection) = &self.connection
            && connection.workspace_id != self.state.store.active_workspace().id
            && let Some(index) = self
                .state
                .store
                .workspaces
                .iter()
                .position(|ws| ws.id == connection.workspace_id)
            && self.disconnect_workspace().is_err()
        {
            self.state.switch_workspace(index);
        }
        // Sync all mounted editors BEFORE pruning closed panes so closing a split pane
        // never discards uncommitted Yjs V1 edits.
        self.editor_host.sync_all(&mut self.state.store, cx);
        self.save_local_workspaces_if_changed();
        let active_pane_ids: Vec<_> = self.state.split.panes.iter().map(|p| p.id).collect();
        self.editor_host.retain_panes(&active_pane_ids, cx);
        self.editor_host.begin_html_embed_frame();

        let quick_search_open = self.state.quick_search.open;
        let peek_open = !quick_search_open && self.state.peek_view.doc_id.is_some();
        let settings_open = !quick_search_open
            && !peek_open
            && matches!(self.state.modal, Some(DesktopModal::Settings));
        let panes_shielded = quick_search_open || peek_open || settings_open;

        let palette = palette_for(self.state.theme);
        let vp = window.viewport_size();
        let vp_w: f32 = vp.width.into();
        let vp_h: f32 = vp.height.into();
        let sidebar_w = if self.state.sidebar.open {
            self.state.sidebar.width
        } else {
            0.0
        };
        let inspector_w = if self.state.inspector_tab.is_some() {
            250.0
        } else {
            0.0
        };
        let workbench_w = (vp_w - sidebar_w - inspector_w).max(320.0);
        let pane_body_h = (vp_h - 86.0).max(160.0);

        let active_route = self.state.split.active().active_route().clone();
        let active_doc_id = active_route.doc_id().map(ToOwned::to_owned);
        let active_mode = self.state.split.active().active_mode();
        let active_title = self.state.route_title(&active_route);
        let is_fav = active_doc_id
            .as_deref()
            .and_then(|id| self.state.store.get_doc(id))
            .is_some_and(|e| e.meta.is_favorite);
        let can_back = self.state.split.active().can_go_back();
        let can_fwd = self.state.split.active().can_go_forward();
        #[cfg(not(target_family = "wasm"))]
        let is_readonly_sqlite = self.state.store.sqlite_backing.is_some();
        #[cfg(target_family = "wasm")]
        let is_readonly_sqlite = false;

        let topbar = topbar::render_topbar(
            &active_title,
            active_doc_id.clone(),
            active_mode,
            is_fav,
            can_back,
            can_fwd,
            is_readonly_sqlite,
            self.state.split.is_split(),
            palette,
            cx,
        );

        // Render 1..=3 split panes
        let pane_count = self.state.split.panes.len();
        let active_pane_idx = self.state.split.active_pane;
        let split_ratio = self.state.split.split_ratio;
        let mut panes_row = div()
            .flex()
            .flex_row()
            .w_full()
            .flex_1()
            .min_h_0()
            .items_stretch();

        let mut pane_origin_x = sidebar_w;
        let pane_origin_y = 84.0;
        for idx in 0..pane_count {
            let pane_w = if pane_count == 1 {
                workbench_w
            } else if pane_count == 2 {
                if idx == 0 {
                    workbench_w * split_ratio
                } else {
                    workbench_w * (1.0 - split_ratio)
                }
            } else {
                workbench_w / (pane_count as f32)
            };
            let is_focused = idx == active_pane_idx;
            let tab_meta: Vec<(usize, String, DocViewMode, bool)> = self.state.split.panes[idx]
                .tabs
                .iter()
                .enumerate()
                .map(|(t_idx, t)| {
                    (
                        t_idx,
                        self.state.route_title(&t.route),
                        t.mode,
                        t_idx == self.state.split.panes[idx].active_tab,
                    )
                })
                .collect();

            let mut tab_bar = div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .w_full()
                .h(px(36.0))
                .px(px(10.0))
                .bg(palette.bg_surface)
                .border_b_1()
                .border_color(if is_focused && pane_count > 1 {
                    palette.accent
                } else {
                    palette.border
                });

            let mut tab_strip = div().flex().flex_row().items_center().gap(px(4.0));
            for (t_idx, label, mode, is_active_tab) in tab_meta {
                tab_strip = tab_strip.child(
                    div()
                        .id(ui::SharedString::from(format!(
                            "desktop.pane.{idx}.tab.{t_idx}"
                        )))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .h(px(26.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .bg(if is_active_tab {
                            palette.bg_elevated
                        } else {
                            ui::hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .border_1()
                        .border_color(if is_active_tab {
                            palette.border
                        } else {
                            ui::hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.state.split.focus_pane(idx);
                            this.state.split.panes[idx].select_tab(t_idx);
                            cx.notify();
                        }))
                        .child(
                            svg()
                                .data(if mode == DocViewMode::Edgeless {
                                    EDGELESS_ICON_SVG
                                } else {
                                    DOC_ICON_SVG
                                })
                                .w(px(12.0))
                                .h(px(12.0))
                                .text_color(if is_active_tab {
                                    palette.accent
                                } else {
                                    palette.text_muted
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(if is_active_tab {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if is_active_tab {
                                    palette.text_primary
                                } else {
                                    palette.text_secondary
                                })
                                .child(label),
                        ),
                );
            }
            tab_bar = tab_bar.child(tab_strip);

            if pane_count > 1 {
                let pane_mode_label = self.state.split.panes[idx].active_mode().label();
                tab_bar = tab_bar.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(if is_focused {
                                    palette.accent_soft
                                } else {
                                    palette.bg_pill
                                })
                                .text_size(px(11.0))
                                .text_color(if is_focused {
                                    palette.accent
                                } else {
                                    palette.text_muted
                                })
                                .child(pane_mode_label),
                        )
                        .child(
                            div()
                                .id(ui::SharedString::from(format!("desktop.pane.{idx}.close")))
                                .w(px(22.0))
                                .h(px(22.0))
                                .rounded(px(5.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.editor_host.sync_all(&mut this.state.store, cx);
                                    this.state.split.close_pane(idx);
                                    cx.notify();
                                }))
                                .child(
                                    svg()
                                        .data(CLOSE_ICON_SVG)
                                        .w(px(12.0))
                                        .h(px(12.0))
                                        .text_color(palette.text_muted),
                                ),
                        ),
                );
            }

            let content = render_pane_content(
                &mut self.state.split.panes[idx],
                idx,
                &mut self.state.store,
                &mut self.editor_host,
                self.state.theme,
                palette,
                pane_origin_x,
                pane_origin_y,
                pane_w,
                pane_body_h,
                cx,
            );
            if idx == self.state.split.active_pane
                && let Some(target) = self.pending_block.take()
                && target.workspace_id == self.state.store.active_workspace().id
                && self.state.split.panes[idx].active_route().doc_id()
                    == Some(target.doc_id.as_str())
                && let Some(editor) = self.editor_host.pane_entity(self.state.split.panes[idx].id)
            {
                editor.update(cx, |view, cx| view.reveal_linked_block(target.block_id, cx));
            }
            pane_origin_x += pane_w;

            let mut pane_el = div()
                .id(ui::SharedString::from(format!("desktop.pane.{idx}")))
                .snapshot(
                    format_args!("desktop.pane.{idx}"),
                    Some("desktop.workbench"),
                )
                .w(px(pane_w))
                .h_full()
                .flex()
                .flex_col()
                .min_w_0()
                .min_h_0()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.state.split.focus_pane(idx);
                    cx.notify();
                }))
                .child(tab_bar)
                .child(div().flex_1().min_h_0().w_full().child(content));

            if idx + 1 < pane_count {
                pane_el = pane_el.border_r_1().border_color(palette.border_strong);
            }
            panes_row = panes_row.child(pane_el);
        }

        let workbench = div()
            .id("desktop.workbench")
            .snapshot("desktop.workbench", Some("desktop.shell.root"))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(palette.bg_canvas)
            .child(topbar)
            .child(panes_row);

        let mut root = div()
            .id("desktop.shell.root")
            .snapshot("desktop.shell.root", None)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .relative()
            .w_full()
            .h_full()
            .bg(palette.bg_canvas)
            .font_family(FONT_SANS)
            .flex()
            .flex_row()
            .items_stretch();

        if self.state.sidebar.open {
            root = root.child(render_sidebar(
                &mut self.state.sidebar,
                &self.state.store,
                &mut self.sidebar_rows,
                &active_route,
                vp_h,
                palette,
                cx,
            ));
        }

        root = root.child(workbench);

        if let Some(tab) = self.state.inspector_tab {
            root = root.child(render_doc_inspector(
                tab,
                active_doc_id.as_deref(),
                &self.state.store,
                palette,
                cx,
            ));
        }

        if quick_search_open {
            root = root.child(render_quick_search_modal(
                &self.state.quick_search,
                &self.state.store,
                palette,
                cx,
            ));
        } else if peek_open && let Some(peek_doc_id) = self.state.peek_view.doc_id.clone() {
            let width = (vp_w - 32.0).clamp(0.0, 780.0);
            let height = (vp_h - 32.0).clamp(0.0, 580.0);
            let peek_ox = (vp_w - width) * 0.5 + 18.0;
            let peek_oy = (vp_h - height) * 0.5 + 70.0;
            let peek_entity = self.editor_host.ensure_peek_editor(
                &peek_doc_id,
                self.state.theme,
                peek_ox,
                peek_oy,
                (width - 36.0).max(0.0),
                (height - 136.0).max(0.0),
                &mut self.state.store,
                cx,
            );
            root = root.child(render_peek_view_modal(
                peek_entity,
                width,
                height,
                palette,
                cx,
            ));
        } else if settings_open {
            root = root.child(render_settings_modal(
                self.state.theme_preference,
                self.state.settings_scroll_y,
                &self.state.store,
                &self.state.draft_store,
                palette,
                cx,
            ));
        }

        self.editor_host.sync_html_embeds(panes_shielded, cx);

        root
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn all_docs_stays_visible_when_a_deep_sidebar_scroll_loses_rows() {
        use super::DesktopShellView;
        use crate::{DesktopAppState, register_desktop_fonts, sidebar::SidebarSection};
        use affine_store::directory::DocMode;
        use ui::{
            Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, prelude::*,
            px, size,
        };
        use ui_tokens::ThemeMode;

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let folder = state.create_folder("Scale", None);
        for i in 0..1_000 {
            let doc = state.store.create_doc(
                format!("Scale Doc {i:04}"),
                DocMode::Page,
                None,
                1_764_400_000 + i,
            );
            state.store.move_doc_to_folder(&doc, Some(&folder));
        }
        let platform = HeadlessPlatform::new(900, 720, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).unwrap();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(900.0), px(720.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .unwrap()
        });
        let window = platform.windows().into_iter().next().unwrap();

        for switch_workspace in [false, true] {
            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        view.state
                            .sidebar
                            .expanded_sections
                            .insert(SidebarSection::Folders);
                        cx.notify();
                    })
                    .unwrap();
            });
            window.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        let max_scroll = view.sidebar_rows.max_scroll();
                        assert!(max_scroll > 10_000.0);
                        view.state.sidebar.scroll_y = max_scroll;
                        cx.notify();
                    })
                    .unwrap();
            });
            window.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        assert!(view.state.sidebar.scroll_y > 10_000.0);
                        if switch_workspace {
                            view.state.switch_workspace(1);
                            assert_eq!(view.state.sidebar.scroll_y, 0.0);
                        } else {
                            view.state.sidebar.toggle_section(SidebarSection::Folders);
                        }
                        cx.notify();
                    })
                    .unwrap();
            });
            window.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |view, window, _| {
                        let row = &window.frame_snapshot().elements["desktop.sidebar.all_docs"];
                        let bounds = row.bounds;
                        let clip = row.content_mask;
                        assert!(
                            bounds.height > 0.0
                                && bounds.y >= clip.y - 0.5
                                && bounds.y + bounds.height <= clip.y + clip.height + 0.5,
                            "All Docs bounds {bounds:?} must fit the tree viewport {clip:?}"
                        );
                        assert!(view.state.sidebar.scroll_y <= view.sidebar_rows.max_scroll());
                    })
                    .unwrap();
            });
        }
    }
}
