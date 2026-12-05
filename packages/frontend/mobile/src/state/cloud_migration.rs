//! Cloud migration source adapter, two-phase `EnableCloud` helpers, and two-phase sign-out coordination.

use std::collections::BTreeMap;

use affine_client::{
    AuthEffect, ClientError, CredentialVault, EnableCloud, EnableCloudPhase, SignOutChoice,
    SwitchCommit,
    auth::SignOutProgress,
    enable_cloud::{
        CloudCopySource, Confirmation, RootCheck, SourceBlob, SourceDoc, SourceFuture, TargetView,
    },
    remote::{CatalogPort, SessionPort},
};
use affine_store::AccountScope;

use super::{
    MobileAppState, MobileSheet, WorkspaceData,
    cloud::{format_auth_error, format_client_error},
};

/// In-memory [`CloudCopySource`] built from a mobile [`WorkspaceData`] snapshot.
#[derive(Clone, Debug, Default)]
pub struct LocalWorkspaceCopySource {
    pub local_workspace_id: String,
    pub root_update_v1: Vec<u8>,
    pub docs: BTreeMap<String, SourceDoc>,
    pub blobs: BTreeMap<String, SourceBlob>,
    pub write_fenced: bool,
}

impl LocalWorkspaceCopySource {
    pub fn new(local_workspace_id: impl Into<String>, root_update_v1: Vec<u8>) -> Self {
        let local_workspace_id = local_workspace_id.into();
        let mut docs = BTreeMap::new();
        if !root_update_v1.is_empty() {
            docs.insert(
                local_workspace_id.clone(),
                SourceDoc {
                    update_v1: root_update_v1.clone(),
                    version: 1,
                },
            );
        }
        Self {
            local_workspace_id,
            root_update_v1,
            docs,
            blobs: BTreeMap::new(),
            write_fenced: false,
        }
    }

    pub fn from_workspace(ws: &WorkspaceData) -> Self {
        let root_update_v1 = ws
            .doc_crdt_updates
            .get(&ws.summary.id)
            .cloned()
            .unwrap_or_default();
        let mut src = Self::new(ws.summary.id.clone(), root_update_v1);
        for (doc_id, bytes) in &ws.doc_crdt_updates {
            src.docs.insert(
                doc_id.clone(),
                SourceDoc {
                    update_v1: bytes.clone(),
                    version: 1,
                },
            );
        }
        src
    }
}

impl CloudCopySource for LocalWorkspaceCopySource {
    fn local_workspace_id(&self) -> &str {
        &self.local_workspace_id
    }

    fn doc_versions<'a>(&'a mut self) -> SourceFuture<'a, Vec<(String, u64)>> {
        let out = self
            .docs
            .iter()
            .map(|(k, v)| (k.clone(), v.version))
            .collect();
        Box::pin(async move { Ok(out) })
    }

    fn read_doc<'a>(&'a mut self, key: &'a str) -> SourceFuture<'a, Option<SourceDoc>> {
        let doc = self.docs.get(key).cloned().or_else(|| {
            if key == self.local_workspace_id && !self.root_update_v1.is_empty() {
                Some(SourceDoc {
                    update_v1: self.root_update_v1.clone(),
                    version: 1,
                })
            } else {
                None
            }
        });
        Box::pin(async move { Ok(doc) })
    }

    fn blob_keys<'a>(&'a mut self) -> SourceFuture<'a, Vec<String>> {
        let keys = self.blobs.keys().cloned().collect();
        Box::pin(async move { Ok(keys) })
    }

    fn read_blob<'a>(&'a mut self, key: &'a str) -> SourceFuture<'a, Option<SourceBlob>> {
        let blob = self.blobs.get(key).cloned();
        Box::pin(async move { Ok(blob) })
    }

    fn set_write_fence<'a>(&'a mut self, fenced: bool) -> SourceFuture<'a, ()> {
        self.write_fenced = fenced;
        Box::pin(async move { Ok(()) })
    }
}

pub(crate) fn build_copy_source(
    state: &MobileAppState,
    local_workspace_id: &str,
) -> LocalWorkspaceCopySource {
    state
        .workspace_store
        .iter()
        .find(|w| w.summary.id == local_workspace_id)
        .map(LocalWorkspaceCopySource::from_workspace)
        .unwrap_or_else(|| LocalWorkspaceCopySource::new(local_workspace_id, Vec::new()))
}

