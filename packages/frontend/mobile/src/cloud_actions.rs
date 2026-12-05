//! Real async `cx.spawn` drivers bridging `MobileShellView` UI actions and `MobileCloudHost`
//! without synchronous poll stubs or locks held across `.await` points.

use std::sync::{Arc, Mutex};

use affine_client::{
    AccountAccess, AuthEffect, AuthError, EnableCloudPhase, PlatformKind, Scope, ServerRegistry,
    SignInStep, SignOutChoice, SignOutGuard, auth::SignOutProgress, remote::CaptchaProof,
};
use affine_store::AccountScope;

use crate::{
    MobileShellView,
    state::{
        MobileCloudHost, MobileOAuthProvider, MobileSheet, OFFICIAL_CLOUD_URL, SignInField,
        WorkspaceData, WorkspaceSummary, apply_enable_cloud_prepare_outcome, build_copy_source,
        confirm_pending_enable_cloud, format_auth_error, format_client_error,
    },
};

struct HostCheckout {
    slot: Arc<Mutex<Option<Box<dyn MobileCloudHost>>>>,
    host: Option<Box<dyn MobileCloudHost>>,
}

impl HostCheckout {
    fn take(slot: &Arc<Mutex<Option<Box<dyn MobileCloudHost>>>>) -> Option<Self> {
        let host = slot.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        Some(Self {
            slot: Arc::clone(slot),
            host: Some(host),
        })
    }

    fn as_mut(&mut self) -> Option<&mut (dyn MobileCloudHost + 'static)> {
        self.host.as_deref_mut()
    }
}

impl Drop for HostCheckout {
    fn drop(&mut self) {
        if let Some(host) = self.host.take() {
            *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(host);
        }
    }
}

impl MobileShellView {
    pub fn set_cloud_host(&mut self, host: Box<dyn MobileCloudHost>) {
        self.cloud_host = Some(Arc::new(Mutex::new(Some(host))));
    }

    pub(crate) fn trigger_oauth_sign_in(
        &mut self,
        provider: MobileOAuthProvider,
        cx: &mut ui::Context<Self>,
    ) {
        let Some(shared) = self.cloud_host.clone() else {
            self.state.cloud.sign_in_error = Some("Server port is not connected.".to_string());
            return;
        };
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            self.state.cloud.sign_in_error = Some("Server port is busy.".to_string());
            return;
        };
        if self.state.cloud.ensure_sign_in_flow().is_none() {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        }
        let Some(mut flow) = self.state.cloud.sign_in_flow.take() else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        flow.cancel();

