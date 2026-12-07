use affine_client::remote::Notification;
use ui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};

use super::{button, display_time, vertical_scroll};
use crate::{
    DesktopFlexExt as _, DesktopPalette, DesktopShellView,
    cloud::notifications::InboxAction,
    i18n::{CommentsNotificationsStrings, comments_notifications},
};

const ROOT: &str = "desktop.notifications";

pub(crate) fn trigger(
    shell: &DesktopShellView,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let inbox = &shell.cloud.notifications;
    if !inbox.available() {
        return None;
    }
    let unread = inbox.unread();
    let t = comments_notifications(&shell.state.display_language);
    Some(
        button(
            "desktop.notifications.trigger",
            t.notifications,
            palette,
            true,
        )
        .gap(px(6.0))
        .snapshot(
            ui::snap_id!("desktop.notifications.trigger"),
            Some("desktop.workbench"),
        )
        .when(unread > 0 || inbox.may_have_more_unread(), |trigger| {
            trigger.child(
                div()
                    .px(px(5.0))
                    .rounded(px(8.0))
                    .text_size(px(11.0))
                    .text_color(palette.text_primary)
                    .bg(palette.bg_active)
                    .child(match (unread, inbox.may_have_more_unread()) {
                        (0, true) => "•".into(),
                        (count, true) => format!("{count}+"),
                        (count, false) => count.to_string(),
                    }),
            )
        })
        .on_click(cx.listener(|shell, _, _, cx| shell.toggle_notifications(cx)))
        .into_any_element(),
    )
}

pub(crate) fn popup(
    shell: &DesktopShellView,
    palette: DesktopPalette,
    viewport: (f32, f32),
    sidebar_width: f32,
    top: f32,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let inbox = &shell.cloud.notifications;
    if !inbox.visible || !inbox.available() {
        return None;
    }
    let t = comments_notifications(&shell.state.display_language);
    let width = viewport.0.min(420.0);
    let left = sidebar_width.min((viewport.0 - width - 8.0).max(0.0));
    let height = (viewport.1 - top - 12.0).clamp(0.0, 500.0);
    let mut rows = div().w_full().min_w_0().flex().flex_col();
    for entry in &inbox.entries {
        rows = rows.child(row(entry, t, palette, inbox.busy, cx));
    }
    if let Some(error) = &inbox.error {
        rows = rows.child(
            div()
                .p(px(12.0))
                .text_color(palette.text_secondary)
                .child(error.clone()),
        );
    } else if inbox.entries.is_empty() {
        rows = rows.child(div().p(px(20.0)).text_color(palette.text_secondary).child(
            if inbox.busy {
                t.loading_notifications
            } else {
                t.no_new_notifications
            },
        ));
    }
    if inbox.has_more() || (inbox.error.is_some() && inbox.entries.is_empty()) {
        rows = rows.child(
            button(
                "desktop.notifications.more",
                if inbox.error.is_some() && inbox.entries.is_empty() {
                    t.retry
                } else {
                    t.load_more
                },
                palette,
                !inbox.busy,
            )
            .on_click(cx.listener(|shell, _, _, cx| shell.run_inbox_action(InboxAction::List, cx))),
        );
    }
    let can_mark_all = !inbox.busy && (inbox.unread() > 0 || inbox.may_have_more_unread());
    Some(
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .id("desktop.notifications.dismiss")
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.cloud.notifications.visible = false;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id(ROOT)
                    .snapshot(ui::snap_id!("{ROOT}"), Some("desktop.shell.root"))
                    .block_mouse_except_scroll()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(width))
                    .h(px(height))
                    .border_1()
                    .border_color(palette.border)
                    .rounded(px(12.0))
                    .bg(palette.bg_elevated)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .font_family(ui_tokens::FONT_SANS)
                    .text_color(palette.text_primary)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(16.0))
                            .h(px(52.0))
                            .flex_shrink(0.0)
                            .border_b_1()
                            .border_color(palette.border)
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(t.notifications),
                            )
                            .child(
                                button(
                                    "desktop.notifications.read_all",
                                    t.mark_all_as_read,
                                    palette,
                                    can_mark_all,
                                )
                                .snapshot(
                                    ui::snap_id!("desktop.notifications.read_all"),
                                    Some(ROOT),
                                )
                                .when(can_mark_all, |button| {
                                    button.on_click(cx.listener(|shell, _, _, cx| {
                                        cx.stop_propagation();
                                        shell.run_inbox_action(InboxAction::ReadAll, cx);
                                    }))
                                }),
                            ),
                    )
                    .child(vertical_scroll("desktop.notifications.scroll", rows)),
            )
            .into_any_element(),
    )
}

fn row(
    entry: &Notification,
    t: &'static CommentsNotificationsStrings,
    palette: DesktopPalette,
    busy: bool,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement {
    let entry_id = entry.id.clone();
    let read_id = entry_id.clone();
    let entry_key = ui::hash(&entry.id);
    let title = t.notification_kind_title(&entry.kind);
    let subject = entry
        .target
        .doc_title
        .as_deref()
        .filter(|title| !title.is_empty())
        .or_else(|| {
            entry
                .target
                .workspace_name
                .as_deref()
                .filter(|name| !name.is_empty())
        })
        .unwrap_or_default();
    div()
        .id(("desktop.notifications.entry", entry_key))
        .snapshot(
            ui::snap_id!("desktop.notifications.entry.{}", entry.id),
            Some(ROOT),
        )
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.0))
        .p(px(12.0))
        .border_b_1()
        .border_color(palette.border)
        .hover(|row| row.bg(palette.bg_hover))
        .when(!entry.read, |row| row.bg(palette.bg_surface))
        .on_click(cx.listener(move |shell, _, _, cx| shell.open_notification(&entry_id, cx)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .when(!subject.is_empty(), |row| {
                    row.child(div().text_sm().child(subject.to_owned()))
                })
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(display_time(Some(entry.created_at_ms))),
                ),
        )
        .when(!entry.read, |row| {
            row.child(
                button(
                    ("desktop.notifications.read", entry_key),
                    t.mark_as_read,
                    palette,
                    !busy,
                )
                .on_click(cx.listener(move |shell, _, _, cx| {
                    cx.stop_propagation();
                    shell.run_inbox_action(InboxAction::Read(read_id.clone()), cx);
                })),
            )
        })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use ui::ElementId;

    #[test]
    fn notification_interactive_element_ids_are_static_or_tuple_and_unique() {
        let mut ids: Vec<ElementId> = vec![
            ElementId::from("desktop.notifications.trigger"),
            ElementId::from("desktop.notifications.more"),
            ElementId::from("desktop.notifications.dismiss"),
            ElementId::from("desktop.notifications"),
            ElementId::from("desktop.notifications.read_all"),
            ElementId::from("desktop.notifications.scroll"),
        ];
        for entry_id in ["n1", "n2", "mention", "comment"] {
            let key = ui::hash(&entry_id);
            ids.push(ElementId::from(("desktop.notifications.entry", key)));
            ids.push(ElementId::from(("desktop.notifications.read", key)));
        }
        let unique: HashSet<_> = ids.iter().cloned().collect();
        assert_eq!(unique.len(), ids.len());
        for id in &ids {
            if let ElementId::Name(name) = id {
                assert!(!name.is_empty(), "element id must not be empty");
            }
        }
    }
}
