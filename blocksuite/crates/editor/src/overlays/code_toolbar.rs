//! Desktop hover-only code block toolbar (`AffineCodeToolbarWidget`) and `⋮` More menu.

use blocksuite_playground_doc::read::BlockContent;
use ui::{
    AnyElement, ClickEvent, Context, FontWeight, Hsla, MouseButton, MouseDownEvent, SharedString,
    Window, div, prelude::*, px,
};

use crate::{
    block_flow::{
        CODE_PADDING, CodePreviewKind, FlowBlock, FlowRect, FormFactor, PAGE_SURFACE_ID,
        PageViewport, code_line_number_default,
    },
    theme::Palette,
};

use super::{
    COPY_BUTTON_SIZE, EaseOut, OverlayEvent, OverlayHost, OverlayScene, Overlays,
    POPOVER_EDGE_MARGIN, POPOVER_GAP, Placement, Presence, display_code_language, emit, icon,
    place, place_popover,
};

/// Delay before the code toolbar begins fading out after the pointer leaves the code block.
pub const CODE_TOOLBAR_LEAVE_DELAY_MS: f64 = 250.0;
/// Opacity fade duration for the code toolbar (`100 ms`).
pub const CODE_TOOLBAR_FADE_MS: f64 = 100.0;
/// Width of the code block `⋮` More menu popover.
pub const CODE_MORE_MENU_WIDTH: f32 = 188.0;

const CODE_ICON_BTN: f32 = 24.0;
const CODE_TOOLBAR_H: f32 = 28.0;

/// Hover & fade state of the desktop code block toolbar.
#[derive(Clone, Debug, PartialEq)]
pub struct CodeToolbarHover {
    pub block_id: String,
    pub fade: EaseOut,
    pub leave_at_ms: Option<f64>,
    pub closing: bool,
}

impl CodeToolbarHover {
    fn opening(block_id: String, now_ms: f64) -> Self {
        Self {
            block_id,
            fade: EaseOut::with_duration(0.0, 1.0, now_ms, CODE_TOOLBAR_FADE_MS),
            leave_at_ms: None,
            closing: false,
        }
    }

    pub(super) fn alpha(&self, now_ms: f64) -> f32 {
        self.fade.value_at(now_ms) as f32
    }

    pub(super) fn in_flight(&self, now_ms: f64) -> bool {
        !self.fade.is_finished(now_ms) || self.leave_at_ms.is_some() || self.closing
    }

    pub(super) fn gone(&self, now_ms: f64) -> bool {
        self.closing && self.fade.is_finished(now_ms)
    }
}

/// Action dispatched from the code block `⋮` More menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeMoreActionKind {
    Wrap,
    LineNumber,
    Duplicate,
    Delete,
}

/// Open state of the code block `⋮` More menu popover (`overlay.code_more_menu`).
#[derive(Clone, Debug, PartialEq)]
pub struct CodeMoreMenuState {
    pub block_id: String,
    pub anchor_screen: FlowRect,
    pub presence: Presence,
    pub rect: Option<FlowRect>,
}

fn toggle_switch(on: bool, palette: &Palette) -> AnyElement {
    let track_bg = if on { palette.brand } else { palette.border };
    let knob_x = if on { 14.0 } else { 2.0 };
    div()
        .relative()
        .flex_none()
        .w(px(28.0))
        .h(px(16.0))
        .rounded(px(8.0))
        .bg(track_bg)
        .child(
            div()
                .absolute()
                .left(px(knob_x))
                .top(px(2.0))
                .w(px(12.0))
                .h(px(12.0))
                .rounded(px(6.0))
                .bg(palette.on_accent),
        )
        .into_any_element()
}

impl Overlays {
    /// Active code block `⋮` More menu state, if open (not closing).
    pub fn code_more_menu(&self) -> Option<&CodeMoreMenuState> {
        self.code_more_menu.as_ref().filter(|m| !m.presence.closing)
    }