        cx.spawn(async move |view, cx| {
            let res = match checkout.as_mut().and_then(|h| h.session_port()) {
                Some(port) => flow
                    .start_oauth(port, provider.id(), "affine://auth-callback")
                    .await
                    .map_err(|e| e.to_string()),
                None => Err("Server port is not connected.".to_string()),
            };
            if let Ok(ref url) = res
                && let Some(host) = checkout.as_mut()
            {
                host.on_oauth_authorize(provider.id(), url);
            }
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                let is_current = shell.state.cloud.finish_cloud_request(req_gen);
                if is_current {
                    if shell.state.cloud.sign_in_flow.is_none() {
                        shell.state.cloud.sign_in_flow = Some(flow);
                    }
                    match res {
                        Ok(_) => shell.state.cloud.sign_in_error = None,
                        Err(err) => shell.state.cloud.sign_in_error = Some(err),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn submit_email_action(&mut self, cx: &mut ui::Context<Self>) {
        let now_ms = self.now_ms(cx) as i64;
        let locale = self.state.locale();
        let email = self.state.cloud.email_field.text.trim().to_string();
        if !email.contains('@') {
            self.state.cloud.sign_in_error = Some(locale.strings().invalid_email_error.to_string());
            return;
        }
        let Some(shared) = self.cloud_host.clone() else {
            self.state.cloud.sign_in_error = Some("Server port is not connected.".to_string());
            return;
        };
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            self.state.cloud.sign_in_error = Some("Server port is not connected.".to_string());
            return;
        };
        if self.state.cloud.ensure_sign_in_flow().is_none() {
            self.state.cloud.finish_cloud_request(req_gen);
            self.state.cloud.sign_in_error = Some("missing server".to_string());
            return;
        }
        let Some(mut flow) = self.state.cloud.sign_in_flow.take() else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        flow.cancel();

        cx.spawn(async move |view, cx| {
            let res = match checkout.as_mut().and_then(|h| h.session_port()) {
                Some(port) => Some(flow.submit_email(port, &email, now_ms).await),
                None => None,
            };
            let next_field = match flow.step() {
                SignInStep::EnteringPassword { .. } => Some(SignInField::Password),
                SignInStep::EnteringCode { .. } => Some(SignInField::Code),
                SignInStep::SolvingCaptcha { .. } => Some(SignInField::Captcha),
                _ => None,
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                let is_current = shell.state.cloud.finish_cloud_request(req_gen);
                if is_current {
                    if shell.state.cloud.sign_in_flow.is_none() {
                        shell.state.cloud.sign_in_flow = Some(flow);
                    }
                    match res {
                        Some(step_res) => {
                            let _ = shell
                                .state
                                .apply_sign_in_step_result(step_res, next_field, now_ms);
                        }
                        None => {
                            shell.state.cloud.sign_in_error =
                                Some("Server port is not connected.".to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn submit_sign_in_secret_action(&mut self, cx: &mut ui::Context<Self>) {
        let now_ms = self.now_ms(cx);
        let locale = self.state.locale();
        let Some(shared) = self.cloud_host.clone() else {
            self.state.cloud.sign_in_error = Some("Server port is not connected.".to_string());
            return;
        };
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            self.state.cloud.sign_in_error = Some("Server port is not connected.".to_string());
            return;
        };
        let Some(mut flow) = self.state.cloud.sign_in_flow.take() else {
            self.state.cloud.finish_cloud_request(req_gen);
            self.state.cloud.sign_in_error = Some("no active sign-in flow".to_string());
            return;
        };
        let password = self.state.cloud.password_field.text.clone();
        let code = self.state.cloud.code_field.text.trim().to_string();
        let email = self.state.cloud.email_field.text.trim().to_string();
        let mut auth = std::mem::take(&mut self.state.cloud.auth);

        cx.spawn(async move |view, cx| {
            enum SecretOutcome {
                NoPort,
                SignedIn(AccountScope),
                Err(String),
            }
            let outcome = match checkout.as_mut().and_then(|h| h.session_and_vault()) {
                None => SecretOutcome::NoPort,
                Some((port, vault)) => {
                    let step = flow.step().clone();
                    let grant_res = match step {
                        SignInStep::EnteringPassword { .. } => {
                            flow.submit_password(port, password).await
                        }
                        SignInStep::EnteringCode { .. } => flow.submit_code(port, code).await,
                        _ => Err(AuthError::InvalidStep),
                    };
                    match grant_res {
                        Ok(grant) => {
                            let scope = grant.scope.clone();
                            match auth.complete_sign_in(vault, grant).await {
                                Ok(_) => SecretOutcome::SignedIn(scope),
                                Err(err) => SecretOutcome::Err(format_auth_error(
                                    &err,
                                    now_ms as i64,
                                    locale,
                                )),
                            }
                        }
                        Err(err) => {
                            SecretOutcome::Err(format_auth_error(&err, now_ms as i64, locale))
                        }
                    }
                }
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                shell.state.cloud.auth = auth;
                let is_current = shell.state.cloud.finish_cloud_request(req_gen);
                if is_current {
                    if shell.state.cloud.sign_in_flow.is_none() {
                        shell.state.cloud.sign_in_flow = Some(flow);
                    }
                    match outcome {
                        SecretOutcome::NoPort => {
                            shell.state.cloud.sign_in_error =
                                Some("Server port is not connected.".to_string());
                        }
                        SecretOutcome::SignedIn(scope) => {
                            shell
                                .state
                                .register_signed_in_account(scope, &email, "Cloud", now_ms);
                        }
                        SecretOutcome::Err(msg) => {
                            shell.state.cloud.sign_in_error = Some(msg);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn resend_code_action(&mut self, cx: &mut ui::Context<Self>) {
        let now_ms = self.now_ms(cx) as i64;
        self.spawn_flow_step(now_ms, cx, move |flow, port| {
            Box::pin(async move {
                let res = flow.request_code(port, now_ms).await;
                (res, None)
            })
        });
    }

    pub(crate) fn resend_magic_link_action(&mut self, cx: &mut ui::Context<Self>) {
        let now_ms = self.now_ms(cx) as i64;
        self.spawn_flow_step(now_ms, cx, move |flow, port| {
            Box::pin(async move {
                let res = flow.request_magic_link(port, None, now_ms).await;
                (res, None)
            })
        });
    }

    pub(crate) fn submit_captcha_action(&mut self, cx: &mut ui::Context<Self>) {
        let now_ms = self.now_ms(cx) as i64;
        let token = self.state.cloud.captcha_field.text.trim().to_string();
        if token.is_empty() {
            return;
        }
        let proof = CaptchaProof::Turnstile { token };
        self.spawn_flow_step(now_ms, cx, move |flow, port| {
            Box::pin(async move {
                let res = flow.provide_captcha(port, proof, now_ms).await;
                let next_field = matches!(flow.step(), SignInStep::EnteringCode { .. })
                    .then_some(SignInField::Code);
                (res, next_field)
            })
        });
    }

    fn spawn_flow_step<F>(&mut self, now_ms: i64, cx: &mut ui::Context<Self>, run: F)
    where
        F: for<'a> FnOnce(
                &'a mut affine_client::SignInFlow,
                &'a mut dyn affine_client::remote::SessionPort,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = (Result<(), AuthError>, Option<SignInField>)>
                        + 'a,
                >,
            > + 'static,
    {
        let Some(shared) = self.cloud_host.clone() else {
            self.state.cloud.sign_in_error = Some("Server port is not connected.".to_string());
            return;
        };
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        let Some(mut flow) = self.state.cloud.sign_in_flow.take() else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        cx.spawn(async move |view, cx| {
            let res = match checkout.as_mut().and_then(|h| h.session_port()) {
                Some(port) => Some(run(&mut flow, port).await),
                None => None,
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                let is_current = shell.state.cloud.finish_cloud_request(req_gen);
                if is_current {
                    if shell.state.cloud.sign_in_flow.is_none() {
                        shell.state.cloud.sign_in_flow = Some(flow);
                    }
                    if let Some((step_res, next_field)) = res {
                        let _ = shell
                            .state
                            .apply_sign_in_step_result(step_res, next_field, now_ms);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn submit_add_server_action(&mut self, cx: &mut ui::Context<Self>) {
        let now_ms = self.now_ms(cx);
        let locale = self.state.locale();
        let raw = self.state.cloud.server_url_field.text.trim().to_string();
        if !self.state.cloud.can_add_self_hosted() {
            self.state.cloud.add_server_error =
                Some(locale.strings().self_hosted_web_forbidden.to_string());
            return;
        }
        let Some(shared) = self.cloud_host.clone() else {
            let _ = self.state.submit_add_server_local(now_ms);
            return;
        };
        let has_probe = shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .is_some_and(|h| h.probe_port().is_some());
        if !has_probe {
            let _ = self.state.submit_add_server_local(now_ms);
            return;
        }
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        let id = format!("srv-{}", self.state.cloud.registry.list().len() + 1);
        let mut registry = std::mem::replace(
            &mut self.state.cloud.registry,
            ServerRegistry::new(PlatformKind::Ios, OFFICIAL_CLOUD_URL),
        );

        cx.spawn(async move |view, cx| {
            let res = match checkout.as_mut().and_then(|h| h.probe_port()) {
                Some(port) => Some(
                    registry
                        .probe_and_add(port, &id, &raw)
                        .await
                        .map(|(_probe, entry)| entry.id.clone()),
                ),
                None => None,
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                shell.state.cloud.registry = registry;
                let is_current = shell.state.cloud.finish_cloud_request(req_gen);
                if is_current && let Some(probe_res) = res {
                    let _ = shell.state.apply_add_server_result(probe_res, now_ms);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn request_sign_out_action(
        &mut self,
        scope: &AccountScope,
        pending_count: usize,
        cx: &mut ui::Context<Self>,
    ) {
        let now_ms = self.now_ms(cx);
        if pending_count == 0
            && self.state.cloud.auth.access(scope) != AccountAccess::Sealed
            && self.state.cloud.auth.access(scope) != AccountAccess::SignedOut
            && self.cloud_host.is_some()
        {
            self.spawn_sign_out(scope.clone(), 0, None, now_ms, cx);
            return;
        }
        self.state.request_sign_out(scope, pending_count, now_ms);
    }

    pub(crate) fn resolve_sign_out_choice_action(
        &mut self,
        choice: SignOutChoice,
        cx: &mut ui::Context<Self>,
    ) {
        let now_ms = self.now_ms(cx);
        if let Some(scope) = self.state.cloud.pending_sign_out_scope.clone()
            && self.state.cloud.auth.access(&scope) != AccountAccess::SignedOut
            && self.cloud_host.is_some()
        {
            let pending_count = match self.state.cloud.pending_sign_out_guard {
                Some(SignOutGuard::UnsyncedChanges { pending_count, .. }) => pending_count,
                _ => 0,
            };
            self.state.cloud.pending_sign_out_scope = None;
            self.state.cloud.pending_sign_out_guard = None;
            self.spawn_sign_out(scope, pending_count, Some(choice), now_ms, cx);
            return;
        }
        self.state.resolve_sign_out_choice(choice, now_ms);
    }

    fn spawn_sign_out(
        &mut self,
        scope: AccountScope,
        pending_count: usize,
        choice: Option<SignOutChoice>,
        now_ms: f64,
        cx: &mut ui::Context<Self>,
    ) {
        let Some(shared) = self.cloud_host.clone() else {
            self.state.remove_account_and_cloud_workspaces(
                &scope,
                matches!(choice, Some(SignOutChoice::SaveLocalCopyThenSignOut)),
                now_ms,
            );
            self.state.close_sheet(now_ms);
            return;
        };
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        let mut auth = std::mem::take(&mut self.state.cloud.auth);

        cx.spawn(async move |view, cx| {
            let phase1 = match checkout.as_mut().and_then(|h| h.session_and_vault()) {
                Some((port, vault)) => Some(
                    auth.sign_out(vault, port, &scope, pending_count, choice)
                        .await,
                ),
                None => None,
            };
            let final_progress = match phase1 {
                Some(Ok(SignOutProgress::SavingLocalCopy { effects })) => {
                    let should_save = effects.iter().any(
                        |e| matches!(e, AuthEffect::SaveLocalCopy { scope: s } if *s == scope),
                    );
                    let _ = view.update(cx, |shell, _| {
                        if should_save {
                            shell.state.save_local_copy_for_scope(&scope);
                        }
                    });
                    match checkout.as_mut().and_then(|h| h.session_and_vault()) {
                        Some((port, vault)) => {
                            Some(auth.complete_local_copy_sign_out(vault, port, &scope).await)
                        }
                        None => None,
                    }
                }
                other => other,
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                shell.state.cloud.auth = auth;
                let is_current = shell.state.cloud.finish_cloud_request(req_gen);
                if is_current {
                    match final_progress {
                        Some(Ok(SignOutProgress::Blocked(guard))) => {
                            shell.state.cloud.pending_sign_out_scope = Some(scope);
                            shell.state.cloud.pending_sign_out_guard = Some(guard);
                            shell.state.open_sheet_from(
                                MobileSheet::ConfirmSignOut,
                                Some("mobile.sheet.account.sign_out_btn"),
                                now_ms,
                            );
                        }
                        Some(Ok(SignOutProgress::WaitingForSync { .. })) => {
                            shell.state.close_sheet(now_ms);
                        }
                        Some(Ok(SignOutProgress::SignedOut { effects })) => {
                            let save_local = effects.iter().any(|e| {
                                matches!(e, AuthEffect::SaveLocalCopy { scope: s } if *s == scope)
                            });
                            shell
                                .state
                                .remove_account_and_cloud_workspaces(&scope, save_local, now_ms);
                            shell.state.close_sheet(now_ms);
                        }
                        _ => {}
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn start_enable_cloud_migration_action(&mut self, cx: &mut ui::Context<Self>) {
        let locale = self.state.locale();
        let active_scope = self.state.cloud.active_account.clone();
        let Some(shared) = self.cloud_host.clone() else {
            self.state.cloud.enable_cloud_error =
                Some("Cloud migration host is not connected.".to_string());
            return;
        };
        let Some(ec_ref) = self.state.cloud.enable_cloud.as_ref() else {
            self.state.cloud.enable_cloud_error = Some("no active cloud migration".to_string());
            return;
        };
        let mut source = build_copy_source(&self.state, &ec_ref.snapshot().local_workspace_id);
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            self.state.cloud.enable_cloud_error = Some("Cloud migration host is busy.".to_string());
            return;
        };
        let Some(mut ec) = self.state.cloud.enable_cloud.take() else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };

        cx.spawn(async move |view, cx| {
            let outcome = match checkout.as_mut() {
                None => Err("Cloud migration host is not connected.".to_string()),
                Some(host) => {
                    let was_unconfirmed =
                        matches!(ec.phase(), EnableCloudPhase::PendingConfirmation);
                    if !was_unconfirmed {
                        let prep_res = if matches!(ec.phase(), EnableCloudPhase::Local) {
                            let Some(catalog) = host.catalog_port() else {
                                drop(checkout);
                                let _ = view.update(cx, |shell, cx| {
                                    shell.state.cloud.finish_cloud_request(req_gen);
                                    if shell.state.cloud.enable_cloud.is_none() {
                                        shell.state.cloud.enable_cloud = Some(ec);
                                    }
                                    shell.state.cloud.enable_cloud_error =
                                        Some("Catalog port is not connected.".to_string());
                                    cx.notify();
                                });
                                return;
                            };
                            ec.prepare_create(catalog, &mut source)
                                .await
                                .map(Some)
                                .map_err(|e| format_client_error(&e, locale))
                        } else {
                            Ok(None)
                        };
                        match prep_res {
                            Err(msg) => Err(msg),
                            Ok(maybe_snap) => {
                                if let Some(snapshot) = maybe_snap {
                                    host.on_enable_cloud_snapshot(&snapshot);
                                    let _ = view.update(cx, |shell, _| {
                                        shell.state.cloud.enable_cloud_snapshot = Some(snapshot);
                                    });
                                }
                                match host.catalog_port() {
                                    None => Err("Catalog port is not connected.".to_string()),
                                    Some(catalog) => match ec
                                        .create_remote(catalog, &mut source)
                                        .await
                                    {
                                        Ok(()) => Ok(None),
                                        Err(err) => {
                                            if matches!(
                                                ec.phase(),
                                                EnableCloudPhase::PendingConfirmation
                                            ) {
                                                match confirm_pending_enable_cloud(
                                                    &mut ec,
                                                    catalog,
                                                    active_scope.as_ref(),
                                                )
                                                .await
                                                {
                                                    Ok(Some(cands)) => Ok(Some(cands)),
                                                    Ok(None) => {
                                                        Err(format_client_error(&err, locale))
                                                    }
                                                    Err(e) => Err(format_client_error(&e, locale)),
                                                }
                                            } else {
                                                Err(format_client_error(&err, locale))
                                            }
                                        }
                                    },
                                }
                            }
                        }
                    } else {
                        match host.catalog_port() {
                            None => Err("Catalog port is not connected.".to_string()),
                            Some(catalog) => confirm_pending_enable_cloud(
                                &mut ec,
                                catalog,
                                active_scope.as_ref(),
                            )
                            .await
                            .map_err(|e| format_client_error(&e, locale)),
                        }
                    }
                }
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                let is_current = shell.state.cloud.finish_cloud_request(req_gen);
                if is_current {
                    if shell.state.cloud.enable_cloud.is_none() {
                        shell.state.cloud.enable_cloud = Some(ec);
                    }
                    let _ = apply_enable_cloud_prepare_outcome(&mut shell.state, outcome);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn adopt_enable_cloud_candidate_action(&mut self) {
        let Some(candidate) = self
            .state
            .cloud
            .enable_cloud_selected_candidate
            .clone()
            .or_else(|| self.state.cloud.enable_cloud_candidates.first().cloned())
        else {
            return;
        };
        if let Some(ec) = self.state.cloud.enable_cloud.as_mut() {
            let _ = ec.adopt(&candidate);
            self.state.cloud.enable_cloud_candidates.clear();
            self.state.cloud.enable_cloud_error = None;
        }
    }

    pub(crate) fn new_cloud_workspace_action(
        &mut self,
        scope: &AccountScope,
        cx: &mut ui::Context<Self>,
    ) {
        let locale = self.state.locale();
        let next_idx = self.state.workspace_store.len() + 1;
        let name = format!("{} {next_idx}", locale.strings().storage_cloud);
        let scope = scope.clone();
        let now_ms = self.now_ms(cx);
        let Some(shared) = self.cloud_host.clone() else {
            self.state.cloud.sign_in_error = Some("Cloud host is not connected.".to_string());
            return;
        };
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };

        cx.spawn(async move |view, cx| {
            let res = match checkout.as_mut().and_then(|h| h.catalog_port()) {
                Some(catalog) => {
                    crate::state::create_remote_workspace_with_port(catalog, &scope, &name)
                        .await
                        .map(Some)
                }
                None => Ok(None),
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                let is_current = shell.state.cloud.finish_cloud_request(req_gen);
                if is_current && let Ok(Some(ws_id)) = res {
                    let ws_data = WorkspaceData::empty(
                        Scope::new(&scope.user_id, scope.origin.as_str(), &ws_id),
                        WorkspaceSummary {
                            id: ws_id,
                            name,
                            doc_count: 0,
                            is_cloud: true,
                        },
                        locale,
                    );
                    shell.state.workspace_store.push(ws_data);
                    let idx = shell.state.workspace_store.len() - 1;
                    shell.state.select_workspace(idx, now_ms);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
