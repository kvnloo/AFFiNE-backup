//! Screen-space overlay popover layout for `affine:database` (`ColumnMenu`, `SelectPicker`,
//! and `ToolbarPanel`), placed via [`crate::overlays::place_popover`] so opening any popover
//! never shifts document flow or changes `affine:database` block height.

use std::collections::BTreeMap;

use blocksuite_playground_doc::read::DatabaseData;
use ui::{Direction, Window};

use crate::{
    block_flow::{FlowRect, FormFactor, InlineStyle},
    overlays::{Placement, place_popover},
    theme::{FONT_SANS, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    DatabaseUiState,
    authoring::{DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabasePopoverAnchor},
    column_ops, eval_database_filter_with_titles, filter_sort_bar,
    render::{DatabasePrim, DbRenderCtx, tab_label_for},
    select_popover, sort_database_rows_with_titles,
};

/// Screen-space geometry, paint primitives, and hit targets for an active database popover.
#[derive(Clone)]
pub struct DatabasePopoverOverlay {
    /// Outer popover card bounds in screen space.
    pub bounds: FlowRect,
    /// Paint primitives in screen space (absolute window coordinates).
    pub prims: Vec<DatabasePrim>,
    /// Interactive hit targets in screen space.
    pub hits: Vec<DatabaseAuthoringHit>,
    /// Screen-space rect of the popover's active text field (column rename, select filter, or
    /// filter value input), used by `InlineBoxPaint` for live caret/selection/IME rendering.
    pub text_input_rect: Option<FlowRect>,
}

/// Lay out whichever floating popover is currently open for one `affine:database` block in
/// screen space, anchored to `anchor` (translated by `block_screen_origin` and `scroll_x`) and
/// placed inside the viewport below `topbar_h` via [`place_popover`].
#[allow(clippy::too_many_arguments)]
pub fn layout_database_popover_overlay(
    data: &DatabaseData,
    ui_state: &DatabaseUiState,
    block_screen_origin: (f32, f32),
    block_width: f32,
    scroll_x: f32,
    anchor: Option<DatabasePopoverAnchor>,
    overflow_tabs: &[usize],
    window_size: (f32, f32),
    topbar_h: f32,
    theme: PlaygroundTheme,
    direction: Direction,
    form_factor: FormFactor,
    mobile_readonly: bool,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &BTreeMap<String, String>,
    window: &Window,
) -> Option<DatabasePopoverOverlay> {
    let auth = &ui_state.authoring;
    let has_select = !mobile_readonly
        && auth
            .active_cell
            .as_ref()
            .is_some_and(|e| matches!(e.col_type.as_str(), "select" | "multi-select"));
    let has_writable_popover = !mobile_readonly
        && (auth.column_menu.is_some() || has_select || auth.toolbar_panel.is_some());
    let has_more_views = !form_factor.is_touch_form_factor() && ui_state.more_views_open;
    if !has_writable_popover && !has_more_views {
        return None;
    }

    let active_view = ui_state
        .active_view_id
        .as_deref()
        .and_then(|id| data.views.iter().find(|v| v.id == id))
        .or_else(|| data.views.first())?;

    let filtered_rows: Vec<_> = match active_view.filter.as_ref() {
        Some(f) => data
            .rows
            .iter()
            .filter(|r| eval_database_filter_with_titles(f, data, r, page_titles))
            .cloned()
            .collect(),
        None => data.rows.clone(),
    };
    let ordered_rows = sort_database_rows_with_titles(
        &filtered_rows,
        active_view.sort.as_ref(),
        data,
        page_titles,
    );
    let palette = theme.palette();

    let ctx = DbRenderCtx {
        data,
        view: active_view,
        rows: &ordered_rows,
        ui_state,
        theme,
        palette,
        direction,
        form_factor,
        width: block_width.max(1.0),
        mobile_readonly,
        now_ms,
        offset_at_ms,
        page_titles,
        window,
    };

    let viewport = FlowRect::new(
        0.0,
        topbar_h,
        window_size.0.max(1.0),
        (window_size.1 - topbar_h).max(1.0),
    );
    let anchor_screen = match anchor {
        Some(a) => FlowRect::new(
            block_screen_origin.0 + a.rect.x - if a.scrolls_x { scroll_x } else { 0.0 },
            block_screen_origin.1 + a.rect.y,
            a.rect.w,
            a.rect.h,
        ),
        None => FlowRect::new(
            block_screen_origin.0 + 16.0,
            block_screen_origin.1 + 72.0,
            120.0,
            28.0,
        ),
    };

    let mut prims = Vec::new();
    let mut hits = Vec::new();

    let (bounds, text_input_rect) = if !mobile_readonly && let Some(menu) = &auth.column_menu {
        let size = column_ops::measure_column_menu_size(&ctx, menu);
        let placed = place_popover(
            anchor_screen,
            size,
            viewport,
            Placement::BelowStart,
            4.0,
            8.0,
        );
        let input_rect = column_ops::render_column_menu_at(
            &ctx,
            menu,
            placed.rect,
            viewport,
            &mut prims,
            &mut hits,
        );
        (placed.rect, Some(input_rect))
    } else if !mobile_readonly
        && let Some(ed) = auth
            .active_cell
            .as_ref()
            .filter(|e| matches!(e.col_type.as_str(), "select" | "multi-select"))
    {
        let size = select_popover::measure_select_popover_size(&ctx, ed)?;
        let placed = place_popover(
            anchor_screen,
            size,
            viewport,
            Placement::BelowStart,
            4.0,
            8.0,
        );
        let input_rect =
            select_popover::render_select_popover_at(&ctx, ed, placed.rect, &mut prims, &mut hits);
        (placed.rect, input_rect)
    } else if !mobile_readonly && let Some(panel) = auth.toolbar_panel {
        let size = filter_sort_bar::measure_toolbar_panel_size(&ctx, active_view, panel);
        let placed = place_popover(
            anchor_screen,
            size,
            viewport,
            Placement::BelowStart,
            4.0,
            8.0,
        );
        let input_rect = filter_sort_bar::render_toolbar_panel_at(
            &ctx,
            active_view,
            panel,
            placed.rect,
            &mut prims,
            &mut hits,
        );
        (placed.rect, input_rect)
    } else if has_more_views {
        if overflow_tabs.is_empty() {
            return None;
        }
        let item_h = 30.0_f32;
        let menu_w = 180.0_f32.min((ctx.width - 16.0).max(120.0));
        let menu_h = overflow_tabs.len() as f32 * item_h + 8.0;
        let placed = place_popover(
            anchor_screen,
            (menu_w, menu_h),
            viewport,
            Placement::BelowStart,
            4.0,
            8.0,
        );
        render_more_views_popover_at(
            &ctx,
            active_view,
            overflow_tabs,
            placed.rect,
            &mut prims,
            &mut hits,
        );
        (placed.rect, None)
    } else {
        return None;
    };

    Some(DatabasePopoverOverlay {
        bounds,
        prims,
        hits,
        text_input_rect,
    })
}

fn render_more_views_popover_at(
    ctx: &DbRenderCtx<'_>,
    active_view: &blocksuite_playground_doc::read::DatabaseView,
    overflow: &[usize],
    menu_rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let item_h = 30.0_f32;
    prims.push(DatabasePrim::Quad {
        rect: menu_rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    for (row_idx, &tab_idx) in overflow.iter().enumerate() {
        let Some(view) = ctx.data.views.get(tab_idx) else {
            continue;
        };
        let is_active = view.id == active_view.id;
        let label = tab_label_for(view);
        let item_rect = FlowRect::new(
            menu_rect.x + 4.0,
            menu_rect.y + 4.0 + row_idx as f32 * item_h,
            (menu_rect.w - 8.0).max(1.0),
            item_h,
        );
        if is_active {
            prims.push(DatabasePrim::Quad {
                rect: item_rect,
                fill: Some(ctx.palette.hover),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        let row_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px + 1.0,
            if is_active { 500.0 } else { 400.0 },
            if is_active {
                ctx.palette.text_primary
            } else {
                ctx.palette.text_secondary
            },
        );
        let (_, row_layout) =
            ctx.truncate_text(label, row_style, (item_rect.w - 16.0).max(1.0), item_h);
        prims.push(DatabasePrim::Text {
            x: item_rect.x + 8.0,
            y: item_rect.y,
            layout: row_layout,
            clip: Some(item_rect),
        });
        hits.push(DatabaseAuthoringHit {
            rect: item_rect,
            kind: DatabaseAuthoringHitKind::SwitchView {
                view_id: view.id.clone(),
            },
            scrolls_x: false,
        });
    }
}
