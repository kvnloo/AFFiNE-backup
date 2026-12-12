use std::collections::BTreeMap;

use affine_client::{WorkspaceSyncProgress, auth::AccountAccess};
use affine_store::AccountScope;

use super::DesktopCloudState;

pub(super) type WorkspaceProgress =
    BTreeMap<AccountScope, BTreeMap<String, (Option<u64>, WorkspaceSyncProgress)>>;

impl DesktopCloudState {
    pub(crate) fn workspace_sync_progress(
        &self,
        scope: &AccountScope,
        id: &str,
    ) -> Option<WorkspaceSyncProgress> {
        match self.access(scope) {
            AccountAccess::ReauthRequired => return Some(WorkspaceSyncProgress::AuthRequired),
            AccountAccess::VaultLocked => return Some(WorkspaceSyncProgress::Offline),
            AccountAccess::Sealed => return Some(WorkspaceSyncProgress::PermissionRevoked),
            AccountAccess::SignedOut => return None,
            AccountAccess::Active => {}
        }
        let (epoch, progress) = self.sync_progress.get(scope)?.get(id)?;
        (*epoch == self.session_epochs.get(scope).copied()).then_some(*progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use WorkspaceSyncProgress::{AuthRequired, Synced, Syncing};

    #[test]
    fn workspace_sync_progress_rejects_a_stale_sign_in_and_another_accounts_snapshot() {
        let first = AccountScope {
            origin: "https://notes.example.com".parse().unwrap(),
            user_id: "first".into(),
        };
        let second = AccountScope {
            origin: first.origin.clone(),
            user_id: "second".into(),
        };
        let id = "shared";
        let syncing = Syncing {
            settled: 3,
            total: 7,
        };
        let mut cloud = DesktopCloudState::default();
        cloud.access.insert(first.clone(), AccountAccess::Active);
        cloud.access.insert(second.clone(), AccountAccess::Active);
        cloud.session_epochs.insert(first.clone(), 7);
        cloud.session_epochs.insert(second.clone(), 8);
        cloud.sync_progress.insert(
            first.clone(),
            BTreeMap::from([(id.into(), (Some(7), Synced))]),
        );
        cloud.sync_progress.insert(
            second.clone(),
            BTreeMap::from([(id.into(), (Some(8), syncing))]),
        );
        assert_eq!(cloud.workspace_sync_progress(&first, id), Some(Synced));
        assert_eq!(cloud.workspace_sync_progress(&second, id), Some(syncing));
        cloud.session_epochs.insert(first.clone(), 9);
        assert_eq!(cloud.workspace_sync_progress(&first, id), None);
        assert_eq!(cloud.workspace_sync_progress(&second, id), Some(syncing));
        cloud
            .access
            .insert(second.clone(), AccountAccess::ReauthRequired);
        assert_eq!(
            cloud.workspace_sync_progress(&second, id),
            Some(AuthRequired)
        );
    }
}
