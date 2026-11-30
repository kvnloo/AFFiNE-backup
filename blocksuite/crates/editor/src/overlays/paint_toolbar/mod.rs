//! Desktop floating `FormatToolbar` painting (`overlay.format_toolbar`), including
//! `Turn into ▾` dropdown (reusing `SLASH_ITEMS`), `Highlight` 9+9 color/background palette
//! dropdown, `More (...)` dropdown, and dual-field `Text` + `Link` editor.

mod link_fields;

use blocksuite_playground_doc::read::TextAlign as BlockAlign;
use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, SharedString, Window, div,
    prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    theme::{Palette, TYPOGRAPHY},
};

use super::*;
use link_fields::{render_toolbar_link_row, render_toolbar_text_row};

impl Overlays {
    pub(super) fn render_toolbar<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let standalone_link = self
            .toolbar
            .as_ref()
            .is_some_and(|t| t.link.is_some() && t.standalone_link_block_id.is_some());
        let suppress_buttons = self.keyboard_toolbar.visible
            || scene.suppress_floating_format_buttons
            || standalone_link;
        let Some(toolbar) = self.toolbar.as_mut() else {
            return out;
        };
        toolbar.rect = None;
        toolbar.submenu_rect = None;
        if suppress_buttons && toolbar.link.is_none() {
            return out;
        }
        let link_only = suppress_buttons && toolbar.link.is_some();
        let progress = toolbar.presence.progress(now_ms);
        if toolbar.presence.closing && progress <= 0.0 {
            return out;
        }
        let interactive = !toolbar.presence.closing;
        let progress = if interactive {
            progress.max(0.01)
        } else {
            progress
        };
        if !scene.anchor_visible(&toolbar.selection.anchor_world) {
            return out;
        }
        let anchor = scene.world_to_screen(&toolbar.selection.anchor_world);
        let viewport = scene.popover_viewport();
        let marks = toolbar.selection.marks.clone();
        let align = toolbar.selection.align;
        let active_submenu = if link_only { None } else { toolbar.submenu };

        let actions: &[FormatAction] = if viewport.w >= 460.0 {
            &FormatAction::ALL
        } else {
            &FormatAction::COMPACT
        };
        let buttons = actions.len() as f32;
        let chrome = 2.0 * (TOOLBAR_PADDING + POPOVER_BORDER);
        let max_inner = (viewport.w - 2.0 * POPOVER_EDGE_MARGIN - chrome).max(200.0);
        // Full 28px pills on desktop; compact to 24px pills on narrow (320px) viewports so all
        // buttons stay >= 24x24 and never overflow the 8px viewport margins.
        let sep_count = if viewport.w >= 460.0 { 3.0 } else { 2.0 };
        let full_sep = sep_count * (1.0 + 2.0 * TOOLBAR_SEPARATOR_MARGIN);
        let full_inner = buttons * (TOOLBAR_BUTTON + TOOLBAR_GAP) + full_sep;
        let (btn_size, btn_gap, sep_margin) = if full_inner <= max_inner {
            (TOOLBAR_BUTTON, TOOLBAR_GAP, TOOLBAR_SEPARATOR_MARGIN)
        } else {
            (24.0, 1.0, 4.0)
        };
        let sep_total = sep_count * (1.0 + 2.0 * sep_margin);
        let inner_width = buttons * (btn_size + btn_gap) + sep_total;
        let width = inner_width + chrome;
        let has_text_row = toolbar.link.is_some() && toolbar.link_text.is_some();
        let link_rows = if toolbar.link.is_some() {
            if has_text_row { 2.0 } else { 1.0 }
        } else {
            0.0
        };
        let rows = if link_only {
            link_rows
        } else {
            1.0 + link_rows
        };
        let height = rows * TOOLBAR_BUTTON + (rows - 1.0) * TOOLBAR_ROW_GAP + chrome;
        let placed = place_popover(
            anchor,
            (width, height),
            viewport,
            Placement::Above,
            POPOVER_GAP,
            POPOVER_EDGE_MARGIN,
        );
        toolbar.rect = Some(placed.rect);

