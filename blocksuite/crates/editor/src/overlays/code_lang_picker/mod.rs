//! Searchable, pixel-scrollable code-block language selector (`overlay.code_lang_picker`)
//! aligned 1:1 with BlockSuite's `affine-filterable-list`.

mod catalog;

pub use catalog::{
    CODE_LANGUAGE_CATALOG, CODE_LANGUAGES, CodeLanguageSpec, canonical_code_language,
    display_code_language, filter_code_languages, filter_code_languages_ordered,
};

use ui::{
    AnyElement, ClickEvent, Context, FontWeight, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    ScrollEvent, SharedString, Window, canvas, div, point, prelude::*, px,
};

use crate::{
    block_flow::{CODE_PADDING, FlowRect},
    scroll::{ScrollAxis, snap_device_pixel, wheel_delta},
    theme::Palette,
};

use super::{
    LinkBar, OverlayEvent, OverlayHost, OverlayScene, Overlays, POPOVER_EDGE_MARGIN, Placement,
    Presence, SingleLineInputSpec, TOOLBAR_RADIUS, emit, paint_single_line_input_inner_sized,
    place, place_popover,
};

const PICKER_WIDTH: f32 = 230.0;
const PICKER_PADDING: f32 = 8.0;
const PICKER_MAX_HEIGHT: f32 = 440.0;
const PICKER_EDGE_PAD: f32 = 12.0;
const PICKER_ANCHOR_OFFSET: f32 = 4.0;
const PICKER_FONT_PX: f32 = 14.0;
const PICKER_ROW_HEIGHT_DESKTOP: f32 = 32.0;
const PICKER_ROW_HEIGHT_TOUCH: f32 = 44.0;
const PICKER_SEARCH_HEIGHT_DESKTOP: f32 = 32.0;
const PICKER_SEARCH_HEIGHT_TOUCH: f32 = 40.0;
const PICKER_SEP_MARGIN: f32 = 8.0;
const PICKER_SEP_HEIGHT: f32 = 1.0;
const PICKER_SCROLLBAR_WIDTH: f32 = 4.0;
const PICKER_SCROLLBAR_GUTTER: f32 = 6.0;
const PICKER_MIN_THUMB: f32 = 24.0;
const MAX_RECENT_LANGUAGES: usize = 16;

fn paint_search_icon(color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let x = f32::from(bounds.origin.x);
            let y = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let cx = x + w * 0.44;
            let cy = y + h * 0.44;
            let r = w.min(h) * 0.28;
            let mut ring = ui::PathBuilder::stroke(px(1.5));
            const SEGMENTS: usize = 16;
            for i in 0..=SEGMENTS {
                let theta = (i as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
                let pt = point(px(cx + r * theta.cos()), px(cy + r * theta.sin()));
                if i == 0 {
                    ring.move_to(pt);
                } else {
                    ring.line_to(pt);
                }
            }
            ring.close();
            if let Ok(path) = ring.build() {
                window.paint_path(path, color);
            }
            let mut handle = ui::PathBuilder::stroke(px(1.5));
            let d = r * 0.72;
            handle.move_to(point(px(cx + d), px(cy + d)));
            handle.line_to(point(px(x + w * 0.84), px(y + h * 0.84)));
            if let Ok(path) = handle.build() {
                window.paint_path(path, color);
            }
        },
    )
    .flex_none()
    .w(px(16.0))
    .h(px(16.0))
    .into_any_element()
}

fn paint_done_icon(color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let x = f32::from(bounds.origin.x);
            let y = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let mut check = ui::PathBuilder::stroke(px(1.75));
            check.move_to(point(px(x + w * 0.20), px(y + h * 0.52)));
            check.line_to(point(px(x + w * 0.42), px(y + h * 0.72)));
            check.line_to(point(px(x + w * 0.80), px(y + h * 0.30)));
            if let Ok(path) = check.build() {
                window.paint_path(path, color);
            }
        },
    )
    .flex_none()
    .w(px(20.0))
    .h(px(20.0))
    .into_any_element()
}

