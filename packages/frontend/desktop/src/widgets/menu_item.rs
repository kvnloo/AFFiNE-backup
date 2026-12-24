//! The menu panel, rows, and separator of `0.27.5` `ui/menu/styles.css.ts`.

use ui::{
    Div, ElementId, Hsla, InteractiveElement, Length, ParentElement, SharedString, Stateful,
    Styled, Svg, div, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use crate::{DesktopFlexExt as _, DesktopPalette};

/// The narrowest panel.
pub(crate) const MENU_MIN_WIDTH: f32 = 180.0;
/// The height of a row: a 22 px line with 4 px padding.
pub(crate) const MENU_ROW_HEIGHT: f32 = 30.0;
/// The space between two children of a menu.
pub(crate) const MENU_GAP: f32 = 4.0;
/// The padding of the panel.
pub(crate) const MENU_PADDING: f32 = 8.0;
/// The height of a separator, without the gaps around it.
pub(crate) const MENU_SEPARATOR_HEIGHT: f32 = 8.0;

/// The width and the height of a row icon.
pub(crate) const MENU_ICON_SIZE: f32 = 20.0;
const ROW_GROUP: &str = "menu-row";

/// The colors of a menu row and its reaction to the pointer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuRowKind {
    Normal,
    /// The icon has the brand color, as a selected or a favorite item shows.
    Accent,
    /// The row turns red under the pointer.
    Danger,
    Disabled,
}

impl MenuRowKind {
    /// `self`, or `Disabled` for a row that takes no action.
    pub(crate) fn enabled(self, enabled: bool) -> Self {
        if enabled { self } else { Self::Disabled }
    }

    /// The icon at the start of a row.
    pub(crate) fn icon(self, icon: &'static [u8], palette: DesktopPalette) -> Svg {
        let color = match self {
            Self::Normal | Self::Danger => palette.icon_primary,
            Self::Accent => palette.accent,
            Self::Disabled => palette.icon_disable,
        };
        let danger = self == Self::Danger;
        menu_row_icon(icon, MENU_ICON_SIZE, color, ROW_GROUP, danger, palette)
    }
}

/// Applies group registration and danger or neutral hover styling to an enabled row.
pub(crate) fn apply_menu_row_hover(
    row: Stateful<Div>,
    group: impl Into<SharedString>,
    enabled: bool,
    danger: bool,
    palette: DesktopPalette,
) -> Stateful<Div> {
    if !enabled {
        return row;
    }
    let row = if danger { row.group(group) } else { row };
    row.hover(move |style| {
        if danger {
            style.bg(palette.danger_soft).text_color(palette.danger)
        } else {
            style.bg(palette.hover_color)
        }
    })
}

/// Renders a menu row SVG icon with optional group-hover danger tinting.
pub(crate) fn menu_row_icon(
    svg_bytes: &'static [u8],
    size_px: f32,
    rest_color: Hsla,
    group: impl Into<SharedString>,
    danger_hover: bool,
    palette: DesktopPalette,
) -> Svg {
    let icon = svg()
        .data(svg_bytes)
        .size(px(size_px))
        .flex_shrink(0.0)
        .text_color(rest_color);
    if danger_hover {
        icon.group_hover(group, move |style| style.text_color(palette.danger))
    } else {
        icon
    }
}

/// The box of the `0.27.5` `MenuItem`, for a row with content of its own.
pub(crate) fn menu_row_box(
    id: impl Into<ElementId>,
    kind: MenuRowKind,
    palette: DesktopPalette,
) -> Stateful<Div> {
    let enabled = kind != MenuRowKind::Disabled;
    let row = div()
        .id(id)
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .h(px(MENU_ROW_HEIGHT))
        .px(px(4.0))
        .gap(px(8.0))
        .rounded(px(4.0))
        .text_size(px(14.0))
        .text_color(if enabled {
            palette.text_primary
        } else {
            palette.text_secondary
        })
        .cursor(if enabled {
            ui::CursorStyle::PointingHand
        } else {
            ui::CursorStyle::Arrow
        });
    apply_menu_row_hover(
        row,
        ROW_GROUP,
        enabled,
        kind == MenuRowKind::Danger,
        palette,
    )
}

