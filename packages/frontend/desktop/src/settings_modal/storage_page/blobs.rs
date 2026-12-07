//! Unused blob management of the workspace storage settings.
//!
//! The list holds the blobs of the workspace that no document refers to. Each delete checks the
//! references again just before it runs, so a blob that a document took up in the meantime
//! stays. The check fails closed: when the content of a document is not known in full, the list
//! shows the reason and offers nothing to delete.

use std::collections::BTreeSet;

use affine_client::{
    AccountAccess,
    remote::{BlobReceiptKind, RemoteError},
};
use affine_store::AccountScope;
use ui::{App, AsyncWindowContext, Entity, WeakEntity, Window};

use crate::{WorkspaceKind, doc_store::DesktopDocStore, workbench::DesktopShellView};

pub(super) const PAGE_SIZE: usize = 9;
const CHANGED: &str = "The workspace changed. Try again.";
pub(super) const NO_PORT: &str = "This server cannot manage the files of this workspace.";

/// The workspace whose blobs the list shows, with the account generation of a cloud workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BlobOwner {
    Local(String),
    Cloud {
        scope: AccountScope,
        remote: String,
        shell_id: String,
        generation: Option<u64>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UnusedBlob {
    pub(super) key: String,
    pub(super) mime: String,
    pub(super) size: u64,
}

impl UnusedBlob {
    /// The short file type that the list shows, as `0.27.5` does.
    pub(super) fn kind(&self) -> &str {
        if self.mime.starts_with("text/") {
            return "txt";
        }
        self.mime
            .split_once('/')
            .map(|(_, kind)| kind)
            .filter(|kind| !kind.is_empty() && *kind != "octet-stream")
            .unwrap_or("")
    }
}

#[derive(Default)]
pub(super) struct UnusedBlobs {
    pub(super) owner: Option<BlobOwner>,
    request: u64,
    pub(super) loading: bool,
    pub(super) error: Option<String>,
    pub(super) blobs: Vec<UnusedBlob>,
    pub(super) selected: BTreeSet<String>,
    pub(super) confirming: bool,
    pub(super) deleting: bool,
    pub(super) notice: Option<Result<String, String>>,
    pub(super) page: usize,
}

impl UnusedBlobs {
    pub(super) fn page_count(&self) -> usize {
        self.blobs.len().div_ceil(PAGE_SIZE).max(1)
    }

    pub(super) fn page_blobs(&self) -> &[UnusedBlob] {
        let start = (self.page * PAGE_SIZE).min(self.blobs.len());
        let end = (start + PAGE_SIZE).min(self.blobs.len());
        &self.blobs[start..end]
    }
}

/// Guess the MIME type of a blob that the local store keeps without one.
fn sniff_mime(bytes: &[u8]) -> &'static str {
    const SIGNATURES: [(&[u8], &str); 6] = [
        (b"\x89PNG", "image/png"),
        (b"\xFF\xD8\xFF", "image/jpeg"),
        (b"GIF8", "image/gif"),
        (b"%PDF", "application/pdf"),
        (b"RIFF", "image/webp"),
        (b"PK\x03\x04", "application/zip"),
    ];
    SIGNATURES
        .iter()
        .find(|(magic, _)| bytes.starts_with(magic))
        .map_or("application/octet-stream", |(_, mime)| mime)
}

fn remote_message(error: &RemoteError) -> String {
    match error {
        RemoteError::TransientNetwork | RemoteError::RateLimited { .. } => {
            "The server is not available. Try again.".to_owned()
        }
        RemoteError::SessionExpired | RemoteError::AccountDeleted => {
            "Sign in again to manage the files of this workspace.".to_owned()
        }
        RemoteError::PermissionRevoked | RemoteError::ReadOnly => {
            "You cannot manage the files of this workspace.".to_owned()
        }
        RemoteError::Protocol(_) => "The server sent a response that is not valid.".to_owned(),
        other => other.to_string(),
    }
}

impl DesktopShellView {
    /// The workspace whose blobs the storage settings manage.
    pub(super) fn blob_owner(&self) -> Option<BlobOwner> {
        let workspace = self.state().store.active_workspace();
        match workspace.kind {
            WorkspaceKind::Local => Some(BlobOwner::Local(workspace.id.clone())),
            WorkspaceKind::Cloud => {
                let (scope, remote, shell_id, _) = self.active_cloud_workspace()?;
                let generation = self.cloud.auth_generation(&scope);
                Some(BlobOwner::Cloud {
                    scope,
                    remote,
                    shell_id,
                    generation,
                })
            }
        }
    }

