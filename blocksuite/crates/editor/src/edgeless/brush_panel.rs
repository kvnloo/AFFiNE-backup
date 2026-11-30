//! Secondary color & line-width panel rendered above `chrome.edgeless_toolbar`
//! when the Brush (`P`) or Highlighter (`Shift+P`) tool is active.

use ui::{
    AnyElement, BorderStyle, Bounds, Context, Corners, Edges, MouseButton, SharedString, canvas,
    div, point, prelude::*, px, size,
};

use crate::theme::{Palette, PlaygroundTheme};

use super::{
    BRUSH_LINE_WIDTHS, EDGELESS_VIEWPORT_ID, EdgelessToolbarHost, HIGHLIGHTER_LINE_WIDTHS,
};

/// Preset brush line widths in world pixels (`model/src/consts/line.ts`).
pub const BRUSH_WIDTH_TIERS: [f64; 6] = BRUSH_LINE_WIDTHS;
/// Preset highlighter line widths in world pixels (`model/src/consts/line.ts`).
pub const HIGHLIGHTER_WIDTH_TIERS: [f64; 6] = HIGHLIGHTER_LINE_WIDTHS;
/// Quick stroke palette tokens for the bottom Brush / Highlighter tool strip.
const BRUSH_TOOL_SWATCHES: [(&str, &str); 6] = [
    ("black", "--affine-palette-line-black"),
    ("blue", "--affine-palette-line-blue"),
    ("green", "--affine-palette-line-green"),
    ("red", "--affine-palette-line-red"),
    ("purple", "--affine-palette-line-purple"),
    ("orange", "--affine-palette-line-orange"),
];
/// Default brush color token.
pub const DEFAULT_BRUSH_COLOR: &str = "--affine-palette-line-black";
/// Default highlighter color token.
pub const DEFAULT_HIGHLIGHTER_COLOR: &str = "--affine-palette-line-blue";

/// Build the Brush / Highlighter secondary color & thickness panel above `chrome.edgeless_toolbar`.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_brush_panel<V: EdgelessToolbarHost>(
    highlighter: bool,
    active_color: &str,
    active_width: f64,
    viewport_width: f32,
    bottom_px: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    shadows: Vec<ui::BoxShadow>,
    cx: &mut Context<V>,
) -> AnyElement {
    let widths: &[f64] = if highlighter {
        &HIGHLIGHTER_WIDTH_TIERS
    } else {
        &BRUSH_WIDTH_TIERS
    };
    const PAD: f32 = 4.0;
    const SWATCH: f32 = 24.0;
    const GAP: f32 = 2.0;
    const SEP_W: f32 = 5.0;
    let total_w = BRUSH_TOOL_SWATCHES.len() as f32 * SWATCH
        + (BRUSH_TOOL_SWATCHES.len() - 1) as f32 * GAP
        + SEP_W
        + widths.len() as f32 * SWATCH
        + (widths.len() - 1) as f32 * GAP
        + 2.0 * PAD
        + 2.0 * GAP
        + 2.0;
    let max_w = (viewport_width - 16.0).max(80.0);
    let wraps = total_w > max_w;
    let panel_w = total_w.min(max_w).ceil();
    let left = ((viewport_width - panel_w) * 0.5).max(8.0).round();
    let hover_bg = palette.hover;
    let border_col = palette.border;
    let brand = palette.brand;
    let icon_col = palette.icon;

    let mut panel = div()
        .absolute()
        .left(px(left))
        .bottom(px(bottom_px))
        .p(px(PAD))
        .rounded(px(8.0))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .gap(px(GAP));
    if wraps {
        panel = panel.w(px(panel_w)).flex_wrap();
    }
    let mut panel = panel
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot(
            "chrome.edgeless_toolbar.brush_panel",
            Some(EDGELESS_VIEWPORT_ID),
        );

    for (name, token) in BRUSH_TOOL_SWATCHES {
        let color = theme.css_color(token).unwrap_or(palette.text_primary);
        let display_color = if highlighter {
            color.opacity(0.45)
        } else {
            color
        };
        let selected = active_color == token;
        let token_owned = token.to_string();
        let snap_id = SharedString::from(format!("chrome.edgeless_toolbar.brush_color.{name}"));
        panel = panel.child(
            div()
                .id(SharedString::from(format!("brush-swatch-{name}")))
                .w(px(SWATCH))
                .h(px(SWATCH))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .when(selected, |el| el.bg(brand.opacity(0.16)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.edgeless_set_brush_color(highlighter, token_owned.clone(), window, cx);
                    }),
                )
                .snapshot(snap_id, Some("chrome.edgeless_toolbar.brush_panel"))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let inset = 4.0;
                            let side = (f32::from(bounds.size.width) - 2.0 * inset).max(10.0);
                            window.paint_quad(ui::quad(
                                Bounds::new(
                                    point(bounds.origin.x + px(inset), bounds.origin.y + px(inset)),
                                    size(px(side), px(side)),
                                ),
                                Corners::all(px(side * 0.5)),
                                display_color,
                                Edges::all(px(if selected { 2.0 } else { 1.0 })),
                                if selected { brand } else { border_col },
                                BorderStyle::Solid,
                            ));
                        },
                    )
                    .w(px(22.0))
                    .h(px(22.0)),
                ),
        );
    }

    panel = panel.child(div().w(px(1.0)).h(px(16.0)).mx(px(2.0)).bg(palette.border));

    for (idx, &w_val) in widths.iter().enumerate() {
        let selected = (active_width - w_val).abs() < 0.5;
        let dot_px = (4.0 + idx as f32 * 2.5).min(14.0);
        let snap_id = SharedString::from(format!(
            "chrome.edgeless_toolbar.brush_width.{}",
            w_val as i32
        ));
        panel = panel.child(
            div()
                .id(SharedString::from(format!("brush-width-{}", w_val as i32)))
                .w(px(SWATCH))
                .h(px(SWATCH))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .when(selected, |el| el.bg(brand.opacity(0.16)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.edgeless_set_brush_width(highlighter, w_val, window, cx);
                    }),
                )
                .snapshot(snap_id, Some("chrome.edgeless_toolbar.brush_panel"))
                .snapshot_text(format!("{}px", w_val as i32))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let cx_b =
                                f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                            let cy_b =
                                f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                            let r = dot_px * 0.5;
                            window.paint_quad(
                                ui::fill(
                                    Bounds::new(
                                        point(px(cx_b - r), px(cy_b - r)),
                                        size(px(dot_px), px(dot_px)),
                                    ),
                                    if selected { brand } else { icon_col },
                                )
                                .corner_radii(px(r)),
                            );
                        },
                    )
                    .w(px(18.0))
                    .h(px(18.0)),
                ),
        );
    }

    if !shadows.is_empty() {
        panel = panel.shadow(shadows.into());
    }
    panel.into_any_element()
}
