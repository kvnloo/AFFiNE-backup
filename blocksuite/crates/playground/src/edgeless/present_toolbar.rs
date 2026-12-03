use blocksuite_editor::{
    scroll::{ScrollAxis, wheel_delta},
    theme::IconPaint,
};
use ui::{
    AnyElement, Context, Hsla, MouseButton, Pixels, Size, Stateful, Window, div, prelude::*, px,
    svg,
};

use super::{EDGELESS_VIEWPORT_ID, NavigatorMode, PRESENTATION_ICON, present::Menu};
use crate::{PlaygroundView, theme::Palette};

const BOTTOM: f32 = 12.0;
const MENU_WIDTH: f32 = 280.0;

impl PlaygroundView {
    pub(super) fn presentation_toolbar(
        &self,
        viewport: Size<Pixels>,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.edgeless_presentation;
        let viewport_width = f32::from(viewport.width);
        if state.hide_toolbar {
            return div()
                .absolute()
                .right(px(BOTTOM))
                .bottom(px(BOTTOM))
                .p(px(4.0))
                .rounded(px(8.0))
                .bg(palette.panel)
                .child(
                    action("show", "Show toolbar", palette, cx, |this, cx| {
                        this.edgeless_presentation.hide_toolbar = false;
                        cx.notify();
                    })
                    .child(icon(PRESENTATION_ICON, palette.icon)),
                )
                .into_any_element();
        }

        let dense = viewport_width < 554.0;
        let compact = viewport_width < 300.0;
        let gap = if !dense {
            8.0
        } else if (300.0..309.0).contains(&viewport_width) {
            1.0
        } else {
            2.0
        };
        let title = (!dense).then(|| {
            state
                .current()
                .map_or_else(|| "no frame".to_string(), |frame| frame.title.clone())
        });
        let current = usize::from(!state.frames.is_empty()) + state.index;
        let count = format!("{current} / {}", state.frames.len());
        let progress = action(
            "current",
            "Center current frame",
            palette,
            cx,
            |this, cx| {
                this.center_presentation_frame(this.canvas_rect_cached().1);
                cx.notify();
            },
        )
        .snapshot_text(count.clone())
        .w(px(if dense { 54.0 } else { 140.0 }))
        .gap(px(8.0))
        .when_some(title.filter(|title| !title.is_empty()), |el, title| {
            el.child(div().min_w(px(0.0)).truncate().child(title))
        })
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .text_color(palette.text_secondary)
                .child(count),
        );

        let size_label = match state.mode {
            NavigatorMode::Fit => "Fit",
            NavigatorMode::Fill => "Fill",
        };
        let icon_color = palette.icon;
        let (fullscreen_label, fullscreen_icon) = if self.is_presentation_fullscreen() {
            ("Exit Full Screen", EXIT_FULLSCREEN_ICON)
        } else {
            (
                "Enter Full Screen",
                crate::theme::icons::EXPAND_FULL.svg.as_bytes(),
            )
        };
        let warning = self
            .theme
            .css_var("--affine-warning-color")
            .unwrap_or(palette.error);
        let strip = div()
            .id("presentation-controls")
            .snapshot(
                "chrome.edgeless_toolbar.presentation",
                Some(EDGELESS_VIEWPORT_ID),
            )
            .flex()
            .items_center()
            .gap(px(gap))
            .p(px(4.0))
            .rounded(px(8.0))
            .bg(palette.panel)
            .shadow(self.theme.shadows("--affine-toolbar-shadow").into())
            .text_size(px(14.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                action("previous", "Previous", palette, cx, |this, cx| {
                    this.step_presentation(false, cx);
                })
                .child(icon(PREVIOUS_ICON, palette.icon)),
            )
            .child(progress)
            .child(
                action("next", "Next", palette, cx, |this, cx| {
                    this.step_presentation(true, cx);
                })
                .child(icon(NEXT_ICON, palette.icon)),
            )
            .when(!compact, |strip| {
                strip
                    .child(divider(palette))
                    .child(
                        action("size", "Toggle Fit or Fill", palette, cx, |this, cx| {
                            this.toggle_presentation_size(cx);
                        })
                        .w(px(36.0))
                        .child(size_label),
                    )
                    .child(
                        action("order", "Frame Order", palette, cx, |this, cx| {
                            this.toggle_presentation_menu(Menu::Frames, cx);
                        })
                        .child(icon(ORDER_ICON, palette.icon)),
                    )
            })
            .child(
                action("settings", "Playback Settings", palette, cx, |this, cx| {
                    this.toggle_presentation_menu(Menu::Settings, cx);
                })
                .child(
                    ui::canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| {
                            IconPaint::named("SettingsIcon").paint(bounds, icon_color, window, cx);
                        },
                    )
                    .size(px(24.0)),
                ),
            )
            .when(!compact, |strip| strip.child(divider(palette)))
            .child(
                action(
                    "stop",
                    "Stop",
                    &Palette {
                        hover: warning.opacity(0.9),
                        ..*palette
                    },
                    cx,
                    |this, cx| this.stop_presentation(cx),
                )
                .h(px(32.0))
                .w(px(if compact { 32.0 } else { 56.0 }))
                .rounded(px(8.0))
                .bg(warning)
                .child(icon(STOP_ICON, ui::white()))
                .when(!compact, |button| {
                    button.text_color(ui::white()).child("Stop")
                }),
            )
            .child(
                action("fullscreen", fullscreen_label, palette, cx, |this, cx| {
                    this.set_presentation_fullscreen(!this.is_presentation_fullscreen(), cx);
                })
                .child(icon(fullscreen_icon, palette.icon)),
            );

