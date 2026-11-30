//! Floating selection toolbar and resize handle types for Page-mode `affine:image` blocks,
//! matching BlockSuite `0.27.5` `blocks/image/src/configs/toolbar.ts` and `image-selected-rect.ts`.

use blocksuite_playground_doc::read::{BlockContent, TextAlign as BlockAlign};
use ui::{
    AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, ScrollEvent, SharedString, div,
    prelude::*, px,
};

use crate::theme::Palette;

use super::{
    OverlayEvent, OverlayHost, OverlayScene, Overlays, POPOVER_BORDER, POPOVER_EDGE_MARGIN,
    POPOVER_GAP, Placement, TOOLBAR_BUTTON, TOOLBAR_GAP, TOOLBAR_PADDING, TOOLBAR_RADIUS,
    TOOLBAR_SEPARATOR_MARGIN, align_glyph, emit, icon, place, place_popover,
};

/// Horizontal side of an `affine:image` corner resize handle (`nw`/`sw` = `Left`, `ne`/`se` = `Right`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageResizeSide {
    Left,
    Right,
}

/// Actions offered by the floating `overlay.image_toolbar` above a selected `affine:image` block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageToolbarAction {
    Caption,
    Align(BlockAlign),
    Copy,
    Duplicate,
    TurnIntoCardView,
    Delete,
}

impl Overlays {
    /// Synchronize and clamp the horizontal scroll offset of the active touch bottom context bar.
    pub(super) fn sync_touch_bar_scroll(&mut self, key: &str, max_scroll: f32) -> f32 {
        if self.touch_bar_block_id.as_deref() != Some(key) {
            self.touch_bar_block_id = Some(key.to_string());
            self.touch_bar_scroll_x = 0.0;
        }
        self.touch_bar_scroll_x = self.touch_bar_scroll_x.clamp(0.0, max_scroll.max(0.0));
        self.touch_bar_scroll_x
    }

    /// Build a horizontally clipped scroll strip with soft left/right edge fades when scrollable.
    pub(super) fn build_touch_scroll_strip(
        avail_w: f32,
        height: f32,
        gap: f32,
        scroll_x: f32,
        palette: &Palette,
        items: Vec<(f32, Box<dyn FnOnce(bool) -> AnyElement>)>,
    ) -> AnyElement {
        let mut content_w = 0.0_f32;
        for (i, (w, _)) in items.iter().enumerate() {
            if i > 0 {
                content_w += gap;
            }
            content_w += *w;
        }
        let mut strip = div()
            .relative()
            .flex_none()
            .w(px(avail_w))
            .h(px(height))
            .overflow_hidden();
        let mut cursor = 0.0_f32;
        for (item_w, builder) in items {
            let item_x = (cursor - scroll_x).round();
            cursor += item_w + gap;
            if item_x + item_w <= 0.0 || item_x >= avail_w {
                continue;
            }
            let fully_visible = item_x >= -0.5 && item_x + item_w <= avail_w + 0.5;
            let el = builder(fully_visible);
            strip = strip.child(
                div()
                    .absolute()
                    .left(px(item_x))
                    .top(px(0.0))
                    .w(px(item_w))
                    .h(px(height))
                    .child(el),
            );
        }
        if scroll_x > 0.5 {
            for (step_x, alpha) in [(0.0, 0.92), (4.0, 0.65), (8.0, 0.35), (12.0, 0.12)] {
                strip = strip.child(
                    div()
                        .absolute()
                        .left(px(step_x))
                        .top(px(0.0))
                        .w(px(4.0))
                        .h(px(height))
                        .bg(palette.panel.opacity(alpha)),
                );
            }
        }
        if scroll_x + avail_w < content_w - 0.5 {
            for (offset_r, alpha) in [(4.0, 0.92), (8.0, 0.65), (12.0, 0.35), (16.0, 0.12)] {
                strip = strip.child(
                    div()
                        .absolute()
                        .left(px((avail_w - offset_r).max(0.0)))
                        .top(px(0.0))
                        .w(px(4.0))
                        .h(px(height))
                        .bg(palette.panel.opacity(alpha)),
                );
            }
        }
        strip.into_any_element()
    }