        let has_existing_link = toolbar.link_expected_prev_url.is_some();
        let remove_span = if has_existing_link {
            LINK_REMOVE_WIDTH + LINK_GAP
        } else {
            0.0
        };
        let field_width =
            (inner_width - btn_gap - LINK_APPLY_WIDTH - remove_span - LINK_GAP).max(100.0);
        let inset = POPOVER_BORDER + TOOLBAR_PADDING;
        let base_row_offset = if link_only {
            0.0
        } else {
            TOOLBAR_BUTTON + TOOLBAR_ROW_GAP
        };
        if let Some(text_bar) = toolbar.link_text.as_mut() {
            text_bar.bounds = Some(FlowRect::new(
                placed.rect.x + inset + btn_gap / 2.0,
                placed.rect.y + inset + base_row_offset,
                inner_width - btn_gap,
                TOOLBAR_BUTTON,
            ));
        }
        if let Some(link) = toolbar.link.as_mut() {
            let url_row_offset = if has_text_row {
                base_row_offset + TOOLBAR_BUTTON + TOOLBAR_ROW_GAP
            } else {
                base_row_offset
            };
            link.bounds = Some(FlowRect::new(
                placed.rect.x + inset + btn_gap / 2.0,
                placed.rect.y + inset + url_row_offset,
                field_width,
                TOOLBAR_BUTTON,
            ));
        }

        let radius = TOOLBAR_RADIUS - TOOLBAR_PADDING;
        let mut root = place(placed.rect)
            .id("format-toolbar")
            .flex()
            .flex_col()
            .gap(px(TOOLBAR_ROW_GAP))
            .p(px(TOOLBAR_PADDING))
            .rounded(px(TOOLBAR_RADIUS))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
            .opacity(progress)
            .snapshot("overlay.format_toolbar", Some("root.canvas"))
            .snapshot_focused(interactive);
        if interactive {
            root = root.block_mouse_except_scroll();
        }

