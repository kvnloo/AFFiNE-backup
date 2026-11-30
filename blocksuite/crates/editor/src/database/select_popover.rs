//! Capped (`max-height: 400 px`) subpixel-scrollable `Select` / `Multi-select` dropdown popover
//! for `affine:database` cells.

use blocksuite_playground_doc::read::{DatabaseCellValue, DatabaseData};

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    scroll::snap_device_pixel,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    authoring::{ActiveCellEditor, DatabaseAuthoringHit, DatabaseAuthoringHitKind},
    cell_editor::next_tag_color,
    render::{DatabasePrim, DbRenderCtx},
    resolve_tag_color,
};

/// Maximum outer height (logical px) for the Database `Select` / `Multi-select` dropdown
/// popover (`maxHeight: 400px; overflowY: auto` in BlockSuite).
pub const SELECT_POPOVER_MAX_HEIGHT: f32 = 400.0;

const SELECT_POP_PAD: f32 = 6.0;
const SELECT_INPUT_H: f32 = 28.0;
const SELECT_ROW_H: f32 = 28.0;
const SELECT_HEADER_CHROME: f32 = SELECT_POP_PAD * 2.0 + SELECT_INPUT_H + 8.0;

/// Compute the maximum vertical scroll offset (logical px) for an open `Select` / `Multi-select`
/// popover. Returns `0.0` when all rows fit within [`SELECT_POPOVER_MAX_HEIGHT`].
pub fn select_popover_max_scroll(data: &DatabaseData, editor: &ActiveCellEditor) -> f32 {
    let Some(col) = data.columns.iter().find(|c| c.id == editor.column_id) else {
        return 0.0;
    };
    let options = col.select_options();
    let query = editor.select_filter.trim();
    let query_lower = query.to_ascii_lowercase();
    let filtered_len = options
        .iter()
        .filter(|o| query_lower.is_empty() || o.value.to_ascii_lowercase().contains(&query_lower))
        .count();
    let exact_match =
        !query.is_empty() && options.iter().any(|o| o.value.eq_ignore_ascii_case(query));
    let show_create = !query.is_empty() && !exact_match;
    let total_rows = filtered_len.max(usize::from(!show_create)) + usize::from(show_create);
    let content_h = total_rows as f32 * SELECT_ROW_H;
    let max_list_h = (SELECT_POPOVER_MAX_HEIGHT - SELECT_HEADER_CHROME).max(SELECT_ROW_H);
    (content_h - max_list_h).max(0.0)
}

/// Compute screen-space `(width, height)` for the `Select` / `Multi-select` picker popover,
/// capped at [`SELECT_POPOVER_MAX_HEIGHT`].
pub(super) fn measure_select_popover_size(
    ctx: &DbRenderCtx<'_>,
    editor: &ActiveCellEditor,
) -> Option<(f32, f32)> {
    let col = ctx.data.columns.iter().find(|c| c.id == editor.column_id)?;
    let options = col.select_options();
    let query = editor.select_filter.trim();
    let query_lower = query.to_ascii_lowercase();
    let filtered_len = options
        .iter()
        .filter(|o| query_lower.is_empty() || o.value.to_ascii_lowercase().contains(&query_lower))
        .count();
    let exact_match =
        !query.is_empty() && options.iter().any(|o| o.value.eq_ignore_ascii_case(query));
    let show_create = !query.is_empty() && !exact_match;
    let create_rows = usize::from(show_create);
    let list_rows = filtered_len.max(usize::from(!show_create));
    let raw_h = SELECT_HEADER_CHROME + (list_rows + create_rows) as f32 * SELECT_ROW_H;
    Some((236.0, raw_h.min(SELECT_POPOVER_MAX_HEIGHT)))
}

