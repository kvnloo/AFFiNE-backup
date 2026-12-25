//! Touch strokes that end or start between two frames, and drags that go on after the release.

use std::time::Duration;

use blocksuite_playground_doc::schema::BlockSpec;
use ui::TouchPhase;

use super::{
    tests_audio_block::{AudioHostGuard, AudioSession},
    tests_touch_through::{
        Stroke, center, diff, doc, open_menu, phone, ready_host, state, stroke, tick, touch,
    },
};
use crate::HOME_PAGE_ID;

#[test]
fn a_tap_on_a_menu_acts_the_same_when_no_frame_comes_before_the_next_press_on_the_content() {
    let host = ready_host();
    let _guard = AudioHostGuard::with(host.clone());
    let mut wrong = Vec::new();
    for (menu, surface) in [
        ("rate", "overlay.audio_rate_menu"),
        ("slash", "overlay.slash_menu"),
        ("selection", "overlay.touch_selection_menu"),
        ("link-menu", "overlay.link_popup.more_menu"),
        ("bookmark", "overlay.bookmark_toolbar"),
        ("keyboard", "overlay.keyboard_toolbar"),
        ("edgeless", "chrome.edgeless_toolbar"),
    ] {
        for step in 0..6 {
            let run = |frame_between: bool| {
                let s = phone(false);
                open_menu(&s, menu);
                let frame = s.draw();
                let b = frame.elements[surface].bounds;
                let t = (step as f32 + 0.5) / 6.0;
                let on_menu = match menu {
                    // The edge of a bar. Its buttons act on the page.
                    "bookmark" | "keyboard" | "edgeless" => (b.x + b.width * t, b.y + 0.5),
                    _ => (b.x + b.width * 0.5, b.y + b.height * t),
                };
                let on_content = (0..40)
                    .map(|i| (4.0, 60.0 + 20.0 * i as f32))
                    .find(|(x, y)| {
                        !frame.elements.iter().any(|(id, e)| {
                            let b = e.bounds;
                            (id.starts_with("overlay.") || id.starts_with("chrome."))
                                && (b.x..b.x + b.width).contains(x)
                                && (b.y..b.y + b.height).contains(y)
                        })
                    })
                    .unwrap();
                tick(&s, 1000);
                touch(&s, TouchPhase::Started, on_menu);
                touch(&s, TouchPhase::Ended, on_menu);
                if frame_between {
                    s.draw();
                }
                touch(&s, TouchPhase::Started, on_content);
                s.draw();
                touch(&s, TouchPhase::Cancelled, on_content);
                s.draw();
                state(&s, &host)
            };
            for change in diff(&run(true), &run(false)) {
                wrong.push(format!("{surface} step {step} | {change}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_released_drag_keeps_moving_the_page_the_code_and_the_canvas_until_it_stops() {
    let host = ready_host();
    let _guard = AudioHostGuard::with(host.clone());
    for (target, drag) in [
        ("page", (0.0, -200.0)),
        ("code", (-120.0, 0.0)),
        ("canvas", (-120.0, -120.0)),
    ] {
        let s = phone(false);
        let mut at = (195.0, 500.0);
        if target == "code" {
            let mut state = doc();
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            let code = BlockSpec::Code {
                text: "let example = 1; ".repeat(200),
                language: Some("rust".into()),
                caption: String::new(),
            };
            page.add_block("code", code, Some("p-note"), Some(0), 900)
                .unwrap();
            s.view(|v, cx| v.set_document(state, cx));
            tick(&s, 400);
            at = center(&s, "page.block.code").unwrap();
        }
        if target == "canvas" {
            open_menu(&s, "edgeless");
        }
        let offset = |s: &AudioSession| {
            s.view(|v, _| match target {
                "page" => v.scroll_y,
                "code" => v.overlays.code_scroll_x("code"),
                _ => v.edgeless.camera.pan_x,
            })
        };
        let fling_active = |s: &AudioSession| {
            s.view(|v, _| match target {
                "page" => v.page_scroll_fling.is_some(),
                "code" => v.code_scroll_fling.is_some(),
                _ => v.edgeless_pan_fling.is_some(),
            })
        };
        stroke(&s, at, Stroke::Drag(drag.0, drag.1));
        // Only the frames that the view asks for move it (headless.request_frame skips clean windows).
        for frame in 0..10 {
            assert!(
                fling_active(&s),
                "{target} frame {frame}: fling stopped early"
            );
            let before = offset(&s);
            tick(&s, 16);
            let after = offset(&s);
            assert!(
                after > before,
                "{target} frame {frame}: {before} -> {after}"
            );
        }
        for _ in 0..40 {
            tick(&s, 100);
        }
        let end = offset(&s);
        tick(&s, 100);
        assert_eq!(offset(&s), end, "{target}");
        assert!(
            !fling_active(&s),
            "{target}: fling must clear and stop requesting frames once settled"
        );
    }
}

#[test]
fn a_second_press_on_a_menu_does_not_consume_the_first_stroke_outside_render() {
    let host = ready_host();
    let _guard = AudioHostGuard::with(host.clone());
    let s = phone(false);
    open_menu(&s, "slash");
    let at = center(&s, "overlay.slash_menu").unwrap();
    touch(&s, TouchPhase::Started, at);
    s._platform.advance_clock(Duration::from_millis(16));
    touch(&s, TouchPhase::Moved, (at.0, at.1 - 60.0));
    touch(&s, TouchPhase::Ended, (at.0, at.1 - 60.0));
    touch(&s, TouchPhase::Started, at);
    let left = s.app.update(|cx| {
        s.window
            .update(cx, |_, w, _| w.take_touch_gestures())
            .unwrap()
    });
    assert!(
        left.iter()
            .any(|g| matches!(g, ui::TouchGesture::PanEnd { .. })),
        "{left:?}"
    );
}

#[test]
fn split_view_two_editors_keep_strokes_isolated_when_first_editor_renders_first() {
    use ui::{
        AppContext as _, Application, Bounds, Context, Entity, HeadlessPlatform, IntoElement,
        PlatformInput, Render, TouchEvent, TouchId, Window, WindowBounds, WindowOptions, div,
        point, prelude::*, px, size,
    };

    struct SplitHost {
        left: Entity<crate::PlaygroundView>,
        right: Entity<crate::PlaygroundView>,
    }

    impl Render for SplitHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .flex_row()
                .size_full()
                .child(div().w(px(390.0)).h(px(844.0)).child(self.left.clone()))
                .child(div().w(px(390.0)).h(px(844.0)).child(self.right.clone()))
        }
    }

    let host = ready_host();
    let _guard = AudioHostGuard::with(host);
    let platform = HeadlessPlatform::new(780, 844, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let options = crate::PlaygroundOptions {
        form_factor: crate::block_flow::FormFactor::Phone,
        ..Default::default()
    };
    let window = app.update(|cx| {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(780.0), px(844.0)));
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |window, cx| {
                window.set_touch_gestures_enabled(true);
                let left = cx.new(|cx| {
                    let mut v = crate::PlaygroundView::with_options(options.clone(), cx);
                    v.set_document(doc(), cx);
                    v
                });
                let right = cx.new(|cx| {
                    let mut v = crate::PlaygroundView::with_options(options.clone(), cx);
                    v.set_document(doc(), cx);
                    v
                });
                cx.new(|_| SplitHost { left, right })
            },
        )
        .unwrap()
    });
    let headless = platform.windows().into_iter().next().unwrap();
    headless.request_frame();
    headless.request_frame();

    let send = |id: u64, phase: TouchPhase, x: f32, y: f32| {
        headless.dispatch_input(PlatformInput::Touch(TouchEvent {
            id: TouchId(id),
            phase,
            position: point(px(x), px(y)),
            ..TouchEvent::default()
        }));
    };

    // Flick right (x=585), then tap left before the frame runs so both editors have pending
    // strokes on the same frame. Left renders first and must only consume its own stroke.
    send(1, TouchPhase::Started, 585.0, 500.0);
    for i in 1..=6 {
        platform.advance_clock(Duration::from_millis(16));
        send(1, TouchPhase::Moved, 585.0, 500.0 - 30.0 * i as f32);
        headless.request_frame();
    }
    send(1, TouchPhase::Ended, 585.0, 320.0);
    send(2, TouchPhase::Started, 195.0, 500.0);
    send(2, TouchPhase::Ended, 195.0, 500.0);
    headless.request_frame();
    let (left_y, right_y, right_fling) = app.update(|cx| {
        window
            .read_with(cx, |host, cx| {
                (
                    host.left.read(cx).scroll_y,
                    host.right.read(cx).scroll_y,
                    host.right.read(cx).page_scroll_fling.is_some(),
                )
            })
            .unwrap()
    });
    assert_eq!(left_y, 0.0, "left editor must not scroll");
    assert!(right_y > 0.0, "right editor must scroll");
    assert!(
        right_fling,
        "right editor must receive PanEnd and start a fling even though left renders first"
    );
}

#[test]
fn desktop_link_hover_watch_does_not_block_touch_on_content() {
    use ui::{MouseMoveEvent, PlatformInput, point, px};

    let host = ready_host();
    let _guard = AudioHostGuard::with(host);
    let s = super::tests_touch_through::desktop(false);
    let link = s.draw().elements["page.block.l0"].bounds;
    let over_link = (link.x + 24.0, link.y + 10.0);
    s.headless
        .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(over_link.0), px(over_link.1)),
            ..Default::default()
        }));
    tick(&s, 600);
    assert!(
        s.view(|v, _| v.has_desktop_link_hover_watch()),
        "desktop link hover watch must be active before touch"
    );

    // Touch dragging empty content must still scroll the page instead of being Blocked.
    let before_y = s.view(|v, _| v.scroll_y);
    stroke(&s, (500.0, 500.0), Stroke::Drag(0.0, -200.0));
    assert!(
        s.view(|v, _| v.scroll_y) > before_y,
        "touch drag on content must scroll even while desktop_link_hover_watch was active"
    );
    assert!(
        !s.view(|v, _| v.has_desktop_link_hover_watch()),
        "touching content must dismiss desktop link hover watch"
    );
}

