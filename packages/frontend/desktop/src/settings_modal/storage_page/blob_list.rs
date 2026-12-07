//! The unused blob list of the workspace storage settings.

use ui::{
    App, Div, ElementId, Entity, FontWeight, InteractiveElement, MouseButton, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px,
};
use ui_tokens::icons;

use super::{
    blobs::{NO_PORT, UnusedBlob, UnusedBlobs, delete_selected, reload},
    format_bytes,
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    settings_modal::{
        MODAL_ID, SettingsModal,
        controls::{FocusStop, FocusStops, focus_stop_named, section},
        navigation::action,
    },
};

const STATE: &str = "desktop.settings.storage.unused_blobs.state";
const SECTION: &str = "desktop.settings.storage.unused_blobs";
const RETRY: &str = "desktop.settings.storage.unused_blobs.retry";
const SELECT_ALL: &str = "desktop.settings.storage.unused_blobs.select_all";
const DELETE: &str = "desktop.settings.storage.unused_blobs.delete";
const CONFIRM: &str = "desktop.settings.storage.unused_blobs.confirm";
const CONFIRM_DELETE: &str = "desktop.settings.storage.unused_blobs.confirm_delete";
const CANCEL_DELETE: &str = "desktop.settings.storage.unused_blobs.cancel_delete";
const PREVIOUS: &str = "desktop.settings.storage.unused_blobs.previous";
const NEXT: &str = "desktop.settings.storage.unused_blobs.next";
const TITLE: &str = "Unused blobs";

/// A focusable button whose ID the caller makes, for the rows of the list.
fn row_button(
    id: SharedString,
    stop: FocusStop,
    palette: DesktopPalette,
    window: &Window,
    activate: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    let handle = stop.handle.clone();
    let click = activate.clone();
    div()
        .id(ElementId::Name(id.clone()))
        .snapshot(id, Some(MODAL_ID))
        .relative()
        .flex()
        .items_center()
        .cursor_pointer()
        .rounded(px(8.0))
        .track_focus(&stop.handle)
        .snapshot_focused(stop.handle.is_focused(window))
        .border_1()
        .border_color(ui::transparent_black())
        .focus_visible(move |style| style.border_color(palette.accent))
        .hover(move |style| style.bg(palette.hover_color))
        .on_mouse_down(MouseButton::Left, move |_, window, app| {
            window.focus(&handle, app);
        })
        .on_click(move |_, window, app| click(window, app))
        .child(stop.probe())
        .on_key_down(move |event, window, app| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space")
                && !event.keystroke.modifiers.modified()
            {
                stop.reveal(window);
                activate(window, app);
                window.prevent_default();
                app.stop_propagation();
            }
        })
}

