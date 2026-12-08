use ui::{
    App, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    SharedString, StatefulInteractiveElement, Styled, Window, div, point, px,
};
use ui_tokens::icons;

use super::{RowOpenMode, nav_row, open_sidebar_route};
use crate::{
    DesktopPalette,
    i18n::{page_header, shell_menu},
    motion::anchored_overlay::{AnchoredOverlay, TriggerBounds},
    sidebar::{
        close_drawer,
        popover::{measure_trigger, menu_panel},
        template_menu::{create_template, template_row},
    },
    split_view::DesktopRoute,
    workbench::DesktopShellView,
};

struct TemplateMenuState {
    open: bool,
    focus: FocusHandle,
    bounds: TriggerBounds,
}

pub(super) struct TemplateEntrance {
    pub(super) shell: Entity<DesktopShellView>,
    pub(super) palette: DesktopPalette,
}

impl RenderOnce for TemplateEntrance {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let view = self.shell.read(app);
        let workspace = view.state.store.active_workspace().id.clone();
        let language = &view.state.display_language;
        let copy = page_header(language);
        let labels = shell_menu(language);
        let writable = !view.is_workspace_readonly();
        let palette = self.palette;

        let state = window.use_keyed_state(
            ("desktop.sidebar.templates.state", ui::hash(&workspace)),
            app,
            |_, cx| TemplateMenuState {
                open: false,
                focus: cx.focus_handle(),
                bounds: TriggerBounds::default(),
            },
        );
        let open = state.read(app).open;
        let focus = state.read(app).focus.clone();
        let bounds = state.read(app).bounds.clone();
        let toggle = state.clone();

        let mut row = nav_row(
            "desktop.sidebar.templates",
            icons::TEMPLATE.svg.as_bytes(),
            copy.template,
            open,
            palette,
        )
        .snapshot("desktop.sidebar.templates", Some("desktop.sidebar.scroll"))
        .snapshot_text(copy.template)
        .relative()
        .child(measure_trigger(bounds.clone()))
        .on_click(move |_, window, app| {
            toggle.update(app, |menu, cx| {
                menu.open = !menu.open;
                if menu.open {
                    window.focus(&menu.focus, cx);
                }
                cx.notify();
            });
        });
        let Some(anchor) = bounds.get().filter(|_| open) else {
            return row;
        };

        let templates = self.shell.read(app).state.store.template_docs();
        let row_count = templates.len().max(1);
        let menu_height = (14.0
            + 28.0 * row_count as f32
            + 2.0 * (row_count - 1) as f32
            + if writable { 41.0 } else { 0.0 })
        .min(300.0);
        let origin = point(
            anchor.right() + px(16.0),
            anchor.bottom() + px(4.0 - menu_height),
        );
        let mut panel = div()
            .id("desktop.sidebar.template_menu")
            .snapshot("desktop.sidebar.template_menu", Some("desktop.sidebar"))
            .w(px(280.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .p(px(6.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_elevated);
        panel.style().max_size.height = Some(px(300.0).into());
        panel.style().overflow.y = Some(ui::Overflow::Scroll);
        if templates.is_empty() {
            panel = panel.child(
                div()
                    .px(px(8.0))
                    .py(px(6.0))
                    .text_size(px(12.0))
                    .text_color(palette.text_muted)
                    .child(labels.no_templates),
            );
        }
        for template in templates {
            let id = template.id.clone();
            let title: SharedString = if template.title.trim().is_empty() {
                copy.untitled.into()
            } else {
                template.title.clone().into()
            };
            let shell = self.shell.downgrade();
            let workspace = workspace.clone();
            let state = state.clone();
            panel = panel.child(
                template_row(
                    ("sidebar-template", ui::hash(&id)).into(),
                    ui::snap_id!("desktop.sidebar.template.{id}"),
                    title,
                    palette,
                )
                .on_click(move |_, window, app| {
                    close(&state, app);
                    let _ = shell.update(app, |view, cx| {
                        if view.state.store.active_workspace().id == workspace
                            && view.state.store.doc_is_template(&id)
                            && view.state.is_openable_doc(&id)
                        {
                            open_sidebar_route(
                                view,
                                &DesktopRoute::Doc(id.clone()),
                                RowOpenMode::ActiveView,
                                window,
                                cx,
                            );
                        }
                    });
                }),
            );
        }
        if writable {
            let shell = self.shell.downgrade();
            let state = state.clone();
            panel = panel
                .child(
                    div()
                        .h(px(1.0))
                        .flex_shrink(0.0)
                        .my(px(4.0))
                        .bg(palette.border),
                )
                .child(
                    template_row(
                        "sidebar-new-template".into(),
                        ui::snap_id!("desktop.sidebar.template.new"),
                        labels.new_template.into(),
                        palette,
                    )
                    .on_click(move |_, window, app| {
                        close(&state, app);
                        let _ = shell.update(app, |view, cx| {
                            if view.state.store.active_workspace().id == workspace
                                && !view.is_workspace_readonly()
                            {
                                create_template(view, cx);
                                close_drawer(&mut view.state.sidebar, window);
                            }
                        });
                    }),
                );
        }
        let escape = state.clone();
        row = row.child(
            AnchoredOverlay::at_point(
                origin,
                menu_panel(panel, focus, move |_, app| close(&escape, app)),
            )
            .on_dismiss(move |window, app| {
                if !bounds
                    .get()
                    .is_some_and(|anchor| anchor.contains(&window.mouse_position()))
                {
                    close(&state, app);
                }
            }),
        );
        row
    }
}

fn close(state: &Entity<TemplateMenuState>, app: &mut App) {
    state.update(app, |menu, cx| {
        menu.open = false;
        cx.notify();
    });
}