pub(crate) async fn fetch_candidate_labels(
    catalog: &mut dyn CatalogPort,
    active_scope: Option<&AccountScope>,
) -> BTreeMap<String, String> {
    let mut labels = BTreeMap::new();
    if let Some(scope) = active_scope
        && let Ok(remote_list) = catalog.list_workspaces(scope).await
    {
        for rw in remote_list {
            labels.insert(rw.id, rw.name);
        }
    }
    labels
}

pub(crate) async fn confirm_pending_enable_cloud(
    ec: &mut EnableCloud,
    catalog: &mut dyn CatalogPort,
    active_scope: Option<&AccountScope>,
) -> Result<Option<(Vec<String>, BTreeMap<String, String>)>, ClientError> {
    match ec.confirm_pending(catalog).await? {
        Confirmation::UnverifiedCandidates(ids) => {
            let labels = fetch_candidate_labels(catalog, active_scope).await;
            Ok(Some((ids, labels)))
        }
        Confirmation::NotCreated => Ok(None),
    }
}

pub(crate) fn apply_enable_cloud_prepare_outcome(
    state: &mut MobileAppState,
    res: Result<Option<(Vec<String>, BTreeMap<String, String>)>, String>,
) -> Result<(), String> {
    match res {
        Ok(Some((ids, labels))) => {
            state.cloud.enable_cloud_candidate_labels = labels;
            state.cloud.enable_cloud_candidates = ids;
            state.cloud.enable_cloud_error = None;
            Ok(())
        }
        Ok(None) => {
            state.cloud.enable_cloud_candidates.clear();
            state.cloud.enable_cloud_error = None;
            Ok(())
        }
        Err(msg) => {
            state.cloud.enable_cloud_error = Some(msg.clone());
            Err(msg)
        }
    }
}

pub async fn advance_enable_cloud_prepare(
    state: &mut MobileAppState,
    catalog: &mut dyn CatalogPort,
) -> Result<(), String> {
    let locale = state.locale();
    let active_scope = state.cloud.active_account.clone();
    let mut source = {
        let Some(ec) = state.cloud.enable_cloud.as_ref() else {
            return Err("no active cloud migration".to_string());
        };
        build_copy_source(state, &ec.snapshot().local_workspace_id)
    };
    let Some(mut ec) = state.cloud.enable_cloud.take() else {
        return Err("no active cloud migration".to_string());
    };
    let was_unconfirmed = matches!(ec.phase(), EnableCloudPhase::PendingConfirmation);
    let outcome = if !was_unconfirmed {
        if matches!(ec.phase(), EnableCloudPhase::Local) {
            match ec.prepare_create(catalog, &mut source).await {
                Ok(snapshot) => {
                    state.cloud.enable_cloud_snapshot = Some(snapshot);
                }
                Err(err) => {
                    let msg = format_client_error(&err, locale);
                    state.cloud.enable_cloud_error = Some(msg.clone());
                    state.cloud.enable_cloud = Some(ec);
                    return Err(msg);
                }
            }
        }
        // `prepare_create` transitions `Local -> PendingConfirmation` (`create_armed = true`),
        // so invoke `create_remote` in the same step whenever not resuming an unconfirmed create.
        match ec.create_remote(catalog, &mut source).await {
            Ok(()) => Ok(None),
            Err(err) => {
                if matches!(ec.phase(), EnableCloudPhase::PendingConfirmation) {
                    match confirm_pending_enable_cloud(&mut ec, catalog, active_scope.as_ref())
                        .await
                    {
                        Ok(Some(cands)) => Ok(Some(cands)),
                        Ok(None) => Err(format_client_error(&err, locale)),
                        Err(e) => Err(format_client_error(&e, locale)),
                    }
                } else {
                    Err(format_client_error(&err, locale))
                }
            }
        }
    } else {
        confirm_pending_enable_cloud(&mut ec, catalog, active_scope.as_ref())
            .await
            .map_err(|e| format_client_error(&e, locale))
    };
    state.cloud.enable_cloud = Some(ec);
    apply_enable_cloud_prepare_outcome(state, outcome)
}

pub async fn create_remote_workspace_with_port(
    catalog: &mut dyn CatalogPort,
    scope: &AccountScope,
    name: &str,
) -> Result<String, String> {
    catalog
        .create_workspace(scope, name, None)
        .await
        .map(|ws| ws.id)
        .map_err(|e| e.to_string())
}

