use std::rc::Rc;

use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Pixels, Point, Render, StatefulInteractiveElement, Styled, Window,
    div, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::{DesktopDocStore, ExplorerIconData, ExplorerIconKind, matching_explorer_emoji},
    i18n::{page_header, shell_menu},
    motion::anchored_overlay::AnchoredOverlay,
    widgets::{
        single_line_ime,
        single_line_input::{
            LineStyle, SingleLineCore, SingleLineHost, SingleLineInput, consume_key,
        },
    },
    workbench::{DesktopShellView, page_header::emoji_font},
};

const WIDTH: f32 = 390.0;
const HEIGHT: f32 = 400.0;
const CELL: f32 = 32.0;
const COLORS: [&str; 9] = [
    "var(--affine-v2-block-callout-icon-red)",
    "var(--affine-v2-block-callout-icon-orange)",
    "var(--affine-v2-block-callout-icon-yellow)",
    "var(--affine-v2-block-callout-icon-green)",
    "var(--affine-v2-block-callout-icon-teal)",
    "var(--affine-v2-block-callout-icon-blue)",
    "var(--affine-v2-block-callout-icon-purple)",
    "var(--affine-v2-block-callout-icon-magenta)",
    "var(--affine-v2-block-callout-icon-grey)",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Emoji,
    Icons,
}

#[derive(Clone, Copy)]
enum Entry {
    Emoji(usize, &'static str),
    Icon(&'static icons::IconDef),
}

impl Entry {
    fn data(self, color: &str) -> ExplorerIconData {
        match self {
            Self::Emoji(_, emoji) => ExplorerIconData::emoji(emoji),
            Self::Icon(icon) => ExplorerIconData::AffineIcon {
                name: icon.name.trim_end_matches("Icon").to_owned(),
                color: color.to_owned(),
            },
        }
    }
}

type Pick = Rc<dyn Fn(Option<ExplorerIconData>, &mut Window, &mut App)>;
type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

pub(crate) struct IconPicker {
    field: SingleLineInput,
    focus: FocusHandle,
    tab: Tab,
    palette_open: bool,
    color: usize,
    selected: Option<usize>,
    query: String,
    scroll: f32,
    pick: Pick,
    dismiss: Dismiss,
    language: String,
    theme: ThemeMode,
    palette: DesktopPalette,
    current: Option<ExplorerIconData>,
    prefix: &'static str,
}

impl IconPicker {
    pub(crate) fn new(
        focus: FocusHandle,
        shell: &DesktopShellView,
        current: Option<ExplorerIconData>,
        palette: DesktopPalette,
        prefix: &'static str,
        (pick, dismiss): (Pick, Dismiss),
    ) -> Self {
        let language = shell.state.display_language.clone();
        Self {
            field: Self::field(page_header(&language).search_emoji),
            focus,
            tab: Tab::Emoji,
            palette_open: false,
            color: 5,
            selected: None,
            query: String::new(),
            scroll: 0.0,
            pick,
            dismiss,
            language,
            theme: shell.state.theme,
            palette,
            current,
            prefix,
        }
    }

    fn field(placeholder: &'static str) -> SingleLineInput {
        let mut field = SingleLineInput::new(String::new(), placeholder);
        field.size = px(14.0);
        field.consume_commands = true;
        field
    }

    fn switch(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tab = tab;
            let placeholder = match tab {
                Tab::Emoji => page_header(&self.language).search_emoji,
                Tab::Icons => shell_menu(&self.language).filter,
            };
            self.field = Self::field(placeholder);
            self.selected = None;
            self.query.clear();
            self.scroll = 0.0;
            self.palette_open = false;
        }
    }

    fn entries(&self, query: &str) -> Vec<Entry> {
        match self.tab {
            Tab::Emoji => matching_explorer_emoji(query)
                .map(|(index, emoji)| Entry::Emoji(index, emoji))
                .collect(),
            Tab::Icons => {
                let query = query.trim().to_ascii_lowercase();
                icons::ALL_ICONS
                    .iter()
                    .filter(|icon| {
                        icon.name
                            .trim_end_matches("Icon")
                            .to_ascii_lowercase()
                            .contains(&query)
                    })
                    .map(Entry::Icon)
                    .collect()
            }
        }
    }
}

impl SingleLineHost for IconPicker {
    fn input(&self) -> &SingleLineCore {
        &self.field.core
    }