/// Open state of the searchable code-block language picker.
#[derive(Clone, Debug, PartialEq)]
pub struct CodeLangPicker {
    pub block_id: String,
    pub current_lang: String,
    pub input: LinkBar,
    pub last_query: String,
    pub selected: usize,
    /// Subpixel vertical scroll offset in logical pixels (never rounded in state).
    pub scroll_offset: f32,
    /// Latest measured maximum scroll offset in logical pixels.
    pub max_scroll: f32,
    /// Latest measured list viewport height in logical pixels.
    pub list_height: f32,
    /// Active row height in logical pixels (`32.0` desktop, `44.0` touch).
    pub row_height: f32,
    pub presence: Presence,
    pub rect: Option<FlowRect>,
}

impl CodeLangPicker {
    /// Keep `selected` inside the visible pixel viewport after keyboard navigation.
    pub fn ensure_selected_visible(&mut self, total: usize) {
        if total == 0 {
            self.selected = 0;
            self.scroll_offset = 0.0;
            self.max_scroll = 0.0;
            return;
        }
        self.selected = self.selected.min(total - 1);
        let row_h = self.row_height.max(1.0);
        let content_h = total as f32 * row_h;
        let list_h = self.list_height.max(row_h);
        self.max_scroll = (content_h - list_h).max(0.0);
        let row_top = self.selected as f32 * row_h;
        let row_bottom = row_top + row_h;
        if row_top < self.scroll_offset {
            self.scroll_offset = row_top;
        } else if row_bottom > self.scroll_offset + list_h {
            self.scroll_offset = row_bottom - list_h;
        }
        self.scroll_offset = self.scroll_offset.clamp(0.0, self.max_scroll);
    }

    /// Apply a subpixel scroll delta in logical pixels via [`ScrollAxis`].
    pub fn scroll_by_px(&mut self, delta_y: f32) -> bool {
        let mut axis = ScrollAxis::new(self.scroll_offset, self.max_scroll);
        if axis.apply(delta_y) {
            self.scroll_offset = axis.offset;
            true
        } else {
            false
        }
    }
}

impl Overlays {
    /// Active (non-closing) code language picker.
    pub fn code_lang_picker(&self) -> Option<&CodeLangPicker> {
        self.code_lang_picker
            .as_ref()
            .filter(|p| !p.presence.closing)
    }

    /// Mutable access to the open code language picker.
    pub fn code_lang_picker_mut(&mut self) -> Option<&mut CodeLangPicker> {
        self.code_lang_picker
            .as_mut()
            .filter(|p| !p.presence.closing)
    }

    fn record_recent_code_language(&mut self, raw_lang: &str) {
        let canon = canonical_code_language(raw_lang);
        self.recent_code_languages.retain(|id| id != &canon);
        self.recent_code_languages.insert(0, canon);
        self.recent_code_languages.truncate(MAX_RECENT_LANGUAGES);
    }

    /// Open (or toggle off if already open for `block_id`) the searchable code language picker.
    pub fn open_code_lang_picker(&mut self, block_id: String, current_lang: &str, now_ms: f64) {
        self.open_code_lang_picker_internal(block_id, current_lang, false, now_ms);
    }