    /// Why the list cannot show the blobs of `owner`, if it cannot.
    pub(super) fn blob_list_blocker(&self, owner: &BlobOwner) -> Option<&'static str> {
        match owner {
            BlobOwner::Local(_) => None,
            BlobOwner::Cloud { scope, .. } => {
                if self.cloud.access(scope) != AccountAccess::Active {
                    Some("Sign in again to manage the files of this workspace.")
                } else if self.collab_runtime.blob_management.is_none() {
                    Some(NO_PORT)
                } else {
                    None
                }
            }
        }
    }

    /// Why the blobs of `owner` cannot be deleted now, if they cannot.
    pub(super) fn blob_delete_blocker(&self, owner: &BlobOwner) -> Option<&'static str> {
        if self.blob_owner().as_ref() != Some(owner) {
            return Some(CHANGED);
        }
        if self.state().store.is_readonly_sqlite() {
            return Some("This workspace is read-only.");
        }
        match owner {
            BlobOwner::Local(_) => {
                (!self.has_local_store()).then_some("This storage cannot delete files.")
            }
            BlobOwner::Cloud { scope, remote, .. } => {
                if let Some(blocker) = self.blob_list_blocker(owner) {
                    return Some(blocker);
                }
                if self.cloud.is_workspace_write_fenced(scope, remote) {
                    return Some("This workspace is read-only.");
                }
                let panel = &self.collab.members;
                let role = panel
                    .capabilities()
                    .filter(|_| panel.workspace.as_ref() == Some(&(scope.clone(), remote.clone())));
                match role {
                    None => Some("Checking your workspace role…"),
                    Some(caps) if caps.is_owner || caps.is_admin => None,
                    Some(_) => Some("Only the owner or an admin can delete files."),
                }
            }
        }
    }

    /// The blobs that the local store and the editors keep for `workspace_id`.
    fn local_blobs(&self, workspace_id: &str) -> Vec<UnusedBlob> {
        let mut blobs: std::collections::BTreeMap<String, UnusedBlob> = self
            .stored_workspace_blobs(workspace_id)
            .into_iter()
            .map(|(key, bytes)| {
                let blob = UnusedBlob {
                    key: key.clone(),
                    mime: sniff_mime(&bytes).to_owned(),
                    size: bytes.len() as u64,
                };
                (key, blob)
            })
            .collect();
        for (key, size) in self.editor_host().workspace_blob_sizes(workspace_id) {
            blobs.entry(key.clone()).or_insert(UnusedBlob {
                key,
                mime: String::new(),
                size: size as u64,
            });
        }
        blobs.into_values().collect()
    }
}

/// Read the blobs of `owner` from the local store or the server.
async fn list_blobs(
    shell: &WeakEntity<DesktopShellView>,
    owner: &BlobOwner,
    cx: &mut AsyncWindowContext,
) -> Result<Vec<UnusedBlob>, String> {
    match owner {
        BlobOwner::Local(workspace_id) => cx
            .update(|_, app| shell.read_with(app, |shell, _| shell.local_blobs(workspace_id)))
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| CHANGED.to_owned()),
        BlobOwner::Cloud { scope, remote, .. } => {
            let mut port = take_port(shell, cx)?;
            let listed = port.list_workspace_blobs(scope, remote).await;
            return_port(shell, port, cx);
            let listed = listed.map_err(|error| remote_message(&error))?;
            Ok(listed
                .into_iter()
                .map(|blob| UnusedBlob {
                    key: blob.key,
                    mime: blob.mime,
                    size: blob.size_bytes,
                })
                .collect())
        }
    }
}

fn take_port(
    shell: &WeakEntity<DesktopShellView>,
    cx: &mut AsyncWindowContext,
) -> Result<Box<dyn affine_client::remote::BlobManagementPort>, String> {
    cx.update(|_, app| shell.update(app, |shell, _| shell.collab_runtime.blob_management.take()))
        .ok()
        .and_then(Result::ok)
        .flatten()
        .ok_or_else(|| NO_PORT.to_owned())
}