    fn input_mut(&mut self) -> &mut SingleLineCore {
        &mut self.field.core
    }

    fn line_style(&self) -> LineStyle {
        LineStyle {
            text: self.palette.text_primary,
            muted: self.palette.text_muted,
            ..self.field.style()
        }
    }

    fn ime_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut SingleLineCore),
    ) {
        edit(&mut self.field.core);
        self.field.changed(&self.focus, window, cx);
        cx.notify();
    }
}
single_line_ime!(IconPicker);

impl Render for IconPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.field.core.display_text();
        if query != self.query {
            self.query = query;
            self.selected = None;
            self.scroll = 0.0;
        }
        let width = (f32::from(window.viewport_size().width) - 16.0).clamp(CELL + 24.0, WIDTH);
        let height = (f32::from(window.viewport_size().height) - 16.0).min(HEIGHT);
        let columns = ((width - 24.0) / CELL).floor().max(1.0) as usize;
        let entries: Rc<[Entry]> = self.entries(&self.query).into();
        let palette = self.palette;
        let theme = self.theme;
        let copy = page_header(&self.language);
        let labels = shell_menu(&self.language);
        let prefix = self.prefix;
        let color = COLORS[self.color];
        let tint = crate::playground_theme_for(theme)
            .css_color(color)
            .unwrap_or(palette.accent);
        let mut tabs = div().flex().items_center().gap(px(12.0));
        for (tab, text, id) in [
            (Tab::Emoji, copy.emoji, "emoji_tab"),
            (Tab::Icons, labels.icons, "icons_tab"),
        ] {
            let selected = tab == self.tab;
            tabs = tabs.child(
                div()
                    .id(id)
                    .snapshot(ui::snap_id!("{prefix}.{id}"), Some(prefix))
                    .snapshot_text(text)
                    .relative()
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(14.0))
                    .text_color(if selected {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    })
                    .child(text)
                    .children(selected.then(|| {
                        div()
                            .absolute()
                            .bottom(px(0.0))
                            .w_full()
                            .h(px(2.0))
                            .bg(palette.accent)
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.switch(tab);
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })),
            );
        }
        let remove = self.pick.clone();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .flex_shrink(0.0)
            .border_b(px(0.5))
            .border_color(palette.border)
            .child(tabs)
            .child(
                div()
                    .id("remove")
                    .snapshot(ui::snap_id!("{prefix}.remove"), Some(prefix))
                    .snapshot_text(labels.remove)
                    .rounded(px(4.0))
                    .px(px(6.0))
                    .py(px(3.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(14.0))
                    .text_color(palette.text_secondary)
                    .cursor_pointer()
                    .hover(move |style| style.bg(palette.bg_hover))
                    .child(labels.remove)
                    .on_click(move |_, window, app| remove(None, window, app)),
            );

        let field = self.field.present(
            palette,
            &self.focus,
            cx,
            |input| {
                div()
                    .id("search")
                    .snapshot(ui::snap_id!("{prefix}.search"), Some(prefix))
                    .h(px(32.0))
                    .flex_1()
                    .min_w_0()
                    .relative()
                    .overflow_hidden()
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.bg_canvas)
                    .flex()
                    .items_center()
                    .px(px(8.0))
                    .gap(px(6.0))
                    .child(
                        svg()
                            .data(icons::SEARCH.svg.as_bytes())
                            .size(px(16.0))
                            .flex_shrink(0.0)
                            .text_color(palette.text_secondary),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h(px(20.0))
                            .child(input.absolute().inset_0()),
                    )
            },
            |this| &mut this.field,
            false,
        );
        let mut search = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .flex_shrink(0.0)
            .child(field);
        if self.tab == Tab::Icons {
            search = search.child(
                div()
                    .id("color")
                    .snapshot(ui::snap_id!("{prefix}.color"), Some(prefix))
                    .snapshot_text(labels.choose_color)
                    .size(px(32.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(palette.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.bg_hover))
                    .child(div().size(px(14.0)).rounded(px(7.0)).bg(tint))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.palette_open = !this.palette_open;
                        cx.notify();
                    })),
            );
        }
        let swatches = self.palette_open.then(|| {
            let mut row = div()
                .id("swatches")
                .absolute()
                .right(px(12.0))
                .top(px(89.0))
                .p(px(4.0))
                .flex()
                .items_center()
                .gap(px(2.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(palette.border)
                .bg(palette.bg_elevated)
                .shadow(crate::theme_shadow(theme, "--affine-menu-shadow"))
                .occlude();
            for (index, color) in COLORS.iter().enumerate() {
                let Some(tint) = crate::playground_theme_for(theme).css_color(color) else {
                    continue;
                };
                row = row.child(
                    div()
                        .id(("swatch", index))
                        .snapshot(ui::snap_id!("{prefix}.swatch.{index}"), Some(prefix))
                        .size(px(24.0))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .bg(if index == self.color {
                            palette.bg_active
                        } else {
                            ui::transparent_black()
                        })
                        .hover(move |s| s.bg(palette.bg_hover))
                        .child(div().size(px(14.0)).rounded(px(7.0)).bg(tint))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.color = index;
                            this.palette_open = false;
                            cx.notify();
                        })),
                );
            }
            row
        });

        let height_for_results = (height - 108.0).max(0.0);
        let row_count = entries.len().div_ceil(columns);
        let max_scroll = (row_count as f32 * CELL - height_for_results).max(0.0);
        let offset = self.scroll.clamp(0.0, max_scroll);
        let visible =
            ui_kit::VirtualList::fixed(row_count, CELL).window(height_for_results, offset, CELL);
        let mut grid = div().flex().flex_col();
        let emoji_font = emoji_font();
        for (row_index, row) in entries
            .chunks(columns)
            .enumerate()
            .take(visible.visible_range.end)
            .skip(visible.visible_range.start)
        {
            let mut line = div().flex().flex_shrink(0.0).h(px(CELL));
            for (column, entry) in row.iter().copied().enumerate() {
                let (id, icon): (_, AnyElement) = match entry {
                    Entry::Emoji(index, glyph) => (
                        if prefix == "desktop.page_header.icon_picker" {
                            ui::snap_id!("desktop.page_header.icon_picker.emoji.{index}")
                        } else {
                            ui::snap_id!("{prefix}.emoji.{index}")
                        },
                        div()
                            .font(emoji_font.clone())
                            .text_size(px(22.0))
                            .text_color(palette.text_primary)
                            .child(glyph)
                            .into_any_element(),
                    ),
                    Entry::Icon(icon) => (
                        ui::snap_id!("{prefix}.icon.{}", icon.name),
                        svg()
                            .data(icon.svg.as_bytes())
                            .size(px(20.0))
                            .text_color(tint)
                            .into_any_element(),
                    ),
                };
                let data = entry.data(color);
                let selected = self.selected == Some(row_index * columns + column)
                    || self.current.as_ref() == Some(&data);
                let pick = self.pick.clone();
                line = line.child(
                    div()
                        .id(("entry", row_index * columns + column))
                        .snapshot(id, Some(prefix))
                        .size(px(CELL))
                        .flex_shrink(0.0)
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .bg(if selected {
                            palette.bg_active
                        } else {
                            ui::transparent_black()
                        })
                        .hover(move |s| s.bg(palette.bg_hover))
                        .child(icon)
                        .on_click(move |_, window, app| pick(Some(data.clone()), window, app)),
                );
            }
            grid = grid.child(line);
        }
        if entries.is_empty() {
            grid = grid.child(
                div()
                    .py(px(28.0))
                    .flex()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(palette.text_muted)
                    .child(copy.no_matching_icons),
            );
        }
        let results = div()
            .id("results")
            .snapshot(ui::snap_id!("{prefix}.results"), Some(prefix))
            .relative()
            .h(px(height_for_results))
            .overflow_hidden()
            .child(
                grid.absolute()
                    .top(px(visible.leading_spacer - offset))
                    .w_full(),
            )
            .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, _, cx| {
                let mut axis = ScrollAxis::new(this.scroll, max_scroll);
                if axis.apply(wheel_delta(event, height_for_results).1) {
                    this.scroll = axis.offset;
                    cx.notify();
                }
                cx.stop_propagation();
            }));
        let weak = cx.weak_entity();
        div()
            .id(prefix)
            .snapshot(ui::snap_id!("{prefix}"), Some("desktop.shell.root"))
            .relative()
            .w(px(width))
            .h(px(height))
            .p(px(12.0))
            .bg(palette.bg_elevated)
            .rounded(px(10.0))
            .border_1()
            .border_color(palette.border)
            .shadow(crate::theme_shadow(theme, "--affine-popover-shadow"))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .occlude()
            .capture_key_down(move |event, window, app| {
                let Ok(action) = weak.update(app, |this, cx| {
                    if this.field.core.composing() || event.keystroke.modifiers.modified() {
                        return None;
                    }
                    let key = event.keystroke.key.as_str();
                    let action = match key {
                        "escape" if this.palette_open => {
                            this.palette_open = false;
                            None
                        }
                        "escape" => Some((None, true)),
                        "enter" => entries
                            .get(this.selected.unwrap_or(0))
                            .map(|entry| (Some(entry.data(COLORS[this.color])), false)),
                        "up" | "down" | "left" | "right"
                            if !entries.is_empty()
                                && (matches!(key, "up" | "down") || this.selected.is_some()) =>
                        {
                            let last = entries.len() - 1;
                            let next = match (key, this.selected) {
                                ("up", None) => last,
                                (_, None) => 0,
                                ("up", Some(i)) => i.saturating_sub(columns),
                                ("down", Some(i)) => (i + columns).min(last),
                                ("left", Some(i)) => i.saturating_sub(1),
                                (_, Some(i)) => (i + 1).min(last),
                            };
                            this.selected = Some(next);
                            let top = (next / columns) as f32 * CELL;
                            let min = (top + CELL - height_for_results).max(0.0);
                            this.scroll = this.scroll.clamp(min, top.max(min)).min(max_scroll);
                            None
                        }
                        _ => return None,
                    };
                    consume_key(window, cx);
                    cx.notify();
                    action.map(|(value, dismiss)| {
                        (value, dismiss, this.pick.clone(), this.dismiss.clone())
                    })
                }) else {
                    return;
                };
                if let Some((value, should_dismiss, pick, dismiss)) = action {
                    if should_dismiss {
                        dismiss(window, app);
                    } else {
                        pick(value, window, app);
                    }
                }
            })
            .child(header)
            .child(search)
            .child(results)
            .children(swatches)
    }
}

