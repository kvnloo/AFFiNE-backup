//! Floating / bottom-docked Callout toolbar (`overlay.callout_toolbar`) and Emoji/Icon
//! picker (`overlay.callout_icon_picker`) aligned with BlockSuite `0.27.5` `callout/configs/toolbar.ts`.

use blocksuite_playground_doc::read::BlockContent;
use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, MouseDownEvent, ScrollEvent,
    SharedString, div, prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    DocEdit, OverlayEffects, OverlayEvent, OverlayHost, OverlayScene, Overlays, POPOVER_BORDER,
    POPOVER_EDGE_MARGIN, POPOVER_GAP, Placement, TOOLBAR_BUTTON, TOOLBAR_PADDING, TOOLBAR_RADIUS,
    emit, icon, place, place_popover,
};

/// 9 semantic Callout background color options matching JS `0.27.5` `callout/configs/toolbar.ts:26-36`.
pub const CALLOUT_BG_COLORS: [(&str, &str); 9] = [
    ("default", "--affine-v2-block-callout-background-grey"),
    ("red", "--affine-v2-block-callout-background-red"),
    ("orange", "--affine-v2-block-callout-background-orange"),
    ("yellow", "--affine-v2-block-callout-background-yellow"),
    ("green", "--affine-v2-block-callout-background-green"),
    ("teal", "--affine-v2-block-callout-background-teal"),
    ("blue", "--affine-v2-block-callout-background-blue"),
    ("purple", "--affine-v2-block-callout-background-purple"),
    ("grey", "--affine-v2-block-callout-background-grey"),
];

/// Curated Callout icon/emoji presets offered in the icon picker (`6 × 2` grid + `Remove`).
pub const CALLOUT_ICON_PRESETS: [&str; 12] = [
    "\u{1F4A1}",        // 💡
    "\u{2139}\u{FE0F}", // ℹ️
    "\u{26A0}\u{FE0F}", // ⚠️
    "\u{1F525}",        // 🔥
    "\u{2705}",         // ✅
    "\u{274C}",         // ❌
    "\u{1F4CC}",        // 📌
    "\u{1F4DD}",        // 📝
    "\u{1F680}",        // 🚀
    "\u{2B50}",         // ⭐
    "\u{1F3AF}",        // 🎯
    "\u{1F512}",        // 🔒
];

/// Actions offered by the Callout toolbar and icon picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CalloutAction {
    ToggleIconPicker,
    SetIcon(String),
    SetBackground(String),
    Delete,
}

impl Overlays {
    /// Open or toggle the Callout emoji/icon picker for `block_id`.
    pub fn toggle_callout_icon_picker(&mut self, block_id: String) -> bool {
        if self.callout_icon_picker_block.as_deref() == Some(block_id.as_str()) {
            self.callout_icon_picker_block = None;
        } else {
            self.callout_icon_picker_block = Some(block_id);
        }
        true
    }

    /// Close the Callout emoji/icon picker if open.
    pub fn close_callout_icon_picker(&mut self) -> bool {
        self.callout_icon_picker_block.take().is_some()
    }

    pub(super) fn handle_callout_action(
        &mut self,
        block_id: &str,
        action: &CalloutAction,
        effects: &mut OverlayEffects,
    ) {
        match action {
            CalloutAction::ToggleIconPicker => {
                effects.redraw = self.toggle_callout_icon_picker(block_id.to_string());
            }
            CalloutAction::SetIcon(icon_val) => {
                self.callout_icon_picker_block = None;
                effects.edits.push(DocEdit::SetCalloutIcon {
                    block_id: block_id.to_string(),
                    unicode: icon_val.clone(),
                });
                effects.redraw = true;
            }
            CalloutAction::SetBackground(bg) => {
                let wire = if bg.eq_ignore_ascii_case("default") {
                    "grey".to_string()
                } else {
                    bg.clone()
                };
                effects.edits.push(DocEdit::SetProp {
                    block_id: block_id.to_string(),
                    key: "prop:backgroundColorName",
                    value: y_octo::Any::String(wire),
                });
                effects.redraw = true;
            }
            CalloutAction::Delete => {
                self.callout_icon_picker_block = None;
            }
        }
    }