        if !link_only {
            let hover = palette.hover;
            let active_wash = palette.brand.opacity(0.12);
            let active_fg_swatch = marks
                .color
                .as_deref()
                .and_then(|v| palette.theme.css_color(v));
            let active_bg_swatch = marks
                .background
                .as_deref()
                .and_then(|v| palette.theme.css_color(v));

            let mut row = div()
                .flex_none()
                .w(px(inner_width))
                .h(px(TOOLBAR_BUTTON))
                .flex()
                .items_center();
            for &action in actions {
                if matches!(
                    action,
                    FormatAction::Bold | FormatAction::AlignLeft | FormatAction::CreateLinkedDoc
                ) {
                    row = row.child(
                        div()
                            .flex_none()
                            .w(px(1.0))
                            .h(px(16.0))
                            .mx(px(sep_margin))
                            .bg(palette.border),
                    );
                }
                let active = match action {
                    FormatAction::TurnInto => active_submenu == Some(ToolbarSubmenu::TurnInto),
                    FormatAction::Highlight => {
                        active_submenu == Some(ToolbarSubmenu::Highlight)
                            || marks.color.is_some()
                            || marks.background.is_some()
                    }
                    FormatAction::More => active_submenu == Some(ToolbarSubmenu::More),
                    FormatAction::Link => marks.link.is_some() || toolbar.link.is_some(),
                    _ => match (action.mark_key(), action.align()) {
                        (Some(key), _) => marks.has(key),
                        (_, Some(wanted)) => Some(wanted) == align,
                        _ => false,
                    },
                };
                let ink = if active { palette.brand } else { palette.icon };
                let group = SharedString::from(format!("format-{}", action.id()));
                let mut pill = div()
                    .flex_none()
                    .w(px(btn_size))
                    .h(px(TOOLBAR_BUTTON))
                    .rounded(px(radius))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(active, |pill| pill.bg(active_wash));
                let mut button = div()
                    .id(action.id())
                    .group(group.clone())
                    .flex_none()
                    .w(px(btn_size + btn_gap))
                    .h(px(TOOLBAR_BUTTON))
                    .rounded(px(radius))
                    .flex()
                    .items_center()
                    .justify_center()
                    .snapshot(
                        SharedString::from(format!("overlay.format_toolbar.{}", action.id())),
                        Some("overlay.format_toolbar"),
                    )
                    .snapshot_focused(active)
                    .snapshot_text(action.label());
                if interactive {
                    pill = pill.group_hover(group, move |style| style.bg(hover));
                    button = button
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(emit(cx, move |_: &ClickEvent| OverlayEvent::Format(action)));
                }
                let icon_size = if btn_size < 26.0 { 16.0 } else { 18.0 };
                let content = match action {
                    FormatAction::TurnInto => pill.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(1.0))
                            .child(icon("TextIcon", icon_size - 2.0, ink))
                            .child(icon("ToggleDownIcon", 10.0, ink)),
                    ),
                    FormatAction::InlineEquation => pill.child(
                        div()
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ink)
                            .child("TeX"),
                    ),
                    FormatAction::Highlight => {
                        let bar_color = active_fg_swatch
                            .or(active_bg_swatch)
                            .unwrap_or(palette.brand);
                        pill.child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .line_height(px(13.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(active_fg_swatch.unwrap_or(ink))
                                        .child("A"),
                                )
                                .child(div().w(px(12.0)).h(px(2.5)).rounded(px(1.0)).bg(bar_color)),
                        )
                    }
                    _ => match (action.icon(), action.align()) {
                        (Some(name), _) => pill.child(icon(name, icon_size, ink)),
                        (None, align) => {
                            pill.child(align_glyph(align.unwrap_or(BlockAlign::Left), ink))
                        }
                    },
                };
                row = row.child(button.child(content));
            }
            root = root.child(row);
        }

        let active_field = toolbar.active_link_field;
        if let Some(link_text) = &toolbar.link_text
            && toolbar.link.is_some()
        {
            root = root.child(render_toolbar_text_row(
                link_text,
                inner_width,
                btn_gap,
                radius,
                interactive,
                active_field == LinkEditField::Text,
                palette,
                window,
                cx,
            ));
        }
        if let Some(link) = &toolbar.link {
            root = root.child(render_toolbar_link_row(
                link,
                inner_width,
                btn_gap,
                field_width,
                radius,
                interactive,
                active_field == LinkEditField::Url,
                has_existing_link,
                palette,
                window,
                cx,
            ));
        }
        out.push(root.into_any_element());

        // Render attached dropdown submenu (`Turn into ▾`, `Highlight` 9+9 palette, or `More`).
        if let Some(submenu) = active_submenu {
            let sub_el = match submenu {
                ToolbarSubmenu::TurnInto => render_turn_into_dropdown(
                    placed.rect,
                    viewport,
                    progress,
                    interactive,
                    palette,
                    cx,
                ),
                ToolbarSubmenu::Highlight => render_highlight_dropdown(
                    placed.rect,
                    viewport,
                    &marks,
                    progress,
                    interactive,
                    palette,
                    cx,
                ),
                ToolbarSubmenu::More => {
                    render_more_dropdown(placed.rect, viewport, progress, interactive, palette, cx)
                }
            };
            if let Some((sub_rect, el)) = sub_el {
                toolbar.submenu_rect = Some(sub_rect);
                out.push(el);
            }
        }
        out
    }
}

