//! `MobileAppState` cloud auth, server validation, EnableCloud, and revocation transitions.

use std::collections::BTreeMap;

use affine_client::{
    AccountAccess, AuthError, ClientError, CredentialVault, DEFAULT_CLOUD_SERVER_ID, EnableCloud,
    Origin, Scope, SignInStep, SignOutChoice, SignOutGuard, SwitchCommit, WorkspaceSyncStatus,
    remote::{CaptchaProof, ServerProbePort, SessionGrant, SessionPort},
};
use affine_store::{AccountScope, CanonicalOrigin, LOCAL_USER_ID};

use super::{
    MobileAppState, MobileRoute, MobileSheet, PageSession, SignInField, TextFieldMut,
    WorkspaceDrawerGroup, cloud::*,
};

impl MobileAppState {
    pub(crate) fn is_active_field_masked(&self) -> bool {
        if self.active_sheet != MobileSheet::SignIn {
            return false;
        }
        matches!(
            self.cloud.sign_in_flow.as_ref().map(|f| f.step()),
            Some(SignInStep::EnteringPassword { .. })
        ) || self.cloud.sign_in_focused_field == SignInField::Password
    }

    pub(crate) fn active_cloud_text_field(&mut self) -> Option<TextFieldMut<'_>> {
        match self.active_sheet {
            MobileSheet::SignIn => {
                let flow_step = self
                    .cloud
                    .sign_in_flow
                    .as_ref()
                    .map(|f| f.step().clone())
                    .unwrap_or(SignInStep::Idle);
                let field = match flow_step {
                    SignInStep::EnteringPassword { .. } => &mut self.cloud.password_field,
                    SignInStep::EnteringCode { .. } => &mut self.cloud.code_field,
                    SignInStep::SolvingCaptcha { .. } => &mut self.cloud.captcha_field,
                    _ => match self.cloud.sign_in_focused_field {
                        SignInField::Password => &mut self.cloud.password_field,
                        SignInField::Code => &mut self.cloud.code_field,
                        SignInField::Captcha => &mut self.cloud.captcha_field,
                        SignInField::ServerUrl => &mut self.cloud.server_url_field,
                        SignInField::Email => &mut self.cloud.email_field,
                    },
                };
                Some(field.as_mut(CLOUD_FIELD_TEXT_SIZE))
            }
            MobileSheet::AddServer => {
                Some(self.cloud.server_url_field.as_mut(CLOUD_FIELD_TEXT_SIZE))
            }
            _ => None,
        }
    }

    /// Sync settings cache (`account_email`, `account_plan`) from `cloud.active_account`.
    pub fn sync_account_settings(&mut self) {
        let locale = self.locale();
        if let Some(info) = self.cloud.active_account_info().cloned() {
            if self.cloud.effective_access(&info.scope) == AccountAccess::Sealed {
                self.settings.account_email.clear();
                self.settings.account_plan = locale.strings().account_signed_out.to_string();
            } else {
                self.settings.account_email = info.email;
                self.settings.account_plan = info.plan_label;
            }
        } else {
            self.settings.account_email.clear();
            self.settings.account_plan = "Free".to_string();
        }
    }

    /// Group workspaces by `Local Workspaces` followed by each non-sealed `(Server, Account)`.
    pub fn workspace_groups(&self) -> Vec<WorkspaceDrawerGroup> {
        let locale = self.locale();
        let mut local_indices = Vec::new();
        let mut per_account: BTreeMap<AccountScope, Vec<usize>> = BTreeMap::new();

        for (idx, ws) in self.workspace_store.iter().enumerate() {
            let Some(scope) = workspace_account_scope(ws) else {
                local_indices.push(idx);
                continue;
            };
            if self.cloud.effective_access(&scope) == AccountAccess::Sealed
                || self.cloud.auth.workspace_access(&scope, &ws.summary.id) == AccountAccess::Sealed
            {
                continue;
            }
            per_account.entry(scope).or_default().push(idx);
        }

        let mut groups = vec![WorkspaceDrawerGroup::Local {
            workspaces: local_indices,
        }];
        for (scope, info) in &self.cloud.accounts {
            let access = self.cloud.effective_access(scope);
            if access == AccountAccess::Sealed {
                continue;
            }
            let workspaces = per_account.remove(scope).unwrap_or_default();
            let server_label = self.cloud.server_label(&scope.origin, locale);
            groups.push(WorkspaceDrawerGroup::Account {
                scope: scope.clone(),
                server_id: info.server_id.clone(),
                server_label,
                email: info.email.clone(),
                access,
                workspaces,
            });
        }
        for (scope, workspaces) in per_account {
            let server_label = self.cloud.server_label(&scope.origin, locale);
            groups.push(WorkspaceDrawerGroup::Account {
                server_id: self
                    .cloud
                    .registry
                    .list()
                    .iter()
                    .find(|s| {
                        CanonicalOrigin::parse(&s.base_url).ok().as_ref() == Some(&scope.origin)
                    })
                    .map_or_else(|| DEFAULT_CLOUD_SERVER_ID.to_string(), |s| s.id.clone()),
                server_label,
                email: scope.user_id.clone(),
                access: self.cloud.effective_access(&scope),
                scope,
                workspaces,
            });
        }
        groups
    }

    /// Entry 1 / 2 / 4: open `SignInSheet` (optionally targeted to an expired account & return sheet).
    pub fn open_sign_in_sheet(
        &mut self,
        target_account: Option<&AccountScope>,
        return_sheet: Option<MobileSheet>,
        trigger_a11y_id: Option<&str>,
        now_ms: f64,
    ) {
        self.cloud.sign_in_error = None;
        self.cloud.sign_in_flow = None;
        self.cloud.sign_in_return_sheet = return_sheet;
        if let Some(scope) = target_account {
            if let Some(info) = self.cloud.accounts.get(scope).cloned() {
                self.cloud.selected_server_id = info.server_id;
                self.cloud.email_field.set(info.email);
            }
        }
        self.cloud.password_field.clear();
        self.cloud.code_field.clear();
        self.cloud.captcha_field.clear();
        self.cloud.sign_in_focused_field = SignInField::Email;
        self.cloud.ensure_sign_in_flow();
        self.open_sheet_from(MobileSheet::SignIn, trigger_a11y_id, now_ms);
    }

    pub fn open_add_server_sheet(&mut self, trigger_a11y_id: Option<&str>, now_ms: f64) -> bool {
        if !self.cloud.can_add_self_hosted() {
            return false;
        }
        self.cloud.add_server_error = None;
        self.cloud.server_url_field.clear();
        self.cloud.sign_in_focused_field = SignInField::ServerUrl;
        self.open_sheet_from(MobileSheet::AddServer, trigger_a11y_id, now_ms);
        true
    }

    /// Entry 3: start `Enable AFFiNE Cloud` for `ws_id`; if signed out, route through `SignInSheet` first.
    pub fn start_enable_cloud_for_workspace(
        &mut self,
        ws_id: &str,
        trigger_a11y_id: Option<&str>,
        now_ms: f64,
    ) {
        let Some(ws) = self.workspace_store.iter().find(|w| w.summary.id == ws_id) else {
            return;
        };
        if ws.summary.is_cloud {
            return;
        }
        let ws_name = ws.summary.name.clone();
        if let Some(account) = self.cloud.active_account_info().cloned()
            && self.cloud.effective_access(&account.scope) == AccountAccess::Active
        {
            self.cloud.pending_enable_cloud_ws_id = None;
            self.cloud.enable_cloud = Some(EnableCloud::new(account.scope, ws_id, ws_name));
            self.cloud.enable_cloud_snapshot = None;
            self.cloud.enable_cloud_candidates.clear();
            self.cloud.enable_cloud_candidate_labels.clear();
            self.cloud.enable_cloud_selected_candidate = None;
            self.cloud.enable_cloud_error = None;
            self.open_sheet_from(MobileSheet::EnableCloud, trigger_a11y_id, now_ms);
            return;
        }
        self.cloud.pending_enable_cloud_ws_id = Some(ws_id.to_string());
        self.open_sign_in_sheet(None, None, trigger_a11y_id, now_ms);
    }

    /// Add a self-hosted server locally (after validating via `ServerRegistry::validate_endpoint`).
    pub fn submit_add_server_local(&mut self, now_ms: f64) -> Result<String, String> {
        let locale = self.locale();
        let raw = self.cloud.server_url_field.text.trim().to_string();
        if !self.cloud.can_add_self_hosted() {
            let msg = locale.strings().self_hosted_web_forbidden.to_string();
            self.cloud.add_server_error = Some(msg.clone());
            return Err(msg);
        }
        let origin = self
            .cloud
            .registry
            .validate_endpoint(&raw)
            .map_err(|e| format_client_error(&e, locale))?;
        let id = format!("srv-{}", self.cloud.registry.list().len() + 1);
        match self
            .cloud
            .registry
            .add_self_hosted_server(&id, origin.as_str(), None)
        {
            Ok(entry) => {
                let server_id = entry.id.clone();
                self.cloud.selected_server_id = server_id.clone();
                self.cloud.sign_in_flow = None;
                self.cloud.add_server_error = None;
                self.cloud.ensure_sign_in_flow();
                self.open_sheet_from(MobileSheet::SignIn, None, now_ms);
                Ok(server_id)
            }
            Err(err) => {
                let msg = format_client_error(&err, locale);
                self.cloud.add_server_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    pub async fn probe_and_add_server_with_port(
        &mut self,
        port: &mut dyn ServerProbePort,
        now_ms: f64,
    ) -> Result<String, String> {
        let raw = self.cloud.server_url_field.text.trim().to_string();
        let id = format!("srv-{}", self.cloud.registry.list().len() + 1);
        let res = self
            .cloud
            .registry
            .probe_and_add(port, &id, &raw)
            .await
            .map(|(_probe, entry)| entry.id.clone());
        self.apply_add_server_result(res, now_ms)
    }

    pub(crate) fn apply_add_server_result(
        &mut self,
        res: Result<String, ClientError>,
        now_ms: f64,
    ) -> Result<String, String> {
        let locale = self.locale();
        match res {
            Ok(server_id) => {
                self.cloud.selected_server_id = server_id.clone();
                self.cloud.sign_in_flow = None;
                self.cloud.add_server_error = None;
                self.cloud.ensure_sign_in_flow();
                self.open_sheet_from(MobileSheet::SignIn, None, now_ms);
                Ok(server_id)
            }
            Err(err) => {
                let msg = format_client_error(&err, locale);
                self.cloud.add_server_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    pub async fn submit_sign_in_email_with_port(
        &mut self,
        port: &mut dyn SessionPort,
        now_ms: i64,
    ) -> Result<(), String> {
        let locale = self.locale();
        let email = self.cloud.email_field.text.trim().to_string();
        if !email.contains('@') {
            let msg = locale.strings().invalid_email_error.to_string();
            self.cloud.sign_in_error = Some(msg.clone());
            return Err(msg);
        }
        if self.cloud.ensure_sign_in_flow().is_none() {
            return Err("missing server".to_string());
        }
        let Some(mut flow) = self.cloud.sign_in_flow.take() else {
            return Err("missing server".to_string());
        };
        flow.cancel();
        let res = flow.submit_email(port, &email, now_ms).await;
        let next_field = match flow.step() {
            SignInStep::EnteringPassword { .. } => Some(SignInField::Password),
            SignInStep::EnteringCode { .. } => Some(SignInField::Code),
            SignInStep::SolvingCaptcha { .. } => Some(SignInField::Captcha),
            _ => None,
        };
        self.cloud.sign_in_flow = Some(flow);
        self.apply_sign_in_step_result(res, next_field, now_ms)
    }

    pub(crate) fn apply_sign_in_step_result(
        &mut self,
        res: Result<(), AuthError>,
        next_field: Option<SignInField>,
        now_ms: i64,
    ) -> Result<(), String> {
        let locale = self.locale();
        match res {
            Ok(()) => {
                self.cloud.sign_in_error = None;
                if let Some(f) = next_field {
                    self.cloud.sign_in_focused_field = f;
                }
                Ok(())
            }
            Err(err) => {
                let msg = format_auth_error(&err, now_ms, locale);
                self.cloud.sign_in_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    pub async fn resend_code_with_port(
        &mut self,
        port: &mut dyn SessionPort,
        now_ms: i64,
    ) -> Result<(), String> {
        let Some(mut flow) = self.cloud.sign_in_flow.take() else {
            return Err("no active sign-in flow".to_string());
        };
        let res = flow.request_code(port, now_ms).await;
        self.cloud.sign_in_flow = Some(flow);
        self.apply_sign_in_step_result(res, None, now_ms)
    }

    pub async fn resend_magic_link_with_port(
        &mut self,
        port: &mut dyn SessionPort,
        client_nonce: Option<&str>,
        now_ms: i64,
    ) -> Result<(), String> {
        let Some(mut flow) = self.cloud.sign_in_flow.take() else {
            return Err("no active sign-in flow".to_string());
        };
        let res = flow
            .request_magic_link(port, client_nonce.map(str::to_string), now_ms)
            .await;
        self.cloud.sign_in_flow = Some(flow);
        self.apply_sign_in_step_result(res, None, now_ms)
    }

    pub async fn submit_sign_in_captcha_with_port(
        &mut self,
        port: &mut dyn SessionPort,
        proof: CaptchaProof,
        now_ms: i64,
    ) -> Result<(), String> {
        let Some(mut flow) = self.cloud.sign_in_flow.take() else {
            return Err("no active sign-in flow".to_string());
        };
        let res = flow.provide_captcha(port, proof, now_ms).await;
        let next_field =
            matches!(flow.step(), SignInStep::EnteringCode { .. }).then_some(SignInField::Code);
        self.cloud.sign_in_flow = Some(flow);
        self.apply_sign_in_step_result(res, next_field, now_ms)
    }

    pub async fn submit_sign_in_secret_with_port(
        &mut self,
        port: &mut dyn SessionPort,
        vault: &mut dyn CredentialVault,
        now_ms: f64,
    ) -> Result<(), String> {
        let locale = self.locale();
        let password = self.cloud.password_field.text.clone();
        let code = self.cloud.code_field.text.trim().to_string();
        let Some(mut flow) = self.cloud.sign_in_flow.take() else {
            return Err("no active sign-in flow".to_string());
        };
        let step = flow.step().clone();
        let res = match step {
            SignInStep::EnteringPassword { .. } => flow.submit_password(port, password).await,
            SignInStep::EnteringCode { .. } => flow.submit_code(port, code).await,
            _ => {
                self.cloud.sign_in_flow = Some(flow);
                return Err(format_auth_error(
                    &AuthError::InvalidStep,
                    now_ms as i64,
                    locale,
                ));
            }
        };
        self.cloud.sign_in_flow = Some(flow);
        match res {
            Ok(grant) => self.complete_sign_in_grant(vault, grant, now_ms).await,
            Err(err) => {
                let msg = format_auth_error(&err, now_ms as i64, locale);
                self.cloud.sign_in_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    pub async fn complete_sign_in_grant(
        &mut self,
        vault: &mut dyn CredentialVault,
        grant: SessionGrant,
        now_ms: f64,
    ) -> Result<(), String> {
        let locale = self.locale();
        let scope = grant.scope.clone();
        self.cloud
            .auth
            .complete_sign_in(vault, grant)
            .await
            .map_err(|e| format_auth_error(&e, now_ms as i64, locale))?;
        let email = self.cloud.email_field.text.trim().to_string();
        self.register_signed_in_account(scope, &email, "Cloud", now_ms);
        Ok(())
    }

    /// Update state after sign-in finishes, resuming any suspended `Enable AFFiNE Cloud` flow.
    pub fn register_signed_in_account(
        &mut self,
        scope: AccountScope,
        email: &str,
        plan_label: &str,
        now_ms: f64,
    ) {
        let locale = self.locale();
        let resolved_email = if email.trim().is_empty() {
            scope.user_id.clone()
        } else {
            email.trim().to_string()
        };
        let display_name = resolved_email
            .split('@')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&scope.user_id)
            .to_string();
        let server_id = self
            .cloud
            .registry
            .list()
            .iter()
            .find(|s| CanonicalOrigin::parse(&s.base_url).ok().as_ref() == Some(&scope.origin))
            .map_or_else(|| self.cloud.selected_server_id.clone(), |s| s.id.clone());
        self.cloud.accounts.insert(
            scope.clone(),
            MobileAccountInfo {
                scope: scope.clone(),
                display_name,
                email: resolved_email,
                server_id,
                plan_label: plan_label.to_string(),
                access: AccountAccess::Active,
            },
        );
        self.cloud.active_account = Some(scope.clone());
        self.cloud.sign_in_flow = None;
        self.cloud.sign_in_error = None;
        self.cloud.password_field.clear();
        self.cloud.code_field.clear();
        for ws in &mut self.workspace_store {
            if workspace_account_scope(ws).as_ref() == Some(&scope) && ws.summary.is_cloud {
                ws.sync_status = WorkspaceSyncStatus::Synced;
            }
        }
        self.sync_account_settings();
        let _ = locale;

        if let Some(pending_ws_id) = self.cloud.pending_enable_cloud_ws_id.take() {
            if let Some(ws) = self
                .workspace_store
                .iter()
                .find(|w| w.summary.id == pending_ws_id && !w.summary.is_cloud)
            {
                let ws_name = ws.summary.name.clone();
                self.cloud.enable_cloud = Some(EnableCloud::new(scope, pending_ws_id, ws_name));
                self.cloud.enable_cloud_snapshot = None;
                self.cloud.enable_cloud_candidates.clear();
                self.cloud.enable_cloud_candidate_labels.clear();
                self.cloud.enable_cloud_selected_candidate = None;
                self.cloud.enable_cloud_error = None;
                self.open_sheet_from(MobileSheet::EnableCloud, None, now_ms);
                return;
            }
        }
        if let Some(ret) = self.cloud.sign_in_return_sheet.take() {
            self.open_sheet_from(ret, None, now_ms);
        } else {
            self.close_sheet(now_ms);
        }
    }

    pub fn mark_account_reauth_required(&mut self, scope: &AccountScope) {
        let _ = self.cloud.auth.on_session_expired(scope);
        if let Some(info) = self.cloud.accounts.get_mut(scope) {
            info.access = AccountAccess::ReauthRequired;
        }
        for ws in &mut self.workspace_store {
            if workspace_account_scope(ws).as_ref() == Some(scope) && ws.summary.is_cloud {
                ws.sync_status = WorkspaceSyncStatus::AuthRequired;
            }
        }
    }

    pub fn mark_vault_locked(&mut self, scope: &AccountScope) {
        if let Some(info) = self.cloud.accounts.get_mut(scope) {
            info.access = AccountAccess::VaultLocked;
        }
        for ws in &mut self.workspace_store {
            if workspace_account_scope(ws).as_ref() == Some(scope) && ws.summary.is_cloud {
                ws.sync_status = WorkspaceSyncStatus::Offline;
            }
        }
        self.sync_account_settings();
    }

    /// Initiate sign-out for `scope`; if `pending_count > 0`, open the 3-choice confirmation sheet.
    pub fn request_sign_out(&mut self, scope: &AccountScope, pending_count: usize, now_ms: f64) {
        match affine_client::AuthCoordinator::sign_out_guard(pending_count) {
            SignOutGuard::Clear => {
                self.remove_account_and_cloud_workspaces(scope, false, now_ms);
                self.close_sheet(now_ms);
            }
            guard @ SignOutGuard::UnsyncedChanges { .. } => {
                self.cloud.pending_sign_out_scope = Some(scope.clone());
                self.cloud.pending_sign_out_guard = Some(guard);
                self.open_sheet_from(
                    MobileSheet::ConfirmSignOut,
                    Some("mobile.sheet.account.sign_out_btn"),
                    now_ms,
                );
            }
        }
    }

    pub fn resolve_sign_out_choice(&mut self, choice: SignOutChoice, now_ms: f64) {
        let Some(scope) = self.cloud.pending_sign_out_scope.take() else {
            self.close_sheet(now_ms);
            return;
        };
        self.cloud.pending_sign_out_guard = None;
        match choice {
            SignOutChoice::WaitUntilSynced => {
                self.close_sheet(now_ms);
            }
            SignOutChoice::SaveLocalCopyThenSignOut => {
                self.remove_account_and_cloud_workspaces(&scope, true, now_ms);
                self.close_sheet(now_ms);
            }
            SignOutChoice::DiscardUnsyncedAndSignOut => {
                self.remove_account_and_cloud_workspaces(&scope, false, now_ms);
                self.close_sheet(now_ms);
            }
        }
    }

    /// Server revoked permission for `(scope, workspace_id)`: stop sync, close active page/exports,
    /// evacuate to an unsealed local fallback workspace, and seal data from cross-account views.
    pub fn revoke_access(&mut self, scope: &AccountScope, workspace_id: Option<&str>, now_ms: f64) {
        let _effects = self.cloud.auth.on_permission_revoked(scope, workspace_id);
        if workspace_id.is_none() {
            if let Some(info) = self.cloud.accounts.get_mut(scope) {
                info.access = AccountAccess::Sealed;
            }
        }
        let active_revoked = workspace_account_scope(self.active_workspace()).as_ref()
            == Some(scope)
            && workspace_id.is_none_or(|id| id == self.active_workspace().summary.id);
        if active_revoked {
            let revoked_name = self.active_workspace().summary.name.clone();
            self.page_overlay_active = false;
            self.pending_delete_target = None;
            self.close_sheet(now_ms);
            self.switch_away_from_sealed_workspace(now_ms);
            self.cloud.sealed_notice = Some(revoked_name);
        }
        // Drop sealed cloud workspaces from `workspace_store` so cross-account exposure is impossible.
        self.workspace_store.retain(|ws| {
            let same_scope = workspace_account_scope(ws).as_ref() == Some(scope);
            let same_ws = workspace_id.is_none_or(|id| id == ws.summary.id);
            !(same_scope && same_ws)
        });
        if self.active_workspace_idx >= self.workspace_store.len() {
            self.active_workspace_idx = 0;
        }
        if workspace_id.is_none() && self.cloud.active_account.as_ref() == Some(scope) {
            self.cloud.active_account = self
                .cloud
                .accounts
                .values()
                .find(|a| a.access != AccountAccess::Sealed)
                .map(|a| a.scope.clone());
        }
        self.sync_account_settings();
    }

    pub fn apply_enable_cloud_commit(&mut self, commit: SwitchCommit) {
        if let Some(ws) = self
            .workspace_store
            .iter_mut()
            .find(|w| w.summary.id == commit.local_workspace_id)
        {
            ws.summary.id = commit.remote_workspace_id.clone();
            ws.summary.is_cloud = true;
            ws.scope = Scope::new(
                &commit.scope.user_id,
                commit.scope.origin.as_str(),
                &commit.remote_workspace_id,
            );
            ws.sync_status = WorkspaceSyncStatus::Synced;
        }
        self.cloud.enable_cloud = None;
        self.cloud.enable_cloud_snapshot = None;
        self.cloud.enable_cloud_candidates.clear();
        self.cloud.enable_cloud_candidate_labels.clear();
        self.cloud.enable_cloud_selected_candidate = None;
        self.cloud.enable_cloud_error = None;
    }

    pub(crate) fn apply_bridge_sync_status(&mut self, status: WorkspaceSyncStatus, now_ms: f64) {
        let Some(scope) = workspace_account_scope(self.active_workspace()) else {
            return;
        };
        let ws_id = self.active_workspace().summary.id.clone();
        match status {
            WorkspaceSyncStatus::AuthRequired => self.mark_account_reauth_required(&scope),
            WorkspaceSyncStatus::PermissionRevoked => {
                self.revoke_access(&scope, Some(&ws_id), now_ms);
            }
            WorkspaceSyncStatus::Synced => {
                if let Some(info) = self.cloud.accounts.get_mut(&scope) {
                    if info.access == AccountAccess::ReauthRequired {
                        info.access = AccountAccess::Active;
                    }
                }
            }
            _ => {}
        }
    }

    /// Persist a decoupled offline local copy of every cloud workspace owned by `scope`.
    pub(crate) fn save_local_copy_for_scope(&mut self, scope: &AccountScope) {
        let locale = self.locale();
        let mut local_copies = Vec::new();
        for ws in &self.workspace_store {
            if workspace_account_scope(ws).as_ref() == Some(scope) {
                let mut copy = ws.clone();
                let local_id = format!("{}-local", ws.summary.id);
                copy.summary.id = local_id.clone();
                copy.summary.is_cloud = false;
                copy.summary.name = format!(
                    "{} ({})",
                    ws.summary.name,
                    locale.strings().local_copy_suffix
                );
                copy.scope = Scope::new(LOCAL_USER_ID, "", &local_id);
                copy.sync_status = WorkspaceSyncStatus::Offline;
                local_copies.push(copy);
            }
        }
        self.workspace_store.extend(local_copies);
    }

    pub(crate) fn remove_account_and_cloud_workspaces(
        &mut self,
        scope: &AccountScope,
        save_local_copy: bool,
        now_ms: f64,
    ) {
        let locale = self.locale();
        if save_local_copy {
            self.save_local_copy_for_scope(scope);
        }
        self.workspace_store
            .retain(|ws| workspace_account_scope(ws).as_ref() != Some(scope));
        self.cloud.accounts.remove(scope);
        if self.cloud.active_account.as_ref() == Some(scope) {
            self.cloud.active_account = self
                .cloud
                .accounts
                .values()
                .find(|a| a.access != AccountAccess::Sealed)
                .map(|a| a.scope.clone());
        }
        if self.workspace_store.is_empty() {
            self.workspace_store.push(fallback_local_workspace(locale));
        }
        let target_idx = self
            .workspace_store
            .iter()
            .position(|ws| !ws.summary.is_cloud)
            .unwrap_or(0);
        if self.active_workspace_idx >= self.workspace_store.len()
            || workspace_account_scope(self.active_workspace()).as_ref() == Some(scope)
        {
            self.active_workspace_idx = target_idx;
            self.page_session = PageSession::default();
            self.cloud.clear_collaborators();
            self.sync_route_from_history();
        }
        let _ = now_ms;
        self.sync_account_settings();
    }

    fn switch_away_from_sealed_workspace(&mut self, now_ms: f64) {
        let locale = self.locale();
        let next_idx = self
            .workspace_store
            .iter()
            .position(|ws| {
                workspace_account_scope(ws).is_none_or(|scope| {
                    self.cloud.effective_access(&scope) != AccountAccess::Sealed
                        && self.cloud.auth.workspace_access(&scope, &ws.summary.id)
                            != AccountAccess::Sealed
                }) && !ws.summary.is_cloud
            })
            .or_else(|| {
                self.workspace_store.iter().position(|ws| {
                    workspace_account_scope(ws).is_none_or(|scope| {
                        self.cloud.effective_access(&scope) != AccountAccess::Sealed
                            && self.cloud.auth.workspace_access(&scope, &ws.summary.id)
                                != AccountAccess::Sealed
                    })
                })
            });
        let idx = match next_idx {
            Some(idx) => idx,
            None => {
                self.workspace_store.push(fallback_local_workspace(locale));
                self.workspace_store.len() - 1
            }
        };
        self.active_workspace_idx = idx;
        self.page_session = PageSession::default();
        self.cloud.clear_collaborators();
        self.active_workspace_mut().history = Default::default();
        let scope = self.active_workspace().scope.clone();
        self.active_workspace_mut().history.push(
            scope,
            affine_client::NavTarget::Home,
            Origin::Direct(affine_client::DirectKind::Home),
            None,
        );
        self.route = MobileRoute::Home;
        self.tab_anim_start_ms = now_ms;
        self.sync_route_from_history();
    }
}