    pub(super) fn render_callout_toolbar<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        self.callout_toolbar_rect = None;
        self.callout_icon_picker_rect = None;
        if scene.page_readonly {
            return Vec::new();
        }
        let Some(block_id) = scene
            .selected_callout_block
            .or(self.callout_icon_picker_block.as_deref())
        else {
            return Vec::new();
        };
        let block_id_owned = block_id.to_string();
        let Some(flow_block) = scene.layout.block(block_id) else {
            return Vec::new();
        };
        let block_world = flow_block.rect();
        if !scene.anchor_visible(&block_world) {
            return Vec::new();
        }
        let Some((current_icon, raw_bg)) =
            scene
                .snapshot
                .block(block_id)
                .and_then(|n| match &n.content {
                    BlockContent::Callout {
                        icon,
                        background_color,
                        ..
                    } => Some((
                        icon.trim().to_string(),
                        background_color
                            .as_deref()
                            .map(str::trim)
                            .unwrap_or("")
                            .to_ascii_lowercase(),
                    )),
                    _ => None,
                })
        else {
            return Vec::new();
        };

        let touch = scene.is_touch || scene.form_factor != crate::block_flow::FormFactor::Desktop;
        let btn_h = if touch { 44.0 } else { TOOLBAR_BUTTON };
        let btn_w = if touch { 44.0 } else { TOOLBAR_BUTTON };
        let vp = scene.popover_viewport();
        let pad = TOOLBAR_PADDING;
        let chrome = 2.0 * (pad + POPOVER_BORDER);
        let max_w = (vp.w - 2.0 * POPOVER_EDGE_MARGIN).max(200.0);
        let hover_bg = palette.hover;
        let danger = palette
            .theme
            .css_var("--affine-error-color")
            .unwrap_or(palette.icon);
        let picker_open =
            self.callout_icon_picker_block.as_deref() == Some(block_id_owned.as_str());

        let icon_btn_ev = OverlayEvent::CalloutAction {
            block_id: block_id_owned.clone(),
            action: CalloutAction::ToggleIconPicker,
        };
        let icon_snap_label = if current_icon.is_empty() {
            "Add icon".to_string()
        } else {
            current_icon.clone()
        };
        let mut icon_btn = div()
            .id("callout-tb-icon")
            .flex_none()
            .w(px(btn_w))
            .h(px(btn_h))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(picker_open, |el| el.bg(palette.brand.opacity(0.14)))
            .hover(move |s| s.bg(hover_bg))
            .text_size(px(15.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit(cx, move |_: &ClickEvent| icon_btn_ev.clone()))
            .snapshot(
                "overlay.callout_toolbar.icon",
                Some("overlay.callout_toolbar"),
            )
            .snapshot_focused(picker_open)
            .snapshot_text(icon_snap_label);
        icon_btn = if current_icon.is_empty() {
            icon_btn.child(icon("InformationIcon", 16.0, palette.icon))
        } else {
            icon_btn.child(current_icon.clone())
        };

        let del_ev = OverlayEvent::CalloutAction {
            block_id: block_id_owned.clone(),
            action: CalloutAction::Delete,
        };
        let del_btn = div()
            .id("callout-tb-delete")
            .flex_none()
            .w(px(btn_w))
            .h(px(btn_h))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit(cx, move |_: &ClickEvent| del_ev.clone()))
            .snapshot(
                "overlay.callout_toolbar.delete",
                Some("overlay.callout_toolbar"),
            )
            .child(icon("DeleteIcon", 16.0, danger));

