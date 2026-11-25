//! `Settings -> Experimental` sheet body: one row per experimental feature with its name, its
//! description, and a switch, as the `0.27.5` `ExperimentalFeatureList` lists them.

use ui::{
    Context, Direction, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;

use crate::state::{ExperimentalFlag, MobileAppState};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

/// A 44 × 26 pt switch whose knob sits at the inline end when `on`.
pub(super) fn switch(on: bool, palette: MobilePalette, dir: Direction) -> impl IntoElement {
    let track = row_dir(dir)
        .w(px(44.0))
        .h(px(26.0))
        .flex_shrink(0.0)
        .p(px(2.0))
        .rounded(px(13.0))
        .bg(if on { palette.primary } else { palette.bg_pill })
        .border_1()
        .border_color(if on { palette.primary } else { palette.border });
    let track = if on { track.justify_end() } else { track };
    track.child(
        div()
            .w(px(20.0))
            .h(px(20.0))
            .rounded(px(10.0))
            .bg(ui::white())
            .border_1()
            .border_color(Hsla {
                a: 0.08,
                ..palette.text_primary
            }),
    )
}

pub(super) fn render_experimental_content(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let mut list = div()
        .w_full()
        .rounded(px(22.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();
    for (idx, flag) in ExperimentalFlag::ALL.into_iter().enumerate() {
        let id = flag.a11y_id();
        let mut row = row_dir(dir)
            .id(id.clone())
            .snapshot(
                ui::snap_id!("{id}"),
                Some(ui::snap_id!("mobile.sheet.panel")),
            )
            .relative()
            .w_full()
            .min_h(px(64.0))
            .ps(px(14.0), dir)
            .pe(px(14.0), dir)
            .py(px(10.0))
            .gap(px(12.0))
            .justify_between()
            .child(a11y_bounds_probe(id, a11y_bounds.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .text_color(palette.text_primary)
                            .align_start_for(dir)
                            .child(flag.name(locale)),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .align_start_for(dir)
                            .child(flag.description(locale)),
                    ),
            )
            .child(switch(state.settings.flag(flag), palette, dir));
        if idx > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        if accepts_input {
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                this.update_device_preferences(|state| state.toggle_experimental_flag(flag));
                cx.notify();
            }));
        }
        list = list.child(row);
    }
    list.into_any_element()
}

#[cfg(test)]
mod tests {
    use ui::{Application, HeadlessPlatform, WindowOptions, prelude::*};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{seed_showcase_state, state::MobileSheet};

    #[test]
    fn experimental_switch_track_paints_the_primary_color_when_on() {
        for (theme, on, track) in [
            (ThemeMode::Light, true, Some([0x1e, 0x96, 0xeb])),
            (ThemeMode::Dark, true, Some([0x1c, 0x9e, 0xe4])),
            (ThemeMode::Light, false, None),
            (ThemeMode::Dark, false, None),
        ] {
            let flag = ExperimentalFlag::MobileEdgelessEditing;
            let mut state = seed_showcase_state(Locale::En, theme, "2026-11-25");
            state.settings.set_flag(flag, on);
            state.open_sheet(MobileSheet::Experimental, 0.0);
            state.settle_animations(1_000.0);
            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let shell = app.update(|cx| {
                crate::register_mobile_fonts(cx).unwrap();
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
                .unwrap()
            });
            platform.windows()[0].request_frame();
            platform.run_until_parked();
            let pixel = app.update(|cx| {
                shell
                    .update(cx, |_, window, _| {
                        let row = window.frame_snapshot().elements[&flag.a11y_id()].bounds;
                        // The knob covers the inline end of the track when the switch is on.
                        let x = row.x + row.width - 14.0 - if on { 34.0 } else { 10.0 };
                        let image = window.render_to_image().unwrap();
                        image.get_pixel(x as u32, row.center_y() as u32).0
                    })
                    .unwrap()
            });
            let primary = track.unwrap_or([0x1e, 0x96, 0xeb]);
            let near = pixel[..3]
                .iter()
                .zip(primary)
                .all(|(a, b)| a.abs_diff(b) <= 1);
            assert_eq!(near, track.is_some(), "{theme:?} on={on}: {pixel:?}");
        }
    }
}