#[test]
fn unmasked_bookmark_prompt_blocks_outside_tap_and_flick() {
    let host = ready_host();
    let _guard = AudioHostGuard::with(host.clone());
    for mode in [crate::PlaygroundMode::Page, crate::PlaygroundMode::Edgeless] {
        let s = phone(false);
        if mode == crate::PlaygroundMode::Edgeless {
            open_menu(&s, "edgeless");
        }
        s.view(|v, cx| {
            let now = v.now_ms(cx);
            v.overlays
                .open_bookmark_edit_prompt("b-bm".into(), "https://affine.pro".into(), now);
            cx.notify();
        });
        tick(&s, 200);
        assert!(s.view(|v, _| v.overlays.bookmark_prompt().is_some()));

        // Flicking outside the unmasked prompt must not start a page or canvas fling.
        let before = state(&s, &host);
        stroke(&s, (195.0, 720.0), Stroke::Drag(0.0, -200.0));
        assert_eq!(
            state(&s, &host),
            before,
            "{mode:?}: flick outside BookmarkEdit must not move page or canvas"
        );
    }
}

#[test]
fn mouse_wheel_over_docked_bars_does_not_scroll_page() {
    use ui::{PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, point, px};

    let host = ready_host();
    let _guard = AudioHostGuard::with(host);
    for (menu, surface) in [
        ("bookmark", "overlay.bookmark_toolbar"),
        ("keyboard", "overlay.keyboard_toolbar"),
    ] {
        let s = phone(false);
        open_menu(&s, menu);
        let bar = center(&s, surface).unwrap();
        let before_y = s.view(|v, _| v.scroll_y);
        s.headless
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: point(px(bar.0), px(bar.1)),
                delta: ScrollDelta::Pixels(point(px(0.0), px(-120.0))),
                source: ScrollSource::Pointer,
                ..Default::default()
            }));
        s.draw();
        assert_eq!(
            s.view(|v, _| v.scroll_y),
            before_y,
            "{surface}: mouse wheel over docked bar must not scroll the page behind it"
        );
    }
}

