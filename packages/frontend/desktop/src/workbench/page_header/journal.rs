//! The Journal checkbox, date, and duplicate entry in the page properties table.

use std::rc::Rc;

use affine_i18n::Key;
use ui::{
    AnyElement, Context, Div, EntityId, InteractiveElement, IntoElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, anchored, deferred, div, point, px,
};

use crate::{
    DesktopPalette, DocInspectorTab,
    doc_store::DesktopDocStore,
    locale_format::calendar_date,
    split_view::{DocViewMode, PaneState},
    views_extra::{duplicate_tag, render_page_header_journal_calendar},
    workbench::DesktopShellView,
};

use super::{
    HeaderTarget, PageHeaderOverlay, PageHeaderOverlayKind,
    properties_table::Table,
    property_cells::{property_checkbox, set_doc_journal_date},
};

pub(super) fn has_conflict(store: &DesktopDocStore, date: &str) -> bool {
    // The workspace view sorts its non-trashed journals by date, newest first.
    let views = store.views();
    let journal_date = |id: &String| {
        store
            .get_doc(id)
            .and_then(|e| e.meta.journal_date.as_deref())
    };
    let start = views
        .journals
        .partition_point(|id| journal_date(id) > Some(date));
    views.journals.get(start + 1).and_then(journal_date) == Some(date)
}

impl HeaderTarget {
    pub(super) fn journal_pane<'a>(
        &self,
        shell: &'a DesktopShellView,
        workspace: &str,
    ) -> Option<&'a PaneState> {
        let pane = shell.state.split.active();
        (shell.state.store.active_workspace().id == workspace
            && !shell.has_blocking_modal()
            && pane.id == self.pane_id
            && pane.active_tab().id == self.tab_id
            && pane.active_route().doc_id() == Some(self.doc_id.as_str())
            && pane.active_mode() == DocViewMode::Page)
            .then_some(pane)
    }
}

impl Table<'_> {
    pub(super) fn journal_value(
        &self,
        cell: Stateful<Div>,
        date: Option<&str>,
        conflict: bool,
    ) -> Stateful<Div> {
        let target = self.target;
        let palette = target.palette;
        let workspace = &self.snapshot.workspace;
        let checked = date.is_some();
        let mut check = div()
            .id(target.element_id("page_header.journal.checkbox"))
            .snapshot(
                target.snapshot("prop.journal.checkbox"),
                Some("desktop.workbench"),
            )
            .flex()
            .flex_shrink(0.0)
            .size(px(24.0))
            .items_center()
            .justify_center()
            .child(property_checkbox(
                checked,
                palette.accent,
                self.icon_primary,
            ));
        if !target.readonly {
            let target = target.clone();
            let workspace = workspace.clone();
            let shell = self.shell.clone();
            check = check.cursor_pointer().on_click(move |_, _, app| {
                let _ = shell.update(app, |this, cx| {
                    if target.journal_pane(this, &workspace).is_none()
                        || this.is_pane_readonly(target.pane_id, target.tab_id, &target.doc_id)
                        || !this
                            .state
                            .store
                            .get_doc(&target.doc_id)
                            .is_some_and(|entry| entry.meta.journal_date.is_some() == checked)
                    {
                        return;
                    }
                    let next = (!checked).then(|| this.state.today_date.clone());
                    this.write_page_header_journal(&target.doc_id, next.as_deref(), cx);
                });
            });
        }
        let cell = cell.gap(px(2.0)).child(check);
        let Some(date) = date else {
            return cell;
        };
        let label = calendar_date(self.locale, date).unwrap_or_else(|| date.to_owned());
        let element = target.element_id("page_header.journal.date");
        let snapshot = target.snapshot("prop.journal.date");
        let date_button = if target.readonly {
            div()
                .id(element)
                .snapshot(snapshot, Some("desktop.workbench"))
        } else {
            target.picker_trigger(
                element,
                snapshot,
                PageHeaderOverlayKind::JournalDate(workspace.clone()),
                self.shell,
            )
        }
        .snapshot_text(label.clone())
        .h(px(22.0))
        .px(px(4.0))
        .rounded(px(4.0))
        .child(label);
        let cell = cell.child(date_button);
        if !conflict {
            return cell;
        }
        let shell = self.shell.clone();
        let workspace = workspace.clone();
        let target = target.clone();
        let date = date.to_owned();
        let label = Key::ShellJournalDuplicated.t(self.locale);
        cell.child(
            div()
                .id(target.element_id("page_header.journal.duplicate"))
                .snapshot(
                    target.snapshot("prop.journal.duplicate"),
                    Some("desktop.workbench"),
                )
                .snapshot_text(label)
                .flex_shrink(0.0)
                .cursor_pointer()
                .child(duplicate_tag(self.snapshot.theme, label))
                .on_click(move |_, _, app| {
                    let _ = shell.update(app, |this, cx| {
                        if target.journal_pane(this, &workspace).is_some()
                            && this
                                .state
                                .store
                                .get_doc(&target.doc_id)
                                .is_some_and(|entry| {
                                    entry.meta.journal_date.as_deref() == Some(date.as_str())
                                })
                            && has_conflict(&this.state.store, &date)
                        {
                            this.state.inspector_tab = Some(DocInspectorTab::Journal);
                            cx.notify();
                        }
                    });
                }),
        )
    }
}

