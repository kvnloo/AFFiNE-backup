//! Workspace profile blobs. A root document supplies the key and authorizes the cloud read.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    time::Duration,
};

use affine_client::{AccountAccess, enable_cloud::SourceFuture, remote::AuthorizedBlobSource};
use affine_store::{AccountScope, DocAddress, blob::matches_blob_sha256};
use ui::{Context, RenderImage};

use super::{
    DesktopCloudState,
    profile_image::{PICK_BYTES, decode_profile_image},
};
use crate::{
    DesktopDocStore, DesktopShellView, WorkspaceKind, doc_store::read_root_workspace_profile,
};

const MAX_AVATAR_READS: usize = 4;
const MAX_AVATAR_IMAGES: usize = 128;

/// Workspace profile storage of the host. `None` is the local workspace namespace.
pub trait WorkspaceProfileStore {
    fn read_root<'a>(
        &'a self,
        scope: &'a AccountScope,
        workspace: &'a str,
    ) -> SourceFuture<'a, Vec<Vec<u8>>>;

    fn read_blob<'a>(
        &'a self,
        scope: Option<&'a AccountScope>,
        workspace: &'a str,
        key: &'a str,
    ) -> SourceFuture<'a, Option<Vec<u8>>>;

    /// Complete only after the bytes and their upload state are durable.
    /// A downloaded blob is already uploaded.
    fn write_blob<'a>(
        &'a self,
        scope: &'a AccountScope,
        workspace: &'a str,
        key: &'a str,
        mime: &'a str,
        bytes: &'a [u8],
        downloaded: bool,
    ) -> SourceFuture<'a, ()>;
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct ImageKey {
    scope: Option<AccountScope>,
    workspace: String,
    epoch: Option<u64>,
    blob: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Request {
    image: ImageKey,
    generation: RootGeneration,
    can_download: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum RootGeneration {
    Mounted(u64),
    Catalog(u64),
    Local,
}

struct CatalogAvatar {
    epoch: Option<u64>,
    blob: Option<String>,
    generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct AvatarEditTarget {
    pub scope: Option<AccountScope>,
    pub workspace: String,
    shell_id: String,
    epoch: Option<u64>,
    visit: u64,
    generation: u64,
}

#[derive(Default)]
pub(crate) struct WorkspaceAvatarCache {
    roots: BTreeMap<(AccountScope, String), CatalogAvatar>,
    local_roots: BTreeMap<String, Option<String>>,
    images: VecDeque<(ImageKey, Arc<RenderImage>)>,
    in_flight: BTreeSet<Request>,
    failed: BTreeSet<Request>,
    next_read: u64,
}

impl WorkspaceAvatarCache {
    pub(crate) fn root_generation(&self, scope: &AccountScope, id: &str) -> Option<u64> {
        self.roots
            .get(&(scope.clone(), id.to_owned()))
            .map(|root| root.generation)
    }

    pub(crate) fn clear_scope(&mut self, scope: &AccountScope) {
        self.roots.retain(|(account, _), _| account != scope);
        self.images
            .retain(|(key, _)| key.scope.as_ref() != Some(scope));
        self.failed
            .retain(|key| key.image.scope.as_ref() != Some(scope));
    }

    pub(crate) fn record_root(
        &mut self,
        scope: &AccountScope,
        id: &str,
        epoch: Option<u64>,
        avatar: Option<String>,
    ) -> bool {
        let identity = (scope.clone(), id.to_owned());
        if self
            .roots
            .get(&identity)
            .is_some_and(|root| root.epoch == epoch && root.blob == avatar)
        {
            return false;
        }
        self.next_read = self.next_read.wrapping_add(1);
        self.roots.insert(
            identity,
            CatalogAvatar {
                epoch,
                blob: avatar,
                generation: self.next_read,
            },
        );
        self.failed.retain(|request| {
            request.image.scope.as_ref() != Some(scope) || request.image.workspace != id
        });
        true
    }

    fn image(&self, key: &ImageKey) -> Option<Arc<RenderImage>> {
        self.images
            .iter()
            .find(|(cached, _)| cached == key)
            .map(|(_, image)| image.clone())
    }

    fn insert(&mut self, key: ImageKey, image: Arc<RenderImage>) {
        self.images
            .retain(|(prior, _)| prior.scope != key.scope || prior.workspace != key.workspace);
        if self.images.len() == MAX_AVATAR_IMAGES {
            self.images.pop_front();
        }
        self.images.push_back((key, image));
    }
}

impl DesktopCloudState {
    fn avatar_request(
        &self,
        store: &DesktopDocStore,
        scope: Option<&AccountScope>,
        workspace: &str,
    ) -> Option<Request> {
        let active = store.active_workspace();
        let (epoch, blob, generation) = if let Some(scope) = scope {
            if !matches!(
                self.access(scope),
                AccountAccess::Active | AccountAccess::ReauthRequired
            ) || self
                .workspace_access
                .get(&(scope.clone(), workspace.to_owned()))
                == Some(&AccountAccess::Sealed)
            {
                return None;
            }
            let epoch = self.auth_generations.get(scope).copied();
            if self
                .active_cloud_binding(&active.id)
                .is_some_and(|binding| &binding.scope == scope && binding.remote_id == workspace)
            {
                (
                    epoch,
                    store.derived.active_workspace_avatar_key.as_ref()?,
                    RootGeneration::Mounted(store.derived.workspace_avatar_generation),
                )
            } else {
                if !self
                    .accounts
                    .get(scope)?
                    .workspaces
                    .iter()
                    .any(|entry| entry.id == workspace)
                {
                    return None;
                }
                let root = self
                    .workspace_avatars
                    .roots
                    .get(&(scope.clone(), workspace.to_owned()))?;
                if root.epoch != epoch {
                    return None;
                }
                (
                    epoch,
                    root.blob.as_ref()?,
                    RootGeneration::Catalog(root.generation),
                )
            }
        } else {
            if active.id == workspace && active.kind == WorkspaceKind::Local {
                (
                    None,
                    store.derived.active_workspace_avatar_key.as_ref()?,
                    RootGeneration::Mounted(store.derived.workspace_avatar_generation),
                )
            } else {
                (
                    None,
                    self.workspace_avatars
                        .local_roots
                        .get(workspace)?
                        .as_ref()?,
                    RootGeneration::Local,
                )
            }
        };
        Some(Request {
            image: ImageKey {
                scope: scope.cloned(),
                workspace: workspace.to_owned(),
                epoch,
                blob: blob.clone(),
            },
            generation,
            can_download: scope.is_some_and(|scope| self.access(scope) == AccountAccess::Active),
        })
    }

    pub(crate) fn workspace_avatar_image(
        &self,
        store: &DesktopDocStore,
        scope: Option<&AccountScope>,
        id: &str,
    ) -> Option<Arc<RenderImage>> {
        let request = self.avatar_request(store, scope, id)?;
        self.workspace_avatars.image(&request.image)
    }

    fn requests(&self, store: &DesktopDocStore, menu_open: bool) -> Vec<Request> {
        let workspace = store.active_workspace();
        let active = match workspace.kind {
            WorkspaceKind::Local => self.avatar_request(store, None, &workspace.id),
            WorkspaceKind::Cloud => self
                .active_cloud_binding(&workspace.id)
                .and_then(|binding| {
                    self.avatar_request(store, Some(&binding.scope), &binding.remote_id)
                }),
        };
        let available = MAX_AVATAR_READS.saturating_sub(self.workspace_avatars.in_flight.len());
        if available == 0 {
            return Vec::new();
        }
        active
            .iter()
            .cloned()
            .chain(
                menu_open
                    .then(|| {
                        self.accounts
                            .iter()
                            .flat_map(|(scope, account)| {
                                account.workspaces.iter().filter_map(move |workspace| {
                                    self.avatar_request(store, Some(scope), &workspace.id)
                                })
                            })
                            .chain(
                                store
                                    .workspaces
                                    .iter()
                                    .filter(|ws| ws.kind == WorkspaceKind::Local)
                                    .filter_map(|workspace| {
                                        self.avatar_request(store, None, &workspace.id)
                                    }),
                            )
                    })
                    .into_iter()
                    .flatten()
                    .filter(|request| active.as_ref() != Some(request)),
            )
            .take(MAX_AVATAR_IMAGES)
            .filter(|request| {
                self.workspace_avatars.image(&request.image).is_none()
                    && !self.workspace_avatars.in_flight.contains(request)
                    && !self.workspace_avatars.failed.contains(request)
            })
            .take(available)
            .collect()
    }

    pub(crate) fn defer_workspace_avatars(
        &self,
        store: &DesktopDocStore,
        menu_open: bool,
        cx: &mut Context<DesktopShellView>,
    ) {
        let read_local_roots = menu_open
            && store.workspaces.iter().any(|workspace| {
                workspace.kind == WorkspaceKind::Local
                    && workspace.id != store.active_workspace().id
                    && !self
                        .workspace_avatars
                        .local_roots
                        .contains_key(&workspace.id)
            });
        if !read_local_roots && self.requests(store, menu_open).is_empty() {
            return;
        }
        let weak = cx.weak_entity();
        cx.defer(move |app| {
            let _ = weak.update(app, |shell, cx| {
                let menu_open = menu_open && shell.state.sidebar.workspace_menu_open;
                if read_local_roots && menu_open {
                    shell.refresh_local_avatar_roots();
                }
                shell.load_workspace_avatars(menu_open, cx);
            });
        });
    }
}

impl DesktopShellView {
    pub(crate) fn avatar_edit_target(&self) -> Option<AvatarEditTarget> {
        let active = self.state.store.active_workspace();
        if self.state.modal != Some(crate::DesktopModal::Settings)
            || self.is_workspace_readonly()
            || self.state.store.frozen_workspace_id.as_deref() == Some(&active.id)
        {
            return None;
        }
        let (scope, workspace, epoch) = match active.kind {
            WorkspaceKind::Local => (None, active.id.clone(), None),
            WorkspaceKind::Cloud => {
                let binding = self.cloud.active_cloud_binding(&active.id)?;
                let owner = self.collab.members.workspace.as_ref()
                    == Some(&(binding.scope.clone(), binding.remote_id.clone()))
                    && self
                        .collab
                        .members
                        .capabilities()
                        .is_some_and(|caps| caps.is_owner);
                if !owner
                    || self.cloud.access(&binding.scope) != AccountAccess::Active
                    || self.state.store.directory.db().root().revision() == 0
                    || self.collab_runtime.workspace_profile_store.is_none()
                {
                    return None;
                }
                (
                    Some(binding.scope.clone()),
                    binding.remote_id.clone(),
                    self.cloud.auth_generations.get(&binding.scope).copied(),
                )
            }
        };
        Some(AvatarEditTarget {
            scope,
            workspace,
            shell_id: active.id.clone(),
            epoch,
            visit: self.cloud.nav_gen,
            generation: self.state.store.derived.workspace_avatar_generation,
        })
    }

    pub(crate) fn apply_workspace_avatar(
        &mut self,
        target: &AvatarEditTarget,
        key: &str,
        thumbnail: Option<Arc<RenderImage>>,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.avatar_edit_target().as_ref() == Some(target),
            "The workspace profile changed."
        );
        self.state.store.set_workspace_avatar_key(key)?;
        if let Some(image) = thumbnail {
            self.cloud.workspace_avatars.insert(
                ImageKey {
                    scope: target.scope.clone(),
                    workspace: target.workspace.clone(),
                    epoch: target.epoch,
                    blob: key.to_owned(),
                },
                image,
            );
        }
        if target.scope.is_none() {
            self.cloud.workspace_avatars.local_roots.insert(
                target.workspace.clone(),
                (!key.is_empty()).then(|| key.to_owned()),
            );
            self.save_local_workspaces();
        } else {
            self.sync_active_cloud_workspace_name();
        }
        cx.notify();
        Ok(())
    }

    fn refresh_local_avatar_roots(&mut self) {
        let store = &self.state.store;
        let roots = &mut self.cloud.workspace_avatars.local_roots;
        for (index, workspace) in store.workspaces.iter().enumerate() {
            if workspace.kind == WorkspaceKind::Local && index != store.active_workspace_idx {
                roots.entry(workspace.id.clone()).or_insert_with(|| {
                    let root = store.workspace_buckets.get(&index)?.directory.db().root();
                    read_root_workspace_profile(root)?.avatar
                });
            }
        }
    }

    /// The sidebar runs the request scheduler after the frame has rendered.
    pub(crate) fn load_workspace_avatars(&mut self, menu_open: bool, cx: &mut Context<Self>) {
        for request in self.cloud.requests(&self.state.store, menu_open) {
            let store = self.collab_runtime.workspace_profile_store.clone();
            let mut port = self
                .collab_runtime
                .workspace_blob_ports
                .as_ref()
                .filter(|_| request.can_download)
                .map(|factory| factory());
            #[cfg(not(target_family = "wasm"))]
            let backup = self.state.store.sqlite_backing.clone().filter(|_| {
                request.image.scope.is_none()
                    && self.state.store.active_workspace().id == request.image.workspace
            });
            #[cfg(not(target_family = "wasm"))]
            let store = if backup.is_some() { None } else { store };
            let executor = cx.background_executor().clone();
            self.cloud
                .workspace_avatars
                .in_flight
                .insert(request.clone());
            cx.spawn(async move |shell, cx| {
                let Request { image: key, .. } = &request;
                let matches_key = |bytes: &[u8]| {
                    !bytes.is_empty()
                        && bytes.len() <= PICK_BYTES
                        && matches_blob_sha256(&key.blob, bytes)
                };
                #[cfg(not(target_family = "wasm"))]
                let mut bytes = if let Some(backup) = backup {
                    let blob = key.blob.clone();
                    executor
                        .spawn(async move { backup.load_blob(&blob).ok().flatten() })
                        .await
                } else {
                    None
                };
                #[cfg(target_family = "wasm")]
                let mut bytes = None;
                if bytes.is_none()
                    && let Some(store) = &store
                {
                    bytes = store
                        .read_blob(key.scope.as_ref(), &key.workspace, &key.blob)
                        .await
                        .ok()
                        .flatten();
                }
                bytes = bytes.filter(|bytes| matches_key(bytes));
                let mut fetched = false;
                if bytes.is_none()
                    && let (Some(port), Some(scope)) = (port.as_mut(), key.scope.as_ref())
                    && let Some(address) = DocAddress::from_workspace_storage_key(
                        scope.clone(),
                        &key.workspace,
                        &key.workspace,
                    )
                {
                    let source = AuthorizedBlobSource::Current(address);
                    bytes = port
                        .download(&source, &key.blob)
                        .await
                        .ok()
                        .filter(|bytes| matches_key(bytes));
                    fetched = bytes.is_some();
                }
                let Some(bytes) = bytes else {
                    Self::finish_avatar_request(&shell, cx, request, None, port.is_some());
                    return;
                };
                let downloaded = fetched.then(|| bytes.clone());
                let image = decode_profile_image(bytes, &executor).await.ok();
                let ready = Self::finish_avatar_request(&shell, cx, request.clone(), image, false);
                if ready
                    && let (Some(bytes), Some(store), Some(scope)) =
                        (downloaded, store, key.scope.as_ref())
                {
                    let mime = affine_client::space_sync::sniff_blob_mime(&bytes);
                    let _ = store
                        .write_blob(scope, &key.workspace, &key.blob, mime, &bytes, true)
                        .await;
                }
            })
            .detach();
        }
    }

    fn finish_avatar_request(
        shell: &ui::WeakEntity<Self>,
        cx: &mut ui::AsyncApp,
        request: Request,
        image: Option<Arc<RenderImage>>,
        retry: bool,
    ) -> bool {
        shell
            .update(cx, |this, cx| {
                let current = this
                    .cloud
                    .avatar_request(
                        &this.state.store,
                        request.image.scope.as_ref(),
                        &request.image.workspace,
                    )
                    .as_ref()
                    == Some(&request);
                let cache = &mut this.cloud.workspace_avatars;
                let ready = current && image.is_some();
                cache.in_flight.remove(&request);
                if current {
                    if let Some(image) = image {
                        cache.insert(request.image, image);
                    } else {
                        cache.failed.insert(request.clone());
                        if retry {
                            let timer = cx.background_executor().timer(Duration::from_secs(5));
                            cx.spawn(async move |shell, cx| {
                                timer.await;
                                let _ = shell.update(cx, |this, cx| {
                                    if this.cloud.workspace_avatars.failed.remove(&request) {
                                        cx.notify();
                                    }
                                });
                            })
                            .detach();
                        }
                    }
                }
                cx.notify();
                ready
            })
            .unwrap_or(false)
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;
    use affine_client::remote::RemoteWorkspace;
    use affine_store::{CanonicalOrigin, blob::compute_blob_key};

    #[test]
    fn a_workspace_id_and_blob_key_do_not_cross_an_account_or_root_epoch() {
        let store = DesktopDocStore::seed_showcase("2026-12-12");
        let origin = CanonicalOrigin::parse("https://app.example.test").unwrap();
        let one = AccountScope {
            origin: origin.clone(),
            user_id: "lin".into(),
        };
        let two = AccountScope {
            origin,
            user_id: "kai".into(),
        };
        let id = "workspace-1";
        let old_key = compute_blob_key(b"old photo");
        let new_key = compute_blob_key(b"new photo");
        let mut cloud = DesktopCloudState::default();
        for scope in [&one, &two] {
            cloud.access.insert(scope.clone(), AccountAccess::Active);
            cloud.auth_generations.insert(scope.clone(), 1);
            cloud
                .accounts
                .entry(scope.clone())
                .or_default()
                .workspaces
                .push(RemoteWorkspace {
                    id: id.into(),
                    name: "Same name".into(),
                    read_only: true,
                });
            cloud
                .workspace_avatars
                .record_root(scope, id, Some(1), Some(old_key.clone()));
        }
        let old = cloud.avatar_request(&store, Some(&one), id).unwrap();
        let image = Arc::new(RenderImage::new(Vec::<image::Frame>::new()));
        cloud
            .workspace_avatars
            .insert(old.image.clone(), image.clone());
        assert_eq!(
            cloud.workspace_avatar_image(&store, Some(&one), id),
            Some(image)
        );
        assert!(
            cloud
                .workspace_avatar_image(&store, Some(&two), id)
                .is_none()
        );

        cloud
            .workspace_avatars
            .record_root(&one, id, Some(1), Some(new_key));
        let new = cloud.avatar_request(&store, Some(&one), id).unwrap();
        assert_ne!(old, new);
        assert!(
            cloud
                .workspace_avatar_image(&store, Some(&one), id)
                .is_none()
        );
        cloud
            .workspace_avatars
            .record_root(&one, id, Some(1), Some(old_key.clone()));
        assert_ne!(old, cloud.avatar_request(&store, Some(&one), id).unwrap());

        cloud.auth_generations.insert(one.clone(), 2);
        assert!(cloud.avatar_request(&store, Some(&one), id).is_none());
        cloud
            .workspace_avatars
            .record_root(&one, id, Some(2), Some(old_key));
        assert!(
            cloud
                .workspace_avatar_image(&store, Some(&one), id)
                .is_none()
        );
        cloud.workspace_avatars.record_root(&one, id, Some(2), None);
        assert!(cloud.avatar_request(&store, Some(&one), id).is_none());
    }
}