    pub(super) fn open_code_lang_picker_internal(
        &mut self,
        block_id: String,
        current_lang: &str,
        touch: bool,
        now_ms: f64,
    ) {
        if self
            .code_lang_picker()
            .is_some_and(|p| p.block_id == block_id)
        {
            self.close_code_lang_picker(now_ms);
            return;
        }
        self.close_slash(now_ms);
        self.close_linked_doc(now_ms);
        self.close_link_field();
        self.close_equation_editor_at(now_ms);
        self.close_bookmark_prompt_at(now_ms);
        let presence = match self.code_lang_picker.take() {
            Some(prev) => prev.presence.reopened(now_ms),
            None => Presence::opening(now_ms),
        };
        let norm = canonical_code_language(current_lang);
        let row_h = if touch {
            PICKER_ROW_HEIGHT_TOUCH
        } else {
            PICKER_ROW_HEIGHT_DESKTOP
        };
        let items = filter_code_languages_ordered("", &norm, &self.recent_code_languages);
        let initial_idx = items.iter().position(|(id, _)| *id == norm).unwrap_or(0);
        let default_list_h = if touch { 5.0 * row_h } else { 10.0 * row_h };
        let mut picker = CodeLangPicker {
            block_id,
            current_lang: norm,
            input: LinkBar::new(String::new()),
            last_query: String::new(),
            selected: initial_idx,
            scroll_offset: 0.0,
            max_scroll: (items.len() as f32 * row_h - default_list_h).max(0.0),
            list_height: default_list_h,
            row_height: row_h,
            presence,
            rect: None,
        };
        picker.ensure_selected_visible(items.len());
        self.code_lang_picker = Some(picker);
    }

    /// Dismiss the code language picker with a fade-out transition.
    pub fn close_code_lang_picker(&mut self, now_ms: f64) -> bool {
        match self.code_lang_picker_mut() {
            Some(picker) => {
                picker.presence.close(now_ms);
                true
            }
            None => false,
        }
    }

    pub(super) fn render_code_lang_picker<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let recent = self.recent_code_languages.clone();
        let picker = self.code_lang_picker.as_mut()?;
        picker.rect = None;
        let progress = picker.presence.progress(now_ms);
        if picker.presence.closing && progress <= 0.0 {
            return None;
        }
        let interactive = !picker.presence.closing;
        let progress = if interactive {
            progress.max(0.01)
        } else {
            progress
        };
        let block = scene.layout.block(&picker.block_id)?;
        let (_, pad_x) = CODE_PADDING;
        let current_lang = scene
            .snapshot
            .block(&picker.block_id)
            .and_then(|n| match &n.content {
                blocksuite_playground_doc::read::BlockContent::Code { language, .. } => {
                    Some(canonical_code_language(language))
                }
                _ => None,
            })
            .unwrap_or_else(|| picker.current_lang.clone());
        picker.current_lang = current_lang.clone();

        // Anchor to the language button position inside the code block's top bar.
        let anchor_world = FlowRect::new(block.x + pad_x, block.y + 4.0, 96.0, 28.0);
        if !scene.anchor_visible(&anchor_world) {
            return None;
        }
        let touch = scene.is_touch || scene.form_factor != crate::block_flow::FormFactor::Desktop;
        let row_h = if touch {
            PICKER_ROW_HEIGHT_TOUCH
        } else {
            PICKER_ROW_HEIGHT_DESKTOP
        };
        let search_h = if touch {
            PICKER_SEARCH_HEIGHT_TOUCH
        } else {
            PICKER_SEARCH_HEIGHT_DESKTOP
        };
        picker.row_height = row_h;

        let query = picker.input.text();
        let items = filter_code_languages_ordered(&query, &current_lang, &recent);

        let anchor = scene.world_to_screen(&anchor_world);
        let mut viewport = scene.popover_viewport();
        if touch {
            viewport.h = (viewport.h - 60.0).max(160.0);
        }
        let room_below =
            (viewport.bottom() - anchor.bottom() - PICKER_ANCHOR_OFFSET - PICKER_EDGE_PAD).max(0.0);
        let room_above = (anchor.y - viewport.y - PICKER_ANCHOR_OFFSET - PICKER_EDGE_PAD).max(0.0);
        let available_h = room_below.max(room_above).max(120.0);
        let max_panel_h = PICKER_MAX_HEIGHT.min(available_h);

