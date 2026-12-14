//! Shell glue of the notification pill, its detail dialog, and the line toasts.
//!
//! The shell advances both states at the start of `render`, keeps one wakeup timer for their
//! next deadline, and mounts their layers above the sheets with read-only state access.

use std::time::Duration;

use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    Window, div,
};
use ui_kit::{
    MotionPolicy,
    notification::{
        LineToastLayer, LineToastPalette, MobileNotificationEvent, MobileNotificationLayer,
        MobileNotificationPalette, Notification, NotificationId, NotificationPalette,
    },
};
use ui_tokens::{Rgba, ThemeMode};

use super::{
    MobileShellView,
    palette::{theme_color, theme_shadow},
};

impl MobileShellView {
    /// Read the motion policy, advance the notifications and line toasts, keep the focus on
    /// an open detail dialog, and wake the shell at their next deadline.
    pub(super) fn step_notices(
        &mut self,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.motion_policy = if cx.reduce_motion() {
            MotionPolicy::REDUCED
        } else {
            MotionPolicy::LIVE
        };
        self.state.notifications.set_window_active(
            window.is_window_active(),
            now_ms,
            self.state.motion_policy,
        );
        // Each closed notification comes back once; the shell keeps no close hook of its own.
        let _closed = self.state.advance_notices(now_ms);
        self.sync_notice_focus(now_ms, window, cx);
        self.schedule_notice_wakeup(now_ms, cx);
    }

    /// Whether the detail dialog of a notification is mounted, also while it closes.
    pub(super) fn notice_detail_mounted(&self, now_ms: f64) -> bool {
        self.state.notifications.detail(now_ms).is_some()
    }

    /// While the detail dialog is mounted it holds the focus, so no key reaches the editor or a
    /// field under it. Once it unmounts, the focus goes back where it was.
    fn sync_notice_focus(&mut self, now_ms: f64, window: &mut Window, cx: &mut Context<Self>) {
        if self.notice_detail_mounted(now_ms) {
            if self.notice_focus_origin.is_none() {
                self.notice_focus_origin = Some(window.focused(cx));
            }
            if !self.notice_focus.is_focused(window) {
                window.focus(&self.notice_focus, cx);
            }
        } else if let Some(origin) = self.notice_focus_origin.take()
            && self.notice_focus.is_focused(window)
        {
            match origin {
                Some(origin) => window.focus(&origin, cx),
                None => window.blur(cx),
            }
        }
    }

    /// Show a notification as the top pill at the current scheduler time.
    pub fn notify(&mut self, notification: Notification, cx: &mut Context<Self>) -> NotificationId {
        let now_ms = self.now_ms(cx);
        let id = self.state.notify(notification, now_ms);
        self.schedule_notice_wakeup(now_ms, cx);
        cx.notify();
        id
    }

    /// Show a line toast at the current scheduler time.
    pub fn show_line_toast(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        let now_ms = self.now_ms(cx);
        self.state.show_line_toast(message, now_ms);
        self.schedule_notice_wakeup(now_ms, cx);
        cx.notify();
    }

    fn schedule_notice_wakeup(&mut self, now_ms: f64, cx: &mut Context<Self>) {
        let Some(wait_ms) = self.state.notices_next_wakeup_ms(now_ms) else {
            self.notice_wakeup = None;
            return;
        };
        let deadline = now_ms + wait_ms;
        if self
            .notice_wakeup
            .as_ref()
            .is_some_and(|(at, _)| (at - deadline).abs() < 0.5)
        {
            return;
        }
        // A duration that does not fit wakes nothing: the state wakes the shell at a later input.
        let Ok(wait) = Duration::try_from_secs_f64((wait_ms / 1000.0).max(0.0)) else {
            self.notice_wakeup = None;
            return;
        };
        let task = cx.spawn(async move |view, cx| {
            cx.background_executor().timer(wait).await;
            let _ = view.update(cx, |shell, cx| {
                shell.notice_wakeup = None;
                cx.notify();
            });
        });
        self.notice_wakeup = Some((deadline, task));
    }