/// Render the `Select` / `Multi-select` option picker popover at `pop_rect` (screen space),
/// returning the screen-space rect of its search/create input box.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_select_popover_at(
    ctx: &DbRenderCtx<'_>,
    editor: &ActiveCellEditor,
    pop_rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) -> Option<FlowRect> {
    let col = ctx.data.columns.iter().find(|c| c.id == editor.column_id)?;
    let options = col.select_options();
    let selected_ids: Vec<String> = ctx
        .data
        .cells
        .get(&(editor.row_id.clone(), editor.column_id.clone()))
        .map(DatabaseCellValue::as_string_list)
        .unwrap_or_default();

    let query = editor.select_filter.trim();
    let query_lower = query.to_ascii_lowercase();
    let filtered: Vec<_> = options
        .iter()
        .filter(|o| query_lower.is_empty() || o.value.to_ascii_lowercase().contains(&query_lower))
        .collect();
    let exact_match =
        !query.is_empty() && options.iter().any(|o| o.value.eq_ignore_ascii_case(query));
    let show_create = !query.is_empty() && !exact_match;

    let pop_w = pop_rect.w;
    let pad = SELECT_POP_PAD;
    let input_h = SELECT_INPUT_H;
    let row_h = SELECT_ROW_H;

    prims.push(DatabasePrim::Quad {
        rect: pop_rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });

    let input_rect = FlowRect::new(
        pop_rect.x + pad,
        pop_rect.y + pad,
        (pop_w - 2.0 * pad).max(1.0),
        input_h,
    );
    prims.push(DatabasePrim::Quad {
        rect: input_rect,
        fill: Some(ctx.palette.background),
        border: Some(ctx.palette.brand),
        radius: 4.0,
        dashed: false,
    });
    if editor.select_filter.is_empty() {
        prims.push(ctx.single_line_clipped(
            "Search or create option…",
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                400.0,
                ctx.palette.placeholder,
            ),
            input_rect.x + 8.0,
            input_rect.y,
            (input_rect.w - 16.0).max(1.0),
            input_h,
            InlineAlign::Left,
        ));
    }

    let div_y = input_rect.bottom() + 4.0;
    prims.push(DatabasePrim::Quad {
        rect: FlowRect::new(pop_rect.x + pad, div_y, (pop_w - 2.0 * pad).max(1.0), 1.0),
        fill: Some(ctx.palette.border),
        border: None,
        radius: 0.0,
        dashed: false,
    });

    let list_top = div_y + 4.0;
    let list_h = (pop_rect.bottom() - pad - list_top).max(row_h);
    let list_bottom = list_top + list_h;
    let total_rows = filtered.len().max(usize::from(!show_create)) + usize::from(show_create);
    let content_h = total_rows as f32 * row_h;
    let max_scroll = (content_h - list_h).max(0.0);
    let scroll_y = ctx
        .ui_state
        .authoring
        .select_scroll_y
        .clamp(0.0, max_scroll);
    let paint_scroll = snap_device_pixel(scroll_y, ctx.window.scale_factor());
    let scrollbar_gutter = if max_scroll > 0.0 { 6.0 } else { 0.0 };
    let row_w = (pop_w - 2.0 * pad - scrollbar_gutter).max(1.0);

    let mut ry = list_top - paint_scroll;
    if filtered.is_empty() && !show_create {
        let empty_rect = FlowRect::new(pop_rect.x + pad, list_top, row_w, row_h);
        prims.push(ctx.single_line_clipped(
            "No options yet",
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                400.0,
                ctx.palette.text_secondary,
            ),
            empty_rect.x + 8.0,
            empty_rect.y,
            (empty_rect.w - 16.0).max(1.0),
            row_h,
            InlineAlign::Left,
        ));
    } else {
        for opt in filtered {
            let row_rect = FlowRect::new(pop_rect.x + pad, ry, row_w, row_h);
            ry += row_h;
            if row_rect.bottom() <= list_top || row_rect.y >= list_bottom {
                continue;
            }
            let vis_top = row_rect.y.max(list_top);
            let vis_bot = row_rect.bottom().min(list_bottom);
            let vis_h = (vis_bot - vis_top).max(0.0);
            if vis_h < 4.0 {
                continue;
            }
            let is_selected = selected_ids
                .iter()
                .any(|id| id == &opt.id || id == &opt.value);
            if is_selected {
                prims.push(DatabasePrim::Quad {
                    rect: FlowRect::new(row_rect.x, vis_top, row_rect.w, vis_h),
                    fill: Some(ctx.palette.hover),
                    border: None,
                    radius: 4.0,
                    dashed: false,
                });
            }
            let (bg, ink) = resolve_tag_color(&opt.color, ctx.theme);
            let pill_style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, ink);
            let max_pill_w = (row_rect.w - 58.0).max(32.0);
            let (_, pill_layout) =
                ctx.truncate_text(&opt.value, pill_style, (max_pill_w - 12.0).max(1.0), 20.0);
            let pill_w = (pill_layout.content_width().ceil() + 12.0).min(max_pill_w);
            let pill_rect = FlowRect::new(row_rect.x + 6.0, row_rect.y + 4.0, pill_w, 20.0);
            let pill_top = pill_rect.y.max(list_top);
            let pill_bot = pill_rect.bottom().min(list_bottom);
            if pill_bot > pill_top {
                prims.push(DatabasePrim::Quad {
                    rect: FlowRect::new(pill_rect.x, pill_top, pill_rect.w, pill_bot - pill_top),
                    fill: Some(bg),
                    border: None,
                    radius: 4.0,
                    dashed: false,
                });
                prims.push(DatabasePrim::Text {
                    x: pill_rect.x + 6.0,
                    y: pill_rect.y,
                    layout: pill_layout,
                    clip: Some(FlowRect::new(
                        pill_rect.x + 4.0,
                        pill_top,
                        (pill_rect.w - 8.0).max(1.0),
                        (pill_bot - pill_top).max(1.0),
                    )),
                });
            }

            if is_selected && row_rect.y + 7.0 >= list_top && row_rect.y + 21.0 <= list_bottom {
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(row_rect.right() - 42.0, row_rect.y + 7.0, 14.0, 14.0),
                    icon: IconPaint::from_def(&ui_tokens::icons::CHECKBOX_CHECKED_LINEAR),
                    color: ctx.palette.brand,
                });
            }

            let del_top = (row_rect.y + 3.0).max(list_top);
            let del_bot = (row_rect.y + 25.0).min(list_bottom);
            let del_h = (del_bot - del_top).max(0.0);
            let del_rect = FlowRect::new(row_rect.right() - 24.0, del_top, 22.0, del_h);
            if del_h > 0.0 {
                let del_style = InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_sm_px,
                    500.0,
                    ctx.palette.text_secondary,
                );
                let del_layout = std::rc::Rc::new(crate::block_flow::layout_inline(
                    "×",
                    &del_style,
                    del_rect.w,
                    22.0,
                    crate::block_flow::InlineBaseline::Of(&del_style),
                    InlineAlign::Center,
                    ctx.window,
                ));
                prims.push(DatabasePrim::Text {
                    x: del_rect.x,
                    y: row_rect.y + 3.0,
                    layout: del_layout,
                    clip: Some(del_rect),
                });
            }

            let select_hit_rect =
                FlowRect::new(row_rect.x, vis_top, (row_rect.w - 26.0).max(1.0), vis_h);
            authoring_hits.push(DatabaseAuthoringHit {
                rect: select_hit_rect,
                kind: DatabaseAuthoringHitKind::SelectToggleOption {
                    row_id: editor.row_id.clone(),
                    column_id: editor.column_id.clone(),
                    option_id: opt.id.clone(),
                },
                scrolls_x: false,
            });
            if del_h > 0.0 {
                authoring_hits.push(DatabaseAuthoringHit {
                    rect: del_rect,
                    kind: DatabaseAuthoringHitKind::SelectDeleteOption {
                        column_id: editor.column_id.clone(),
                        option_id: opt.id.clone(),
                    },
                    scrolls_x: false,
                });
            }
        }
    }

    if show_create {
        let create_rect = FlowRect::new(pop_rect.x + pad, ry, row_w, row_h);
        if create_rect.bottom() > list_top && create_rect.y < list_bottom {
            let vis_top = create_rect.y.max(list_top);
            let vis_bot = create_rect.bottom().min(list_bottom);
            let vis_h = (vis_bot - vis_top).max(1.0);
            prims.push(DatabasePrim::Quad {
                rect: FlowRect::new(create_rect.x, vis_top, create_rect.w, vis_h),
                fill: Some(ctx.palette.background_secondary),
                border: None,
                radius: 4.0,
                dashed: false,
            });
            let color = next_tag_color(options.len());
            let (bg, ink) = resolve_tag_color(color, ctx.theme);
            prims.push(ctx.single_line_clipped(
                "Create",
                InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px,
                    500.0,
                    ctx.palette.text_secondary,
                ),
                create_rect.x + 6.0,
                create_rect.y,
                44.0,
                row_h,
                InlineAlign::Left,
            ));
            let pill_style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, ink);
            let max_pw = (create_rect.w - 60.0).max(24.0);
            let (_, pill_layout) =
                ctx.truncate_text(query, pill_style, (max_pw - 12.0).max(1.0), 20.0);
            let pw = (pill_layout.content_width().ceil() + 12.0).min(max_pw);
            let pill_rect = FlowRect::new(create_rect.x + 52.0, create_rect.y + 4.0, pw, 20.0);
            prims.push(DatabasePrim::Quad {
                rect: pill_rect,
                fill: Some(bg),
                border: None,
                radius: 4.0,
                dashed: false,
            });
            prims.push(DatabasePrim::Text {
                x: pill_rect.x + 6.0,
                y: pill_rect.y,
                layout: pill_layout,
                clip: Some(FlowRect::new(
                    pill_rect.x + 4.0,
                    pill_rect.y.max(list_top),
                    (pill_rect.w - 8.0).max(1.0),
                    (pill_rect.bottom().min(list_bottom) - pill_rect.y.max(list_top)).max(1.0),
                )),
            });
            authoring_hits.push(DatabaseAuthoringHit {
                rect: FlowRect::new(create_rect.x, vis_top, create_rect.w, vis_h),
                kind: DatabaseAuthoringHitKind::SelectCreateOption {
                    row_id: editor.row_id.clone(),
                    column_id: editor.column_id.clone(),
                    label: query.to_string(),
                    color: color.to_string(),
                },
                scrolls_x: false,
            });
        }
    }

    if max_scroll > 0.0 && list_h > 4.0 {
        let thumb_w = 4.0_f32;
        let thumb_h = ((list_h / content_h) * list_h).clamp(24.0_f32.min(list_h), list_h);
        let travel = (list_h - thumb_h).max(0.0);
        let thumb_top = list_top
            + snap_device_pixel((scroll_y / max_scroll) * travel, ctx.window.scale_factor());
        prims.push(DatabasePrim::Quad {
            rect: FlowRect::new(
                pop_rect.right() - pad - thumb_w,
                thumb_top,
                thumb_w,
                thumb_h,
            ),
            fill: Some(ctx.palette.text_secondary.opacity(0.45)),
            border: None,
            radius: thumb_w * 0.5,
            dashed: false,
        });
    }

    Some(input_rect)
}
