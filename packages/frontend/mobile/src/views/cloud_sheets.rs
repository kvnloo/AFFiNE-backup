//! Bottom sheets for `Account`, `ConfirmSignOut` (3-choice guard), and `EnableCloud`
//! resumable local-to-cloud workspace migration.

use affine_client::{AccountAccess, EnableCloudPhase, SignOutChoice, SignOutGuard};
use ui::{
    Context, Direction, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div,
    px,
};
use ui_kit::LogicalStyled;

use crate::{
    state::{MobileAppState, enable_cloud_phase_step},
    strings::MobileStrings,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

fn sheet_pill_button(
    id: &'static str,
    label: &str,
    fg: ui::Hsla,
    bg: ui::Hsla,
    bordered: bool,
    border: ui::Hsla,
    a11y_bounds: &A11yBoundsMap,
) -> ui::Stateful<ui::Div> {
    let mut btn = div()
        .id(id)
        .snapshot(id, Some("mobile.sheet.panel"))
        .relative()
        .w_full()
        .h(px(44.0))
        .min_w(px(44.0))
        .flex_shrink(0.0)
        .px(px(10.0))
        .rounded(px(12.0))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .child(a11y_bounds_probe(id, a11y_bounds.clone()))
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(14.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(fg)
                .child(label.to_string()),
        );
    if bordered {
        btn = btn.border_1().border_color(border);
    }
    btn
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_account_content(
    state: &MobileAppState,
    compact: bool,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let root = div().w_full().flex().flex_col().gap(px(10.0));
    let locale = state.locale();
    let Some(info) = state.cloud.active_account_info().cloned() else {
        let mut sign_in_btn = sheet_pill_button(
            "mobile.sheet.account.sign_in_btn",
            strings.sign_in_label,
            ui::white(),
            palette.accent,
            false,
            palette.border,
            a11y_bounds,
        );
        if accepts_input {
            sign_in_btn = sign_in_btn.on_click(cx.listener(|this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.open_sign_in_sheet(
                    None,
                    Some(crate::state::MobileSheet::Account),
                    Some("mobile.sheet.account.sign_in_btn"),
                    t,
                );
                cx.notify();
            }));
        }
        return root.child(sign_in_btn);
    };

    let access = state.cloud.effective_access(&info.scope);
    let server_label = state.cloud.server_label(&info.scope.origin, locale);
    let (status_text, dot_color) = match access {
        AccountAccess::Active => (strings.account_status_active, hsla_rgb(16, 185, 129)),
        AccountAccess::ReauthRequired => (strings.account_status_reauth, hsla_rgb(245, 158, 11)),
        AccountAccess::VaultLocked => (strings.account_status_vault_locked, palette.danger),
        AccountAccess::Sealed | AccountAccess::SignedOut => {
            (strings.account_signed_out, palette.text_secondary)
        }
    };

    let mut status_row = row_dir(dir)
        .w_full()
        .gap(px(8.0))
        .pt(px(8.0))
        .border_t(px(1.0))
        .border_color(palette.border)
        .child(
            div()
                .w(px(7.0))
                .h(px(7.0))
                .flex_shrink(0.0)
                .rounded(px(3.5))
                .bg(dot_color),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(12.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .child(status_text),
        );
    if access == AccountAccess::VaultLocked {
        status_row = status_row.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(11.0))
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .child(strings.vault_locked_detail),
        );
    }

    let profile_card = div()
        .w_full()
        .p(px(12.0))
        .rounded(px(12.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            row_dir(dir)
                .w_full()
                .gap(px(12.0))
                .child(
                    div()
                        .w(px(40.0))
                        .h(px(40.0))
                        .flex_shrink(0.0)
                        .rounded(px(20.0))
                        .bg(palette.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(14.0))
                        .font_weight(ui::FontWeight::SEMIBOLD)
                        .text_color(palette.accent)
                        .child(info.initials()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_size(px(15.0))
                                .font_weight(ui::FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .align_start_for(dir)
                                .child(info.display_name.clone()),
                        )
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_size(px(13.0))
                                .text_color(palette.text_secondary)
                                .align_start_for(dir)
                                .child(info.email.clone()),
                        ),
                )
                .child(
                    div()
                        .flex_shrink(0.0)
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(8.0))
                        .bg(palette.bg_pill)
                        .text_size(px(11.0))
                        .text_color(palette.text_secondary)
                        .child(server_label),
                ),
        )
        .child(status_row);

    let mut actions = div().w_full().flex().flex_col().gap(px(10.0));
    if access == AccountAccess::ReauthRequired {
        let scope_for_reauth = info.scope.clone();
        let mut reauth_btn = sheet_pill_button(
            "mobile.sheet.account.reauth_btn",
            strings.sign_in_to_resume,
            ui::white(),
            palette.accent,
            false,
            palette.border,
            a11y_bounds,
        );
        if accepts_input {
            reauth_btn = reauth_btn.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.open_sign_in_sheet(
                    Some(&scope_for_reauth),
                    Some(crate::state::MobileSheet::Account),
                    Some("mobile.sheet.account.reauth_btn"),
                    t,
                );
                cx.notify();
            }));
        }
        actions = actions.child(reauth_btn);
    }

    let ws = state.active_workspace();
    if !ws.summary.is_cloud && access == AccountAccess::Active {
        let ws_id = ws.summary.id.clone();
        let mut enable_btn = sheet_pill_button(
            "mobile.sheet.account.enable_cloud_btn",
            strings.enable_cloud_start,
            palette.accent,
            palette.accent_soft,
            false,
            palette.border,
            a11y_bounds,
        );
        if accepts_input {
            enable_btn = enable_btn.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.start_enable_cloud_for_workspace(
                    &ws_id,
                    Some("mobile.sheet.account.enable_cloud_btn"),
                    t,
                );
                cx.notify();
            }));
        }
        actions = actions.child(enable_btn);
    }

    let pending_count = match state.active_workspace().sync_status {
        affine_client::WorkspaceSyncStatus::Syncing { pending_updates }
        | affine_client::WorkspaceSyncStatus::ReconnectScheduled {
            pending_updates, ..
        } => pending_updates,
        _ => 0,
    };
    let sign_out_scope = info.scope;
    let mut sign_out_btn = sheet_pill_button(
        "mobile.sheet.account.sign_out_btn",
        strings.sign_out_label,
        palette.danger,
        palette.danger_soft,
        false,
        palette.border,
        a11y_bounds,
    );
    if accepts_input {
        sign_out_btn = sign_out_btn.on_click(cx.listener(move |this, _, _, cx| {
            this.request_sign_out_action(&sign_out_scope, pending_count, cx);
            cx.notify();
        }));
    }
    actions = actions.child(sign_out_btn);

    if compact {
        return row_dir(dir)
            .w_full()
            .gap(px(10.0))
            .items_start()
            .child(profile_card.flex_1().min_w(px(0.0)))
            .child(actions.flex_1().min_w(px(0.0)));
    }

    root.child(profile_card).child(actions)
}