        let chrome_h =
            2.0 * PICKER_PADDING + search_h + 2.0 * PICKER_SEP_MARGIN + PICKER_SEP_HEIGHT + 1.0;
        let content_h = items.len() as f32 * row_h;
        let max_list_h = (max_panel_h - chrome_h).max(0.0);
        let list_h = content_h.min(max_list_h);
        let panel_h = (chrome_h + list_h).min(max_panel_h);
        let width = PICKER_WIDTH.min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(160.0));

        picker.list_height = list_h;
        let max_scroll = (content_h - list_h).max(0.0);
        picker.max_scroll = max_scroll;
        if query != picker.last_query {
            picker.last_query = query.clone();
            picker.selected = 0;
            picker.scroll_offset = 0.0;
        } else if items.is_empty() {
            picker.selected = 0;
            picker.scroll_offset = 0.0;
        } else {
            picker.selected = picker.selected.min(items.len() - 1);
            picker.scroll_offset = picker.scroll_offset.clamp(0.0, max_scroll);
        }

        let placed = place_popover(
            anchor,
            (width, panel_h),
            viewport,
            Placement::BelowStart,
            PICKER_ANCHOR_OFFSET,
            PICKER_EDGE_PAD,
        );
        picker.rect = Some(placed.rect);

        let block_id = picker.block_id.clone();
        let selected_idx = picker.selected;
        let scale = window.scale_factor();
        let paint_scroll = snap_device_pixel(picker.scroll_offset, scale);
        let panel_bg = palette
            .theme
            .css_color("--affine-v2-layer-background-overlayPanel")
            .unwrap_or(palette.panel);
        let border_color = palette
            .theme
            .css_color("--affine-v2-layer-insideBorder-border")
            .unwrap_or(palette.border);
        let focus_blue = palette
            .theme
            .css_color("--affine-blue-700")
            .unwrap_or(palette.brand);
        let hover_filled = palette
            .theme
            .css_color("--affine-hover-color-filled")
            .unwrap_or(palette.hover);
        let thumb_color = palette
            .theme
            .css_color("--affine-v2-icon-secondary")
            .unwrap_or_else(|| palette.text_secondary.opacity(0.45));

        let inner_w = (width - 2.0 * PICKER_PADDING - 1.0).max(1.0);
        let text_room = (inner_w - 20.0 - 16.0 - 6.0).max(24.0);
        let shown: SharedString = picker.input.input.display_text().into();
        let search_inner_h = (search_h - 8.0).max(16.0);
        let input_inner = paint_single_line_input_inner_sized(
            &picker.input,
            &shown,
            SingleLineInputSpec {
                text_room,
                inner_height: search_inner_h,
                caret_height: 16.0,
                caret_top: ((search_inner_h - 16.0) * 0.5).max(0.0),
                placeholder: "Search for a language",
                focused: interactive,
            },
            PICKER_FONT_PX,
            palette,
            window,
        );

        let search_box = div()
            .flex_none()
            .w_full()
            .h(px(search_h))
            .px(px(10.0))
            .py(px(4.0))
            .gap(px(6.0))
            .rounded(px(4.0))
            .bg(palette.background)
            .border_1()
            .border_color(if interactive {
                focus_blue
            } else {
                ui::transparent_black()
            })
            .when(interactive, |el| {
                el.shadow(palette.theme.shadows("--affine-active-shadow").into())
            })
            .flex()
            .items_center()
            .text_size(px(PICKER_FONT_PX))
            .snapshot(
                "overlay.code_lang_picker.search",
                Some("overlay.code_lang_picker"),
            )
            .snapshot_focused(interactive)
            .snapshot_text(query)
            .child(paint_search_icon(palette.icon))
            .child(input_inner);

        let separator = div()
            .flex_none()
            .w_full()
            .h(px(PICKER_SEP_HEIGHT))
            .my(px(PICKER_SEP_MARGIN))
            .bg(palette.divider);

        let row_width = if max_scroll > 0.0 {
            (inner_w - PICKER_SCROLLBAR_GUTTER).max(1.0)
        } else {
            inner_w
        };
        let mut list = div()
            .relative()
            .flex_none()
            .w(px(inner_w))
            .h(px(list_h))
            .overflow_hidden();

        for (idx, &(wire_id, label)) in items.iter().enumerate() {
            let top = idx as f32 * row_h - paint_scroll;
            if top + row_h <= 0.0 || top >= list_h {
                continue;
            }
            let fully_visible = top >= -0.5 && top + row_h <= list_h + 0.5;
            let is_current = current_lang == wire_id;
            let is_focused = idx == selected_idx;
            let bid = block_id.clone();
            let lang = wire_id.to_string();
            let mut row = div()
                .id(SharedString::from(format!("code-lang-row-{idx}")))
                .absolute()
                .left(px(0.0))
                .top(px(top))
                .w(px(row_width))
                .h(px(row_h))
                .px(px(12.0))
                .gap(px(4.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .text_size(px(PICKER_FONT_PX))
                .font_weight(FontWeight::NORMAL)
                .text_color(if is_focused {
                    focus_blue
                } else {
                    palette.text_primary
                })
                .when(is_focused, |el| el.bg(hover_filled))
                .child(div().flex_1().overflow_hidden().child(label));
            if fully_visible {
                row = row
                    .snapshot(
                        SharedString::from(format!(
                            "overlay.code_lang_picker.item.{}",
                            if wire_id.is_empty() { "plain" } else { wire_id }
                        )),
                        Some("overlay.code_lang_picker"),
                    )
                    .snapshot_focused(is_current)
                    .snapshot_text(label);
            }
            if is_current {
                row = row.child(paint_done_icon(focus_blue));
            }
            if interactive {
                row = row
                    .cursor_pointer()
                    .on_mouse_move(emit(cx, move |_: &MouseMoveEvent| {
                        OverlayEvent::CodeLangPickerHover(idx)
                    }))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(emit(cx, move |_: &ClickEvent| {
                        OverlayEvent::SetCodeLanguage {
                            block_id: bid.clone(),
                            language: lang.clone(),
                        }
                    }));
            }
            list = list.child(row);
        }

        if max_scroll > 0.0 && list_h > 4.0 {
            let thumb_h =
                ((list_h / content_h) * list_h).clamp(PICKER_MIN_THUMB.min(list_h), list_h);
            let travel = (list_h - thumb_h).max(0.0);
            let thumb_top = snap_device_pixel((picker.scroll_offset / max_scroll) * travel, scale);
            list = list.child(
                div()
                    .absolute()
                    .right(px(0.0))
                    .top(px(thumb_top))
                    .w(px(PICKER_SCROLLBAR_WIDTH))
                    .h(px(thumb_h))
                    .rounded(px(PICKER_SCROLLBAR_WIDTH * 0.5))
                    .bg(thumb_color)
                    .snapshot(
                        "overlay.code_lang_picker.scrollbar",
                        Some("overlay.code_lang_picker"),
                    ),
            );
        }

        let overlay_shadow = {
            let s = palette.theme.shadows("--affine-overlay-shadow");
            if s.is_empty() {
                palette.theme.shadows("--affine-overlay-panel-shadow")
            } else {
                s
            }
        };
        let mut root = place(placed.rect)
            .id("code-lang-picker")
            .flex()
            .flex_col()
            .p(px(PICKER_PADDING))
            .rounded(px(TOOLBAR_RADIUS))
            .bg(panel_bg)
            .border(px(0.5))
            .border_color(border_color)
            .shadow(overlay_shadow.into())
            .opacity(progress)
            .snapshot("overlay.code_lang_picker", Some("root.canvas"))
            .snapshot_focused(interactive)
            .child(search_box)
            .child(separator)
            .child(list);

        if interactive {
            root = root
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_scroll(cx.listener(move |view: &mut V, ev: &ScrollEvent, w, cx| {
                    cx.stop_propagation();
                    let (_, dy) = wheel_delta(ev, list_h.max(row_h));
                    if dy != 0.0 {
                        view.dispatch_overlay(OverlayEvent::CodeLangPickerScroll(dy), w, cx);
                    }
                }))
                .on_mouse_down_out(emit(cx, |_: &MouseDownEvent| {
                    OverlayEvent::CloseCodeLangPicker
                }));
        }
        Some(root.into_any_element())
    }

    pub(super) fn handle_code_and_media_event(
        &mut self,
        event: &OverlayEvent,
        scene: Option<&OverlayScene<'_>>,
        now_ms: f64,
        effects: &mut super::OverlayEffects,
    ) {
        match event {
            OverlayEvent::SetCodeLanguage { block_id, language } => {
                self.record_recent_code_language(language);
                self.close_code_lang_picker(now_ms);
                effects.edits.push(super::DocEdit::SetProp {
                    block_id: block_id.clone(),
                    key: "prop:language",
                    value: super::helpers::normalize_code_language(language),
                });
                effects.redraw = true;
            }
            OverlayEvent::TouchContextBarScroll(delta_x) => {
                if *delta_x != 0.0 {
                    self.touch_bar_scroll_x = (self.touch_bar_scroll_x - delta_x).max(0.0);
                    effects.redraw = true;
                }
            }
            OverlayEvent::OpenCodeLangPicker(block_id) => {
                let current_lang = scene
                    .and_then(|s| s.snapshot.block(block_id))
                    .and_then(|n| match &n.content {
                        blocksuite_playground_doc::read::BlockContent::Code {
                            language, ..
                        } => Some(language.as_str()),
                        _ => None,
                    })
                    .unwrap_or("");
                let touch = scene.is_some_and(|s| {
                    s.is_touch || s.form_factor != crate::block_flow::FormFactor::Desktop
                });
                self.open_code_lang_picker_internal(block_id.clone(), current_lang, touch, now_ms);
                effects.redraw = true;
            }
            OverlayEvent::CodeLangPickerScroll(delta_y) => {
                if let Some(picker) = self.code_lang_picker_mut()
                    && picker.scroll_by_px(*delta_y)
                {
                    effects.redraw = true;
                }
            }
            OverlayEvent::CodeLangPickerHover(idx) => {
                if let Some(picker) = self.code_lang_picker_mut()
                    && picker.selected != *idx
                {
                    picker.selected = *idx;
                    effects.redraw = true;
                }
            }
            OverlayEvent::SetBlockScrollX { block_id, scroll_x } => {
                self.set_code_scroll_x(block_id, *scroll_x);
                effects.redraw = true;
            }
            OverlayEvent::CloseCodeLangPicker => {
                effects.redraw = self.close_code_lang_picker(now_ms);
            }
            OverlayEvent::ToggleCodeLineNumber(block_id) => {
                let current = scene
                    .and_then(|s| s.snapshot.block(block_id))
                    .and_then(|n| n.props.get("prop:lineNumber").and_then(|v| v.as_bool()))
                    .unwrap_or(
                        scene.is_none_or(|s| s.form_factor != crate::block_flow::FormFactor::Phone),
                    );
                effects.edits.push(super::DocEdit::SetProp {
                    block_id: block_id.clone(),
                    key: "prop:lineNumber",
                    value: if current {
                        y_octo::Any::False
                    } else {
                        y_octo::Any::True
                    },
                });
                effects.redraw = true;
            }
            OverlayEvent::ToggleCodeCollapsed(block_id) => {
                let current = scene
                    .and_then(|s| s.snapshot.block(block_id))
                    .and_then(|n| n.props.get("prop:collapsed").and_then(|v| v.as_bool()))
                    .unwrap_or(false);
                effects.edits.push(super::DocEdit::SetProp {
                    block_id: block_id.clone(),
                    key: "prop:collapsed",
                    value: if current {
                        y_octo::Any::False
                    } else {
                        y_octo::Any::True
                    },
                });
                effects.redraw = true;
            }
            ev if self.handle_image_lightbox_event(ev, now_ms, effects) => {}
            OverlayEvent::CalloutAction { block_id, action } => {
                self.handle_callout_action(block_id, action, effects);
            }
            OverlayEvent::CloseCalloutIconPicker => {
                effects.redraw = self.close_callout_icon_picker();
            }
            _ => {}
        }
    }

    pub(super) fn handle_code_lang_picker_key(
        &mut self,
        key: &str,
        now_ms: f64,
        effects: &mut super::OverlayEffects,
    ) -> bool {
        let recent = self.recent_code_languages.clone();
        let Some(picker) = self.code_lang_picker_mut() else {
            return false;
        };
        let items =
            filter_code_languages_ordered(&picker.input.text(), &picker.current_lang, &recent);
        match key {
            "up" | "down" => {
                let len = items.len();
                if len > 0 {
                    let cur = picker.selected.min(len - 1);
                    picker.selected = if key == "down" {
                        (cur + 1) % len
                    } else {
                        (cur + len - 1) % len
                    };
                    picker.ensure_selected_visible(len);
                    effects.redraw = true;
                }
                effects.handled = true;
                true
            }
            "enter" => {
                if let Some(&(wire_id, _)) =
                    items.get(picker.selected.min(items.len().saturating_sub(1)))
                {
                    let block_id = picker.block_id.clone();
                    self.record_recent_code_language(wire_id);
                    self.close_code_lang_picker(now_ms);
                    effects.edits.push(super::DocEdit::SetProp {
                        block_id,
                        key: "prop:language",
                        value: super::helpers::normalize_code_language(wire_id),
                    });
                } else {
                    self.close_code_lang_picker(now_ms);
                }
                effects.handled = true;
                effects.redraw = true;
                true
            }
            "escape" => {
                if picker.input.composing() {
                    picker.input.cancel_preedit();
                } else {
                    self.close_code_lang_picker(now_ms);
                }
                effects.handled = true;
                effects.redraw = true;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_lang_picker_trackpad_micro_scroll_accumulates_subpixel_without_row_jumps() {
        let mut overlays = Overlays::new();
        overlays.open_code_lang_picker("b-code".into(), "rust", 0.0);
        let picker = overlays.code_lang_picker_mut().unwrap();
        picker.max_scroll = 1000.0;
        picker.scroll_offset = 0.0;
        for _ in 0..20 {
            assert!(picker.scroll_by_px(-0.25));
        }
        assert!(
            (picker.scroll_offset - 5.0).abs() < 1e-5,
            "20 x 0.25px micro-scrolls must accumulate to 5.0px (not 20 rows), got {}",
            picker.scroll_offset
        );
    }

    #[test]
    fn code_lang_picker_hover_moves_single_focused_row_and_remembers_recent() {
        let mut overlays = Overlays::new();
        overlays.open_code_lang_picker("b-code".into(), "rust", 0.0);
        let mut effects = super::super::OverlayEffects::default();
        overlays.handle_code_and_media_event(
            &OverlayEvent::CodeLangPickerHover(4),
            None,
            10.0,
            &mut effects,
        );
        assert_eq!(overlays.code_lang_picker().unwrap().selected, 4);
        assert!(effects.redraw);

        overlays.handle_code_and_media_event(
            &OverlayEvent::SetCodeLanguage {
                block_id: "b-code".into(),
                language: "python".into(),
            },
            None,
            20.0,
            &mut effects,
        );
        assert_eq!(
            overlays.recent_code_languages.first().map(String::as_str),
            Some("python")
        );
    }
}