fn render_turn_into_dropdown<V: OverlayHost>(
    toolbar_rect: FlowRect,
    viewport: FlowRect,
    progress: f32,
    interactive: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> Option<(FlowRect, AnyElement)> {
    let row_h = 28.0_f32;
    let pad = 4.0_f32;
    let width = 180.0_f32.min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(120.0));
    let height = (2.0 * (pad + POPOVER_BORDER) + FORMAT_TURN_INTO_IDS.len() as f32 * row_h)
        .min((viewport.h - 2.0 * POPOVER_EDGE_MARGIN).max(row_h + 10.0))
        .round();
    let placed = place_popover(
        toolbar_rect,
        (width, height),
        viewport,
        Placement::BelowStart,
        4.0,
        POPOVER_EDGE_MARGIN,
    );
    let hover = palette.hover;
    let mut panel = place(placed.rect)
        .id("format-turn-into-menu")
        .flex()
        .flex_col()
        .p(px(pad))
        .rounded(px(TOOLBAR_RADIUS))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .shadow(
            palette
                .theme
                .shadows("--affine-overlay-panel-shadow")
                .into(),
        )
        .overflow_hidden()
        .opacity(progress)
        .snapshot(
            "overlay.format_toolbar.turn_into_menu",
            Some("overlay.format_toolbar"),
        )
        .snapshot_focused(interactive);
    if interactive {
        panel = panel
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    }
    for slash_id in FORMAT_TURN_INTO_IDS {
        let item = slash_item_const(slash_id);
        let cmd = item.command;
        let mut row = div()
            .id(SharedString::from(format!("fmt-turn-{}", item.id)))
            .flex_none()
            .w_full()
            .h(px(row_h))
            .px(px(8.0))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .text_color(palette.text_primary)
            .snapshot(
                SharedString::from(format!("overlay.format_toolbar.turn_into.{}", item.id)),
                Some("overlay.format_toolbar.turn_into_menu"),
            )
            .snapshot_text(item.title)
            .child(icon(item.icon, 16.0, palette.icon))
            .child(item.title);
        if interactive {
            row = row
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |_: &ClickEvent| {
                    OverlayEvent::FormatTurnInto(cmd)
                }));
        }
        panel = panel.child(row);
    }
    Some((placed.rect, panel.into_any_element()))
}

fn render_highlight_dropdown<V: OverlayHost>(
    toolbar_rect: FlowRect,
    viewport: FlowRect,
    marks: &MarkState,
    progress: f32,
    interactive: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> Option<(FlowRect, AnyElement)> {
    let swatch = 24.0_f32;
    let gap = 4.0_f32;
    let pad = 8.0_f32;
    let row_w =
        HighlightColor::ALL.len() as f32 * swatch + (HighlightColor::ALL.len() - 1) as f32 * gap;
    let width = (row_w + 2.0 * (pad + POPOVER_BORDER))
        .min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(160.0))
        .round();
    // 2 headers (16px) + 2 swatch rows (24px) + gaps + padding
    let height = (2.0 * (pad + POPOVER_BORDER) + 2.0 * (16.0 + 4.0 + swatch) + 8.0).round();
    let placed = place_popover(
        toolbar_rect,
        (width, height),
        viewport,
        Placement::BelowStart,
        4.0,
        POPOVER_EDGE_MARGIN,
    );
    let hover = palette.hover;
    let mut panel = place(placed.rect)
        .id("format-highlight-menu")
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(pad))
        .rounded(px(TOOLBAR_RADIUS))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .shadow(
            palette
                .theme
                .shadows("--affine-overlay-panel-shadow")
                .into(),
        )
        .opacity(progress)
        .snapshot(
            "overlay.format_toolbar.highlight_menu",
            Some("overlay.format_toolbar"),
        )
        .snapshot_focused(interactive);
    if interactive {
        panel = panel
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    }

    for (section_id, title, is_bg) in [
        ("color", "Color", false),
        ("background", "Background", true),
    ] {
        let mut strip = div().flex().items_center().gap(px(gap));
        for color in HighlightColor::ALL {
            let selected = if is_bg {
                marks.background.as_deref() == color.bg_css_var()
            } else {
                marks.color.as_deref() == color.fg_css_var()
            };
            let bg = if is_bg {
                color
                    .bg_css_var()
                    .and_then(|v| palette.theme.css_color(v))
                    .unwrap_or(palette.background_secondary)
            } else {
                palette.background_secondary
            };
            let fg = if is_bg {
                palette.text_primary
            } else {
                color
                    .fg_css_var()
                    .and_then(|v| palette.theme.css_color(v))
                    .unwrap_or(palette.text_primary)
            };
            let mut tile = div()
                .id(SharedString::from(format!(
                    "fmt-hl-{section_id}-{}",
                    color.id()
                )))
                .flex_none()
                .w(px(swatch))
                .h(px(swatch))
                .rounded(px(4.0))
                .bg(bg)
                .border_1()
                .border_color(if selected {
                    palette.brand
                } else {
                    palette.border
                })
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .snapshot(
                    SharedString::from(format!(
                        "overlay.format_toolbar.highlight.{section_id}.{}",
                        color.id()
                    )),
                    Some("overlay.format_toolbar.highlight_menu"),
                )
                .snapshot_focused(selected)
                .snapshot_text(color.label())
                .child("A");
            if interactive {
                tile = tile
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(emit(cx, move |_: &ClickEvent| {
                        if is_bg {
                            OverlayEvent::FormatBgColor(color)
                        } else {
                            OverlayEvent::FormatTextColor(color)
                        }
                    }));
            }
            strip = strip.child(tile);
        }
        panel = panel.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .h(px(16.0))
                        .flex()
                        .items_center()
                        .text_size(px(TYPOGRAPHY.font_xs_px))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_secondary)
                        .child(title),
                )
                .child(strip),
        );
    }

    Some((placed.rect, panel.into_any_element()))
}