    /// The pill, its detail dialog, and the line toasts, above every sheet.
    pub(super) fn render_notice_layers(
        &self,
        safe_area: (f32, f32),
        direction: Direction,
        now_ms: f64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mode = self.state.resolved_theme();
        let policy = self.state.motion_policy;
        let weak = cx.weak_entity();
        let notifications = MobileNotificationLayer::new(
            &self.state.notifications,
            notification_palette(mode),
            now_ms,
            policy,
        )
        .direction(direction)
        .safe_area(safe_area.0, safe_area.1)
        .snapshot_prefix("mobile.notify.", Some("mobile.shell.root"))
        .on_event(move |event, _window, app| {
            // The layer also reports presses while it paints, so the shell takes them after.
            let weak = weak.clone();
            app.defer(move |app| {
                let _ = weak.update(app, |shell, cx| shell.handle_notice_event(event, cx));
            });
        });
        let toasts = LineToastLayer::new(
            &self.state.line_toasts,
            LineToastPalette {
                background: theme_color(mode, "--affine-tooltip", Rgba::new(0, 0, 0, 255)),
                foreground: theme_color(mode, "--affine-white", Rgba::new(255, 255, 255, 255)),
                shadow: theme_shadow(mode, "--affine-float-button-shadow"),
            },
            now_ms,
        )
        .snapshot("mobile.line_toast", Some("mobile.shell.root"));
        let mut layers = div().absolute().inset_0();
        if self.notice_detail_mounted(now_ms) {
            layers = layers.track_focus(&self.notice_focus);
        }
        layers.child(toasts).child(notifications)
    }

    fn handle_notice_event(&mut self, event: MobileNotificationEvent, cx: &mut Context<Self>) {
        let now_ms = self.now_ms(cx);
        let policy = self.state.motion_policy;
        let notifications = &mut self.state.notifications;
        let changed = match event {
            MobileNotificationEvent::PressStart(source) => {
                notifications.press(source, now_ms, policy)
            }
            MobileNotificationEvent::PressEnd(source) => {
                notifications.release_source(source, now_ms, policy)
            }
            MobileNotificationEvent::OpenDetail(id) => {
                notifications.open_detail(id, now_ms, policy)
            }
            MobileNotificationEvent::CloseDetail => notifications.close_detail(now_ms, policy),
            MobileNotificationEvent::Action(id, key) => {
                notifications.trigger_action(id, key, now_ms, policy)
            }
        };
        if changed {
            self.schedule_notice_wakeup(now_ms, cx);
            cx.notify();
        }
    }
}

