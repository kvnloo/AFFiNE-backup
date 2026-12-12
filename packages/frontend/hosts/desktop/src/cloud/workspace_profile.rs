use std::rc::Rc;

use affine_client::{ClientError, SqliteWorkspaceStore, enable_cloud::SourceFuture};
use affine_desktop::cloud::WorkspaceProfileStore;
use affine_store::{
    AccountScope,
    sqlite::{SetBlob, resolve_workspace_db_path, scoped_peer_key},
};

use super::{host::CloudShared, replica::account_dir};

pub(super) struct NativeProfileStore(pub Rc<CloudShared>);

impl WorkspaceProfileStore for NativeProfileStore {
    fn read_root<'a>(
        &'a self,
        scope: &'a AccountScope,
        workspace: &'a str,
    ) -> SourceFuture<'a, Vec<Vec<u8>>> {
        let path = resolve_workspace_db_path(
            &self.0.data_dir,
            "workspace",
            &account_dir(scope),
            workspace,
        );
        let workspace = workspace.to_owned();
        let task = self.0.runtime.spawn(async move {
            let path = path?;
            if !path.is_file() {
                return Ok(Vec::new());
            }
            let db = SqliteWorkspaceStore::open_existing_file(&path).await?;
            let record = if db.space_id() == workspace {
                db.storage().get_doc(&workspace).await
            } else {
                Ok(None)
            };
            db.close().await;
            Ok(record?.map(|doc| vec![doc.bin]).unwrap_or_default())
        });
        Box::pin(async move { task.await.map_err(store_error)? })
    }

    fn read_blob<'a>(
        &'a self,
        scope: Option<&'a AccountScope>,
        workspace: &'a str,
        key: &'a str,
    ) -> SourceFuture<'a, Option<Vec<u8>>> {
        let peer = scope.map_or_else(|| "local".to_owned(), account_dir);
        let path = resolve_workspace_db_path(&self.0.data_dir, "workspace", &peer, workspace);
        let (workspace, key) = (workspace.to_owned(), key.to_owned());
        let task = self.0.runtime.spawn(async move {
            let path = path?;
            if !path.is_file() {
                return Ok(None);
            }
            let db = SqliteWorkspaceStore::open_existing_file(&path).await?;
            let blob = if db.space_id() == workspace {
                db.get_blob(&key).await
            } else {
                Ok(None)
            };
            db.close().await;
            Ok(blob?.map(|blob| blob.data))
        });
        Box::pin(async move { task.await.map_err(store_error)? })
    }

    fn write_blob<'a>(
        &'a self,
        scope: &'a AccountScope,
        workspace: &'a str,
        key: &'a str,
        mime: &'a str,
        bytes: &'a [u8],
        downloaded: bool,
    ) -> SourceFuture<'a, ()> {
        Box::pin(async move {
            let replica = self
                .0
                .replicas
                .borrow()
                .get(&(scope.clone(), workspace.to_owned()))
                .map(|replica| (replica.store(), replica.session.clone()));
            let Some((db, session)) = replica else {
                if downloaded {
                    return Ok(());
                }
                return Err(ClientError::Store("The workspace is closed.".into()));
            };
            let blob = SetBlob {
                key: key.to_owned(),
                mime: mime.to_owned(),
                data: bytes.to_vec(),
            };
            let peer = scoped_peer_key(scope);
            let now = super::unix_ms();
            let uploaded = self
                .0
                .runtime
                .spawn(async move {
                    let key = blob.key.clone();
                    if downloaded {
                        db.storage().set_blob(blob).await?;
                        db.mark_blob_uploaded(&peer, &key, now).await?;
                        return Ok::<_, ClientError>(true);
                    }
                    db.storage().set_blob_for_peer(&peer, blob).await?;
                    Ok(db
                        .storage()
                        .get_blob_uploaded_at(&peer, &key)
                        .await?
                        .is_some())
                })
                .await
                .map_err(store_error)??;
            if !uploaded {
                session.lock().map_err(store_error)?.restore_pending_upload(
                    key,
                    mime,
                    bytes.to_vec(),
                    now,
                );
                self.0.wake.wake();
            }
            Ok(())
        })
    }
}

fn store_error(error: impl std::fmt::Display) -> ClientError {
    ClientError::Store(error.to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use affine_desktop::cloud::DesktopCloudHost;
    use affine_store::blob::compute_blob_key;
    use futures::executor::block_on;

    use super::*;
    use crate::cloud::{
        host::NativeCloudHost,
        tests::{Server, fresh_dir, resume, runtime, scope, shared},
    };

    #[test]
    fn profile_blob_returns_after_sqlite_stores_bytes_and_pending_upload_in_its_account() {
        let dir = fresh_dir("workspace-profile-blob");
        let runtime = runtime();
        let server = Arc::new(Server::default());
        let account = scope("lin");
        let other = scope("kai");
        let workspace = "ws-1";
        let bytes = b"synthetic photo";
        let key = compute_blob_key(bytes);

        let cloud = shared(&dir, &runtime, &server);
        let mut host = NativeCloudHost::new(cloud.clone());
        resume(&mut host, "lin", "unused-test-token");
        block_on(host.open_workspace(&account, workspace)).unwrap();
        let port = NativeProfileStore(cloud.clone());
        block_on(port.write_blob(&account, workspace, &key, "image/png", bytes, false)).unwrap();
        let local = cloud.replicas.borrow()[&(account.clone(), workspace.into())].store();
        let pending = runtime
            .block_on(local.pending_blob_uploads(&scoped_peer_key(&account)))
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].key, key);
        cloud.close_all().unwrap();
        assert_eq!(
            block_on(port.read_blob(Some(&account), workspace, &key)).unwrap(),
            Some(bytes.to_vec()),
        );
        assert_eq!(
            block_on(port.read_blob(Some(&other), workspace, &key)).unwrap(),
            None,
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