pub(super) fn render_confirm_sign_out_content(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let locale = state.locale();
    let pending_count = match state.cloud.pending_sign_out_guard {
        Some(SignOutGuard::UnsyncedChanges { pending_count, .. }) => pending_count,
        _ => 1,
    };
    let warning = strings.unsynced_sign_out_warning(locale, pending_count);

    let mut root = div().w_full().flex().flex_col().gap(px(10.0)).child(
        row_dir(dir)
            .w_full()
            .p(px(12.0))
            .rounded(px(12.0))
            .bg(palette.bg_canvas)
            .border_1()
            .border_color(palette.border)
            .gap(px(10.0))
            .child(
                div()
                    .w(px(8.0))
                    .h(px(8.0))
                    .flex_shrink(0.0)
                    .rounded(px(4.0))
                    .bg(hsla_rgb(245, 158, 11)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(13.0))
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(warning),
            ),
    );

    let choices = [
        (
            "mobile.sheet.sign_out.wait_btn",
            strings.sign_out_wait_sync,
            SignOutChoice::WaitUntilSynced,
            ui::white(),
            palette.accent,
            false,
        ),
        (
            "mobile.sheet.sign_out.save_local_btn",
            strings.sign_out_save_local,
            SignOutChoice::SaveLocalCopyThenSignOut,
            palette.text_primary,
            palette.bg_canvas,
            true,
        ),
        (
            "mobile.sheet.sign_out.discard_btn",
            strings.sign_out_discard,
            SignOutChoice::DiscardUnsyncedAndSignOut,
            palette.danger,
            palette.danger_soft,
            false,
        ),
    ];

    for (id, label, choice, fg, bg, bordered) in choices {
        let mut btn = sheet_pill_button(id, label, fg, bg, bordered, palette.border, a11y_bounds);
        if accepts_input {
            btn = btn.on_click(cx.listener(move |this, _, _, cx| {
                this.resolve_sign_out_choice_action(choice, cx);
                cx.notify();
            }));
        }
        root = root.child(btn);
    }

    root
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_enable_cloud_content(
    state: &MobileAppState,
    compact: bool,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut root = div().w_full().flex().flex_col().gap(px(10.0));
    let Some(ec) = state.cloud.enable_cloud.as_ref() else {
        return root.child(
            div()
                .w_full()
                .p(px(12.0))
                .rounded(px(12.0))
                .bg(palette.accent_soft)
                .text_size(px(13.0))
                .text_color(palette.accent)
                .align_start_for(dir)
                .child(strings.enable_cloud_done),
        );
    };

    let phase = ec.phase();
    let active_step = enable_cloud_phase_step(phase);
    let mut step_bar = row_dir(dir).w_full().gap(px(4.0));
    for step in 1..=5 {
        step_bar = step_bar.child(div().flex_1().h(px(6.0)).rounded(px(3.0)).bg(
            if step <= active_step {
                palette.accent
            } else {
                palette.bg_pill
            },
        ));
    }

    let mut step_card = div()
        .w_full()
        .p(px(12.0))
        .rounded(px(12.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .w_full()
                .text_size(px(13.0))
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .child(strings.enable_cloud_description),
        )
        .child(step_bar);

    let err_box = state
        .cloud
        .enable_cloud_error
        .clone()
        .or_else(|| ec.failure().map(|f| format!("{f:?}")))
        .map(|err| {
            div()
                .w_full()
                .p(px(10.0))
                .rounded(px(10.0))
                .bg(palette.danger_soft)
                .text_size(px(12.0))
                .text_color(palette.danger)
                .align_start_for(dir)
                .child(err)
        });

    let mut list_box = None;
    let mut primary_btn = None;
    if matches!(phase, EnableCloudPhase::PendingConfirmation) {
        step_card = step_card.child(
            div()
                .w_full()
                .pt(px(8.0))
                .border_t(px(1.0))
                .border_color(palette.border)
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .child(strings.enable_cloud_conflict_hint),
        );
        if !state.cloud.enable_cloud_candidates.is_empty() {
            let mut list = div()
                .w_full()
                .rounded(px(12.0))
                .bg(palette.bg_canvas)
                .border_1()
                .border_color(palette.border)
                .flex()
                .flex_col()
                .overflow_hidden();
            for (idx, cand) in state.cloud.enable_cloud_candidates.iter().enumerate() {
                let selected = state.cloud.enable_cloud_selected_candidate.as_ref() == Some(cand);
                let cand_clone = cand.clone();
                let label = state.cloud.candidate_display_label(cand);
                let cid = format!("mobile.sheet.enable_cloud.candidate.{idx}");
                let mut row = row_dir(dir)
                    .id(cid.clone())
                    .snapshot(cid.clone(), Some("mobile.sheet.panel"))
                    .relative()
                    .w_full()
                    .h(px(44.0))
                    .flex_shrink(0.0)
                    .ps(px(12.0), dir)
                    .pe(px(12.0), dir)
                    .justify_between()
                    .child(a11y_bounds_probe(cid, a11y_bounds.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(13.0))
                            .text_color(palette.text_primary)
                            .align_start_for(dir)
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(palette.accent)
                            .child(if selected { "✓" } else { "" }),
                    );
                if idx > 0 {
                    row = row.border_t(px(1.0)).border_color(palette.border);
                }
                if accepts_input {
                    row = row.on_click(cx.listener(move |this, _, _, cx| {
                        this.state.cloud.enable_cloud_selected_candidate = Some(cand_clone.clone());
                        cx.notify();
                    }));
                }
                list = list.child(row);
            }
            list_box = Some(list);
        }

        let mut adopt_btn = sheet_pill_button(
            "mobile.sheet.enable_cloud.adopt_btn",
            strings.enable_cloud_adopt_action,
            ui::white(),
            palette.accent,
            false,
            palette.border,
            a11y_bounds,
        );
        if accepts_input {
            adopt_btn = adopt_btn.on_click(cx.listener(|this, _, _, cx| {
                this.adopt_enable_cloud_candidate_action();
                cx.notify();
            }));
        }
        primary_btn = Some(adopt_btn);
    } else if matches!(phase, EnableCloudPhase::Local) || ec.failure().is_some() {
        let label = if ec.failure().is_some() {
            strings.enable_cloud_resume
        } else {
            strings.enable_cloud_start
        };
        let mut start_btn = sheet_pill_button(
            "mobile.sheet.enable_cloud.start_btn",
            label,
            ui::white(),
            palette.accent,
            false,
            palette.border,
            a11y_bounds,
        );
        if accepts_input {
            start_btn = start_btn.on_click(cx.listener(|this, _, _, cx| {
                this.start_enable_cloud_migration_action(cx);
                cx.notify();
            }));
        }
        primary_btn = Some(start_btn);
    }

    let mut cancel_opt = None;
    if !matches!(phase, EnableCloudPhase::Cloud) {
        let mut cancel_btn = sheet_pill_button(
            "mobile.sheet.enable_cloud.cancel_btn",
            strings.enable_cloud_cancel,
            palette.text_primary,
            palette.bg_pill,
            true,
            palette.border,
            a11y_bounds,
        );
        if accepts_input {
            cancel_btn = cancel_btn.on_click(cx.listener(|this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.cloud.bump_cloud_generation();
                this.state.cloud.enable_cloud = None;
                this.state.cloud.enable_cloud_snapshot = None;
                this.state.cloud.enable_cloud_error = None;
                this.state.cloud.enable_cloud_candidates.clear();
                this.state.cloud.enable_cloud_selected_candidate = None;
                this.state.close_sheet(t);
                cx.notify();
            }));
        }
        cancel_opt = Some(cancel_btn);
    }

    if compact {
        let mut left_col = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(step_card);
        if let Some(err) = err_box {
            left_col = left_col.child(err);
        }
        let mut right_col = div().flex_1().min_w(px(0.0)).flex().flex_col().gap(px(6.0));
        if let Some(list) = list_box {
            right_col = right_col.child(list);
        }
        if let Some(primary) = primary_btn {
            right_col = right_col.child(primary);
        }
        if let Some(cancel) = cancel_opt {
            right_col = right_col.child(cancel);
        }
        return row_dir(dir)
            .w_full()
            .gap(px(10.0))
            .items_start()
            .child(left_col)
            .child(right_col);
    }

    root = root.child(step_card);
    if let Some(err) = err_box {
        root = root.child(err);
    }
    if let Some(list) = list_box {
        root = root.child(list);
    }
    if let Some(primary) = primary_btn {
        root = root.child(primary);
    }
    if let Some(cancel) = cancel_opt {
        root = root.child(cancel);
    }
    root
}

fn hsla_rgb(r: u8, g: u8, b: u8) -> ui::Hsla {
    ui::Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: 1.0,
    }
    .into()
}

