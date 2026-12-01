//! `ExplorerDisplayMenuButton` popover: Grouping, Ordering, Display Properties, List/Card view
//! options (`Icon` / `Body`), and Quick actions flyout submenus, with viewport clamping
//! and wheel + keyboard (`Tab`/`↑`/`↓`/`→`/`←`/`Enter`/`Space`/`Esc`) navigation.

use std::{cell::Cell, ops::Range, rc::Rc};

use affine_i18n::Key;
use affine_store::workspace_db::DocCustomPropertyInfoRow;
use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    App, Bounds, Div, Entity, FocusHandle, InteractiveElement, ParentElement, Pixels, SharedString,
    Stateful, Styled, Window, canvas, div, px,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{
    Controls,
    display_sections::{
        SUBMENU_ROOT, StopSlot, menu_divider, order_direction_icon, property_pill,
        render_grouping_list, render_ordering_list, render_quick_actions_list, section_label,
        submenu_trigger, supported_custom_property_defs, view_toggle,
    },
    popup_anchor::TriggerBounds,
};
use crate::{
    DesktopPalette,
    doc_store::{
        DisplayPreference, ExplorerGroupBy, ExplorerOrder, ExplorerRouteScope, ExplorerViewMode,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DisplaySubmenu {
    Grouping,
    Ordering,
    QuickActions,
}

#[derive(Default)]
struct MenuScrollState {
    offset: f32,
    max: Rc<Cell<f32>>,
    viewport: Rc<Cell<Bounds<Pixels>>>,
    focused: Rc<Cell<Option<FocusHandle>>>,
    stops: Vec<StopSlot>,
    focus_first: bool,
}

impl MenuScrollState {
    fn reset(&mut self, focus_first: bool) {
        self.offset = 0.0;
        self.focused.set(None);
        self.focus_first = focus_first;
    }

    fn ensure_stops(&mut self, visible: Range<usize>, app: &mut App) -> Vec<StopSlot> {
        while self.stops.len() < visible.end {
            self.stops
                .push((app.focus_handle(), Rc::new(Cell::new(None))));
        }
        self.stops[visible].to_vec()
    }
}

#[derive(Default)]
pub(super) struct DisplayMenuState {
    pub(super) active_submenu: Option<DisplaySubmenu>,
    pub(super) submenu_trigger_bounds: TriggerBounds,
    pub(super) submenu_bounds: TriggerBounds,
    main: MenuScrollState,
    submenu: MenuScrollState,
    submenu_scroll_for: Option<DisplaySubmenu>,
}

impl DisplayMenuState {
    pub(super) fn reset_on_open(&mut self) {
        self.active_submenu = None;
        self.submenu_trigger_bounds.set(None);
        self.submenu_bounds.set(None);
        self.submenu_scroll_for = None;
        self.main.reset(true);
        self.submenu.reset(false);
    }

    pub(super) fn set_focus_submenu_first(&mut self, focus: bool) {
        self.submenu.focus_first = focus;
    }
}

fn prepare_menu_stops(
    menu_entity: &Entity<DisplayMenuState>,
    select: fn(&mut DisplayMenuState) -> &mut MenuScrollState,
    read_select: fn(&DisplayMenuState) -> &MenuScrollState,
    visible: Range<usize>,
    window: &mut Window,
    app: &mut App,
) -> (Vec<StopSlot>, f32, Rc<Cell<f32>>, Rc<Cell<Bounds<Pixels>>>) {
    let (stops, offset, focus_first) = menu_entity.update(app, |m, cx| {
        let s = select(m);
        let focus_first = s.focus_first
            || s.stops
                .iter()
                .take(visible.start)
                .any(|(handle, _)| handle.is_focused(window));
        s.focus_first = false;
        let stops = s.ensure_stops(visible, cx);
        (stops, s.offset, focus_first)
    });
    if focus_first && let Some((first, _)) = stops.first() {
        window.focus(first, app);
    }
    let (max_cell, vp_cell, focused_cell) = {
        let s = read_select(menu_entity.read(app));
        (
            Rc::clone(&s.max),
            Rc::clone(&s.viewport),
            Rc::clone(&s.focused),
        )
    };
    let focused_stop = stops.iter().find(|(handle, _)| handle.is_focused(window));
    let prev_focus = focused_cell.replace(focused_stop.map(|(h, _)| h.clone()));
    if let Some((handle, bounds_cell)) = focused_stop
        && prev_focus.as_ref() != Some(handle)
        && let Some(item_bounds) = bounds_cell.get()
    {
        let vp = vp_cell.get();
        if vp.size.height > px(0.0) {
            let delta = if item_bounds.bottom() > vp.bottom() {
                f32::from(item_bounds.bottom() - vp.bottom()) + 4.0
            } else if item_bounds.top() < vp.top() {
                f32::from(item_bounds.top() - vp.top()) - 4.0
            } else {
                0.0
            };
            if delta != 0.0 {
                let axis = ScrollAxis::new(offset + delta, max_cell.get());
                menu_entity.update(app, |m, cx| {
                    select(m).offset = axis.offset;
                    cx.notify();
                });
            }
        }
    }
    (stops, offset, max_cell, vp_cell)
}

#[allow(clippy::too_many_arguments)]
fn build_menu_panel(
    (panel_id, snapshot): (&'static str, ui::SnapshotId),
    scroll_id: &'static str,
    width: f32,
    content: Div,
    (scroll_offset, scroll_max_cell, viewport_cell): (f32, Rc<Cell<f32>>, Rc<Cell<Bounds<Pixels>>>),
    handles: Vec<FocusHandle>,
    (palette, theme): (DesktopPalette, ThemeMode),
    menu_entity: &Entity<DisplayMenuState>,
    select: fn(&mut DisplayMenuState) -> &mut MenuScrollState,
    controls: &Controls,
    left_focus: impl Fn(DisplaySubmenu) -> FocusHandle + 'static,
) -> Stateful<Div> {
    let m_scroll = menu_entity.clone();
    let m_wheel = menu_entity.clone();
    let wheel_max = scroll_max_cell.clone();
    let scroll_viewport = div()
        .id(scroll_id)
        .min_h(px(0.0))
        .flex_shrink(1.0)
        .flex()
        .flex_col()
        .w_full()
        .overflow_hidden()
        .snapshot_scroll_range(
            ui::point(px(0.0), px(scroll_offset)),
            ui::point(px(0.0), px(scroll_max_cell.get())),
        )
        .on_scroll(move |event, _, app| {
            let (_, dy) = wheel_delta(event, 0.0);
            m_wheel.update(app, |m, cx| {
                let s = select(m);
                let mut axis = ScrollAxis::new(s.offset, wheel_max.get());
                if axis.apply(dy) {
                    s.offset = axis.offset;
                    cx.stop_propagation();
                    cx.notify();
                }
            });
        })
        .child(
            div()
                .relative()
                .top(px(-scroll_offset))
                .flex_shrink(0.0)
                .w_full()
                .child(content)
                .child(
                    canvas(
                        move |bounds, window, app| {
                            let vp = window.content_mask().bounds;
                            viewport_cell.set(vp);
                            let limit = f32::from(bounds.size.height - vp.size.height).max(0.0);
                            let moved = (scroll_max_cell.replace(limit) - limit).abs() > 0.5;
                            if scroll_offset > limit || moved {
                                let m = m_scroll.clone();
                                window.defer(app, move |_, app| {
                                    m.update(app, |state, cx| {
                                        let s = select(state);
                                        if s.offset > limit {
                                            s.offset = limit;
                                        }
                                        cx.notify();
                                    });
                                });
                            }
                        },
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                ),
        );

    let m_keys = menu_entity.clone();
    let state_close = controls.state.clone();
    let return_focus = controls.focus.clone();
    div()
        .id(panel_id)
        .snapshot(snapshot, Some(ui::snap_id!("desktop.workbench")))
        .occlude()
        .flex()
        .flex_col()
        .w(px(width))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .text_color(palette.text_primary)
        .shadow(crate::theme_shadow(theme, "--affine-menu-shadow"))
        .on_key_down(move |event, window, app| {
            let key = event.keystroke.key.as_str();
            if key == "escape" {
                m_keys.update(app, |m, _| {
                    m.active_submenu = None;
                    m.set_focus_submenu_first(false);
                });
                state_close.update(app, |s, cx| {
                    s.popup = None;
                    cx.notify();
                });
                window.focus(&return_focus, app);
                window.prevent_default();
                app.stop_propagation();
                return;
            }
            if key == "left"
                && let Some(open_kind) = m_keys.read(app).active_submenu
            {
                m_keys.update(app, |m, cx| {
                    m.active_submenu = None;
                    m.set_focus_submenu_first(false);
                    cx.notify();
                });
                let focus_target = left_focus(open_kind);
                window.focus(&focus_target, app);
                window.prevent_default();
                app.stop_propagation();
                return;
            }
            let dir = match key {
                "down" => Some(1_isize),
                "up" => Some(-1_isize),
                "tab" if event.keystroke.modifiers.shift => Some(-1_isize),
                "tab" => Some(1_isize),
                _ => None,
            };
            if let Some(dir) = dir
                && !handles.is_empty()
            {
                let cur = handles.iter().position(|h| h.is_focused(window));
                let next_idx = match cur {
                    Some(i) => (i as isize + dir).rem_euclid(handles.len() as isize) as usize,
                    None if dir > 0 => 0,
                    None => handles.len() - 1,
                };
                window.focus(&handles[next_idx], app);
                m_keys.update(app, |_, cx| cx.notify());
                window.prevent_default();
                app.stop_propagation();
            }
        })
        .child(scroll_viewport)
}

pub(super) fn render_display_menu(
    controls: &Controls,
    (scope, view_picker): (ExplorerRouteScope, bool),
    (palette, theme, writable, can_split): (DesktopPalette, ThemeMode, bool, bool),
    custom_defs: &[DocCustomPropertyInfoRow],
    menu_entity: &Entity<DisplayMenuState>,
    window: &mut Window,
    app: &mut App,
) -> (Stateful<Div>, Option<Stateful<Div>>) {
    let vp_w: f32 = window.viewport_size().width.into();
    let menu_w = (vp_w - 16.0).clamp(220.0, 288.0);
    let (view, prefs) = controls.read_prefs(scope, app);
    let (active_submenu, trigger_out) = {
        let m = menu_entity.read(app);
        m.submenu_trigger_bounds.set(None);
        (m.active_submenu, m.submenu_trigger_bounds.clone())
    };
    let language = &controls.shell.read(app).state.display_language;
    let locale = Locale::parse(language);

    // Matches JS 0.27.5 `SystemPropertyTypes` order (entries with `showInDocList`).
    let system_properties = [
        (
            "system:tags",
            Key::ShellWorkbenchTags.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:tags"),
        ),
        (
            "system:createdBy",
            Key::SettingsWorkspacePropertyKindsCreatedBy.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:createdBy"),
        ),
        (
            "system:updatedBy",
            Key::SettingsWorkspacePropertyKindsLastEditedBy.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:updatedBy"),
        ),
        (
            "system:updatedAt",
            Key::ShellWorkbenchUpdated.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:updatedAt"),
        ),
        (
            "system:createdAt",
            Key::ShellWorkbenchCreated.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:createdAt"),
        ),
        (
            "system:edgelessTheme",
            Key::SettingsWorkspacePropertyKindsEdgelessTheme.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:edgelessTheme"),
        ),
        (
            "system:pageWidth",
            Key::ShellWorkbenchPageWidth.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:pageWidth"),
        ),
        (
            "system:template",
            Key::SettingsWorkspacePropertyKindsTemplate.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:template"),
        ),
    ];
    // Matches JS 0.27.5 `DisplayProperties` second group (`!p.systemProperty`): built-in workspace
    // properties outside `SystemPropertyTypes` (`docPrimaryMode`, `journal`) followed by custom defs.
    let workspace_builtin_properties = [
        (
            "system:docPrimaryMode",
            Key::ShellWorkbenchDocMode.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:docPrimaryMode"),
        ),
        (
            "system:journal",
            Key::ShellLabelsJournal.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:journal"),
        ),
    ];
    // Reserve three handles for the view buttons when the toolbar takes them.
    // The rest of the menu keeps the same keyboard targets across the resize.
    const VIEW_STOP_COUNT: usize = 3;
    let first_stop = if view_picker { 0 } else { VIEW_STOP_COUNT };
    let stop_count = VIEW_STOP_COUNT
        + 3
        + system_properties.len()
        + workspace_builtin_properties.len()
        + custom_defs.len()
        + if view == ExplorerViewMode::List { 2 } else { 1 };
    let (stops, scroll_offset, scroll_max_cell, viewport_cell) = prepare_menu_stops(
        menu_entity,
        |m| &mut m.main,
        |m| &m.main,
        first_stop..stop_count,
        window,
        app,
    );

    let mut stop_cursor = 0usize;
    let mut next_stop = || -> StopSlot {
        let pair = stops[stop_cursor].clone();
        stop_cursor += 1;
        pair
    };

    let mut content = div().flex().flex_col().gap(px(2.0)).p(px(6.0)).w_full();
    if view_picker {
        content = content
            .child(section_label(
                Key::ShellWorkbenchDisplayView.t(locale),
                palette,
            ))
            .child(view_toggle(
                controls,
                4.0,
                palette,
                app,
                Some([next_stop(), next_stop(), next_stop()]),
            ))
            .child(menu_divider(palette));
    }
    let group_label = prefs
        .group_by
        .as_ref()
        .map_or_else(String::new, |g| match g {
            ExplorerGroupBy::CreatedAt => Key::ShellWorkbenchCreated.t(locale).to_owned(),
            ExplorerGroupBy::UpdatedAt => Key::ShellWorkbenchUpdated.t(locale).to_owned(),
            ExplorerGroupBy::CreatedBy => Key::SettingsWorkspacePropertyKindsCreatedBy
                .t(locale)
                .to_owned(),
            ExplorerGroupBy::UpdatedBy => Key::SettingsWorkspacePropertyKindsLastEditedBy
                .t(locale)
                .to_owned(),
            ExplorerGroupBy::Tags => Key::ShellWorkbenchTags.t(locale).to_owned(),
            ExplorerGroupBy::Favourites => Key::ShellWorkbenchFavorites.t(locale).to_owned(),
            ExplorerGroupBy::DocPrimaryMode => Key::ShellWorkbenchDocMode.t(locale).to_owned(),
            ExplorerGroupBy::EdgelessTheme => Key::SettingsWorkspacePropertyKindsEdgelessTheme
                .t(locale)
                .to_owned(),
            ExplorerGroupBy::PageWidth => Key::ShellWorkbenchPageWidth.t(locale).to_owned(),
            ExplorerGroupBy::Template => Key::SettingsWorkspacePropertyKindsTemplate
                .t(locale)
                .to_owned(),
            ExplorerGroupBy::Journal => Key::ShellLabelsJournal.t(locale).to_owned(),
            ExplorerGroupBy::Property(_) => g.label(custom_defs),
        });
    let grouping_stop = next_stop();
    let grouping_focus = grouping_stop.0.clone();
    let grouping_open = active_submenu == Some(DisplaySubmenu::Grouping);
    content = content.child(submenu_trigger(
        (
            "desktop.explorer.display.grouping",
            ui::snap_id!("desktop.explorer.display.grouping"),
        ),
        Key::ShellWorkbenchGrouping.t(locale),
        (&group_label, None),
        DisplaySubmenu::Grouping,
        grouping_open,
        palette,
        grouping_stop,
        grouping_open.then(|| trigger_out.clone()),
        menu_entity,
    ));

    let order_label = match &prefs.order {
        ExplorerOrder::Updated => Key::ShellWorkbenchUpdated.t(locale).to_owned(),
        ExplorerOrder::Created => Key::ShellWorkbenchCreated.t(locale).to_owned(),
        ExplorerOrder::Title => Key::ShellWorkbenchTitle.t(locale).to_owned(),
        ExplorerOrder::Tags => Key::ShellWorkbenchTags.t(locale).to_owned(),
        ExplorerOrder::CreatedBy => Key::SettingsWorkspacePropertyKindsCreatedBy
            .t(locale)
            .to_owned(),
        ExplorerOrder::UpdatedBy => Key::SettingsWorkspacePropertyKindsLastEditedBy
            .t(locale)
            .to_owned(),
        ExplorerOrder::EdgelessTheme => Key::SettingsWorkspacePropertyKindsEdgelessTheme
            .t(locale)
            .to_owned(),
        ExplorerOrder::PageWidth => Key::ShellWorkbenchPageWidth.t(locale).to_owned(),
        ExplorerOrder::Template => Key::SettingsWorkspacePropertyKindsTemplate
            .t(locale)
            .to_owned(),
        ExplorerOrder::DocPrimaryMode => Key::ShellWorkbenchDocMode.t(locale).to_owned(),
        ExplorerOrder::Journal => Key::ShellLabelsJournal.t(locale).to_owned(),
        ExplorerOrder::Property(id) => custom_defs
            .iter()
            .find(|def| &def.id == id)
            .and_then(|def| def.name.as_deref())
            .filter(|name| !name.is_empty())
            .unwrap_or(Key::ShellWorkbenchProperty.t(locale))
            .to_owned(),
    };
    let ordering_stop = next_stop();
    let ordering_focus = ordering_stop.0.clone();
    let ordering_open = active_submenu == Some(DisplaySubmenu::Ordering);
    content = content.child(submenu_trigger(
        (
            "desktop.explorer.display.ordering",
            ui::snap_id!("desktop.explorer.display.ordering"),
        ),
        Key::ShellLabelsOrdering.t(locale),
        (&order_label, Some(order_direction_icon(prefs.ascending))),
        DisplaySubmenu::Ordering,
        ordering_open,
        palette,
        ordering_stop,
        ordering_open.then(|| trigger_out.clone()),
        menu_entity,
    ));

    content = content.child(menu_divider(palette)).child(section_label(
        Key::ShellWorkbenchDisplayProperties.t(locale),
        palette,
    ));
    let mut prop_wrap = div()
        .flex()
        .flex_wrap()
        .gap(px(4.0))
        .px(px(6.0))
        .pb(px(4.0));
    for (index, (key, label, snapshot)) in system_properties.into_iter().enumerate() {
        let active = prefs.has_property(key);
        let controls = controls.clone();
        prop_wrap = prop_wrap.child(property_pill(
            (("explorer_display_prop", index).into(), snapshot),
            label.into(),
            active,
            (palette, theme),
            next_stop(),
            menu_entity,
            move |_, app| {
                controls.update_display_prefs(scope, app, move |p| p.toggle_property(key));
            },
        ));
    }
    content = content.child(prop_wrap);
    let mut workspace_wrap = div()
        .flex()
        .flex_wrap()
        .gap(px(4.0))
        .px(px(6.0))
        .pt(px(2.0))
        .pb(px(4.0));
    for (index, (key, label, snapshot)) in workspace_builtin_properties.into_iter().enumerate() {
        let active = prefs.has_property(key);
        let controls = controls.clone();
        workspace_wrap = workspace_wrap.child(property_pill(
            (("explorer_display_ws_prop", index).into(), snapshot),
            label.into(),
            active,
            (palette, theme),
            next_stop(),
            menu_entity,
            move |_, app| {
                controls.update_display_prefs(scope, app, move |p| p.toggle_property(key));
            },
        ));
    }
    for def in custom_defs {
        let label = def
            .name
            .as_deref()
            .filter(|n| !n.is_empty())
            .map(SharedString::from)
            .unwrap_or_else(|| Key::ShellWorkbenchProperty.t(locale).into());
        let active = prefs.has_custom_property(&def.id);
        let id = SharedString::from(def.id.as_str());
        let controls = controls.clone();
        workspace_wrap = workspace_wrap.child(property_pill(
            (
                ("explorer_display_custom", ui::hash(&id)).into(),
                ui::snap_id!("desktop.explorer.display.prop.property:{id}"),
            ),
            label,
            active,
            (palette, theme),
            next_stop(),
            menu_entity,
            move |_, app| {
                controls.update_display_prefs(scope, app, |p| p.toggle_custom_property(&id));
            },
        ));
    }
    content = content.child(workspace_wrap);

    content = content.child(menu_divider(palette));
    let view_label = if view == ExplorerViewMode::List {
        Key::ShellLabelsListViewOptions.t(locale)
    } else {
        Key::ShellLabelsCardViewOptions.t(locale)
    };
    let mut view_wrap = div()
        .flex()
        .flex_wrap()
        .gap(px(4.0))
        .px(px(6.0))
        .pb(px(4.0));
    if view == ExplorerViewMode::List {
        let controls = controls.clone();
        view_wrap = view_wrap.child(property_pill(
            (
                "explorer_display_icon".into(),
                ui::snap_id!("desktop.explorer.display.icon"),
            ),
            Key::ShellLabelsIcon.t(locale).into(),
            prefs.show_doc_icon,
            (palette, theme),
            next_stop(),
            menu_entity,
            move |_, app| {
                controls.update_display_prefs(scope, app, |p| p.show_doc_icon = !p.show_doc_icon);
            },
        ));
    }
    {
        let controls = controls.clone();
        view_wrap = view_wrap.child(property_pill(
            (
                "explorer_display_body".into(),
                ui::snap_id!("desktop.explorer.display.body"),
            ),
            Key::ShellWorkbenchBody.t(locale).into(),
            prefs.show_doc_preview,
            (palette, theme),
            next_stop(),
            menu_entity,
            move |_, app| {
                controls.update_display_prefs(scope, app, |p| {
                    p.show_doc_preview = !p.show_doc_preview;
                });
            },
        ));
    }
    content = content
        .child(section_label(view_label, palette))
        .child(view_wrap)
        .child(menu_divider(palette));
    let qa_stop = next_stop();
    let qa_focus = qa_stop.0.clone();
    let quick_open = active_submenu == Some(DisplaySubmenu::QuickActions);
    content = content.child(submenu_trigger(
        (
            "desktop.explorer.display.quick_actions",
            ui::snap_id!("desktop.explorer.display.quick_actions"),
        ),
        Key::ShellLabelsQuickActions.t(locale),
        ("", None),
        DisplaySubmenu::QuickActions,
        quick_open,
        palette,
        qa_stop,
        quick_open.then_some(trigger_out),
        menu_entity,
    ));

    let handles: Vec<FocusHandle> = stops
        .into_iter()
        .take(stop_cursor)
        .map(|(h, _)| h)
        .collect();
    let submenu = active_submenu.map(|kind| {
        let parent_focus = match kind {
            DisplaySubmenu::Grouping => grouping_focus.clone(),
            DisplaySubmenu::Ordering => ordering_focus.clone(),
            DisplaySubmenu::QuickActions => qa_focus.clone(),
        };
        render_submenu_panel(
            kind,
            &prefs,
            custom_defs,
            scope,
            controls,
            (palette, theme, writable, can_split),
            locale,
            menu_entity,
            parent_focus,
            window,
            app,
        )
    });
    let parent_menu = build_menu_panel(
        (
            "desktop.explorer.menu",
            ui::snap_id!("desktop.explorer.menu"),
        ),
        "desktop.explorer.display.scroll",
        menu_w,
        content,
        (scroll_offset, scroll_max_cell, viewport_cell),
        handles,
        (palette, theme),
        menu_entity,
        |m| &mut m.main,
        controls,
        move |kind| match kind {
            DisplaySubmenu::Grouping => grouping_focus.clone(),
            DisplaySubmenu::Ordering => ordering_focus.clone(),
            DisplaySubmenu::QuickActions => qa_focus.clone(),
        },
    );
    (parent_menu, submenu)
}

#[allow(clippy::too_many_arguments)]
fn render_submenu_panel(
    kind: DisplaySubmenu,
    prefs: &DisplayPreference,
    custom_defs: &[DocCustomPropertyInfoRow],
    scope: ExplorerRouteScope,
    controls: &Controls,
    (palette, theme, writable, can_split): (DesktopPalette, ThemeMode, bool, bool),
    locale: Locale,
    menu_entity: &Entity<DisplayMenuState>,
    parent_trigger_focus: FocusHandle,
    window: &mut Window,
    app: &mut App,
) -> Stateful<Div> {
    let vp_w: f32 = window.viewport_size().width.into();
    let submenu_w = (vp_w - 16.0).clamp(180.0, 220.0);
    let custom_count = supported_custom_property_defs(custom_defs).len();
    let stop_count = match kind {
        DisplaySubmenu::Grouping => 12 + custom_count,
        DisplaySubmenu::Ordering => 11 + custom_count,
        DisplaySubmenu::QuickActions => 2 + usize::from(can_split) + 2 * usize::from(writable),
    };
    let vp_h: f32 = window.viewport_size().height.into();
    let est_h = stop_count as f32 * 30.0
        + 12.0
        + if kind == DisplaySubmenu::Grouping {
            9.0
        } else {
            0.0
        };
    let est_max = (est_h - (vp_h - 16.0).max(0.0)).max(0.0);
    menu_entity.update(app, |m, _| {
        if m.submenu_scroll_for != Some(kind) {
            m.submenu_scroll_for = Some(kind);
            m.submenu.offset = 0.0;
            m.submenu.max.set(est_max);
            m.submenu.focused.set(None);
        }
    });
    let (stops, scroll_offset, scroll_max_cell, viewport_cell) = prepare_menu_stops(
        menu_entity,
        |m| &mut m.submenu,
        |m| &m.submenu,
        0..stop_count,
        window,
        app,
    );
    let mut cursor = 0usize;
    let mut next_stop = || -> StopSlot {
        let pair = stops[cursor].clone();
        cursor += 1;
        pair
    };
    let list = match kind {
        DisplaySubmenu::Grouping => render_grouping_list(
            prefs,
            custom_defs,
            scope,
            controls,
            locale,
            palette,
            &mut next_stop,
        ),
        DisplaySubmenu::Ordering => render_ordering_list(
            prefs,
            custom_defs,
            scope,
            controls,
            locale,
            palette,
            &mut next_stop,
        ),
        DisplaySubmenu::QuickActions => render_quick_actions_list(
            prefs,
            (writable, can_split),
            scope,
            controls,
            locale,
            palette,
            &mut next_stop,
        ),
    };
    let handles: Vec<FocusHandle> = stops.into_iter().take(cursor).map(|(h, _)| h).collect();
    build_menu_panel(
        (SUBMENU_ROOT, ui::snap_id!("{SUBMENU_ROOT}")),
        "desktop.explorer.display.submenu_scroll",
        submenu_w,
        list,
        (scroll_offset, scroll_max_cell, viewport_cell),
        handles,
        (palette, theme),
        menu_entity,
        |m| &mut m.submenu,
        controls,
        move |_| parent_trigger_focus.clone(),
    )
}

#[cfg(test)]
mod tests {
    use ui::{PlatformWindow as _, size};

    use super::*;
    use crate::{DesktopAppState, views_extra::docs_explorer::tests::ExplorerShell};

    fn open_narrow_display() -> ExplorerShell {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.open_doc_in_split("doc-arch");
        state.split.focus_pane(1);
        state.split.set_split_ratio(0.75);
        state.sidebar.open = false;
        state
            .store
            .set_workspace_frozen(Some(state.store.active_workspace().id.clone()));
        let shell = ExplorerShell::open(800, 900, state);
        shell.click("pane.1/desktop.explorer.nav.menu");
        shell.click("pane.1/desktop.explorer.menu.nav.display");
        assert!(shell.contains("pane.1/desktop.explorer.masonry"));
        shell
    }

    #[test]
    fn display_menu_keeps_keyboard_target_when_view_buttons_move_to_toolbar() {
        let shell = open_narrow_display();
        let focused = || shell.update(|_, window, cx| window.focused(cx));
        let order_row = "pane.1/desktop.explorer.display.order.title";

        for _ in 0..4 {
            shell.key("down");
        }
        let ordering = focused().expect("keyboard focus on Ordering");
        shell.key("enter");
        assert!(
            shell.contains(order_row),
            "Enter in the narrow menu opens Ordering"
        );
        shell.key("left");
        assert!(!shell.contains(order_row));
        assert_eq!(focused().as_ref(), Some(&ordering));

        shell.window.clone().resize(size(px(1920.0), px(900.0)));
        shell.window.request_frame();
        assert_eq!(focused().as_ref(), Some(&ordering));
        shell.key("enter");
        assert!(
            shell.contains(order_row),
            "Enter after widening opens Ordering"
        );
    }

    #[test]
    fn display_menu_focus_moves_from_view_button_to_grouping_after_resize() {
        let shell = open_narrow_display();
        let focused = || shell.update(|_, window, cx| window.focused(cx));
        let first_view = focused().expect("initial view button focus");
        shell.key("down");
        assert_ne!(focused().as_ref(), Some(&first_view));
        shell.key("up");
        assert_eq!(focused().as_ref(), Some(&first_view));

        shell.window.clone().resize(size(px(1920.0), px(900.0)));
        shell.window.request_frame();
        assert_ne!(focused().as_ref(), Some(&first_view));
        shell.key("enter");
        assert!(shell.contains("pane.1/desktop.explorer.display.group.createdAt"));
    }
}