    pub(super) fn render_image_toolbar<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        self.image_toolbar_rect = None;
        if scene.page_readonly || self.image_lightbox().is_some() {
            return None;
        }
        let block_id = scene.selected_image_block?;
        if self
            .bookmark_prompt()
            .is_some_and(|p| p.block_id == block_id)
        {
            return None;
        }
        let flow_block = scene.layout.block(block_id)?;
        let img_local = flow_block.body.image_box()?;
        let img_world = img_local.translated(flow_block.x, flow_block.y);
        if !scene.anchor_visible(&img_world) {
            return None;
        }
        let (has_caption, current_align, has_blob) =
            scene
                .snapshot
                .block(block_id)
                .and_then(|n| match &n.content {
                    BlockContent::Image {
                        caption,
                        text_align,
                        source_id,
                        ..
                    } => Some((
                        !caption.is_empty(),
                        text_align.unwrap_or(BlockAlign::Center),
                        !source_id.is_empty() && flow_block.body.is_resizable_image(),
                    )),
                    _ => None,
                })?;

        let touch = scene.is_touch || scene.form_factor != crate::block_flow::FormFactor::Desktop;
        let vp = scene.popover_viewport();
        let max_w = (vp.w - 2.0 * POPOVER_EDGE_MARGIN).max(200.0);
        let chrome = 2.0 * (TOOLBAR_PADDING + POPOVER_BORDER);
        let hover_bg = palette.hover;
        let danger = palette
            .theme
            .css_var("--affine-error-color")
            .unwrap_or(palette.icon);