        let menu = state.menu.map(|kind| {
            let width = (viewport_width - 16.0).clamp(1.0, MENU_WIDTH);
            let height = (f32::from(viewport.height) - 92.0).clamp(32.0, 281.0);
            let left = (viewport_width * 0.5 + if dense { 42.0 } else { 89.0 } - width * 0.5)
                .clamp(8.0, (viewport_width - width - 8.0).max(8.0));
            let (name, title) = match kind {
                Menu::Frames => ("order_menu", "Frame Order"),
                Menu::Settings => ("settings_menu", "Playback Settings"),
            };
            let content = div()
                .absolute()
                .left(px(left))
                .bottom(px(BOTTOM + 40.0 + 12.0))
                .w(px(width))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .p(px(8.0))
                .rounded(px(8.0))
                .bg(palette.panel)
                .shadow(self.theme.shadows("--affine-menu-shadow").into())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .snapshot(
                    format_args!("chrome.edgeless_toolbar.presentation.{name}"),
                    Some("chrome.edgeless_toolbar.presentation"),
                )
                .child(
                    div()
                        .h(px(26.0))
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(title),
                );
            match kind {
                Menu::Frames => content.child(self.presentation_frame_rows(height, palette, cx)),
                Menu::Settings => content
                    .child(setting(
                        "black",
                        "Black background",
                        state.black_background,
                        palette,
                        cx,
                        |this, cx| {
                            this.edgeless_presentation.black_background =
                                !this.edgeless_presentation.black_background;
                            cx.notify();
                        },
                    ))
                    .when(compact, |content| {
                        content
                            .child(setting(
                                "size",
                                "Fill screen",
                                state.mode == NavigatorMode::Fill,
                                palette,
                                cx,
                                |this, cx| this.toggle_presentation_size(cx),
                            ))
                            .child(
                                action("order", "Frame Order", palette, cx, |this, cx| {
                                    this.toggle_presentation_menu(Menu::Frames, cx);
                                })
                                .w_full()
                                .h(px(32.0))
                                .child("Frame Order"),
                            )
                    })
                    .child(setting(
                        "hide",
                        "Hide toolbar",
                        state.hide_toolbar,
                        palette,
                        cx,
                        |this, cx| {
                            this.edgeless_presentation.hide_toolbar = true;
                            this.close_presentation_menu(cx);
                        },
                    )),
            }
        });

        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .left_0()
                    .bottom(px(BOTTOM))
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(strip),
            )
            .children(menu)
            .into_any_element()
    }

    fn presentation_frame_rows(
        &self,
        max_height: f32,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        const ROW_HEIGHT: f32 = 30.0;
        let state = &self.edgeless_presentation;
        let content_height = state.frames.len() as f32 * ROW_HEIGHT;
        let height = content_height.min(max_height);
        let max_scroll = content_height - height;
        let scroll_y = state.frame_scroll_y.clamp(0.0, max_scroll);
        let hover = palette.hover;
        let rows = state.frames.iter().enumerate().map(|(index, frame)| {
            let id = frame.id.clone();
            let label = if frame.title.is_empty() {
                format!("Frame {}", index + 1)
            } else {
                frame.title.clone()
            };
            div()
                .id(("presentation-frame", index))
                .h(px(ROW_HEIGHT))
                .w_full()
                .flex_shrink(0.0)
                .px(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .hover(move |style| style.bg(hover))
                .tab_index(0)
                .cursor_pointer()
                .when(index == state.index, |el| el.bg(hover))
                .snapshot(
                    format_args!("chrome.edgeless_toolbar.presentation.order_menu.frame.{index}"),
                    Some("chrome.edgeless_toolbar.presentation.order_menu"),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.editor_focus.focus(window, cx);
                    this.select_presentation_frame(&id, cx);
                }))
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(14.0))
                        .child(label),
                )
        });
        div()
            .relative()
            .h(px(height))
            .overflow_hidden()
            .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, _, cx| {
                let (_, delta) = wheel_delta(event, height);
                let mut axis =
                    ScrollAxis::new(this.edgeless_presentation.frame_scroll_y, max_scroll);
                if axis.apply(delta) {
                    this.edgeless_presentation.frame_scroll_y = axis.offset;
                    cx.notify();
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right(px(0.0))
                    .top(px(-scroll_y))
                    .flex()
                    .flex_col()
                    .children(rows),
            )
    }

    fn toggle_presentation_size(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.edgeless_presentation;
        state.mode = state.mode.toggled();
        self.center_presentation_frame(self.canvas_rect_cached().1);
        cx.notify();
    }

    fn toggle_presentation_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        let state = &mut self.edgeless_presentation;
        state.menu = (state.menu != Some(menu)).then_some(menu);
        state.frame_scroll_y = 0.0;
        cx.notify();
    }
}