/// The `0.27.5` `MenuItem`: a row with an optional icon and its label.
pub(crate) fn menu_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Option<&'static [u8]>,
    kind: MenuRowKind,
    palette: DesktopPalette,
) -> Stateful<Div> {
    menu_row_box(id, kind, palette)
        .children(icon.map(|icon| kind.icon(icon, palette)))
        .child(menu_label(label))
}

/// The check mark at the end of a selected row.
pub(crate) fn menu_check(palette: DesktopPalette) -> Svg {
    menu_suffix_icon(icons::DONE.svg.as_bytes(), palette.accent)
}

/// The arrow at the end of a row that opens a submenu.
pub(crate) fn menu_submenu_arrow(palette: DesktopPalette) -> Svg {
    menu_suffix_icon(
        icons::ARROW_RIGHT_SMALL.svg.as_bytes(),
        palette.icon_primary,
    )
    .mirror_in_rtl(true)
}

fn menu_suffix_icon(icon: &'static [u8], color: Hsla) -> Svg {
    svg()
        .data(icon)
        .size(px(MENU_ICON_SIZE))
        .flex_shrink(0.0)
        .text_color(color)
}

/// The label of a menu row on one line. Its flex basis is its text width, so a menu that sizes to
/// its content widens for a long label; `flex_1` would set the basis to zero and keep the menu at
/// its minimum width. A narrower menu cuts the label with an ellipsis.
pub(crate) fn menu_label(label: impl Into<SharedString>) -> Div {
    div()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(Length::Auto)
        .min_w_0()
        .truncate()
        .child(label.into())
}

/// The floating panel of a menu without padding, for a menu with a layout of its own.
pub(crate) fn menu_surface_base(id: impl Into<ElementId>, theme: ThemeMode) -> Stateful<Div> {
    let tokens = crate::theme_tokens_for(theme);
    div()
        .id(id)
        .occlude()
        .flex()
        .flex_col()
        .rounded(px(8.0))
        .bg(crate::theme_color(
            tokens,
            "--affine-v2-layer-background-overlayPanel",
            tokens.background_overlay_panel,
        ))
        .shadow(crate::theme_shadow(theme, "--affine-menu-shadow"))
}

/// The `0.27.5` `menuContent`: the panel of a menu of [`menu_row`]s.
pub(crate) fn menu_surface(
    id: impl Into<ElementId>,
    theme: ThemeMode,
    palette: DesktopPalette,
) -> Stateful<Div> {
    menu_surface_base(id, theme)
        .min_w(px(MENU_MIN_WIDTH))
        .p(px(MENU_PADDING))
        .gap(px(MENU_GAP))
        .text_size(px(14.0))
        .line_height(px(22.0))
        .text_color(palette.text_primary)
}

/// The `0.27.5` `MenuSeparator`: an 8 px tall space with a hairline in its middle.
pub(crate) fn menu_divider(palette: DesktopPalette) -> Div {
    div()
        .h(px(MENU_SEPARATOR_HEIGHT))
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .child(ui_kit::hairline_h(palette.border))
}

#[cfg(test)]
mod tests {
    use ui::{
        AppContext as _, Application, ApplicationHandle, Context, HeadlessPlatform, HeadlessWindow,
        IntoElement, MouseMoveEvent, PlatformInput, Render, SnapshotRect, Window, WindowHandle,
        WindowOptions, point,
    };

    use super::*;
    use crate::{palette_for, register_desktop_fonts};

    const ROWS: [(&str, MenuRowKind); 4] = [
        ("normal", MenuRowKind::Normal),
        ("accent", MenuRowKind::Accent),
        ("danger", MenuRowKind::Danger),
        ("disabled", MenuRowKind::Disabled),
    ];

    /// A menu with a row of each kind, a separator, and a last row.
    struct Menu(ThemeMode);