    /// Dismiss the code block `⋮` More menu with a fade-out transition.
    pub fn close_code_more_menu(&mut self, now_ms: f64) -> bool {
        match self.code_more_menu.as_mut().filter(|m| !m.presence.closing) {
            Some(menu) => {
                menu.presence.close(now_ms);
                true
            }
            None => false,
        }
    }

    /// Toggle the code block `⋮` More menu anchored to `anchor_screen`.
    pub(super) fn toggle_code_more_menu(
        &mut self,
        block_id: String,
        anchor_screen: FlowRect,
        now_ms: f64,
    ) {
        if self
            .code_more_menu()
            .is_some_and(|m| m.block_id == block_id)
        {
            self.close_code_more_menu(now_ms);
            return;
        }
        self.close_code_lang_picker(now_ms);
        self.close_block_menu(now_ms);
        self.close_context_menu(now_ms);
        let presence = match self.code_more_menu.take() {
            Some(prev) => prev.presence.reopened(now_ms),
            None => Presence::opening(now_ms),
        };
        self.code_more_menu = Some(CodeMoreMenuState {
            block_id,
            anchor_screen,
            presence,
            rect: None,
        });
    }

    /// Reconcile the desktop code toolbar's hover, 250 ms leave delay, and 100 ms opacity fade.
    pub(super) fn sync_code_toolbar_hover(&mut self, scene: &OverlayScene<'_>, now_ms: f64) {
        if scene.form_factor != FormFactor::Desktop {
            self.code_toolbar_hover = None;
            return;
        }
        let suppressed = scene.selection.is_some()
            || scene.selected_image_block.is_some()
            || scene.selected_bookmark_block.is_some()
            || scene.selected_callout_block.is_some()
            || scene.selected_latex_block.is_some();

        let pinned_block = self
            .code_lang_picker()
            .map(|p| p.block_id.as_str())
            .or_else(|| self.code_more_menu().map(|m| m.block_id.as_str()))
            .or_else(|| self.copied_block());

        let hovered_code = (!suppressed)
            .then(|| self.hovered.as_deref())
            .flatten()
            .filter(|id| {
                scene
                    .layout
                    .block(id)
                    .is_some_and(|b| matches!(b.body.kind, crate::block_flow::FlowKind::Code))
            });

        let active_target = pinned_block.or(hovered_code).map(str::to_string);

        if let Some(target_id) = active_target {
            match self.code_toolbar_hover.as_mut() {
                Some(state) if state.block_id == target_id => {
                    state.leave_at_ms = None;
                    if state.closing {
                        let cur = state.fade.value_at(now_ms);
                        state.fade = EaseOut::with_duration(cur, 1.0, now_ms, CODE_TOOLBAR_FADE_MS);
                        state.closing = false;
                    }
                }
                _ => {
                    self.code_toolbar_hover = Some(CodeToolbarHover::opening(target_id, now_ms));
                }
            }
            return;
        }

        if let Some(state) = self.code_toolbar_hover.as_mut() {
            if suppressed {
                if !state.closing {
                    let cur = state.fade.value_at(now_ms);
                    state.fade = EaseOut::with_duration(cur, 0.0, now_ms, CODE_TOOLBAR_FADE_MS);
                    state.closing = true;
                    state.leave_at_ms = None;
                }
            } else if !state.closing {
                let leave_start = *state.leave_at_ms.get_or_insert(now_ms);
                if now_ms >= leave_start + CODE_TOOLBAR_LEAVE_DELAY_MS {
                    let cur = state.fade.value_at(now_ms);
                    let fade_start = leave_start + CODE_TOOLBAR_LEAVE_DELAY_MS;
                    state.fade = EaseOut::with_duration(cur, 0.0, fade_start, CODE_TOOLBAR_FADE_MS);
                    state.closing = true;
                    state.leave_at_ms = None;
                }
            }
            if state.gone(now_ms) || scene.layout.block(&state.block_id).is_none() {
                self.code_toolbar_hover = None;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_code_toolbar<V: OverlayHost>(
        &self,
        block: &FlowBlock,
        rect: FlowRect,
        scene: &OverlayScene<'_>,
        viewport: PageViewport,
        palette: &Palette,
        hover_filled: Hsla,
        now_ms: f64,
        cx: &mut Context<V>,
        elements: &mut Vec<AnyElement>,
    ) {
        if scene.form_factor != FormFactor::Desktop {
            return;
        }
        let Some(hover_state) = self
            .code_toolbar_hover
            .as_ref()
            .filter(|s| s.block_id == block.block_id)
        else {
            return;
        };
        let alpha = hover_state.alpha(now_ms);
        if hover_state.closing && alpha <= 0.0 {
            return;
        }
        let interactive = !hover_state.closing;
        let alpha = if interactive { alpha.max(0.01) } else { alpha };

        let copied = self.copied_block() == Some(block.block_id.as_str());
        let (code_lang, code_collapsed) = scene
            .snapshot
            .block(&block.block_id)
            .and_then(|n| match &n.content {
                BlockContent::Code { language, .. } => Some((
                    language.as_str(),
                    n.props
                        .get("prop:collapsed")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                )),
                _ => None,
            })
            .unwrap_or(("", false));

        let preview_kind = CodePreviewKind::from_language(code_lang)
            .filter(|k| crate::block_flow::code_preview_supported(*k));
        let in_preview = block.body.text.is_none();

        let (_, pad_x) = CODE_PADDING;
        let bar_rect = FlowRect::new(
            rect.x + pad_x,
            rect.y + 4.0,
            (rect.w - 2.0 * pad_x).max(40.0),
            CODE_TOOLBAR_H,
        );
        if !viewport.intersects(&bar_rect) {
            return;
        }
        let bar_visible = viewport.fully_visible(&bar_rect);

        let btn_bg = palette
            .theme
            .css_var("--affine-v2-button-secondary")
            .unwrap_or(palette.panel);
        let shadow_1 = palette.theme.shadows("--affine-shadow-1");
        let hover_overlay = palette.hover;

        // Left group: language-list-button + optional [Code | Preview] segmented switcher.
        let lang_display = display_code_language(code_lang);
        let lang_ev = OverlayEvent::OpenCodeLangPicker(block.block_id.clone());
        let mut lang_btn = div()
            .id(SharedString::from(format!("code-lang-{}", block.block_id)))
            .flex_none()
            .h(px(CODE_TOOLBAR_H))
            .px(px(4.0))
            .py(px(2.0))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_secondary)
            .child(lang_display.clone());
        if !scene.page_readonly {
            lang_btn = lang_btn.child(icon("ArrowDownSmallIcon", 16.0, palette.icon));
            if interactive {
                lang_btn = lang_btn
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_overlay))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(emit(cx, move |_: &ClickEvent| lang_ev.clone()));
            }
        }
        if bar_visible {
            lang_btn = lang_btn
                .snapshot(
                    SharedString::from(format!("{}.language", block.snapshot_id)),
                    Some(PAGE_SURFACE_ID),
                )
                .snapshot_text(lang_display);
        }

        let mut left_group = div().flex().items_center().gap(px(6.0)).child(lang_btn);

        if preview_kind.is_some() {
            let seg_bg = palette
                .theme
                .css_var("--affine-v2-layer-background-secondary")
                .unwrap_or(palette.background_secondary);
            let seg_btn = palette
                .theme
                .css_var("--affine-v2-segment-button")
                .unwrap_or(palette.panel);
            let seg_shadow = palette.theme.shadows("--affine-button-shadow");
            let make_seg =
                |label: &'static str, suffix: &'static str, active: bool, cx: &mut Context<V>| {
                    let ev = OverlayEvent::ToggleCodePreview(block.block_id.clone());
                    let mut el = div()
                        .id(SharedString::from(format!(
                            "code-seg-{suffix}-{}",
                            block.block_id
                        )))
                        .h(px(20.0))
                        .px(px(6.0))
                        .rounded(px(3.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .font_weight(if active {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        })
                        .when(active, |d| d.bg(seg_btn).shadow(seg_shadow.clone().into()))
                        .child(label);
                    if interactive && !active {
                        el = el
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_overlay))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(emit(cx, move |_: &ClickEvent| ev.clone()));
                    }
                    if bar_visible {
                        el = el
                            .snapshot(
                                SharedString::from(format!("{}.{suffix}", block.snapshot_id)),
                                Some(PAGE_SURFACE_ID),
                            )
                            .snapshot_focused(active)
                            .snapshot_text(label);
                    }
                    el
                };
            let seg = div()
                .flex_none()
                .h(px(24.0))
                .p(px(2.0))
                .rounded(px(4.0))
                .bg(seg_bg)
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(make_seg("Code", "preview_code", !in_preview, cx))
                .child(make_seg("Preview", "preview", in_preview, cx));
            left_group = left_group.child(seg);
        }

        // Right group: borderless icon-only buttons (`button/secondary` + `--affine-shadow-1`, radius 4).
        let mut right_group = div().flex().items_center().gap(px(4.0));

        // 1. Copy (approved fixed 28x28 in-place DoneIcon swap + toast)
        let copy_ev = OverlayEvent::CopyCode(block.block_id.clone());
        let copy_glyph = if copied {
            icon("DoneIcon", 16.0, palette.brand)
        } else {
            icon("CopyIcon", 16.0, palette.icon)
        };
        let mut copy_btn = div()
            .id(SharedString::from(format!("copy-{}", block.block_id)))
            .flex_none()
            .w(px(COPY_BUTTON_SIZE))
            .h(px(COPY_BUTTON_SIZE))
            .rounded(px(4.0))
            .bg(btn_bg)
            .shadow(shadow_1.clone().into())
            .flex()
            .items_center()
            .justify_center()
            .child(copy_glyph);
        if interactive {
            copy_btn = copy_btn
                .cursor_pointer()
                .hover(move |s| s.bg(hover_filled))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |_: &ClickEvent| copy_ev.clone()));
        }
        if bar_visible {
            copy_btn = copy_btn
                .snapshot(
                    SharedString::from(format!("{}.copy", block.snapshot_id)),
                    Some(PAGE_SURFACE_ID),
                )
                .snapshot_focused(copied)
                .snapshot_text(if copied { "Copied" } else { "Copy" });
        }
        right_group = right_group.child(copy_btn);

        let make_icon_btn = |id_prefix: &'static str,
                             snap_suffix: &'static str,
                             icon_name: &'static str,
                             label: &'static str,
                             focused: bool,
                             ev: OverlayEvent,
                             cx: &mut Context<V>| {
            let mut el = div()
                .id(SharedString::from(format!(
                    "{id_prefix}-{}",
                    block.block_id
                )))
                .flex_none()
                .w(px(CODE_ICON_BTN))
                .h(px(CODE_ICON_BTN))
                .rounded(px(4.0))
                .bg(btn_bg)
                .shadow(shadow_1.clone().into())
                .flex()
                .items_center()
                .justify_center()
                .child(icon(icon_name, 16.0, palette.icon));
            if interactive {
                el = el
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_filled))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(emit(cx, move |_: &ClickEvent| ev.clone()));
            }
            if bar_visible {
                el = el
                    .snapshot(
                        SharedString::from(format!("{}.{snap_suffix}", block.snapshot_id)),
                        Some(PAGE_SURFACE_ID),
                    )
                    .snapshot_focused(focused)
                    .snapshot_text(label);
            }
            el
        };

        // 2. Collapse / Expand (24x24, always shown when !readonly, no >8 line threshold)
        if !scene.page_readonly {
            let fold_icon = if code_collapsed {
                "ExpandIcon"
            } else {
                "CollapseIcon"
            };
            let fold_label = if code_collapsed { "Expand" } else { "Collapse" };
            right_group = right_group.child(make_icon_btn(
                "fold",
                "collapse",
                fold_icon,
                fold_label,
                code_collapsed,
                OverlayEvent::ToggleCodeCollapsed(block.block_id.clone()),
                cx,
            ));

            // 3. Caption (24x24, CaptionIcon, no brand active tint)
            right_group = right_group.child(make_icon_btn(
                "code-cap",
                "caption_btn",
                "CaptionIcon",
                "Caption",
                false,
                OverlayEvent::EditCaption {
                    block_id: block.block_id.clone(),
                },
                cx,
            ));
        }

        // 4. More ⋮ (24x24, MoreVerticalIcon)
        let more_world = FlowRect::new(
            bar_rect.right() - CODE_ICON_BTN,
            bar_rect.y + (CODE_TOOLBAR_H - CODE_ICON_BTN) * 0.5,
            CODE_ICON_BTN,
            CODE_ICON_BTN,
        );
        let more_anchor_screen = scene.world_to_screen(&more_world);
        let more_open = self
            .code_more_menu()
            .is_some_and(|m| m.block_id == block.block_id);
        right_group = right_group.child(make_icon_btn(
            "code-more",
            "more",
            "MoreVerticalIcon",
            "More",
            more_open,
            OverlayEvent::ToggleCodeMoreMenu {
                block_id: block.block_id.clone(),
                anchor: more_anchor_screen,
            },
            cx,
        ));

        let mut bar = place(viewport.to_local(&bar_rect))
            .id(SharedString::from(format!(
                "code-toolbar-{}",
                block.block_id
            )))
            .flex()
            .items_center()
            .gap(px(4.0))
            .opacity(alpha)
            .child(left_group)
            .child(div().flex_1())
            .child(right_group);
        if bar_visible {
            bar = bar.snapshot(
                SharedString::from(format!("{}.toolbar", block.snapshot_id)),
                Some(PAGE_SURFACE_ID),
            );
        }
        elements.push(bar.into_any_element());
    }

    pub(super) fn render_code_more_menu<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        _window: &mut Window,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let menu = self.code_more_menu.as_mut()?;
        menu.rect = None;
        let progress = menu.presence.progress(now_ms);
        if menu.presence.closing && progress <= 0.0 {
            return None;
        }
        let interactive = !menu.presence.closing;
        let progress = if interactive {
            progress.max(0.01)
        } else {
            progress
        };

        let block_id = menu.block_id.clone();
        let node = scene.snapshot.block(&block_id)?;
        let (code_wrap, code_line_number) = match &node.content {
            BlockContent::Code { wrap, .. } => (
                *wrap,
                node.props
                    .get("prop:lineNumber")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(code_line_number_default(scene.form_factor)),
            ),
            _ => return None,
        };

        let row_h = 30.0_f32;
        let pad = 4.0_f32;
        let mut content_h = 2.0 * row_h;
        if !scene.page_readonly {
            content_h += 9.0 + 2.0 * row_h;
        }
        let height = content_h + 2.0 * pad + 2.0;

        // Right-align the menu to the ⋮ button's right edge.
        let mut anchor = menu.anchor_screen;
        anchor.x = (anchor.right() - CODE_MORE_MENU_WIDTH).max(POPOVER_EDGE_MARGIN);
        let placed = place_popover(
            anchor,
            (CODE_MORE_MENU_WIDTH, height),
            scene.popover_viewport(),
            Placement::BelowStart,
            POPOVER_GAP,
            POPOVER_EDGE_MARGIN,
        );
        menu.rect = Some(placed.rect);

        let hover_bg = palette.hover;
        let err_bg = palette
            .theme
            .css_var("--affine-background-error-color")
            .unwrap_or(ui::rgb(0xfee2e2).into());
        let err_fg = palette
            .theme
            .css_var("--affine-error-color")
            .unwrap_or(ui::rgb(0xeb4335).into());

        let make_toggle_row = |suffix: &'static str,
                               icon_name: Option<&'static str>,
                               label: &'static str,
                               on: bool,
                               ev: OverlayEvent,
                               cx: &mut Context<V>| {
            let mut left = div().flex().items_center().gap(px(8.0));
            if let Some(name) = icon_name {
                left = left.child(icon(name, 16.0, palette.icon));
            } else {
                left = left.child(
                    div()
                        .w(px(16.0))
                        .h(px(16.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.icon)
                        .child("#"),
                );
            }
            left = left.child(label);
            let mut row = div()
                .id(SharedString::from(format!("code-more-{suffix}")))
                .h(px(row_h))
                .px(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .text_size(px(13.0))
                .text_color(palette.text_primary)
                .child(left)
                .child(div().flex_1())
                .child(toggle_switch(on, palette))
                .snapshot(
                    SharedString::from(format!("overlay.code_more_menu.{suffix}")),
                    Some("overlay.code_more_menu"),
                )
                .snapshot_focused(on)
                .snapshot_text(label);
            if interactive {
                row = row
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(emit(cx, move |_: &ClickEvent| ev.clone()));
            }
            row
        };

        let wrap_icon = if code_wrap {
            "CancelWrapIcon"
        } else {
            "WrapIcon"
        };
        let mut root = place(placed.rect)
            .id("code-more-menu")
            .flex()
            .flex_col()
            .p(px(pad))
            .rounded(px(8.0))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(palette.theme.shadows("--affine-overlay-shadow").into())
            .opacity(progress)
            .snapshot("overlay.code_more_menu", Some("root.canvas"))
            .snapshot_focused(interactive)
            .child(make_toggle_row(
                "wrap",
                Some(wrap_icon),
                "Wrap code",
                code_wrap,
                OverlayEvent::CodeMoreAction {
                    block_id: block_id.clone(),
                    action: CodeMoreActionKind::Wrap,
                },
                cx,
            ))
            .child(make_toggle_row(
                "line_number",
                None,
                "Line number",
                code_line_number,
                OverlayEvent::CodeMoreAction {
                    block_id: block_id.clone(),
                    action: CodeMoreActionKind::LineNumber,
                },
                cx,
            ));

        if !scene.page_readonly {
            root = root.child(div().h(px(1.0)).my(px(4.0)).bg(palette.divider));
            let dup_ev = OverlayEvent::CodeMoreAction {
                block_id: block_id.clone(),
                action: CodeMoreActionKind::Duplicate,
            };
            let mut dup_row = div()
                .id("code-more-duplicate")
                .h(px(row_h))
                .px(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(13.0))
                .text_color(palette.text_primary)
                .child(icon("DuplicateIcon", 16.0, palette.icon))
                .child("Duplicate")
                .snapshot(
                    "overlay.code_more_menu.duplicate",
                    Some("overlay.code_more_menu"),
                )
                .snapshot_text("Duplicate");
            if interactive {
                dup_row = dup_row
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(emit(cx, move |_: &ClickEvent| dup_ev.clone()));
            }

            let del_ev = OverlayEvent::CodeMoreAction {
                block_id,
                action: CodeMoreActionKind::Delete,
            };
            let mut del_row = div()
                .id("code-more-delete")
                .h(px(row_h))
                .px(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(13.0))
                .text_color(palette.text_primary)
                .child(icon("DeleteIcon", 16.0, palette.icon))
                .child("Delete")
                .snapshot(
                    "overlay.code_more_menu.delete",
                    Some("overlay.code_more_menu"),
                )
                .snapshot_text("Delete");
            if interactive {
                del_row = del_row
                    .cursor_pointer()
                    .hover(move |s| s.bg(err_bg).text_color(err_fg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(emit(cx, move |_: &ClickEvent| del_ev.clone()));
            }
            root = root.child(dup_row).child(del_row);
        }

        if interactive {
            root = root
                .occlude()
                .on_mouse_down_out(emit(cx, |_: &MouseDownEvent| {
                    OverlayEvent::CloseCodeMoreMenu
                }));
        }
        Some(root.into_any_element())
    }
}