impl MobileAppState {
    pub fn verify_enable_cloud_candidate(
        &mut self,
        workspace_id: &str,
        root_update_v1: &[u8],
    ) -> Result<RootCheck, String> {
        let locale = self.locale();
        let Some(ec) = self.cloud.enable_cloud.as_mut() else {
            return Err("no active cloud migration".to_string());
        };
        let check = ec
            .verify_candidate_root(workspace_id, root_update_v1)
            .map_err(|e| format_client_error(&e, locale))?;
        match check {
            RootCheck::Foreign => {
                self.cloud
                    .enable_cloud_candidates
                    .retain(|id| id != workspace_id);
                if self.cloud.enable_cloud_selected_candidate.as_deref() == Some(workspace_id) {
                    self.cloud.enable_cloud_selected_candidate = None;
                }
            }
            RootCheck::Matched => {
                self.cloud.enable_cloud_selected_candidate = Some(workspace_id.to_string());
                self.cloud.enable_cloud_candidates.clear();
                self.cloud.enable_cloud_error = None;
            }
            RootCheck::PendingRoot => {}
        }
        Ok(check)
    }

    pub async fn finish_enable_cloud_with_target(
        &mut self,
        source: &mut dyn CloudCopySource,
        target: &TargetView,
    ) -> Result<Option<SwitchCommit>, String> {
        let locale = self.locale();
        let commit = {
            let Some(ec) = self.cloud.enable_cloud.as_mut() else {
                return Err("no active cloud migration".to_string());
            };
            let commit = ec
                .try_commit(source, target)
                .await
                .map_err(|e| format_client_error(&e, locale))?;
            if commit.is_some() {
                ec.release_after_commit(source)
                    .await
                    .map_err(|e| format_client_error(&e, locale))?;
            }
            commit
        };
        if let Some(ref c) = commit {
            self.apply_enable_cloud_commit(c.clone());
        }
        Ok(commit)
    }

    /// Two-phase `AuthCoordinator::sign_out` adapter handling `SignOutProgress::SavingLocalCopy`.
    pub async fn sign_out_with_coordinator(
        &mut self,
        vault: &mut dyn CredentialVault,
        port: &mut dyn SessionPort,
        scope: &AccountScope,
        pending_count: usize,
        choice: Option<SignOutChoice>,
        now_ms: f64,
    ) -> Result<SignOutProgress, String> {
        let locale = self.locale();
        let progress = self
            .cloud
            .auth
            .sign_out(vault, port, scope, pending_count, choice)
            .await
            .map_err(|e| format_auth_error(&e, now_ms as i64, locale))?;
        self.apply_sign_out_progress(vault, port, scope, progress, now_ms)
            .await
    }

    pub async fn apply_sign_out_progress(
        &mut self,
        vault: &mut dyn CredentialVault,
        port: &mut dyn SessionPort,
        scope: &AccountScope,
        progress: SignOutProgress,
        now_ms: f64,
    ) -> Result<SignOutProgress, String> {
        let locale = self.locale();
        match progress {
            SignOutProgress::Blocked(guard) => {
                self.cloud.pending_sign_out_scope = Some(scope.clone());
                self.cloud.pending_sign_out_guard = Some(guard.clone());
                self.open_sheet_from(
                    MobileSheet::ConfirmSignOut,
                    Some("mobile.sheet.account.sign_out_btn"),
                    now_ms,
                );
                Ok(SignOutProgress::Blocked(guard))
            }
            SignOutProgress::WaitingForSync { pending_count } => {
                self.close_sheet(now_ms);
                Ok(SignOutProgress::WaitingForSync { pending_count })
            }
            SignOutProgress::SavingLocalCopy { effects } => {
                if effects
                    .iter()
                    .any(|e| matches!(e, AuthEffect::SaveLocalCopy { scope: s } if *s == *scope))
                {
                    self.save_local_copy_for_scope(scope);
                }
                let final_progress = self
                    .cloud
                    .auth
                    .complete_local_copy_sign_out(vault, port, scope)
                    .await
                    .map_err(|e| format_auth_error(&e, now_ms as i64, locale))?;
                self.remove_account_and_cloud_workspaces(scope, false, now_ms);
                self.close_sheet(now_ms);
                Ok(final_progress)
            }
            SignOutProgress::SignedOut { effects } => {
                let save_local = effects
                    .iter()
                    .any(|e| matches!(e, AuthEffect::SaveLocalCopy { scope: s } if *s == *scope));
                self.remove_account_and_cloud_workspaces(scope, save_local, now_ms);
                self.close_sheet(now_ms);
                Ok(SignOutProgress::SignedOut { effects })
            }
        }
    }
}
