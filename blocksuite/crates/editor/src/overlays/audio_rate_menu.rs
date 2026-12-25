//! Playback rate dropdown menu (`0.5x` .. `3x`) for embedded `audio/*` attachment blocks,
//! matching AFFiNE `0.27.5` `AudioPlayer` (`audio-player.tsx:50,114-133`).

use ui::{AnyElement, ClickEvent, Context, MouseButton, SharedString, div, prelude::*, px};

use crate::{
    block_flow::{AUDIO_PLAYBACK_RATES, format_playback_rate},
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    AudioOverlayAction, BlockToolbarSubmenu, OverlayEvent, OverlayHost, OverlayScene, Overlays,
    POPOVER_EDGE_MARGIN, Placement, TOOLBAR_CHROME_BTN_RADIUS, TOOLBAR_CHROME_RADIUS,
    TOOLBAR_MENU_ICON, TOOLBAR_MENU_PADDING, TOOLBAR_MENU_ROW_H, chrome_panel_bg,
    dismiss_submenu_outside, emit, icon, place, place_popover,
};

/// Minimum width of a JS menu (`menu/styles.css.ts`), which every rate label fits.
const RATE_MENU_W: f32 = 180.0;
/// Space between two rows (`menu/styles.css.ts`).
const RATE_MENU_ROW_GAP: f32 = 4.0;
/// Space between the ends of a row and its content (`menu/styles.css.ts`).
const RATE_MENU_ROW_PADDING: f32 = 4.0;

impl Overlays {
    pub(super) fn render_audio_rate_menu<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        let Some(BlockToolbarSubmenu::AudioRate(block_id)) = self.block_submenu.as_ref() else {
            return Vec::new();
        };
        let block_id = block_id.clone();
        let Some(block) = scene.layout.block(&block_id) else {
            return Vec::new();
        };
        let Some(controls) = block.body.audio_controls() else {
            return Vec::new();
        };
        let current_rate = scene
            .audio_ui
            .as_ref()
            .and_then(|map| map.get(&block_id))
            .map_or(1.0, |ui| ui.rate);
        let rate_world = controls.rate_btn(current_rate).translated(block.x, block.y);
        let anchor = scene.world_to_screen(&rate_world);

        let count = AUDIO_PLAYBACK_RATES.len() as f32;
        let menu_h = 2.0 * TOOLBAR_MENU_PADDING
            + count * TOOLBAR_MENU_ROW_H
            + (count - 1.0) * RATE_MENU_ROW_GAP;
        let viewport = scene.popover_viewport();
        let placed = place_popover(
            anchor,
            (RATE_MENU_W, menu_h),
            viewport,
            Placement::BelowStart,
            4.0,
            POPOVER_EDGE_MARGIN,
        );

        let mut rows: Vec<AnyElement> = Vec::with_capacity(AUDIO_PLAYBACK_RATES.len());
        let hover_bg = palette.hover;
        for (idx, &rate) in AUDIO_PLAYBACK_RATES.iter().enumerate() {
            let selected = (rate - current_rate).abs() < 1e-3;
            let label = format_playback_rate(rate);
            let bid = block_id.clone();
            let ev = OverlayEvent::Audio {
                block_id: bid,
                action: AudioOverlayAction::SetRate(rate),
            };
            let mut row = div()
                .id(SharedString::from(format!(
                    "audio-rate-item-{block_id}-{idx}"
                )))
                .h(px(TOOLBAR_MENU_ROW_H))
                .px(px(RATE_MENU_ROW_PADDING))
                .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(TYPOGRAPHY.font_sm_px))
                .text_color(palette.text_primary)
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |_: &ClickEvent| ev.clone()))
                .child(label.clone())
                .child(div().flex_1());
            if selected {
                row = row.child(icon("DoneIcon", TOOLBAR_MENU_ICON, palette.brand));
            }
            row = row
                .snapshot(
                    ui::snap_id!("overlay.audio_rate_menu.item.{idx}"),
                    Some(ui::snap_id!("overlay.audio_rate_menu")),
                )
                .snapshot_text(label);
            rows.push(row.into_any_element());
        }

        let body = place(placed.rect)
            .id("audio-rate-menu")
            .p(px(TOOLBAR_MENU_PADDING))
            .rounded(px(TOOLBAR_CHROME_RADIUS))
            .bg(chrome_panel_bg(palette))
            .shadow(palette.theme.shadows("--affine-menu-shadow").into())
            .flex()
            .flex_col()
            .gap(px(RATE_MENU_ROW_GAP))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .snapshot(ui::snap_id!("overlay.audio_rate_menu"), None)
            .children(rows);
        let dismiss_anchor = if scene.is_touch || scene.form_factor.is_touch_form_factor() {
            let pad_x = ((44.0 - anchor.w).max(0.0) * 0.5).round();
            let pad_y = ((44.0 - anchor.h).max(0.0) * 0.5).round();
            crate::block_flow::FlowRect::new(
                anchor.x - pad_x,
                anchor.y - pad_y,
                anchor.w + 2.0 * pad_x,
                anchor.h + 2.0 * pad_y,
            )
        } else {
            anchor
        };
        vec![dismiss_submenu_outside(body, dismiss_anchor, cx).into_any_element()]
    }
}
