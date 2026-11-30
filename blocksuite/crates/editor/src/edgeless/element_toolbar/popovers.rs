//! Sub-popovers anchored above `chrome.edgeless_element_toolbar`:
//! line-width rail, font-size dropdown, multi-select Align & Distribute, Connector endpoints,
//! Note shadow, and Mindmap style/layout.

use blocksuite_playground_doc::read::{EndpointStyle, MindmapLayoutType, MindmapStyle};
use ui::{
    AnyElement, Bounds, Context, FontWeight, MouseButton, SharedString, canvas, div, point,
    prelude::*, px, size,
};

use crate::{
    block_flow::FlowRect,
    overlays::{PlacedPopover, Placement, place_popover},
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    AlignOp, BRUSH_LINE_WIDTHS, EDGELESS_VIEWPORT_ID, EdgelessAuthoringState, EdgelessCamera,
    EdgelessElementAction, EdgelessElementToolbarHost, ElementSubMenu, ElementToolbarSummary,
    FONT_SIZE_LIST, HIGHLIGHTER_LINE_WIDTHS, NOTE_SHADOW_PRESETS, SpatialItemKind,
};

/// Place the floating toolbar above `anchor` while clearing any visible Frame header pill
/// or Frame top border that overlaps or crowds the candidate toolbar box.
pub(super) fn place_clearing_frame_pills(
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    vp_origin: ui::Point<ui::Pixels>,
    anchor: FlowRect,
    bar_size: (f32, f32),
    vp_rect: FlowRect,
) -> PlacedPopover {
    let placed = place_popover(anchor, bar_size, vp_rect, Placement::Above, 10.0, 8.0);
    let mut min_clear_y: Option<f32> = None;
    for item in authoring.painted_items.iter() {
        if item.kind != SpatialItemKind::Frame {
            continue;
        }
        let ftl = camera.world_to_screen(point(px(item.rect.x), px(item.rect.y)), vp_origin);
        let fbr = camera.world_to_screen(
            point(px(item.rect.right()), px(item.rect.bottom())),
            vp_origin,
        );
        let fx0 = f32::from(ftl.x);
        let fy0 = f32::from(ftl.y);
        let fx1 = f32::from(fbr.x);
        let mut clear_top = fy0;
        let mut collides = placed.rect.x < fx1
            && placed.rect.right() > fx0
            && placed.rect.y < fy0 + 36.0
            && placed.rect.bottom() > fy0 - 4.0;
        if let Some(pill) = item.title_pill_rect {
            let ptl = camera.world_to_screen(point(px(pill.x), px(pill.y)), vp_origin);
            let pbr = camera.world_to_screen(point(px(pill.right()), px(pill.bottom())), vp_origin);
            let pill_top = f32::from(ptl.y);
            clear_top = clear_top.min(pill_top);
            let px0 = f32::from(ptl.x) - 2.0;
            let py0 = pill_top - 2.0;
            let px1 = f32::from(pbr.x) + 2.0;
            let py1 = f32::from(pbr.y) + 2.0;
            if placed.rect.x < px1
                && placed.rect.right() > px0
                && placed.rect.y < py1
                && placed.rect.bottom() > py0
            {
                collides = true;
            }
        }
        if collides {
            min_clear_y = Some(min_clear_y.map_or(clear_top, |cur| cur.min(clear_top)));
        }
    }
    if let Some(clear_top) = min_clear_y
        && clear_top < anchor.y
    {
        let lift = anchor.y - clear_top;
        let lifted = FlowRect::new(anchor.x, clear_top, anchor.w, anchor.h + lift);
        return place_popover(lifted, bar_size, vp_rect, Placement::Above, 10.0, 8.0);
    }
    placed
}