fn divider(palette: &Palette) -> impl IntoElement {
    div().w(px(0.5)).h(px(24.0)).bg(palette.border)
}

fn icon(data: &'static [u8], color: Hsla) -> impl IntoElement {
    svg().data(data).size(px(24.0)).text_color(color)
}

fn action(
    name: &'static str,
    label: &'static str,
    palette: &Palette,
    cx: &mut Context<PlaygroundView>,
    activate: impl Fn(&mut PlaygroundView, &mut Context<PlaygroundView>) + 'static,
) -> Stateful<ui::Div> {
    let hover = palette.hover;
    let mut button = div()
        .id(name)
        .snapshot(
            format_args!("chrome.edgeless_toolbar.presentation.{name}"),
            Some("chrome.edgeless_toolbar.presentation"),
        )
        .size(px(24.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .tab_index(0)
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .focus_visible(move |style| style.bg(hover))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.editor_focus.focus(window, cx);
            activate(this, cx);
        }));
    let palette = *palette;
    button
        .interactivity()
        .tooltip(move |_, cx| cx.new(|_| PresentationTooltip(label, palette)).into());
    button
}

struct PresentationTooltip(&'static str, Palette);

impl ui::Render for PresentationTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(4.0))
            .bg(self.1.text_primary)
            .text_color(self.1.panel)
            .text_size(px(12.0))
            .child(self.0)
    }
}

fn setting(
    name: &'static str,
    label: &'static str,
    checked: bool,
    palette: &Palette,
    cx: &mut Context<PlaygroundView>,
    activate: impl Fn(&mut PlaygroundView, &mut Context<PlaygroundView>) + 'static,
) -> impl IntoElement {
    action(name, label, palette, cx, activate)
        .w_full()
        .h(px(32.0))
        .px(px(8.0))
        .text_size(px(14.0))
        .child(label)
        .child(div().flex_1())
        .child(
            div()
                .w(px(28.0))
                .h(px(16.0))
                .px(px(2.0))
                .rounded(px(8.0))
                .flex()
                .items_center()
                .bg(if checked {
                    palette.brand
                } else {
                    palette.border
                })
                .children(checked.then(|| div().flex_1()))
                .child(div().size(px(12.0)).rounded(px(6.0)).bg(ui::white())),
        )
}

// Source: @blocksuite/icons 2.2.17.
const PREVIOUS_ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"> <path fill="currentColor" fill-rule="evenodd" d="M7.53 7.47a.75.75 0 0 1 0 1.06l-2.72 2.72H21a.75.75 0 0 1 0 1.5H4.81l2.72 2.72a.75.75 0 1 1-1.06 1.06l-4-4a.75.75 0 0 1 0-1.06l4-4a.75.75 0 0 1 1.06 0" clip-rule="evenodd"/> </svg>"#;
const NEXT_ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"> <path fill="currentColor" fill-rule="evenodd" d="M16.47 7.47a.75.75 0 0 1 1.06 0l4 4a.75.75 0 0 1 0 1.06l-4 4a.75.75 0 1 1-1.06-1.06l2.72-2.72H3a.75.75 0 0 1 0-1.5h16.19l-2.72-2.72a.75.75 0 0 1 0-1.06" clip-rule="evenodd"/> </svg>"#;
const ORDER_ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"> <path fill="currentColor" fill-rule="evenodd" d="M11.754 3.802a.75.75 0 0 1 .631-.01l7.92 3.523a.75.75 0 0 1 .021 1.36l-8.08 3.904a.75.75 0 0 1-.632.01L3.696 9.067a.75.75 0 0 1-.021-1.36zm.34 1.502-6.312 3.05 6.124 2.723 6.312-3.049zm8.581 6.56a.75.75 0 0 1-.349 1.002l-8.08 3.904a.75.75 0 0 1-.632.01l-7.919-3.523a.75.75 0 0 1 .61-1.37l7.601 3.38 7.768-3.752a.75.75 0 0 1 1.001.35m0 4.31a.75.75 0 0 1-.349 1.001l-8.08 3.904a.75.75 0 0 1-.632.01l-7.919-3.522a.75.75 0 0 1 .61-1.371l7.601 3.381 7.768-3.752a.75.75 0 0 1 1.001.349" clip-rule="evenodd"/> </svg>"#;
const STOP_ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path fill="currentColor" fill-rule="evenodd" d="M20.5 12a8.5 8.5 0 1 1-17 0 8.5 8.5 0 0 1 17 0m1.5 0c0 5.523-4.477 10-10 10S2 17.523 2 12 6.477 2 12 2s10 4.477 10 10M10 8a2 2 0 0 0-2 2v4a2 2 0 0 0 2 2h4a2 2 0 0 0 2-2v-4a2 2 0 0 0-2-2z" clip-rule="evenodd"/></svg>"#;

const EXIT_FULLSCREEN_ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M20 4l-6 6m0-5v5h5M4 20l6-6m-5 0h5v5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;