impl DesktopShellView {
    pub(super) fn has_journal_date_overlay(&self, instance: EntityId) -> bool {
        self.page_header_overlay
            .as_ref()
            .is_some_and(|overlay| overlay.instance_id() == instance)
    }

    fn write_page_header_journal(
        &mut self,
        doc: &str,
        date: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.sync_editors(cx);
        let changed = set_doc_journal_date(&mut self.state.store, doc, date);
        if changed {
            self.flush_persistence();
            cx.notify();
        }
        changed
    }
}

pub(super) fn render_calendar(
    shell: &DesktopShellView,
    overlay: &PageHeaderOverlay,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> Option<AnyElement> {
    let date = shell
        .state
        .store
        .get_doc(&overlay.doc_id)?
        .meta
        .journal_date
        .clone()?;
    let doc = overlay.doc_id.clone();
    let instance = overlay.instance_id();
    let shell_handle = cx.weak_entity();
    let expected = date.clone();
    let commit = Rc::new(move |value: String, app: &mut ui::App| {
        shell_handle
            .update(app, |this, cx| {
                if value == expected
                    || !this.page_header_overlay.as_ref().is_some_and(|overlay| {
                        overlay.instance_id() == instance && overlay.is_current(this)
                    })
                    || this
                        .state
                        .store
                        .get_doc(&doc)
                        .and_then(|e| e.meta.journal_date.as_deref())
                        != Some(expected.as_str())
                {
                    return false;
                }
                this.write_page_header_journal(&doc, Some(&value), cx)
            })
            .unwrap_or(false)
    });
    let focus = &shell.page_header_focus;
    let dismiss = cx.weak_entity();
    let key = dismiss.clone();
    let calendar = div()
        .id("page_header.journal.calendar")
        .track_focus(focus)
        .on_key_down(move |event, window, app| {
            if event.keystroke.key == "escape" {
                let _ = key.update(app, |this, cx| {
                    if this.has_journal_date_overlay(instance) {
                        this.close_page_header_overlay(window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                });
            }
        })
        .child(render_page_header_journal_calendar(
            cx.entity(),
            overlay,
            focus.clone(),
            palette,
            date,
            commit,
        ));
    Some(
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("page_header.journal.dismiss")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_click(move |_, window, app| {
                        let _ = dismiss.update(app, |this, cx| {
                            if this.has_journal_date_overlay(instance) {
                                this.close_page_header_overlay(window, cx);
                            }
                        });
                    }),
            )
            .child(
                deferred(
                    anchored()
                        .position(point(
                            px(overlay.anchor_x - 30.0),
                            px(overlay.anchor_y + 6.0),
                        ))
                        .child(calendar),
                )
                .priority(2),
            )
            .into_any_element(),
    )
}