    impl Render for Menu {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let palette = palette_for(self.0);
            let row = |id: &'static str, kind| {
                menu_row(id, "Row", Some(icons::DELETE.svg.as_bytes()), kind, palette)
                    .snapshot(ui::snap_id!("{id}"), None)
            };
            div().flex().items_start().p(px(20.0)).child(
                menu_surface("menu", self.0, palette)
                    .snapshot(ui::snap_id!("menu"), None)
                    .children(ROWS.map(|(id, kind)| row(id, kind)))
                    .child(
                        menu_divider(palette)
                            .id("separator")
                            .snapshot(ui::snap_id!("separator"), None),
                    )
                    .child(row("last", MenuRowKind::Danger.enabled(false))),
            )
        }
    }

    struct MenuWindow {
        app: ApplicationHandle,
        handle: WindowHandle<Menu>,
        window: HeadlessWindow,
        palette: DesktopPalette,
    }

    impl MenuWindow {
        fn open(theme: ThemeMode) -> Self {
            let platform = HeadlessPlatform::new(400, 400, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| Menu(theme)))
                    .expect("window")
            });
            let window = platform.windows().remove(0);
            window.request_frame();
            Self {
                app,
                handle,
                window,
                palette: palette_for(theme),
            }
        }

        fn read<T>(&self, f: impl FnOnce(&Window) -> T) -> T {
            self.app.update(|app| {
                self.handle
                    .update(app, |_, window, _| f(window))
                    .expect("menu")
            })
        }

        fn bounds(&self, id: &str) -> SnapshotRect {
            self.read(|window| window.frame_snapshot().elements[id].bounds)
        }

        /// The colors of the icon and the label of a row, and its background.
        fn paint(&self, id: &str) -> (Hsla, Hsla, Option<Hsla>) {
            let row = self.bounds(id);
            self.read(|window| {
                let scene = window.rendered_scene();
                let inside = |y: f32| y > row.y && y < row.bottom();
                let mut sprites = scene
                    .monochrome_sprites
                    .iter()
                    .filter(|sprite| inside(sprite.bounds.center().y.0))
                    .collect::<Vec<_>>();
                sprites.sort_by(|a, b| a.bounds.origin.x.0.total_cmp(&b.bounds.origin.x.0));
                let label = sprites[1].color;
                assert!(sprites[1..].iter().all(|glyph| glyph.color == label));
                let background = [self.palette.hover_color, self.palette.danger_soft]
                    .into_iter()
                    .find(|color| {
                        scene.quads.iter().any(|quad| {
                            inside(quad.bounds.center().y.0) && quad.background == (*color).into()
                        })
                    });
                (sprites[0].color, label, background)
            })
        }

        fn point_at(&self, id: &str) {
            let row = self.bounds(id);
            self.window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(row.x + row.width / 2.0), px(row.center_y())),
                    ..Default::default()
                }));
            self.window.request_frame();
        }
    }

    #[test]
    fn menu_panel_rows_and_separator_take_the_0_27_5_sizes() {
        let menu = MenuWindow::open(ThemeMode::Light);
        let panel = menu.bounds("menu");
        // Five rows, one separator, and five gaps inside the padding.
        assert_eq!((panel.width, panel.height), (180.0, 194.0));
        for (id, top, height) in [
            ("normal", 8.0, 30.0),
            ("accent", 42.0, 30.0),
            ("danger", 76.0, 30.0),
            ("disabled", 110.0, 30.0),
            ("separator", 144.0, 8.0),
            ("last", 156.0, 30.0),
        ] {
            let child = menu.bounds(id);
            assert_eq!(
                (child.x - panel.x, child.y - panel.y),
                (8.0, top),
                "{id}: {child:?}"
            );
            assert_eq!((child.width, child.height), (164.0, height), "{id}");
        }
    }

    #[test]
    fn menu_rows_color_their_icon_label_and_background_by_kind_and_pointer() {
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let palette = palette_for(theme);
            let menu = MenuWindow::open(theme);
            let (icon, text) = (palette.icon_primary, palette.text_primary);
            let disabled = (palette.icon_disable, palette.text_secondary, None);
            let hover = Some(palette.hover_color);
            let red = (palette.danger, palette.danger, Some(palette.danger_soft));
            for (id, rest, pointed) in [
                ("normal", (icon, text, None), (icon, text, hover)),
                (
                    "accent",
                    (palette.accent, text, None),
                    (palette.accent, text, hover),
                ),
                ("danger", (icon, text, None), red),
                ("disabled", disabled, disabled),
                // A danger row that takes no action.
                ("last", disabled, disabled),
            ] {
                assert_eq!(menu.paint(id), rest, "{theme:?} {id} at rest");
                menu.point_at(id);
                assert_eq!(menu.paint(id), pointed, "{theme:?} {id} under the pointer");
            }
        }
    }
}