impl SettingsModal {
    pub(super) fn unused_blobs_section(
        &self,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Option<Div> {
        let palette = self.palette;
        let shell = self.shell.read(app);
        let owner = shell.blob_owner()?;
        let list_blocker = shell.blob_list_blocker(&owner);
        if list_blocker == Some(NO_PORT) {
            return None;
        }
        let delete_blocker = shell.blob_delete_blocker(&owner);
        let state = window.use_keyed_state(STATE, app, |_, _| UnusedBlobs::default());
        let stale = {
            let blobs = state.read(app);
            blobs.owner.as_ref() != Some(&owner) && !blobs.loading
        };
        if stale && list_blocker.is_none() {
            reload(&state, &self.shell, owner.clone(), window, app);
        }
        let blobs = state.read(app);
        let count = blobs.blobs.len();
        let selected = blobs.selected.len();
        let (loading, deleting) = (blobs.loading, blobs.deleting);
        let busy = loading || deleting;
        let error = blobs.error.clone();

        let mut rows: Vec<Div> = Vec::new();
        let header = if selected == 0 {
            div()
                .text_color(palette.text_secondary)
                .child(format!("{TITLE} ({count})"))
        } else {
            let mut header = div().flex().flex_wrap().items_center().gap(px(8.0)).child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("{selected} selected")),
            );
            if selected < count {
                let select_state = state.clone();
                header = header.child(
                    action(SELECT_ALL, palette, stops, window, app, move |_, app| {
                        select_state.update(app, |blobs, cx| {
                            if !blobs.deleting {
                                blobs.selected =
                                    blobs.blobs.iter().map(|blob| blob.key.clone()).collect();
                                cx.notify();
                            }
                        });
                    })
                    .h(px(28.0))
                    .px(px(10.0))
                    .bg(palette.accent_soft)
                    .child(format!("Select all ({count})")),
                );
            }
            let delete_state = state.clone();
            let allowed = delete_blocker.is_none() && !busy;
            header.child(
                action(DELETE, palette, stops, window, app, move |_, app| {
                    if allowed {
                        delete_state.update(app, |blobs, cx| {
                            blobs.confirming = true;
                            cx.notify();
                        });
                    }
                })
                .h(px(28.0))
                .px(px(10.0))
                .text_color(palette.danger)
                .border_color(palette.border)
                .opacity(if allowed { 1.0 } else { 0.5 })
                .child(if deleting { "Deleting…" } else { "Delete" }),
            )
        };
        rows.push(header.min_h(px(28.0)));

        if let Some(reason) = list_blocker {
            rows.push(self.blob_note(reason, false));
        } else if loading && count == 0 {
            rows.push(self.blob_note("Checking which blobs are in use…", false));
        } else if let Some(error) = error {
            let retry_state = state.clone();
            let retry_shell = self.shell.clone();
            let retry_owner = owner.clone();
            rows.push(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(self.blob_note(error, true).flex_1())
                    .child(
                        action(RETRY, palette, stops, window, app, move |window, app| {
                            reload(&retry_state, &retry_shell, retry_owner.clone(), window, app);
                        })
                        .h(px(28.0))
                        .px(px(10.0))
                        .bg(palette.accent_soft)
                        .child("Retry"),
                    ),
            );
        } else if count == 0 {
            rows.push(self.blob_note("There are no unused blobs.", false));
        } else {
            rows.push(self.blob_rows(&state, stops, window, app));
        }