pub(super) fn render_reauth_banner(
    email: &str,
    scope: affine_store::AccountScope,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let label_id = "mobile.banner.reauth";
    let btn_id = "mobile.banner.reauth_btn";
    row_dir(dir)
        .id(label_id)
        .snapshot(label_id, Some("mobile.shell.root"))
        .relative()
        .w_full()
        .h(px(46.0))
        .flex_shrink(0.0)
        .ps(px(12.0), dir)
        .pe(px(8.0), dir)
        .bg(palette.bg_surface)
        .border_b_1()
        .border_color(palette.border)
        .justify_between()
        .gap(px(8.0))
        .overflow_hidden()
        .child(
            row_dir(dir)
                .flex_1()
                .min_w(px(0.0))
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(8.0))
                        .h(px(8.0))
                        .flex_shrink(0.0)
                        .rounded(px(4.0))
                        .bg(hsla_rgb(245, 158, 11)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_size(px(12.0))
                                .font_weight(ui::FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .align_start_for(dir)
                                .child(strings.session_expired_banner),
                        )
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(palette.text_secondary)
                                .align_start_for(dir)
                                .child(email.to_string()),
                        ),
                ),
        )
        .child(
            div()
                .id(btn_id)
                .snapshot(btn_id, Some("mobile.shell.root"))
                .relative()
                .h(px(44.0))
                .min_w(px(64.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.state
                        .open_sign_in_sheet(Some(&scope), None, Some(btn_id), t);
                    cx.notify();
                }))
                .child(a11y_bounds_probe(btn_id, a11y_bounds.clone()))
                .child(
                    div()
                        .h(px(30.0))
                        .px(px(12.0))
                        .rounded(px(15.0))
                        .bg(palette.accent)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(ui::FontWeight::SEMIBOLD)
                                .text_color(ui::white())
                                .child(strings.sign_in_label),
                        ),
                ),
        )
}