#[test]
fn code_lang_picker_flick_then_content_press_without_frame_does_not_panic() {
    let host = ready_host();
    let _guard = AudioHostGuard::with(host);
    let s = phone(false);
    let mut state_doc = doc();
    let page = state_doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "code",
        BlockSpec::Code {
            text: "fn main() {}".into(),
            language: Some("rust".into()),
            caption: String::new(),
        },
        Some("p-note"),
        Some(0),
        900,
    )
    .unwrap();
    s.view(|v, cx| v.set_document(state_doc, cx));
    tick(&s, 200);
    s.overlay(super::OverlayEvent::OpenCodeLangPicker("code".into()));
    tick(&s, 200);
    let picker = s.draw().elements["overlay.code_lang_picker"].bounds;
    let x = picker.x + picker.width * 0.5;
    let from = picker.y + picker.height - 20.0;
    touch(&s, TouchPhase::Started, (x, from));
    for i in 1..=5 {
        s._platform.advance_clock(Duration::from_millis(16));
        touch(&s, TouchPhase::Moved, (x, from - 16.0 * i as f32));
        s.draw();
    }
    // End the flick and press content before any frame runs.
    touch(&s, TouchPhase::Ended, (x, from - 80.0));
    touch(&s, TouchPhase::Started, (12.0, 120.0));
    s.draw();
    touch(&s, TouchPhase::Ended, (12.0, 120.0));
    s.draw();
}