fn return_port(
    shell: &WeakEntity<DesktopShellView>,
    port: Box<dyn affine_client::remote::BlobManagementPort>,
    cx: &mut AsyncWindowContext,
) {
    let _ = cx.update(|_, app| {
        shell.update(app, |shell, _| {
            shell.collab_runtime.blob_management.get_or_insert(port);
        })
    });
}

/// Keep the blobs of `blobs` that no document of the workspace of `owner` refers to.
///
/// The shell reads every document at once; the decode runs on the background executor.
async fn keep_unused(
    shell: &WeakEntity<DesktopShellView>,
    owner: &BlobOwner,
    blobs: Vec<UnusedBlob>,
    cx: &mut AsyncWindowContext,
) -> Result<Vec<UnusedBlob>, String> {
    if blobs.is_empty() {
        return Ok(blobs);
    }
    let sources = cx
        .update(|_, app| {
            shell.update(app, |shell, cx| {
                if shell.blob_owner().as_ref() != Some(owner) {
                    return Err(CHANGED.to_owned());
                }
                shell.sync_editors(cx);
                shell
                    .state_mut()
                    .store
                    .blob_reference_sources()
                    .map_err(|error| error.to_string())
            })
        })
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| CHANGED.to_owned())??;
    let candidates: BTreeSet<String> = blobs.iter().map(|blob| blob.key.clone()).collect();
    let executor = cx
        .update(|_, app| app.background_executor().clone())
        .map_err(|_| CHANGED.to_owned())?;
    let referenced = executor
        .spawn(async move { DesktopDocStore::referenced_blob_keys(&sources, &candidates) })
        .await
        .map_err(|error| format!("Cannot check which blobs are in use. {error}"))?;
    Ok(blobs
        .into_iter()
        .filter(|blob| !referenced.contains(&blob.key))
        .collect())
}

/// Delete the blob `key` of `owner` for good.
async fn purge(
    shell: &WeakEntity<DesktopShellView>,
    owner: &BlobOwner,
    key: &str,
    cx: &mut AsyncWindowContext,
) -> Result<(), String> {
    let blocker = cx
        .update(|_, app| shell.read_with(app, |shell, _| shell.blob_delete_blocker(owner)))
        .ok()
        .and_then(Result::ok)
        .unwrap_or(Some(CHANGED));
    if let Some(blocker) = blocker {
        return Err(blocker.to_owned());
    }
    match owner {
        BlobOwner::Local(workspace_id) => cx
            .update(|_, app| {
                shell.update(app, |shell, _| {
                    shell
                        .delete_stored_blob(workspace_id, key)
                        .map_err(|error| error.to_string())
                })
            })
            .ok()
            .and_then(Result::ok)
            .unwrap_or_else(|| Err(CHANGED.to_owned())),
        BlobOwner::Cloud { scope, remote, .. } => {
            let mut port = take_port(shell, cx)?;
            let receipt = port.purge_blob(scope, remote, key).await;
            return_port(shell, port, cx);
            let receipt = receipt.map_err(|error| remote_message(&error))?;
            if receipt.kind == BlobReceiptKind::Deleted
                && &receipt.scope == scope
                && &receipt.workspace_id == remote
                && receipt.key == key
            {
                Ok(())
            } else {
                Err("The server confirmed another file.".to_owned())
            }
        }
    }
}