#[allow(clippy::too_many_arguments)]
fn build_line_width_panel<V: EdgelessElementToolbarHost>(
    summary: &ElementToolbarSummary,
    bar_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    shadows: Vec<ui::BoxShadow>,
    cx: &mut Context<V>,
) -> AnyElement {
    let widths: &[f64] = if summary.is_highlighter_width {
        &HIGHLIGHTER_LINE_WIDTHS
    } else {
        &BRUSH_LINE_WIDTHS
    };
    const CELL: f32 = 26.0;
    const GAP: f32 = 4.0;
    const PAD: f32 = 6.0;
    const READOUT_W: f32 = 38.0;
    let sub_w = widths.len() as f32 * CELL
        + widths.len().saturating_sub(1) as f32 * GAP
        + GAP
        + READOUT_W
        + 2.0 * PAD
        + 2.0;
    let sub_h = CELL + 2.0 * PAD + 2.0;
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
    let brand = palette.brand;
    let icon_col = palette.icon;
    let rail_col = palette.border;

    let mut sub = div()
        .absolute()
        .left(px(placed_sub.rect.x))
        .top(px(placed_sub.rect.y))
        .p(px(PAD))
        .rounded(px(8.0))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .gap(px(GAP))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot(
            "chrome.edgeless_element_toolbar.sub_menu",
            Some(EDGELESS_VIEWPORT_ID),
        );

    for (idx, &w_val) in widths.iter().enumerate() {
        let active = (summary.stroke_width - w_val).abs() < 0.5;
        let dot_px = 5.0 + idx as f32 * 2.0;
        let w_int = w_val.round() as i32;
        let show_left_rail = idx > 0;
        let show_right_rail = idx + 1 < widths.len();
        sub = sub.child(
            div()
                .id(SharedString::from(format!("el-tb-lw-{w_int}")))
                .w(px(CELL))
                .h(px(CELL))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .when(active, |el| el.bg(brand.opacity(0.14)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.edgeless_element_action(
                            EdgelessElementAction::SetStrokeWidth(w_val),
                            window,
                            cx,
                        );
                    }),
                )
                .snapshot(
                    SharedString::from(format!("chrome.edgeless_element_toolbar.sub.lw_{w_int}")),
                    Some("chrome.edgeless_element_toolbar.sub_menu"),
                )
                .snapshot_text(format!("{w_int}px"))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let ox = f32::from(bounds.origin.x);
                            let oy = f32::from(bounds.origin.y);
                            let bw = f32::from(bounds.size.width);
                            let bh = f32::from(bounds.size.height);
                            let cx_b = ox + bw * 0.5;
                            let cy_b = oy + bh * 0.5;
                            if show_left_rail {
                                window.paint_quad(ui::fill(
                                    Bounds::new(
                                        point(px(ox), px(cy_b - 0.75)),
                                        size(px(bw * 0.5), px(1.5)),
                                    ),
                                    rail_col,
                                ));
                            }
                            if show_right_rail {
                                window.paint_quad(ui::fill(
                                    Bounds::new(
                                        point(px(cx_b), px(cy_b - 0.75)),
                                        size(px(bw * 0.5), px(1.5)),
                                    ),
                                    rail_col,
                                ));
                            }
                            let r = dot_px * 0.5;
                            window.paint_quad(
                                ui::fill(
                                    Bounds::new(
                                        point(px(cx_b - r), px(cy_b - r)),
                                        size(px(dot_px), px(dot_px)),
                                    ),
                                    if active { brand } else { icon_col },
                                )
                                .corner_radii(px(r)),
                            );
                        },
                    )
                    .w(px(CELL))
                    .h(px(CELL)),
                ),
        );
    }

    let readout = format!("{}px", summary.stroke_width.round() as i32);
    sub = sub.child(
        div()
            .w(px(READOUT_W))
            .h(px(CELL))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_secondary)
            .child(readout),
    );

    if !shadows.is_empty() {
        sub = sub.shadow(shadows.into());
    }
    sub.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn build_font_size_dropdown<V: EdgelessElementToolbarHost>(
    summary: &ElementToolbarSummary,
    bar_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    shadows: Vec<ui::BoxShadow>,
    cx: &mut Context<V>,
) -> AnyElement {
    const ROW_H: f32 = 28.0;
    const GAP: f32 = 2.0;
    const PAD: f32 = 4.0;
    const SUB_W: f32 = 84.0;
    let sub_h = FONT_SIZE_LIST.len() as f32 * ROW_H
        + FONT_SIZE_LIST.len().saturating_sub(1) as f32 * GAP
        + 2.0 * PAD
        + 2.0;
    let vp_rect = FlowRect::new(0.0, 0.0, viewport_width, viewport_height);
    let placed_sub = place_popover(
        bar_rect,
        (SUB_W, sub_h),
        vp_rect,
        Placement::Above,
        6.0,
        8.0,
    );
    let hover_bg = palette.hover;
    let brand = palette.brand;

    let mut sub = div()
        .absolute()
        .left(px(placed_sub.rect.x))
        .top(px(placed_sub.rect.y))
        .w(px(SUB_W))
        .p(px(PAD))
        .rounded(px(8.0))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap(px(GAP))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot(
            "chrome.edgeless_element_toolbar.sub_menu",
            Some(EDGELESS_VIEWPORT_ID),
        );

    for &fs in &FONT_SIZE_LIST {
        let active = (summary.font_size - fs).abs() < 0.5;
        let fs_int = fs.round() as i32;
        let label = format!("{fs_int}");
        let text_col = if active { brand } else { palette.text_primary };
        sub = sub.child(
            div()
                .id(SharedString::from(format!("el-tb-fs-{fs_int}")))
                .w_full()
                .h(px(ROW_H))
                .px(px(10.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(text_col)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .when(active, |el| el.bg(brand.opacity(0.14)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.edgeless_element_action(
                            EdgelessElementAction::SetFontSize(fs),
                            window,
                            cx,
                        );
                    }),
                )
                .snapshot(
                    SharedString::from(format!("chrome.edgeless_element_toolbar.sub.fs_{fs_int}")),
                    Some("chrome.edgeless_element_toolbar.sub_menu"),
                )
                .snapshot_text(label.clone())
                .child(div().flex_1().child(label))
                .child(if active { "\u{2713}" } else { "" }),
        );
    }

    if !shadows.is_empty() {
        sub = sub.shadow(shadows.into());
    }
    sub.into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_sub_menu_pill<V: EdgelessElementToolbarHost>(
    menu: ElementSubMenu,
    summary: &ElementToolbarSummary,
    bar_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    shadows: Vec<ui::BoxShadow>,
    cx: &mut Context<V>,
) -> Option<AnyElement> {
    if menu == ElementSubMenu::LineWidth && summary.has_stroke_width {
        return Some(build_line_width_panel(
            summary,
            bar_rect,
            viewport_width,
            viewport_height,
            palette,
            shadows,
            cx,
        ));
    }
    if menu == ElementSubMenu::FontSize && summary.has_font_size {
        return Some(build_font_size_dropdown(
            summary,
            bar_rect,
            viewport_width,
            viewport_height,
            palette,
            shadows,
            cx,
        ));
    }
    let vp_rect = FlowRect::new(0.0, 0.0, viewport_width, viewport_height);
    let hover_bg = palette.hover;
    let items: Vec<(&'static str, &'static str, bool, EdgelessElementAction)> = match menu {
        ElementSubMenu::Align if summary.can_align => {
            let mut list = vec![
                (
                    "left",
                    "Left",
                    false,
                    EdgelessElementAction::Align(AlignOp::Left),
                ),
                (
                    "center_h",
                    "Center",
                    false,
                    EdgelessElementAction::Align(AlignOp::CenterH),
                ),
                (
                    "right",
                    "Right",
                    false,
                    EdgelessElementAction::Align(AlignOp::Right),
                ),
                (
                    "top",
                    "Top",
                    false,
                    EdgelessElementAction::Align(AlignOp::Top),
                ),
                (
                    "center_v",
                    "Middle",
                    false,
                    EdgelessElementAction::Align(AlignOp::CenterV),
                ),
                (
                    "bottom",
                    "Bottom",
                    false,
                    EdgelessElementAction::Align(AlignOp::Bottom),
                ),
            ];
            if summary.can_distribute {
                list.push((
                    "dist_h",
                    "Dist H",
                    false,
                    EdgelessElementAction::Align(AlignOp::DistributeH),
                ));
                list.push((
                    "dist_v",
                    "Dist V",
                    false,
                    EdgelessElementAction::Align(AlignOp::DistributeV),
                ));
            }
            list
        }
        ElementSubMenu::ConnectorCaps if summary.has_connector_props => {
            let next_ep = |cur: EndpointStyle| match cur {
                EndpointStyle::None => EndpointStyle::Arrow,
                EndpointStyle::Arrow => EndpointStyle::Triangle,
                EndpointStyle::Triangle => EndpointStyle::Circle,
                EndpointStyle::Circle => EndpointStyle::Diamond,
                EndpointStyle::Diamond => EndpointStyle::None,
            };
            vec![
                (
                    "front",
                    "Start",
                    summary.front_endpoint != EndpointStyle::None,
                    EdgelessElementAction::SetConnectorFrontEndpoint(next_ep(
                        summary.front_endpoint,
                    )),
                ),
                (
                    "flip",
                    "Flip",
                    false,
                    EdgelessElementAction::FlipConnectorDirection,
                ),
                (
                    "rear",
                    "End",
                    summary.rear_endpoint != EndpointStyle::None,
                    EdgelessElementAction::SetConnectorRearEndpoint(next_ep(summary.rear_endpoint)),
                ),
            ]
        }
        ElementSubMenu::NoteShadow if summary.has_note_shadow => NOTE_SHADOW_PRESETS
            .iter()
            .map(|&(id, label, token)| {
                let active = summary.note_shadow == token;
                (
                    id,
                    label,
                    active,
                    EdgelessElementAction::SetNoteShadow(token.to_string()),
                )
            })
            .collect(),
        ElementSubMenu::MindmapStyle => {
            let Some(mm) = summary.mindmap.as_ref() else {
                return None;
            };
            let cur = mm.style;
            vec![
                (
                    "s1",
                    "Style 1",
                    cur == MindmapStyle::One,
                    EdgelessElementAction::SetMindmapStyle(MindmapStyle::One),
                ),
                (
                    "s2",
                    "Style 2",
                    cur == MindmapStyle::Two,
                    EdgelessElementAction::SetMindmapStyle(MindmapStyle::Two),
                ),
                (
                    "s3",
                    "Style 3",
                    cur == MindmapStyle::Three,
                    EdgelessElementAction::SetMindmapStyle(MindmapStyle::Three),
                ),
                (
                    "s4",
                    "Style 4",
                    cur == MindmapStyle::Four,
                    EdgelessElementAction::SetMindmapStyle(MindmapStyle::Four),
                ),
            ]
        }
        ElementSubMenu::MindmapLayout => {
            let Some(mm) = summary.mindmap.as_ref() else {
                return None;
            };
            let cur = mm.layout_type;
            vec![
                (
                    "right",
                    "Right",
                    cur == MindmapLayoutType::Right,
                    EdgelessElementAction::SetMindmapLayout(MindmapLayoutType::Right),
                ),
                (
                    "balance",
                    "Balance",
                    cur == MindmapLayoutType::Balance,
                    EdgelessElementAction::SetMindmapLayout(MindmapLayoutType::Balance),
                ),
                (
                    "left",
                    "Left",
                    cur == MindmapLayoutType::Left,
                    EdgelessElementAction::SetMindmapLayout(MindmapLayoutType::Left),
                ),
            ]
        }
        _ => return None,
    };

    let btn_w = 50.0_f32;
    let sub_w = (items.len() as f32 * btn_w + (items.len().saturating_sub(1)) as f32 * 2.0 + 10.0)
        .min((viewport_width - 16.0).max(80.0));
    let sub_h = 34.0;
    let placed_sub = place_popover(
        bar_rect,
        (sub_w, sub_h),
        vp_rect,
        Placement::Above,
        6.0,
        8.0,
    );
    let mut sub = div()
        .absolute()
        .left(px(placed_sub.rect.x))
        .top(px(placed_sub.rect.y))
        .p(px(4.0))
        .rounded(px(8.0))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .gap(px(2.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot(
            "chrome.edgeless_element_toolbar.sub_menu",
            Some(EDGELESS_VIEWPORT_ID),
        );
    for (id, label, active, action) in items {
        let text_col = if active {
            palette.brand
        } else {
            palette.text_primary
        };
        sub = sub.child(
            div()
                .id(SharedString::from(format!("el-tb-sub-{id}")))
                .px(px(6.0))
                .h(px(26.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(text_col)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .when(active, |el| el.bg(palette.brand.opacity(0.14)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.edgeless_element_action(action.clone(), window, cx);
                    }),
                )
                .snapshot(
                    SharedString::from(format!("chrome.edgeless_element_toolbar.sub.{id}")),
                    Some("chrome.edgeless_element_toolbar.sub_menu"),
                )
                .snapshot_text(label)
                .child(label),
        );
    }
    if !shadows.is_empty() {
        sub = sub.shadow(shadows.into());
    }
    Some(sub.into_any_element())
}
