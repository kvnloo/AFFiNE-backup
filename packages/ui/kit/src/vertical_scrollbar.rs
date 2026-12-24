use std::{cell::Cell, rc::Rc};

use ui::{
    App, Bounds, DispatchPhase, Hsla, InteractiveElement, IntoElement, MouseButton, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, RenderOnce, SnapshotId, Styled, Window, canvas, div,
    prelude::FluentBuilder, px,
};

use crate::{
    LogicalStyled,
    motion::{MotionPolicy, SCROLLBAR_WIDEN, ScalarTransition},
};

const TRACK_WIDTH: f32 = 8.0;
const WIDE_TRACK_WIDTH: f32 = 11.0;
const MIN_THUMB_HEIGHT: f32 = 18.0;

/// An overlay scrollbar at the inline end of a relatively positioned viewport.
///
/// Add it after the scroll content. It reads `range` in prepaint, after the content has its
/// layout, so the thumb matches the content from the first frame. The track widens while the
/// pointer is over it or drags the thumb. The wheel over the track scrolls the content behind it.
pub struct VerticalScrollbar<R, F> {
    pub id: &'static str,
    pub thumb_id: SnapshotId,
    /// The scroll offset and its maximum, in pixels.
    pub range: R,
    pub thumb: Hsla,
    pub hover_thumb: Hsla,
    pub track: Hsla,
    /// The line between the wide track and the content.
    pub border: Hsla,
    /// Scheduler time of this frame.
    pub now_ms: f64,
    pub policy: MotionPolicy,
    pub on_scroll: F,
}

#[derive(Clone, Copy)]
struct Grab {
    /// The distance from the top of the thumb to the pointer that drags it.
    offset: f32,
    /// The press was on the thumb. A press on the track drags the thumb without its hover color.
    on_thumb: bool,
}

#[derive(Default)]
struct PointerState {
    grab: Cell<Option<Grab>>,
    hovered: Cell<bool>,
    width: Cell<ScalarTransition>,
}

/// The thumb in a viewport of `height`: its height and its top.
fn thumb_span(height: f32, offset: f32, max: f32) -> Option<(f32, f32)> {
    if !height.is_finite() || !max.is_finite() || !offset.is_finite() || max <= 0.0 || height <= 1.0
    {
        return None;
    }
    let thumb =
        (height / (height + max) * height).clamp(MIN_THUMB_HEIGHT.min(height - 1.0), height - 1.0);
    Some((thumb, (height - thumb) * (offset / max).clamp(0.0, 1.0)))
}

