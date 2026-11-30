//! Multi-column dual-theme color palette popover with 1.5 px brand selection ring and
//! custom `#RRGGBB` input for `chrome.edgeless_element_toolbar`.

use ui::{
    AnyElement, BorderStyle, Bounds, Context, Corners, Edges, FontWeight, MouseButton,
    SharedString, canvas, div, point, prelude::*, px, size,
};

use crate::{
    block_flow::FlowRect,
    overlays::{Placement, place_popover},
    theme::{Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessAuthoringState, EdgelessElementAction,
    EdgelessElementToolbarHost, ElementColorSlot, ElementToolbarSummary,
    color_value_matches_swatch, palette_for_slot, parse_custom_hex_color,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn build_color_picker_pill<V: EdgelessElementToolbarHost>(
    slot: ElementColorSlot,
    summary: &ElementToolbarSummary,
    authoring: &EdgelessAuthoringState,
    bar_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    shadows: Vec<ui::BoxShadow>,
    cx: &mut Context<V>,
) -> AnyElement {
    let (swatches, cols) = palette_for_slot(slot, summary.is_note_fill, summary.is_shape_text);
    let current_val = match slot {
        ElementColorSlot::Fill => &summary.fill_color_value,
        ElementColorSlot::Stroke => &summary.stroke_color_value,
        ElementColorSlot::Text => &summary.text_color_value,
    };

    const CELL: f32 = 26.0;
    const GAP: f32 = 4.0;
    const PAD: f32 = 8.0;
    const CUSTOM_ROW_H: f32 = 26.0;
    const CUSTOM_ROW_GAP: f32 = 8.0;

    let rows = swatches.len().div_ceil(cols);
    let grid_w = cols as f32 * CELL + cols.saturating_sub(1) as f32 * GAP;
    let grid_h = rows as f32 * CELL + rows.saturating_sub(1) as f32 * GAP;
    let sub_w = (grid_w + 2.0 * PAD + 2.0).max(176.0);
    let sub_h = grid_h + CUSTOM_ROW_GAP + CUSTOM_ROW_H + 2.0 * PAD + 2.0;

    let vp_rect = FlowRect::new(0.0, 0.0, viewport_width, viewport_height);
    let placed_sub = place_popover(
        bar_rect,
        (sub_w, sub_h),
        vp_rect,
        Placement::Above,
        6.0,
        8.0,
    );

    let hover_bg = palette.hover;
    let border_col = palette.border;
    let brand_col = palette.brand;
    let slash_col = theme
        .css_color("--affine-error-color")
        .unwrap_or(palette.brand);
    let slot_tag = match slot {
        ElementColorSlot::Fill => "fill",
        ElementColorSlot::Stroke => "stroke",
        ElementColorSlot::Text => "text",
    };

    let mut sub = div()
        .absolute()
        .left(px(placed_sub.rect.x))
        .top(px(placed_sub.rect.y))
        .w(px(sub_w))
        .p(px(PAD))
        .rounded(px(8.0))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap(px(CUSTOM_ROW_GAP))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot(
            "chrome.edgeless_element_toolbar.color_picker",
            Some(EDGELESS_VIEWPORT_ID),
        );

    let mut grid = div().flex().flex_col().gap(px(GAP));
    for row_chunk in swatches.chunks(cols) {
        let mut row = div().flex().items_center().gap(px(GAP));
        for &swatch in row_chunk {
            let color = swatch.resolve_hsla(theme);
            let is_transparent = swatch.is_transparent();
            let ignore_alpha = slot == ElementColorSlot::Stroke && summary.is_highlighter_width;
            let selected = color_value_matches_swatch(current_val, swatch, theme, ignore_alpha);
            let wire_val = swatch.to_color_value();
            let snap_id = SharedString::from(format!(
                "chrome.edgeless_element_toolbar.color.{slot_tag}.{}",
                swatch.key
            ));
            let el_id = SharedString::from(format!("el-tb-swatch-{slot_tag}-{}", swatch.key));
            let swatch_bg = if is_transparent {
                ui::Rgba {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                }
                .into()
            } else {
                color
            };
            row = row.child(
                div()
                    .id(el_id)
                    .w(px(CELL))
                    .h(px(CELL))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.edgeless_element_action(
                                EdgelessElementAction::SetColor {
                                    slot,
                                    color: wire_val.clone(),
                                },
                                window,
                                cx,
                            );
                        }),
                    )
                    .snapshot(
                        snap_id,
                        Some("chrome.edgeless_element_toolbar.color_picker"),
                    )
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                let w = f32::from(bounds.size.width);
                                let h = f32::from(bounds.size.height);
                                let cx_b = f32::from(bounds.origin.x) + w * 0.5;
                                let cy_b = f32::from(bounds.origin.y) + h * 0.5;
                                if selected {
                                    let ring = 23.0_f32;
                                    window.paint_quad(ui::quad(
                                        Bounds::new(
                                            point(px(cx_b - ring * 0.5), px(cy_b - ring * 0.5)),
                                            size(px(ring), px(ring)),
                                        ),
                                        Corners::all(px(ring * 0.5)),
                                        ui::transparent_black(),
                                        Edges::all(px(1.5)),
                                        brand_col,
                                        BorderStyle::Solid,
                                    ));
                                }
                                let dot = 16.0_f32;
                                window.paint_quad(ui::quad(
                                    Bounds::new(
                                        point(px(cx_b - dot * 0.5), px(cy_b - dot * 0.5)),
                                        size(px(dot), px(dot)),
                                    ),
                                    Corners::all(px(dot * 0.5)),
                                    swatch_bg,
                                    Edges::all(px(0.5)),
                                    border_col,
                                    BorderStyle::Solid,
                                ));
                                if is_transparent {
                                    // Diagonal red slash across the transparent swatch circle.
                                    for step in -4..=4 {
                                        let off = step as f32 * 1.1;
                                        window.paint_quad(ui::fill(
                                            Bounds::new(
                                                point(px(cx_b + off - 0.75), px(cy_b - off - 0.75)),
                                                size(px(1.5), px(1.5)),
                                            ),
                                            slash_col,
                                        ));
                                    }
                                }
                            },
                        )
                        .w(px(CELL))
                        .h(px(CELL)),
                    ),
            );
        }
        grid = grid.child(row);
    }
    sub = sub.child(grid);

    // Custom `#RRGGBB` input row.
    let parsed_custom = parse_custom_hex_color(&authoring.custom_color_hex);
    let preview_hsla = parsed_custom
        .as_deref()
        .and_then(|hex| theme.css_color(hex))
        .unwrap_or_else(|| match slot {
            ElementColorSlot::Fill => summary.fill_color,
            ElementColorSlot::Stroke => summary.stroke_color,
            ElementColorSlot::Text => summary.text_color,
        });
    let editing = authoring.custom_color_editing;
    let display_hex = if authoring.custom_color_hex.is_empty() {
        "#RRGGBB".to_string()
    } else if editing {
        format!("{}|", authoring.custom_color_hex)
    } else {
        authoring.custom_color_hex.clone()
    };
    let input_text_col = if authoring.custom_color_hex.is_empty() {
        palette.text_secondary
    } else {
        palette.text_primary
    };
    let input_border = if editing { brand_col } else { border_col };
    let can_apply = parsed_custom.is_some();

    let custom_row = div()
        .h(px(CUSTOM_ROW_H))
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let side = 16.0_f32;
                    let cx_b = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                    let cy_b = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                    window.paint_quad(ui::quad(
                        Bounds::new(
                            point(px(cx_b - side * 0.5), px(cy_b - side * 0.5)),
                            size(px(side), px(side)),
                        ),
                        Corners::all(px(side * 0.5)),
                        preview_hsla,
                        Edges::all(px(1.0)),
                        border_col,
                        BorderStyle::Solid,
                    ));
                },
            )
            .w(px(18.0))
            .h(px(18.0)),
        )
        .child(
            div()
                .id("el-tb-custom-hex-input")
                .flex_1()
                .h(px(24.0))
                .px(px(6.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(input_border)
                .flex()
                .items_center()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .text_color(input_text_col)
                .cursor(ui::CursorStyle::IBeam)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.edgeless_element_action(
                            EdgelessElementAction::BeginCustomColorInput,
                            window,
                            cx,
                        );
                    }),
                )
                .snapshot(
                    "chrome.edgeless_element_toolbar.custom_color_input",
                    Some("chrome.edgeless_element_toolbar.color_picker"),
                )
                .snapshot_text(display_hex.clone())
                .child(display_hex),
        )
        .child(
            div()
                .id("el-tb-custom-hex-apply")
                .px(px(8.0))
                .h(px(24.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if can_apply {
                    brand_col
                } else {
                    palette.text_secondary
                })
                .when(can_apply, |el| el.bg(brand_col.opacity(0.14)))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.edgeless_element_action(
                            EdgelessElementAction::ApplyCustomColor(slot),
                            window,
                            cx,
                        );
                    }),
                )
                .snapshot(
                    "chrome.edgeless_element_toolbar.custom_color_apply",
                    Some("chrome.edgeless_element_toolbar.color_picker"),
                )
                .snapshot_text("Apply")
                .child("Apply"),
        );

    sub = sub.child(custom_row);
    if !shadows.is_empty() {
        sub = sub.shadow(shadows.into());
    }
    sub.into_any_element()
}