fn render_more_dropdown<V: OverlayHost>(
    toolbar_rect: FlowRect,
    viewport: FlowRect,
    progress: f32,
    interactive: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> Option<(FlowRect, AnyElement)> {
    let row_h = 28.0_f32;
    let pad = 4.0_f32;
    let width = 148.0_f32.min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(120.0));
    let items: [(
        &'static str,
        &'static str,
        &'static str,
        FormatMoreAction,
        bool,
    ); 3] = [
        ("copy", "Copy", "CopyIcon", FormatMoreAction::Copy, false),
        (
            "duplicate",
            "Duplicate",
            "DuplicateIcon",
            FormatMoreAction::Duplicate,
            false,
        ),
        (
            "delete",
            "Delete",
            "DeleteIcon",
            FormatMoreAction::Delete,
            true,
        ),
    ];
    let height = (2.0 * (pad + POPOVER_BORDER) + items.len() as f32 * row_h).round();
    let anchor = FlowRect::new(
        (toolbar_rect.right() - width).max(toolbar_rect.x),
        toolbar_rect.y,
        width,
        toolbar_rect.h,
    );
    let placed = place_popover(
        anchor,
        (width, height),
        viewport,
        Placement::BelowStart,
        4.0,
        POPOVER_EDGE_MARGIN,
    );
    let hover = palette.hover;
    let danger = palette
        .theme
        .css_var("--affine-error-color")
        .unwrap_or(palette.text_primary);
    let mut panel = place(placed.rect)
        .id("format-more-menu")
        .flex()
        .flex_col()
        .p(px(pad))
        .rounded(px(TOOLBAR_RADIUS))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .shadow(
            palette
                .theme
                .shadows("--affine-overlay-panel-shadow")
                .into(),
        )
        .overflow_hidden()
        .opacity(progress)
        .snapshot(
            "overlay.format_toolbar.more_menu",
            Some("overlay.format_toolbar"),
        )
        .snapshot_focused(interactive);
    if interactive {
        panel = panel
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    }
    for (id, label, icon_name, action, is_danger) in items {
        let ink = if is_danger {
            danger
        } else {
            palette.text_primary
        };
        let icon_ink = if is_danger { danger } else { palette.icon };
        let mut row = div()
            .id(SharedString::from(format!("fmt-more-{id}")))
            .flex_none()
            .w_full()
            .h(px(row_h))
            .px(px(8.0))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .text_color(ink)
            .snapshot(
                SharedString::from(format!("overlay.format_toolbar.more.{id}")),
                Some("overlay.format_toolbar.more_menu"),
            )
            .snapshot_text(label)
            .child(icon(icon_name, 16.0, icon_ink))
            .child(label);
        if interactive {
            row = row
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |_: &ClickEvent| {
                    OverlayEvent::FormatMore(action)
                }));
        }
        panel = panel.child(row);
    }
    Some((placed.rect, panel.into_any_element()))
}