        if touch {
            let btn = 44.0_f32;
            let gap = 2.0_f32;
            let sep_slot = 9.0_f32;
            let scroll_btn_count = if has_blob { 7usize } else { 6usize };
            let content_w = scroll_btn_count as f32 * btn + (scroll_btn_count - 1) as f32 * gap;
            let pinned_right_w = sep_slot + btn + 2.0 * gap;
            let width = (content_w + pinned_right_w + chrome).min(max_w).round();
            let height = (btn + chrome).round();
            let avail_w = (width - chrome - pinned_right_w).max(btn);
            let max_scroll = (content_w - avail_w).max(0.0).ceil();
            let scroll_key = format!("img:{block_id}");
            let scroll_x = self.sync_touch_bar_scroll(&scroll_key, max_scroll);

            let rect = crate::block_flow::FlowRect::new(
                (vp.x + (vp.w - width) * 0.5).round(),
                (vp.bottom() - height - POPOVER_EDGE_MARGIN).round(),
                width,
                height,
            );
            self.image_toolbar_rect = Some(rect);

            let make_touch_btn = |id_suffix: &'static str,
                                  active: bool,
                                  action: ImageToolbarAction,
                                  glyph: AnyElement,
                                  cx: &mut Context<V>|
             -> Box<dyn FnOnce(bool) -> AnyElement> {
                let ev = OverlayEvent::ImageToolbarAction {
                    block_id: block_id.to_string(),
                    action,
                };
                let click_handler = emit(cx, move |_: &ClickEvent| ev.clone());
                let brand_bg = palette.brand.opacity(0.14);
                Box::new(move |fully_visible| {
                    let mut el = div()
                        .id(SharedString::from(format!("img-tb-{id_suffix}")))
                        .w(px(btn))
                        .h(px(btn))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .bg(if active {
                            brand_bg
                        } else {
                            ui::transparent_black()
                        })
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(click_handler)
                        .child(glyph);
                    if fully_visible {
                        el = el
                            .snapshot(
                                SharedString::from(format!("overlay.image_toolbar.{id_suffix}")),
                                Some("overlay.image_toolbar"),
                            )
                            .snapshot_focused(active);
                    }
                    el.into_any_element()
                })
            };

            let mut items: Vec<(f32, Box<dyn FnOnce(bool) -> AnyElement>)> = vec![(
                btn,
                make_touch_btn(
                    "caption",
                    has_caption,
                    ImageToolbarAction::Caption,
                    icon(
                        "AddTextIcon",
                        16.0,
                        if has_caption {
                            palette.brand
                        } else {
                            palette.icon
                        },
                    )
                    .into_any_element(),
                    cx,
                ),
            )];
            for (id_suffix, align) in [
                ("align_left", BlockAlign::Left),
                ("align_center", BlockAlign::Center),
                ("align_right", BlockAlign::Right),
            ] {
                let active = current_align == align;
                items.push((
                    btn,
                    make_touch_btn(
                        id_suffix,
                        active,
                        ImageToolbarAction::Align(align),
                        align_glyph(align, if active { palette.brand } else { palette.icon })
                            .into_any_element(),
                        cx,
                    ),
                ));
            }
            items.push((
                btn,
                make_touch_btn(
                    "copy",
                    false,
                    ImageToolbarAction::Copy,
                    icon("CopyIcon", 16.0, palette.icon).into_any_element(),
                    cx,
                ),
            ));
            items.push((
                btn,
                make_touch_btn(
                    "duplicate",
                    false,
                    ImageToolbarAction::Duplicate,
                    icon("DuplicateIcon", 16.0, palette.icon).into_any_element(),
                    cx,
                ),
            ));
            if has_blob {
                items.push((
                    btn,
                    make_touch_btn(
                        "card_view",
                        false,
                        ImageToolbarAction::TurnIntoCardView,
                        icon("PageIcon", 16.0, palette.icon).into_any_element(),
                        cx,
                    ),
                ));
            }

            let strip = Self::build_touch_scroll_strip(avail_w, btn, gap, scroll_x, palette, items);
            let del_btn = make_touch_btn(
                "delete",
                false,
                ImageToolbarAction::Delete,
                icon("DeleteIcon", 16.0, danger).into_any_element(),
                cx,
            )(true);

            let root = place(rect)
                .id("image-toolbar")
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down_out(|_: &MouseDownEvent, _, _| {})
                .on_scroll(emit(cx, move |event: &ScrollEvent| {
                    let (dx, dy) = crate::scroll::wheel_delta(event, rect.h);
                    OverlayEvent::TouchContextBarScroll(crate::scroll::dominant_axis_delta(dx, dy))
                }))
                .p(px(TOOLBAR_PADDING))
                .rounded(px(TOOLBAR_RADIUS))
                .bg(palette.panel)
                .border_1()
                .border_color(palette.border)
                .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
                .flex()
                .items_center()
                .gap(px(gap))
                .snapshot("overlay.image_toolbar", Some("root.canvas"))
                .child(strip)
                .child(
                    div()
                        .flex_none()
                        .w(px(sep_slot))
                        .h(px(btn))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().w(px(1.0)).h(px(16.0)).bg(palette.divider)),
                )
                .child(del_btn);
            return Some(root.into_any_element());
        }

        // Desktop floating toolbar: exact content width = buttons + all flex gaps + separators.
        let btn_count = if has_blob { 8usize } else { 7usize };
        let sep_count = 2usize;
        let total_children = btn_count + sep_count;
        let gaps_w = total_children.saturating_sub(1) as f32 * TOOLBAR_GAP;
        let seps_w = sep_count as f32 * (2.0 * TOOLBAR_SEPARATOR_MARGIN + 1.0);
        let inner_w = btn_count as f32 * TOOLBAR_BUTTON + gaps_w + seps_w;
        let width = inner_w + chrome;
        let height = TOOLBAR_BUTTON + chrome;
        let anchor_screen = scene.world_to_screen(&img_world);
        let block_screen = scene.world_to_screen(&flow_block.rect());
        let mut placed = place_popover(
            anchor_screen,
            (width, height),
            vp,
            Placement::Above,
            POPOVER_GAP,
            POPOVER_EDGE_MARGIN,
        );
        let vp_min_x = vp.x + POPOVER_EDGE_MARGIN;
        let vp_max_x = (vp.right() - POPOVER_EDGE_MARGIN - width).max(vp_min_x);
        let col_min_x = block_screen.x.clamp(vp_min_x, vp_max_x);
        let col_max_x = (block_screen.right() - width).clamp(col_min_x, vp_max_x);
        placed.rect.x = placed.rect.x.clamp(col_min_x, col_max_x);
        self.image_toolbar_rect = Some(placed.rect);

        let sep = || {
            div()
                .flex_none()
                .mx(px(TOOLBAR_SEPARATOR_MARGIN))
                .w(px(1.0))
                .h(px(16.0))
                .bg(palette.divider)
        };
        let make_btn = |id_suffix: &'static str,
                        active: bool,
                        action: ImageToolbarAction,
                        glyph: AnyElement,
                        cx: &mut Context<V>| {
            let ev = OverlayEvent::ImageToolbarAction {
                block_id: block_id.to_string(),
                action,
            };
            div()
                .id(SharedString::from(format!("img-tb-{id_suffix}")))
                .flex_none()
                .w(px(TOOLBAR_BUTTON))
                .h(px(TOOLBAR_BUTTON))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .bg(if active {
                    palette.brand.opacity(0.14)
                } else {
                    ui::transparent_black()
                })
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |_: &ClickEvent| ev.clone()))
                .snapshot(
                    SharedString::from(format!("overlay.image_toolbar.{id_suffix}")),
                    Some("overlay.image_toolbar"),
                )
                .snapshot_focused(active)
                .child(glyph)
                .into_any_element()
        };

        let mut row = div().flex().items_center().gap(px(TOOLBAR_GAP));
        row = row.child(make_btn(
            "caption",
            has_caption,
            ImageToolbarAction::Caption,
            icon(
                "AddTextIcon",
                16.0,
                if has_caption {
                    palette.brand
                } else {
                    palette.icon
                },
            )
            .into_any_element(),
            cx,
        ));
        row = row.child(sep());
        for (id_suffix, align) in [
            ("align_left", BlockAlign::Left),
            ("align_center", BlockAlign::Center),
            ("align_right", BlockAlign::Right),
        ] {
            let active = current_align == align;
            row = row.child(make_btn(
                id_suffix,
                active,
                ImageToolbarAction::Align(align),
                align_glyph(align, if active { palette.brand } else { palette.icon })
                    .into_any_element(),
                cx,
            ));
        }
        row = row.child(sep());
        row = row.child(make_btn(
            "copy",
            false,
            ImageToolbarAction::Copy,
            icon("CopyIcon", 16.0, palette.icon).into_any_element(),
            cx,
        ));
        row = row.child(make_btn(
            "duplicate",
            false,
            ImageToolbarAction::Duplicate,
            icon("DuplicateIcon", 16.0, palette.icon).into_any_element(),
            cx,
        ));
        if has_blob {
            row = row.child(make_btn(
                "card_view",
                false,
                ImageToolbarAction::TurnIntoCardView,
                icon("PageIcon", 16.0, palette.icon).into_any_element(),
                cx,
            ));
        }
        row = row.child(make_btn(
            "delete",
            false,
            ImageToolbarAction::Delete,
            icon("DeleteIcon", 16.0, danger).into_any_element(),
            cx,
        ));

        let root = place(placed.rect)
            .id("image-toolbar")
            .block_mouse_except_scroll()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(|_: &MouseDownEvent, _, _| {})
            .p(px(TOOLBAR_PADDING))
            .rounded(px(TOOLBAR_RADIUS))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
            .flex()
            .items_center()
            .snapshot("overlay.image_toolbar", Some("root.canvas"))
            .child(row);
        Some(root.into_any_element())
    }
}