        if selected > 0
            && let Some(reason) = delete_blocker
        {
            rows.push(self.blob_note(reason, false));
        }
        let confirming = state.read(app).confirming;
        if confirming && !deleting {
            rows.push(self.blob_confirm(&state, selected, stops, window, app));
        }
        if let Some(notice) = state.read(app).notice.clone() {
            let (text, failed) = match notice {
                Ok(text) => (text, false),
                Err(text) => (text, true),
            };
            rows.push(
                div()
                    .snapshot(format!("{SECTION}.notice"), Some(MODAL_ID))
                    .snapshot_text(text.clone())
                    .child(self.blob_note(text, failed)),
            );
        }
        Some(section(Some(TITLE), rows, palette))
    }

    fn blob_note(&self, text: impl Into<SharedString>, failed: bool) -> Div {
        let text = text.into();
        div()
            .text_size(px(12.0))
            .line_height(px(20.0))
            .text_color(if failed {
                self.palette.danger
            } else {
                self.palette.text_secondary
            })
            .child(text)
    }

    fn blob_rows(
        &self,
        state: &Entity<UnusedBlobs>,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let blobs = state.read(app);
        let page = blobs.page;
        let pages = blobs.page_count();
        let entries: Vec<(UnusedBlob, bool)> = blobs
            .page_blobs()
            .iter()
            .map(|blob| (blob.clone(), blobs.selected.contains(&blob.key)))
            .collect();
        let mut list = div().flex().flex_col().gap(px(4.0));
        for (index, (blob, checked)) in entries.into_iter().enumerate() {
            let id = SharedString::from(format!("{SECTION}.row.{index}"));
            let stop = focus_stop_named(ElementId::Name(id.clone()), stops, window, app);
            let toggle_state = state.clone();
            let key = blob.key.clone();
            let kind = blob.kind();
            let info = if kind.is_empty() {
                format_bytes(blob.size as usize)
            } else {
                format!("{kind} · {}", format_bytes(blob.size as usize))
            };
            list = list.child(
                row_button(id, stop, palette, window, move |_, app| {
                    toggle_state.update(app, |blobs, cx| {
                        if blobs.deleting {
                            return;
                        }
                        if !blobs.selected.remove(&key) {
                            blobs.selected.insert(key.clone());
                        }
                        blobs.confirming = false;
                        cx.notify();
                    });
                })
                .snapshot_text(format!("{}\n{info}", blob.key))
                .w_full()
                .min_h(px(40.0))
                .px(px(10.0))
                .gap(px(10.0))
                .bg(if checked {
                    palette.accent_soft
                } else {
                    palette.bg_surface
                })
                .border_color(palette.border)
                .child(
                    ui::svg()
                        .data(
                            if checked {
                                icons::CHECKBOX_CHECKED_SOLID
                            } else {
                                icons::CHECKBOX_UNCHECKED
                            }
                            .svg
                            .as_bytes(),
                        )
                        .size(px(20.0))
                        .flex_shrink(0.0)
                        .text_color(if checked {
                            palette.accent
                        } else {
                            palette.text_secondary
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.0))
                        .truncate()
                        .child(blob.key.clone()),
                )
                .child(
                    div()
                        .flex_shrink(0.0)
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(info),
                ),
            );
        }
        if pages > 1 {
            let previous = state.clone();
            let next = state.clone();
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().flex_1())
                    .gap(px(8.0))
                    .child(
                        action(PREVIOUS, palette, stops, window, app, move |_, app| {
                            previous.update(app, |blobs, cx| {
                                blobs.page = blobs.page.saturating_sub(1);
                                cx.notify();
                            });
                        })
                        .h(px(28.0))
                        .px(px(10.0))
                        .opacity(if page == 0 { 0.5 } else { 1.0 })
                        .child("Previous"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .child(format!("{} / {pages}", page + 1)),
                    )
                    .child(
                        action(NEXT, palette, stops, window, app, move |_, app| {
                            next.update(app, |blobs, cx| {
                                blobs.page = (blobs.page + 1).min(blobs.page_count() - 1);
                                cx.notify();
                            });
                        })
                        .h(px(28.0))
                        .px(px(10.0))
                        .opacity(if page + 1 == pages { 0.5 } else { 1.0 })
                        .child("Next"),
                    ),
            );
        }
        list
    }

    fn blob_confirm(
        &self,
        state: &Entity<UnusedBlobs>,
        selected: usize,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let cancel_state = state.clone();
        let delete_state = state.clone();
        let shell = self.shell.clone();
        div()
            .snapshot(CONFIRM, Some(MODAL_ID))
            .w_full()
            .p(px(14.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.border_strong)
            .bg(palette.bg_surface)
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Delete blob files ({selected})")),
            )
            .child(self.blob_note(
                "Deleted blobs cannot be restored. Make sure that no document needs them.",
                false,
            ))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(div().flex_1())
                    .gap(px(8.0))
                    .child(
                        action(CANCEL_DELETE, palette, stops, window, app, move |_, app| {
                            cancel_state.update(app, |blobs, cx| {
                                blobs.confirming = false;
                                cx.notify();
                            });
                        })
                        .h(px(28.0))
                        .px(px(12.0))
                        .border_color(palette.border)
                        .child("Cancel"),
                    )
                    .child(
                        action(
                            CONFIRM_DELETE,
                            palette,
                            stops,
                            window,
                            app,
                            move |window, app| {
                                delete_selected(&delete_state, &shell, window, app);
                            },
                        )
                        .h(px(28.0))
                        .px(px(12.0))
                        .bg(palette.danger)
                        .text_color(ui::white())
                        .child("Delete"),
                    ),
            )
    }
}