impl<R, F> RenderOnce for VerticalScrollbar<R, F>
where
    R: Fn() -> (f32, f32) + 'static,
    F: Fn(f32, &mut Window, &mut App) + 'static,
{
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let state = window
            .use_keyed_state(self.id, app, |_, _| Rc::new(PointerState::default()))
            .read(app)
            .clone();
        let direction = window.layout_direction();
        let scroll = Rc::new(self.on_scroll);
        let paint_state = state.clone();
        let paint_scroll = scroll.clone();
        canvas(
            move |bounds: Bounds<Pixels>, window, app| {
                let height = f32::from(bounds.size.height);
                let (offset, max) = (self.range)();
                let Some((thumb_height, thumb_top)) = thumb_span(height, offset, max) else {
                    state.grab.set(None);
                    state.hovered.set(false);
                    state.width.set(ScalarTransition::default());
                    return None;
                };
                let travel = height - thumb_height;
                let track_top = f32::from(bounds.origin.y);
                let grab = state.grab.get();
                let wide = grab.is_some() || state.hovered.get();
                let mut width = state.width.get();
                width.set_target(
                    if wide { WIDE_TRACK_WIDTH } else { TRACK_WIDTH },
                    self.now_ms,
                    SCROLLBAR_WIDEN,
                    self.policy,
                );
                state.width.set(width);
                if width.is_active(self.now_ms) {
                    window.request_animation_frame();
                }
                let hover_state = state.clone();
                let mut track = div()
                    .id(self.id)
                    .absolute()
                    .top_0()
                    .inset_e(px(0.0), direction)
                    .w(px(width.sample(self.now_ms)))
                    .h(bounds.size.height)
                    .block_mouse_except_scroll()
                    .when(wide, |track| {
                        track
                            .bg(self.track)
                            .border_s(px(1.0), direction)
                            .border_color(self.border)
                    })
                    .on_mouse_down(MouseButton::Left, move |event, window, app| {
                        let y = f32::from(event.position.y) - track_top;
                        let on_thumb = (thumb_top..=thumb_top + thumb_height).contains(&y);
                        let offset = if on_thumb {
                            y - thumb_top
                        } else {
                            thumb_height / 2.0
                        };
                        state.grab.set(Some(Grab { offset, on_thumb }));
                        if !on_thumb {
                            scroll(((y - offset) / travel).clamp(0.0, 1.0) * max, window, app);
                        }
                        window.refresh();
                        window.prevent_default();
                        app.stop_propagation();
                    })
                    .child(
                        div()
                            // Hover repaints only an element that has an ID.
                            .id("thumb")
                            .absolute()
                            .inset_s(px(0.0), direction)
                            .inset_e(px(0.0), direction)
                            .top(px(thumb_top))
                            .h(px(thumb_height))
                            .rounded(px(4.0))
                            .bg(if grab.is_some_and(|grab| grab.on_thumb) {
                                self.hover_thumb
                            } else {
                                self.thumb
                            })
                            .when(grab.is_none(), |thumb| {
                                thumb.hover(move |style| style.bg(self.hover_thumb))
                            })
                            .snapshot(self.thumb_id, None),
                    );
                track.interactivity().on_hover(move |hovered, window, _| {
                    hover_state.hovered.set(*hovered);
                    window.refresh();
                });
                let mut element = div()
                    .relative()
                    .w(bounds.size.width)
                    .h(bounds.size.height)
                    .child(track)
                    .into_any_element();
                element.prepaint_as_root(bounds.origin, bounds.size.into(), window, app);
                Some((element, travel, max))
            },
            move |bounds, prepared, window, app| {
                let Some((mut element, travel, max)) = prepared else {
                    return;
                };
                element.paint(window, app);
                let move_state = paint_state.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, app| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let Some(grab) = move_state.grab.get() else {
                        return;
                    };
                    if event.pressed_button != Some(MouseButton::Left) {
                        move_state.grab.set(None);
                        window.refresh();
                        return;
                    }
                    let y = f32::from(event.position.y - bounds.origin.y);
                    paint_scroll(
                        ((y - grab.offset) / travel).clamp(0.0, 1.0) * max,
                        window,
                        app,
                    );
                    app.stop_propagation();
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, app| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && paint_state.grab.take().is_some()
                    {
                        window.refresh();
                        app.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .inset_s(px(0.0), direction)
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use ui::{
        AppContext as _, Application, ApplicationHandle, Context, Direction, HeadlessPlatform,
        HeadlessWindow, MouseDownEvent, PlatformInput, Render, ScrollDelta, ScrollEvent,
        ScrollSource, WindowBounds, WindowHandle, WindowOptions, point, size,
    };

    use super::*;

    const THUMB: u32 = 0xcccccc;
    const HOVER_THUMB: u32 = 0x777777;

    #[derive(Clone)]
    struct Probe {
        offset: Rc<Cell<f32>>,
        content_max: Rc<Cell<f32>>,
        /// The range that the content reports in its prepaint.
        max: Rc<Cell<f32>>,
        now_ms: Rc<Cell<f64>>,
        policy: Rc<Cell<MotionPolicy>>,
        presses_behind: Rc<Cell<u32>>,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let (offset, wheel_offset) = (self.offset.clone(), self.offset.clone());
            let range = (self.offset.clone(), self.max.clone());
            let (content_max, max) = (self.content_max.clone(), self.max.clone());
            let presses = self.presses_behind.clone();
            div()
                .id("scrollbar-test-host")
                .relative()
                .w(px(200.0))
                .h(px(120.0))
                .on_scroll(move |event, window, _| {
                    let ScrollDelta::Pixels(delta) = event.delta else {
                        return;
                    };
                    wheel_offset.set(wheel_offset.get() - f32::from(delta.y));
                    window.refresh();
                })
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    presses.set(presses.get() + 1);
                })
                .child(canvas(
                    move |_, _, _| max.set(content_max.get()),
                    |_, (), _, _| {},
                ))
                .child(ui::ViewElement::new(VerticalScrollbar {
                    id: "scrollbar-test-track",
                    thumb_id: ui::snap_id!("scrollbar-test-thumb"),
                    range: move || (range.0.get(), range.1.get()),
                    thumb: ui::rgb(THUMB).into(),
                    hover_thumb: ui::rgb(HOVER_THUMB).into(),
                    track: ui::rgb(0xeeeeee).into(),
                    border: ui::rgb(0xdddddd).into(),
                    now_ms: self.now_ms.get(),
                    policy: self.policy.get(),
                    on_scroll: move |next, window: &mut Window, _: &mut App| {
                        offset.set(next);
                        window.refresh();
                    },
                }))
        }
    }

    struct Fixture {
        platform: Rc<HeadlessPlatform>,
        app: ApplicationHandle,
        window: HeadlessWindow,
        handle: WindowHandle<Probe>,
        probe: Probe,
    }

    /// The thumb box as `[x, y, width, height]` and its color.
    type Thumb = ([f32; 4], u32);

    impl Fixture {
        fn new(direction: Direction, policy: MotionPolicy, offset: f32, max: f32) -> Self {
            let probe = Probe {
                offset: Rc::new(Cell::new(offset)),
                content_max: Rc::new(Cell::new(max)),
                max: Rc::new(Cell::new(0.0)),
                now_ms: Rc::new(Cell::new(0.0)),
                policy: Rc::new(Cell::new(policy)),
                presses_behind: Rc::new(Cell::new(0)),
            };
            let platform = HeadlessPlatform::new(200, 160, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let view = probe.clone();
            let handle = app
                .update(|app| {
                    app.open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(200.0), px(160.0)),
                            ))),
                            ..Default::default()
                        },
                        |window, app| {
                            window.set_root_layout_direction(direction);
                            app.new(|_| view)
                        },
                    )
                })
                .expect("open window");
            let window = platform.windows().remove(0);
            window.request_frame();
            Self {
                platform,
                app,
                window,
                handle,
                probe,
            }
        }

        fn set_max(&self, max: f32) {
            self.probe.content_max.set(max);
            self.app
                .update(|app| self.handle.update(app, |_, _, cx| cx.notify()))
                .expect("set the range");
        }

        /// The thumb after the frames that the last input asked for.
        fn thumb(&self) -> Option<Thumb> {
            for _ in 0..2 {
                self.platform.run_until_parked();
                self.window.request_frame();
            }
            self.drawn_thumb()
        }

        /// The thumb of the last drawn frame.
        fn drawn_thumb(&self) -> Option<Thumb> {
            self.app.update(|app| {
                self.handle
                    .update(app, |_, window, _| {
                        let frame = window.frame_snapshot();
                        let thumb = frame.elements.get("scrollbar-test-thumb")?;
                        let bounds = thumb.bounds;
                        let [r, g, b, _] = thumb.paint.as_ref()?.bg_rgba.expect("thumb color");
                        Some((
                            [bounds.x, bounds.y, bounds.width, bounds.height],
                            u32::from_be_bytes([0, r, g, b]),
                        ))
                    })
                    .expect("read scrollbar")
            })
        }

        fn thumb_at_ms(&self, now_ms: f64) -> [f32; 4] {
            self.probe.now_ms.set(now_ms);
            self.thumb().expect("scroll thumb").0
        }

        fn move_to(&self, x: f32, y: f32, pressed_button: Option<MouseButton>) {
            self.window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(x), px(y)),
                    pressed_button,
                    ..Default::default()
                }));
        }

        fn press(&self, x: f32, y: f32) {
            self.window
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    position: point(px(x), px(y)),
                    click_count: 1,
                    ..Default::default()
                }));
        }

        fn release(&self, x: f32, y: f32) {
            self.window
                .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    position: point(px(x), px(y)),
                    click_count: 1,
                    ..Default::default()
                }));
        }

        fn wheel(&self, x: f32, y: f32, dy: f32) {
            self.window
                .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                    position: point(px(x), px(y)),
                    delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
                    modifiers: ui::Modifiers::default(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                }));
        }
    }

    #[test]
    fn scrollbar_follows_overflow_in_the_same_frame_and_takes_mirrored_pointer_input() {
        // `x` is over the bar, `rest_x` and `wide_x` are the inline ends of the thumb.
        for (direction, x, rest_x, wide_x) in [
            (Direction::Ltr, 196.0, 192.0, 190.0),
            (Direction::Rtl, 4.0, 0.0, 0.0),
        ] {
            let ui = Fixture::new(direction, MotionPolicy::INSTANT, 60.0, 0.0);
            assert!(ui.thumb().is_none(), "{direction:?}");
            ui.set_max(120.0);
            ui.window.request_frame();
            let rest = |y| Some(([rest_x, y, 8.0, 60.0], THUMB));
            let wide = |y, color| Some(([wide_x, y, 10.0, 60.0], color));
            assert_eq!(ui.drawn_thumb(), rest(30.0), "{direction:?}: first frame");

            ui.move_to(x, 110.0, None);
            assert_eq!(ui.thumb(), wide(30.0, THUMB), "{direction:?}: track");
            ui.move_to(x, 60.0, None);
            assert_eq!(ui.thumb(), wide(30.0, HOVER_THUMB), "{direction:?}: thumb");

            ui.press(x, 100.0);
            assert_eq!(ui.probe.offset.get(), 120.0, "{direction:?}: track press");
            ui.move_to(100.0, 50.0, Some(MouseButton::Left));
            assert_eq!(
                ui.probe.offset.get(),
                40.0,
                "{direction:?}: track press drag"
            );
            assert_eq!(ui.thumb(), wide(20.0, THUMB), "{direction:?}: track drag");
            ui.move_to(x, 100.0, Some(MouseButton::Left));
            assert_eq!(
                ui.thumb(),
                wide(60.0, THUMB),
                "{direction:?}: a track drag over the thumb keeps its rest color"
            );
            ui.move_to(100.0, 50.0, Some(MouseButton::Left));
            ui.release(100.0, 50.0);
            assert_eq!(ui.thumb(), rest(20.0), "{direction:?}: track drag released");

            ui.move_to(x, 50.0, None);
            ui.press(x, 50.0);
            ui.move_to(100.0, 90.0, None);
            ui.move_to(100.0, 90.0, Some(MouseButton::Left));
            assert_eq!(ui.probe.offset.get(), 40.0, "{direction:?}: lost mouse-up");
            assert_eq!(ui.thumb(), rest(20.0), "{direction:?}: lost mouse-up");
            ui.probe.offset.set(120.0);

            ui.move_to(x, 90.0, None);
            assert_eq!(ui.thumb(), wide(60.0, HOVER_THUMB));
            ui.press(x, 90.0);
            ui.move_to(100.0, 60.0, Some(MouseButton::Left));
            assert_eq!(ui.probe.offset.get(), 60.0, "{direction:?}: drag");
            assert_eq!(
                ui.thumb(),
                wide(30.0, HOVER_THUMB),
                "{direction:?}: a drag outside the track keeps the hover look"
            );
            ui.release(100.0, 60.0);
            assert_eq!(ui.thumb(), rest(30.0), "{direction:?}: released outside");
            assert_eq!(ui.probe.presses_behind.get(), 0, "{direction:?}");

            ui.move_to(x, 60.0, None);
            ui.wheel(x, 60.0, -20.0);
            assert_eq!(ui.probe.offset.get(), 80.0, "{direction:?}: wheel");
            assert_eq!(ui.probe.presses_behind.get(), 0, "{direction:?}");

            ui.set_max(10_000.0);
            let thumb = ui.thumb().expect("scroll thumb").0;
            assert_eq!(thumb[3], 18.0, "{direction:?}: shortest thumb");

            ui.set_max(f32::NAN);
            assert!(ui.thumb().is_none(), "{direction:?}");
        }
    }

    #[test]
    fn hover_widens_the_track_on_the_css_ease_curve_and_at_once_without_motion() {
        let ui = Fixture::new(Direction::Ltr, MotionPolicy::LIVE, 0.0, 120.0);
        assert_eq!(ui.thumb_at_ms(0.0)[2], 8.0);
        ui.move_to(196.0, 110.0, None);
        // The line takes 1 px of the track as soon as the pointer enters.
        assert_eq!(ui.thumb_at_ms(1000.0)[2], 7.0);
        let widths = [1040.0, 1080.0, 1120.0, 1150.0].map(|now_ms| {
            let [x, _, width, _] = ui.thumb_at_ms(now_ms);
            assert_eq!(x + width, 200.0, "{now_ms}");
            width
        });
        assert!(widths.is_sorted(), "{widths:?}");
        assert!(widths[0] > 7.0 && widths[0] < 10.0, "{widths:?}");
        assert_eq!(widths[3], 10.0);

        ui.move_to(100.0, 110.0, None);
        assert_eq!(ui.thumb_at_ms(2000.0)[2], 11.0);
        assert_eq!(ui.thumb_at_ms(2150.0)[2], 8.0);

        ui.probe.policy.set(MotionPolicy::REDUCED);
        ui.move_to(196.0, 110.0, None);
        assert_eq!(ui.thumb_at_ms(3000.0)[2], 10.0);
    }
}
