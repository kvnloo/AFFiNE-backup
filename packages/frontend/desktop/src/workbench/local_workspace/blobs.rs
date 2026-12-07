//! Blob reads and deletes of the local store for the workspace storage settings.

use anyhow::{Result, anyhow};

use super::DesktopShellView;
use super::StoredBlobs;

impl DesktopShellView {
    /// The blobs that the local store keeps for `workspace_id`.
    pub(crate) fn stored_workspace_blobs(&self, workspace_id: &str) -> StoredBlobs {
        self.local
            .as_ref()
            .map(|local| local.workspaces.store.load_blobs(workspace_id))
            .unwrap_or_default()
    }

    /// Whether a local store keeps the blobs of the local workspaces.
    pub(crate) fn has_local_store(&self) -> bool {
        self.local.is_some()
    }

    /// Delete the blob `key` of `workspace_id` for good, from the local store and the shell.
    pub(crate) fn delete_stored_blob(&mut self, workspace_id: &str, key: &str) -> Result<()> {
        let local = self
            .local
            .as_ref()
            .ok_or_else(|| anyhow!("This workspace has no local storage"))?;
        if let Some(session) = local.workspaces.sessions.borrow().get(workspace_id) {
            let mut blobs = session.blobs.borrow_mut();
            blobs.pending.remove(key);
            blobs.submitted.remove(key);
        }
        local.workspaces.store.delete_blob(workspace_id, key)?;
        self.editor_host.remove_workspace_blob(workspace_id, key);
        Ok(())
    }
}