        let mut out = Vec::new();
        let rect = if touch {
            let hit_box = 44.0_f32;
            let dot = 24.0_f32;
            let gap = 2.0_f32;
            let sep_slot = 9.0_f32;
            let content_w = 9.0 * hit_box + 8.0 * gap;
            let pinned_w = 2.0 * (btn_w + sep_slot) + 4.0 * gap;
            let width = (content_w + pinned_w + chrome).min(max_w).round();
            let height = (btn_h + chrome).round();
            let avail_w = (width - chrome - pinned_w).max(hit_box);
            let max_scroll = (content_w - avail_w).max(0.0).ceil();
            let scroll_key = format!("co:{block_id_owned}");
            let scroll_x = self.sync_touch_bar_scroll(&scroll_key, max_scroll);

            let rect = FlowRect::new(
                (vp.x + (vp.w - width) * 0.5).round(),
                (vp.bottom() - height - POPOVER_EDGE_MARGIN).round(),
                width,
                height,
            );
            self.callout_toolbar_rect = Some(rect);

            let mut swatch_items: Vec<(f32, Box<dyn FnOnce(bool) -> AnyElement>)> = Vec::new();
            for (name, css_var) in CALLOUT_BG_COLORS {
                let selected = if name == "default" {
                    raw_bg.is_empty() || raw_bg == "default"
                } else {
                    raw_bg == name
                };
                let fill = palette
                    .theme
                    .css_var(css_var)
                    .unwrap_or(palette.background_secondary);
                let border_col = if selected {
                    palette.brand
                } else {
                    palette.border
                };
                let ev = OverlayEvent::CalloutAction {
                    block_id: block_id_owned.clone(),
                    action: CalloutAction::SetBackground(name.to_string()),
                };
                let click_handler = emit(cx, move |_: &ClickEvent| ev.clone());
                swatch_items.push((
                    hit_box,
                    Box::new(move |fully_visible| {
                        let mut el = div()
                            .id(SharedString::from(format!("callout-bg-{name}")))
                            .w(px(hit_box))
                            .h(px(hit_box))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(click_handler)
                            .child(
                                div()
                                    .w(px(dot))
                                    .h(px(dot))
                                    .rounded(px(dot * 0.5))
                                    .bg(fill)
                                    .border_1()
                                    .border_color(border_col),
                            );
                        if fully_visible {
                            el = el
                                .snapshot(
                                    SharedString::from(format!(
                                        "overlay.callout_toolbar.bg.{name}"
                                    )),
                                    Some("overlay.callout_toolbar"),
                                )
                                .snapshot_focused(selected)
                                .snapshot_text(name);
                        }
                        el.into_any_element()
                    }),
                ));
            }
            let strip = Self::build_touch_scroll_strip(
                avail_w,
                btn_h,
                gap,
                scroll_x,
                palette,
                swatch_items,
            );
            let bar = place(rect)
                .id("callout-toolbar")
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down_out(|_: &MouseDownEvent, _, _| {})
                .on_scroll(emit(cx, move |event: &ScrollEvent| {
                    let (dx, dy) = crate::scroll::wheel_delta(event, rect.h);
                    OverlayEvent::TouchContextBarScroll(crate::scroll::dominant_axis_delta(dx, dy))
                }))
                .p(px(pad))
                .rounded(px(TOOLBAR_RADIUS))
                .bg(palette.panel)
                .border_1()
                .border_color(palette.border)
                .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
                .flex()
                .items_center()
                .gap(px(gap))
                .snapshot("overlay.callout_toolbar", Some("root.canvas"))
                .child(icon_btn)
                .child(
                    div()
                        .flex_none()
                        .w(px(sep_slot))
                        .h(px(btn_h))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().w(px(1.0)).h(px(16.0)).bg(palette.divider)),
                )
                .child(strip)
                .child(
                    div()
                        .flex_none()
                        .w(px(sep_slot))
                        .h(px(btn_h))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().w(px(1.0)).h(px(16.0)).bg(palette.divider)),
                )
                .child(del_btn);
            out.push(bar.into_any_element());
            rect
        } else {
            let swatch = 22.0_f32;
            let swatch_gap = 4.0_f32;
            let bar_gap = 6.0_f32;
            let raw_w =
                chrome + btn_w + 9.0 * swatch + 8.0 * swatch_gap + btn_w + 2.0 + 4.0 * bar_gap;
            let width = raw_w.min(max_w).round();
            let height = (btn_h + chrome).round();
            let rect = place_popover(
                scene.world_to_screen(&block_world),
                (width, height),
                vp,
                Placement::Above,
                POPOVER_GAP,
                POPOVER_EDGE_MARGIN,
            )
            .rect;
            self.callout_toolbar_rect = Some(rect);

            let mut swatches = div().flex().items_center().gap(px(swatch_gap));
            for (name, css_var) in CALLOUT_BG_COLORS {
                let selected = if name == "default" {
                    raw_bg.is_empty() || raw_bg == "default"
                } else {
                    raw_bg == name
                };
                let fill = palette
                    .theme
                    .css_var(css_var)
                    .unwrap_or(palette.background_secondary);
                let ev = OverlayEvent::CalloutAction {
                    block_id: block_id_owned.clone(),
                    action: CalloutAction::SetBackground(name.to_string()),
                };
                swatches = swatches.child(
                    div()
                        .id(SharedString::from(format!("callout-bg-{name}")))
                        .flex_none()
                        .w(px(swatch))
                        .h(px(swatch))
                        .rounded(px(swatch * 0.5))
                        .bg(fill)
                        .border_1()
                        .border_color(if selected {
                            palette.brand
                        } else {
                            palette.border
                        })
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(emit(cx, move |_: &ClickEvent| ev.clone()))
                        .snapshot(
                            SharedString::from(format!("overlay.callout_toolbar.bg.{name}")),
                            Some("overlay.callout_toolbar"),
                        )
                        .snapshot_focused(selected)
                        .snapshot_text(name),
                );
            }
            let bar = place(rect)
                .id("callout-toolbar")
                .block_mouse_except_scroll()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down_out(|_: &MouseDownEvent, _, _| {})
                .p(px(pad))
                .rounded(px(TOOLBAR_RADIUS))
                .bg(palette.panel)
                .border_1()
                .border_color(palette.border)
                .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
                .flex()
                .items_center()
                .justify_center()
                .gap(px(bar_gap))
                .snapshot("overlay.callout_toolbar", Some("root.canvas"))
                .child(icon_btn)
                .child(div().flex_none().w(px(1.0)).h(px(16.0)).bg(palette.divider))
                .child(swatches)
                .child(div().flex_none().w(px(1.0)).h(px(16.0)).bg(palette.divider))
                .child(del_btn);
            out.push(bar.into_any_element());
            rect
        };

        if picker_open {
            let tile = if touch { 44.0_f32 } else { 30.0_f32 };
            let remove_h = if touch { 44.0_f32 } else { 24.0_f32 };
            let picker_w = 2.0 * (8.0 + POPOVER_BORDER) + 6.0 * tile + 5.0 * 4.0;
            let picker_h = 2.0 * (8.0 + POPOVER_BORDER) + 2.0 * tile + 4.0 + 4.0 + remove_h;
            let pref = if touch {
                Placement::Above
            } else {
                Placement::BelowStart
            };
            let placed = place_popover(
                rect,
                (picker_w, picker_h),
                vp,
                pref,
                4.0,
                POPOVER_EDGE_MARGIN,
            );
            self.callout_icon_picker_rect = Some(placed.rect);
            let mut grid = div().flex().flex_wrap().gap(px(4.0));
            for (idx, emoji) in CALLOUT_ICON_PRESETS.iter().enumerate() {
                let is_cur_emoji = current_icon == *emoji;
                let brand_tint = palette.brand.opacity(0.14);
                let brand_border = palette.brand;
                let ev = OverlayEvent::CalloutAction {
                    block_id: block_id_owned.clone(),
                    action: CalloutAction::SetIcon((*emoji).to_string()),
                };
                grid = grid.child(
                    div()
                        .id(SharedString::from(format!("callout-emoji-{idx}")))
                        .flex_none()
                        .w(px(tile))
                        .h(px(tile))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .when(is_cur_emoji, |el| {
                            el.bg(brand_tint).border_1().border_color(brand_border)
                        })
                        .hover(move |s| s.bg(hover_bg))
                        .text_size(px(TYPOGRAPHY.font_base_px))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(emit(cx, move |_: &ClickEvent| ev.clone()))
                        .snapshot(
                            SharedString::from(format!("overlay.callout_icon_picker.item.{idx}")),
                            Some("overlay.callout_icon_picker"),
                        )
                        .snapshot_text(*emoji)
                        .child(*emoji),
                );
            }
            let remove_ev = OverlayEvent::CalloutAction {
                block_id: block_id_owned,
                action: CalloutAction::SetIcon(String::new()),
            };
            let remove_btn = div()
                .id("callout-emoji-remove")
                .flex_none()
                .w_full()
                .h(px(remove_h))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |_: &ClickEvent| remove_ev.clone()))
                .snapshot(
                    "overlay.callout_icon_picker.remove",
                    Some("overlay.callout_icon_picker"),
                )
                .snapshot_text("Remove")
                .child("Remove");
            let picker = place(placed.rect)
                .id("callout-icon-picker")
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down_out(emit(cx, |_: &MouseDownEvent| {
                    OverlayEvent::CloseCalloutIconPicker
                }))
                .p(px(8.0))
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
                .flex()
                .flex_col()
                .gap(px(4.0))
                .snapshot("overlay.callout_icon_picker", Some("root.canvas"))
                .child(grid)
                .child(remove_btn);
            out.push(picker.into_any_element());
        }
        out
    }
}