/// Read the unused blobs of `owner` again and show them in `state`.
pub(super) fn reload(
    state: &Entity<UnusedBlobs>,
    shell: &Entity<DesktopShellView>,
    owner: BlobOwner,
    window: &mut Window,
    app: &mut App,
) {
    let request = state.update(app, |blobs, cx| {
        if blobs.owner.as_ref() != Some(&owner) {
            *blobs = UnusedBlobs {
                request: blobs.request,
                ..UnusedBlobs::default()
            };
        }
        blobs.owner = Some(owner.clone());
        blobs.request = blobs.request.wrapping_add(1);
        blobs.loading = true;
        blobs.error = None;
        cx.notify();
        blobs.request
    });
    let target = state.downgrade();
    let shell = shell.downgrade();
    window
        .spawn(app, async move |cx| {
            let listed = list_blobs(&shell, &owner, cx).await;
            let result = match listed {
                Ok(blobs) => keep_unused(&shell, &owner, blobs, cx).await,
                Err(error) => Err(error),
            };
            let _ = cx.update(|_, app| {
                let current = shell
                    .read_with(app, |shell, _| shell.blob_owner())
                    .ok()
                    .flatten();
                let _ = target.update(app, |blobs, cx| {
                    if blobs.request != request {
                        return;
                    }
                    blobs.loading = false;
                    if current.as_ref() != Some(&owner) {
                        // The next frame reads the blobs of the workspace that shows now.
                        cx.notify();
                        return;
                    }
                    match result {
                        Ok(unused) => {
                            let keys: BTreeSet<&str> =
                                unused.iter().map(|blob| blob.key.as_str()).collect();
                            blobs.selected.retain(|key| keys.contains(key.as_str()));
                            blobs.blobs = unused;
                            blobs.page = blobs.page.min(blobs.page_count() - 1);
                        }
                        Err(error) => {
                            blobs.blobs.clear();
                            blobs.selected.clear();
                            blobs.error = Some(error);
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
}

/// Delete the selected blobs that a fresh check still finds unused.
pub(super) fn delete_selected(
    state: &Entity<UnusedBlobs>,
    shell: &Entity<DesktopShellView>,
    window: &mut Window,
    app: &mut App,
) {
    let Some((owner, selected)) = state.update(app, |blobs, cx| {
        let owner = blobs.owner.clone()?;
        if blobs.deleting || blobs.loading {
            return None;
        }
        let selected: Vec<UnusedBlob> = blobs
            .blobs
            .iter()
            .filter(|blob| blobs.selected.contains(&blob.key))
            .cloned()
            .collect();
        blobs.confirming = false;
        if selected.is_empty() {
            cx.notify();
            return None;
        }
        blobs.deleting = true;
        blobs.notice = None;
        cx.notify();
        Some((owner, selected))
    }) else {
        return;
    };
    let target = state.downgrade();
    let shell = shell.downgrade();
    window
        .spawn(app, async move |cx| {
            let requested: BTreeSet<String> =
                selected.iter().map(|blob| blob.key.clone()).collect();
            let mut deleted = BTreeSet::new();
            let mut failed = BTreeSet::new();
            let mut error = None;
            match keep_unused(&shell, &owner, selected, cx).await {
                Ok(unused) => {
                    for blob in unused {
                        match purge(&shell, &owner, &blob.key, cx).await {
                            Ok(()) => {
                                deleted.insert(blob.key);
                            }
                            Err(message) => {
                                error.get_or_insert(message);
                                failed.insert(blob.key);
                            }
                        }
                    }
                }
                Err(message) => {
                    error = Some(message);
                    failed.clone_from(&requested);
                }
            }
            let kept = requested.len() - deleted.len() - failed.len();
            let _ = cx.update(|_, app| {
                let _ = target.update(app, |blobs, cx| {
                    blobs.deleting = false;
                    if blobs.owner.as_ref() == Some(&owner) {
                        blobs.blobs.retain(|blob| {
                            !deleted.contains(&blob.key)
                                && (failed.contains(&blob.key) || !requested.contains(&blob.key))
                        });
                        blobs.selected = failed;
                        blobs.page = blobs.page.min(blobs.page_count() - 1);
                    }
                    blobs.notice = Some(match error {
                        Some(message) => Err(format!(
                            "Could not delete {} blobs. {message}",
                            blobs.selected.len()
                        )),
                        None if kept > 0 => Ok(format!(
                            "Deleted {} blobs. {kept} blobs are in use again and stay.",
                            deleted.len()
                        )),
                        None => Ok(format!("Deleted {} blobs.", deleted.len())),
                    });
                    cx.notify();
                });
            });
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_kind_and_mime_sniffing_follow_the_listed_type() {
        for (mime, kind) in [
            ("image/png", "png"),
            ("text/markdown", "txt"),
            ("application/octet-stream", ""),
            ("", ""),
        ] {
            let blob = UnusedBlob {
                key: "k".into(),
                mime: mime.into(),
                size: 1,
            };
            assert_eq!(blob.kind(), kind, "{mime}");
        }
        for (bytes, mime) in [
            (&b"\x89PNG\r\n"[..], "image/png"),
            (b"\xFF\xD8\xFF\xE0", "image/jpeg"),
            (b"%PDF-1.7", "application/pdf"),
            (b"plain", "application/octet-stream"),
        ] {
            assert_eq!(sniff_mime(bytes), mime);
        }
    }
}