fn notification_palette(mode: ThemeMode) -> MobileNotificationPalette {
    let dark = mode == ThemeMode::Dark;
    let pick = |light: Rgba, dark_value: Rgba| if dark { dark_value } else { light };
    let color = |name, fallback| theme_color(mode, name, fallback);
    let warn = pick(Rgba::new(235, 67, 53, 255), Rgba::new(188, 54, 42, 255));
    MobileNotificationPalette {
        card: NotificationPalette {
            background: color(
                "--affine-white",
                pick(Rgba::new(255, 255, 255, 255), Rgba::new(0, 0, 0, 255)),
            ),
            border: color("--affine-border-color", Rgba::new(227, 226, 228, 255)),
            foreground: color("--affine-text-primary-color", Rgba::new(18, 18, 18, 255)),
            icon_info: color(
                "--affine-processing-color",
                pick(Rgba::new(39, 118, 255, 255), Rgba::new(31, 94, 204, 255)),
            ),
            icon_success: color(
                "--affine-success-color",
                pick(Rgba::new(16, 203, 134, 255), Rgba::new(13, 162, 107, 255)),
            ),
            icon_warning: color("--affine-warning-color", warn),
            icon_error: color("--affine-error-color", warn),
            close_icon: color("--affine-icon-color", Rgba::new(119, 117, 125, 255)),
            hover: color("--affine-hover-color", Rgba::new(0, 0, 0, 10)),
            shadow: theme_shadow(mode, "--affine-shadow-1").into(),
        },
        panel: color(
            "--affine-background-overlay-panel-color",
            pick(Rgba::new(251, 251, 252, 255), Rgba::new(30, 30, 30, 255)),
        ),
        panel_shadow: theme_shadow(mode, "--affine-popover-shadow"),
        mask: color(
            "--affine-v2-layer-background-mobile-modal",
            Rgba::new(0, 0, 0, 43),
        ),
        button: color(
            "--affine-v2-button-secondary",
            Rgba::new(255, 255, 255, 255),
        ),
        button_border: color(
            "--affine-v2-layer-insideBorder-blackBorder",
            Rgba::new(0, 0, 0, 26),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::{rc::Rc, time::Duration};

    use affine_client::{DirectKind, Origin};
    use ui::{
        AppContext, Application, ApplicationHandle, HeadlessPlatform, HeadlessWindow, Keystroke,
        Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
        TouchEvent, TouchId, TouchPhase, WindowHandle, WindowOptions, point, px,
    };
    use ui_kit::notification::{CloseCause, NotificationAction, PressSource};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        BackOutcome, Locale, MobileBackCoordinator, MobileSheet, seed_showcase_state,
        state::DocMode,
    };

    struct Shell {
        platform: Rc<HeadlessPlatform>,
        app: ApplicationHandle,
        view: WindowHandle<MobileShellView>,
        window: HeadlessWindow,
    }

    impl Shell {
        fn new() -> Self {
            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_mobile_fonts(cx).unwrap();
            });
            let view = app.update(|cx| {
                let options = WindowOptions {
                    window_bounds: Some(ui::WindowBounds::Windowed(ui::Bounds::new(
                        point(ui::px(0.0), ui::px(0.0)),
                        ui::size(ui::px(390.0), ui::px(844.0)),
                    ))),
                    ..Default::default()
                };
                cx.open_window(options, |_, cx| {
                    let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-14");
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
                .unwrap()
            });
            let window = platform.windows().into_iter().next().unwrap();
            let shell = Self {
                platform,
                app,
                view,
                window,
            };
            shell.frame();
            shell
        }

        fn update<R>(
            &self,
            f: impl FnOnce(&mut MobileShellView, &mut Context<MobileShellView>) -> R,
        ) -> R {
            let out = self
                .app
                .update(|cx| {
                    self.view.update(cx, |view, _, cx| {
                        let out = f(view, cx);
                        cx.notify();
                        out
                    })
                })
                .unwrap();
            self.frame();
            out
        }

        fn frame(&self) {
            self.platform.run_until_parked();
            self.window.request_frame();
            self.platform.run_until_parked();
        }

        fn advance(&self, ms: u64) {
            self.platform.advance_clock(Duration::from_millis(ms));
            self.frame();
        }

        /// Center of a painted element.
        fn bounds(&self, id: &str) -> Option<(f32, f32)> {
            self.app
                .update(|cx| {
                    self.view.update(cx, |_, window, _| {
                        let snapshot = window.frame_snapshot();
                        let b = snapshot.elements.get(id)?.bounds;
                        Some((b.x + b.width / 2.0, b.y + b.height / 2.0))
                    })
                })
                .unwrap()
        }

        fn mouse(&self, input: PlatformInput) {
            self.window.dispatch_input(input);
        }

        fn touch(&self, phase: TouchPhase, (x, y): (f32, f32)) {
            self.window.dispatch_input(PlatformInput::Touch(TouchEvent {
                id: TouchId(1),
                phase,
                position: point(px(x), px(y)),
                ..TouchEvent::default()
            }));
            self.frame();
        }

        fn notify(&self, notification: Notification) {
            self.update(|view, cx| {
                view.notify(notification, cx);
            });
        }

        fn tap(&self, id: &str) {
            let (x, y) = self
                .bounds(id)
                .unwrap_or_else(|| panic!("{id} is not painted"));
            let at = point(ui::px(x), ui::px(y));
            self.window
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: at,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }));
            self.window
                .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: at,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }));
            self.frame();
        }
    }

    #[test]
    fn a_detail_opened_before_the_deadline_keeps_the_notification_until_it_closes_once() {
        let shell = Shell::new();
        // A real entry: `Default to Edgeless mode` shows the success pill with its message.
        shell.update(|view, cx| {
            let ws = view.state.active_workspace_id().to_string();
            let now = view.now_ms(cx);
            assert!(view.set_doc_primary_mode_action(&ws, "doc-arch", DocMode::Edgeless, now));
        });
        shell.advance(400);
        assert!(shell.bounds("mobile.notify.pill").is_some());
        shell.advance(3_500);
        shell.tap("mobile.notify.pill");
        assert!(shell.bounds("mobile.notify.detail").is_some());
        assert!(shell.bounds("mobile.notify.pill").is_none());
        // Far past the first deadline the paused notification and its dialog stay.
        shell.advance(5_000);
        shell.update(|view, _| {
            assert!(view.state.notifications.detail_id().is_some());
            assert_eq!(view.state.notifications.active_count(), 1);
        });
        let outcome = shell.update(|view, cx| {
            let now = view.now_ms(cx);
            MobileBackCoordinator::handle_back(&mut view.state, now)
        });
        assert_eq!(outcome, BackOutcome::ClosedNotificationDetail);
        shell.update(|view, cx| {
            let now = view.now_ms(cx);
            assert_eq!(view.state.notifications.active_count(), 0);
            assert!(
                !view
                    .state
                    .notifications
                    .close_detail(now, view.state.motion_policy)
            );
            assert!(view.state.advance_notices(now).is_empty());
        });
        shell.advance(1_000);
        assert!(shell.bounds("mobile.notify.detail").is_none());
        shell.update(|view, _| assert!(view.state.notifications.is_empty()));
    }

    #[test]
    fn an_action_runs_past_its_deadline_and_an_external_dismiss_closes_the_dialog_at_once() {
        for external in [false, true] {
            let shell = Shell::new();
            let closed = Rc::new(std::cell::RefCell::new(Vec::new()));
            shell.update(|view, cx| {
                let now = view.now_ms(cx);
                view.state.notify_keyed(
                    "undo",
                    Notification::info("Block deleted")
                        .message("Undo restores the block.")
                        .action(NotificationAction::new("undo", "Undo")),
                    now,
                );
            });
            shell.advance(3_990);
            shell.tap("mobile.notify.pill");
            shell.advance(4_000);
            let log = closed.clone();
            shell.update(|view, cx| {
                let now = view.now_ms(cx);
                let id = view
                    .state
                    .notifications
                    .detail_id()
                    .expect("the dialog shows");
                if external {
                    assert!(view.state.dismiss_notification_keyed("undo", now));
                } else {
                    view.handle_notice_event(MobileNotificationEvent::Action(id, "undo"), cx);
                }
                assert_eq!(view.state.notifications.detail_id(), None);
                log.borrow_mut()
                    .extend(view.state.advance_notices(now).into_iter().map(|n| n.cause));
                // The same close never reports again.
                view.handle_notice_event(MobileNotificationEvent::CloseDetail, cx);
                log.borrow_mut()
                    .extend(view.state.advance_notices(now).into_iter().map(|n| n.cause));
            });
            let expected = if external {
                CloseCause::Programmatic
            } else {
                CloseCause::ActionDismiss
            };
            assert_eq!(*closed.borrow(), [expected], "external: {external}");
            shell.advance(500);
            assert!(shell.bounds("mobile.notify.detail").is_none());
        }
    }

    #[test]
    fn moving_a_document_to_trash_shows_a_line_toast_for_three_seconds() {
        let shell = Shell::new();
        shell.update(|view, cx| {
            let ws = view.state.active_workspace_id().to_string();
            let now = view.now_ms(cx);
            assert!(view.move_doc_to_trash_action(&ws, "doc-arch", now));
        });
        shell.update(|view, cx| {
            let now = view.now_ms(cx);
            assert_eq!(view.state.line_toasts.message(now), Some("Moved to trash"));
        });
        shell.advance(3_300);
        shell.update(|view, _| assert!(view.state.line_toasts.is_empty()));
    }

    #[test]
    fn a_press_ends_on_any_release_and_a_held_finger_keeps_the_pill_past_its_deadline() {
        // A mouse press that leaves the pill and ends before the next frame still ends.
        let shell = Shell::new();
        shell.notify(Notification::info("Saved"));
        shell.advance(400);
        let (x, y) = shell.bounds("mobile.notify.pill").expect("the pill shows");
        let (out_x, out_y) = (x, 600.0);
        shell.mouse(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(x), px(y)),
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        shell.mouse(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(out_x), px(out_y)),
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        }));
        shell.mouse(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(out_x), px(out_y)),
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        shell.frame();
        shell.update(|view, _| assert!(!view.state.notifications.is_pressed()));
        shell.advance(3_700);
        shell.update(|view, _| assert_eq!(view.state.notifications.active_count(), 0));

        // A finger on the pill holds it past its deadline until the touch ends or is cancelled.
        for end in [TouchPhase::Ended, TouchPhase::Cancelled] {
            let shell = Shell::new();
            shell.notify(Notification::info("Saved"));
            shell.advance(400);
            let pill = shell.bounds("mobile.notify.pill").expect("the pill shows");
            shell.touch(TouchPhase::Started, pill);
            shell.update(|view, _| {
                assert_eq!(
                    view.state.notifications.pressed_by(),
                    Some(PressSource::Touch),
                    "{end:?}"
                );
            });
            shell.advance(6_000);
            shell.update(|view, _| assert_eq!(view.state.notifications.active_count(), 1));
            shell.touch(end, pill);
            shell.update(|view, _| assert!(!view.state.notifications.is_pressed(), "{end:?}"));
            shell.advance(3_700);
            shell.update(|view, _| {
                assert_eq!(view.state.notifications.active_count(), 0, "{end:?}");
            });
        }
    }

    #[test]
    fn a_pill_that_leaves_never_repeats_the_snapshot_id_of_the_next_one() {
        let shell = Shell::new();
        shell.notify(Notification::info("First"));
        shell.advance(400);
        shell.notify(Notification::info("Second"));
        for step in [0, 50, 100, 150] {
            shell.advance(step);
            let (repeated, text) = shell
                .app
                .update(|cx| {
                    shell.view.update(cx, |_, window, _| {
                        let frame = window.frame_snapshot();
                        let text = frame
                            .elements
                            .get("mobile.notify.pill")
                            .and_then(|e| e.text.clone());
                        (frame.repeated_ids().len(), text)
                    })
                })
                .unwrap();
            assert_eq!(repeated, 0, "{step}");
            assert_eq!(text.as_deref(), Some("Second"), "{step}");
        }
    }

    #[test]
    fn the_open_dialog_keeps_gestures_keys_and_presses_from_what_it_covers() {
        // A swipe down over the dialog never reaches the sheet under it.
        let shell = Shell::new();
        shell.update(|view, _| {
            view.state.open_sheet(MobileSheet::Notifications, 0.0);
            view.state.settle_animations(1_000.0);
        });
        shell.notify(Notification::info("Saved").message("Synced."));
        shell.advance(400);
        shell.tap("mobile.notify.pill");
        shell.advance(400);
        for (phase, y) in [
            (TouchPhase::Started, 300.0),
            (TouchPhase::Moved, 500.0),
            (TouchPhase::Moved, 760.0),
            (TouchPhase::Ended, 760.0),
        ] {
            shell.touch(phase, (195.0, y));
        }
        shell.advance(500);
        shell.update(|view, _| {
            assert_eq!(view.state.active_sheet, MobileSheet::Notifications);
            assert!(view.state.notifications.detail_id().is_some());
        });

        // Keys go to the dialog, not to the editor that had the focus, which gets it back.
        let shell = Shell::new();
        shell.update(|view, _| {
            view.state
                .open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        });
        shell.advance(500);
        // Input goes through the window, never inside an update of the shell, as on a device.
        let in_window = |shell: &Shell, f: &dyn Fn(&mut ui::Window, &mut ui::App)| {
            shell
                .app
                .update(|cx| ui::AnyWindowHandle::from(shell.view).update(cx, |_, w, cx| f(w, cx)))
                .unwrap();
            shell.frame();
        };
        let editor = shell
            .app
            .update(|cx| {
                shell
                    .view
                    .update(cx, |view, _, _| view.page_editor().cloned())
            })
            .unwrap()
            .expect("the page editor");
        let focus_editor = |shell: &Shell| {
            in_window(shell, &|window, cx| {
                editor.update(cx, |editor, cx| editor.focus_editor(window, cx));
            });
        };
        let editor_state = |shell: &Shell| {
            shell
                .app
                .update(|cx| {
                    shell.view.update(cx, |view, window, cx| {
                        let editor = view.page_editor().cloned().expect("the page editor");
                        let editor = editor.read(cx);
                        (
                            editor.editor_input_is_focused(window),
                            editor.local_commits(),
                        )
                    })
                })
                .unwrap()
        };
        focus_editor(&shell);
        let (focused, commits) = editor_state(&shell);
        assert!(focused);
        shell.notify(Notification::info("Saved").message("Synced."));
        shell.advance(400);
        shell.tap("mobile.notify.pill");
        assert!(!editor_state(&shell).0);
        in_window(&shell, &|window, cx| {
            for key in ["x", "y", "backspace"] {
                window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
            }
        });
        assert_eq!(editor_state(&shell), (false, commits));
        let outcome = shell.update(|view, cx| {
            let now = view.now_ms(cx);
            MobileBackCoordinator::handle_back(&mut view.state, now)
        });
        assert_eq!(outcome, BackOutcome::ClosedNotificationDetail);
        shell.advance(500);
        assert_eq!(editor_state(&shell), (true, commits));

        // While the dialog closes, a press on the tab bar under it does nothing.
        let shell = Shell::new();
        let tab = shell
            .bounds("mobile.tab.explorer")
            .expect("the tab bar shows");
        shell.notify(Notification::info("Saved").message("Synced."));
        shell.advance(400);
        shell.tap("mobile.notify.pill");
        shell.advance(400);
        shell.update(|view, cx| {
            let now = view.now_ms(cx);
            MobileBackCoordinator::handle_back(&mut view.state, now);
        });
        shell.advance(50);
        assert!(shell.bounds("mobile.notify.detail").is_none());
        let tab_before = shell.update(|view, _| view.state.active_tab);
        for input in [
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(tab.0), px(tab.1)),
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(tab.0), px(tab.1)),
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
        ] {
            shell.mouse(input);
        }
        shell.frame();
        shell.update(|view, _| assert_eq!(view.state.active_tab, tab_before));
        shell.advance(500);
        shell.tap("mobile.tab.explorer");
        shell.update(|view, _| assert_ne!(view.state.active_tab, tab_before));
    }

    #[test]
    fn a_notice_after_an_idle_while_shows_at_the_time_of_its_action() {
        let shell = Shell::new();
        let start = shell.update(|view, cx| view.now_ms(cx));
        // No frame reads the clock while the shell stays idle.
        shell.platform.advance_clock(Duration::from_millis(6_000));
        shell.update(|view, _| {
            let ws = view.state.active_workspace_id().to_string();
            assert!(view.set_doc_primary_mode_action(
                &ws,
                "doc-arch",
                DocMode::Edgeless,
                start + 6_000.0
            ));
        });
        shell.advance(400);
        assert!(shell.bounds("mobile.notify.pill").is_some());
    }
}