pub(crate) fn anchored_picker(
    prefix: &'static str,
    position: Point<Pixels>,
    picker: Entity<IconPicker>,
    dismiss: Dismiss,
) -> AnchoredOverlay {
    AnchoredOverlay::at_point(position, div().id(prefix).child(picker).occlude())
        .on_dismiss(move |window, app| dismiss(window, app))
}

const SIDEBAR_PREFIX: &str = "desktop.sidebar.icon_picker";

#[derive(Clone, Debug)]
pub(crate) struct SidebarIconPicker {
    picker: Entity<IconPicker>,
    position: Point<Pixels>,
    workspace: String,
    kind: ExplorerIconKind,
    id: String,
}

impl SidebarIconPicker {
    pub(super) fn open(
        shell: &mut DesktopShellView,
        (kind, id): (ExplorerIconKind, &str),
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<DesktopShellView>,
    ) {
        if shell.is_workspace_readonly() || !icon_target_exists(&shell.state.store, kind, id) {
            return;
        }
        let workspace = shell.state.store.active_workspace().id.clone();
        let previous_focus = window.focused(cx);
        let previous_popup = shell.state.sidebar.popup.take();
        let weak = cx.weak_entity();
        let dismiss: Dismiss = Rc::new(move |window, app| {
            let _ = weak.update(app, |shell, cx| {
                if matches!(shell.state.sidebar.popup, Some(super::Popup::Icon(_))) {
                    shell.state.sidebar.popup = previous_popup.clone();
                    if let Some(focus) = &previous_focus {
                        window.focus(focus, cx);
                    } else {
                        window.blur(cx);
                    }
                    cx.notify();
                }
            });
        });
        let target_workspace = workspace.clone();
        let target_id = id.to_owned();
        let weak = cx.weak_entity();
        let close = dismiss.clone();
        let pick: Pick = Rc::new(move |icon, window, app| {
            let _ = weak.update(app, |shell, _| {
                if shell.state.store.active_workspace().id == target_workspace
                    && !shell.is_workspace_readonly()
                    && icon_target_exists(&shell.state.store, kind, &target_id)
                    && shell
                        .state
                        .store
                        .set_explorer_icon(kind, &target_id, icon.as_ref())
                {
                    shell.flush_persistence();
                }
            });
            close(window, app);
        });
        let focus = cx.focus_handle();
        let palette = crate::palette_for(shell.state.theme);
        let current = shell.state.store.explorer_icon(kind, id);
        let picker = cx.new(|_| {
            IconPicker::new(
                focus.clone(),
                shell,
                current,
                palette,
                SIDEBAR_PREFIX,
                (pick, dismiss),
            )
        });
        shell.state.sidebar.popup = Some(super::Popup::Icon(Self {
            picker,
            position,
            workspace,
            kind,
            id: id.to_owned(),
        }));
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(super) fn composing(&self, app: &App) -> bool {
        self.picker.read(app).field.core.composing()
    }

    pub(super) fn render(&self, store: &DesktopDocStore, app: &App) -> Option<AnchoredOverlay> {
        if store.active_workspace().id != self.workspace
            || !icon_target_exists(store, self.kind, &self.id)
        {
            return None;
        }
        let dismiss = self.picker.read(app).dismiss.clone();
        Some(anchored_picker(
            SIDEBAR_PREFIX,
            self.position,
            self.picker.clone(),
            dismiss,
        ))
    }
}

fn icon_target_exists(store: &DesktopDocStore, kind: ExplorerIconKind, id: &str) -> bool {
    match kind {
        ExplorerIconKind::Doc => store.get_doc(id).is_some_and(|doc| !doc.meta.trashed),
        ExplorerIconKind::Folder => store.views().folders.name(id).is_some(),
        ExplorerIconKind::Tag => store.views().tag(id).is_some(),
        ExplorerIconKind::Collection => store.collections.iter().any(|item| item.id == id),
    }
}

pub(super) fn rename_icon_button(
    (kind, id): (ExplorerIconKind, &str),
    store: &DesktopDocStore,
    language: &str,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement {
    let copy = page_header(language);
    let current = store.explorer_icon(kind, id);
    let id = id.to_owned();
    div()
        .id("desktop.sidebar.rename_icon")
        .snapshot(
            "desktop.sidebar.rename_icon",
            Some("desktop.sidebar.rename_menu"),
        )
        .snapshot_text(copy.add_icon)
        .size(px(30.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(move |s| s.bg(palette.bg_hover))
        .child(
            crate::workbench::page_header::doc_icon::doc_icon_or_palette(
                current.as_ref(),
                icons::SMILE_SOLID.svg.as_bytes(),
                24.0,
                18.0,
                palette,
            ),
        )
        .on_click(cx.listener(move |shell, _, window, cx| {
            let position = window.mouse_position();
            SidebarIconPicker::open(shell, (kind, &id), position, window, cx);
            cx.stop_propagation();
        }))
}
