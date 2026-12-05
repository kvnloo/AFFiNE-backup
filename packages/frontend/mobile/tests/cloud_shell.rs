//! Cloud auth, multi-server F3 enforcement, EnableCloud migration, Account lifecycle
//! (`ReauthRequired`, `VaultLocked`, 3-choice `SignOutGuard`, `Sealed`), and `AwarenessBridge` tests.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    future::{Future, ready},
    pin::Pin,
    rc::Rc,
    sync::{Arc, Mutex},
    task::{Poll, Waker},
    time::Duration,
};

use affine_client::{
    AccountAccess, AuthError, CredentialVault, EnableCloudPhase, HostKind, PlatformKind, Scope,
    SignInStep, SignOutChoice, SignOutGuard, SwitchCommit, VaultError, WorkspaceSyncStatus,
    auth::{AccountCredentials, SignOutProgress, VaultFuture},
    enable_cloud::{EnableCloudSnapshot, RootCheck, seed_root_update},
    remote::{
        AccountProfile, CaptchaProof, CatalogPort, DocumentPeer, LoginExchange, LoginMethod,
        LoginPreflight, OAuthStart, Quota, RefreshAttempt, RemoteError, RemoteFuture, RemoteResult,
        RemoteWorkspace, ServerProbe, ServerProbePort, SessionCredentials, SessionGrant,
        SessionInfo, SessionPort,
    },
};
use affine_mobile::{
    MobileA11yAction, MobileLocale, MobileRoute, MobileSheet, MobileShellView, SettingsGroupId,
    WorkspaceData, WorkspaceSummary,
    a11y::perform_a11y_action,
    build_accessibility_tree, register_mobile_fonts, seed_showcase_state,
    state::{LocalWorkspaceCopySource, MobileCloudHost, advance_enable_cloud_prepare},
    validate_accessibility_tree,
};
use affine_store::{
    AccountScope, CanonicalOrigin, DocAddress, DocRoute, LOCAL_USER_ID, PeerSyncEvent,
    WorkspaceResource,
};
use blocksuite_playground_doc::awareness::{AwarenessPayload, RoomAwareness};
use ui::{
    Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, prelude::*, px, size,
};
use ui_tokens::ThemeMode;

#[derive(Default)]
struct MemoryVault {
    records: BTreeMap<AccountScope, AccountCredentials>,
}

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio test runtime")
        .block_on(fut)
}

impl CredentialVault for MemoryVault {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        let keys = self.records.keys().cloned().collect();
        Box::pin(ready(Ok(keys)))
    }

    fn load(&mut self, scope: &AccountScope) -> VaultFuture<'_, AccountCredentials> {
        let res = self.records.get(scope).cloned().ok_or(VaultError::NotFound);
        Box::pin(ready(res))
    }

    fn compare_and_swap(
        &mut self,
        expected_generation: Option<u64>,
        next: AccountCredentials,
    ) -> VaultFuture<'_, ()> {
        let current = self.records.get(&next.scope).map(|r| r.generation);
        if current != expected_generation {
            return Box::pin(ready(Err(VaultError::GenerationConflict { current })));
        }
        self.records.insert(next.scope.clone(), next);
        Box::pin(ready(Ok(())))
    }

    fn remove<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        expected_generation: u64,
    ) -> VaultFuture<'a, ()> {
        let current = self.records.get(scope).map(|r| r.generation);
        if current != Some(expected_generation) {
            return Box::pin(ready(Err(VaultError::GenerationConflict { current })));
        }
        self.records.remove(scope);
        Box::pin(ready(Ok(())))
    }
}

struct MockSessionPort {
    methods: Vec<LoginMethod>,
    resend_count: usize,
}

impl SessionPort for MockSessionPort {
    fn preflight<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        Box::pin(ready(Ok(LoginPreflight {
            attempt_id: "preflight-1".to_string(),
            methods: self.methods.clone(),
        })))
    }

    fn send_verification_code<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        self.resend_count += 1;
        Box::pin(ready(Ok(format!("attempt-{}", self.resend_count))))
    }

    fn send_magic_link<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _client_nonce: Option<&'a str>,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(ready(Ok(())))
    }

    fn start_oauth<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        provider: &'a str,
        _redirect_uri: &'a str,
    ) -> RemoteFuture<'a, OAuthStart> {
        Box::pin(ready(Ok(OAuthStart {
            authorization_url: format!("{}/oauth/{provider}", origin.as_str()),
            state: "st-1".to_string(),
        })))
    }

    fn exchange<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        _exchange: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(ready(Ok(SessionGrant {
            scope: AccountScope {
                origin: origin.clone(),
                user_id: "alice".to_string(),
            },
            session: SessionInfo {
                id: "sess-1".to_string(),
                device_name: Some("iPhone".to_string()),
                expires_at_ms: None,
            },
            credentials: SessionCredentials::Tokens {
                access_token: "acc-1".to_string(),
                refresh_token: "ref-1".to_string(),
                access_expires_at_ms: Some(1_900_000_000_000),
            },
        })))
    }

    fn refresh<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _attempt: RefreshAttempt,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(ready(Err(RemoteError::SessionExpired)))
    }

    fn sign_out<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _session_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(ready(Ok(())))
    }

    fn sessions<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        Box::pin(ready(Ok(Vec::new())))
    }
}

struct MockProbePort;

impl ServerProbePort for MockProbePort {
    fn probe<'a>(&'a mut self, _origin: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        Box::pin(ready(Ok(ServerProbe {
            name: "Self-Hosted".to_string(),
            version: "0.27.5".to_string(),
            captcha_required: false,
            config: Some(serde_json::json!({ "serverName": "Self-Hosted" })),
        })))
    }
}

struct AmbiguousCatalog {
    list_calls: usize,
    last_seed: Option<Vec<u8>>,
}

impl CatalogPort for AmbiguousCatalog {
    fn list_workspaces<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        self.list_calls += 1;
        let list = if self.list_calls == 1 {
            Vec::new()
        } else {
            vec![
                RemoteWorkspace {
                    id: "ws-remote-1".to_string(),
                    name: "AFFiNE Core".to_string(),
                    read_only: false,
                },
                RemoteWorkspace {
                    id: "ws-remote-2".to_string(),
                    name: "AFFiNE Core".to_string(),
                    read_only: false,
                },
            ]
        };
        Box::pin(ready(Ok(list)))
    }

    fn create_workspace<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _name: &'a str,
        init_update_v1: Option<Vec<u8>>,
    ) -> RemoteFuture<'a, RemoteWorkspace> {
        self.last_seed = init_update_v1;
        Box::pin(ready(Err(RemoteError::TransientNetwork)))
    }

    fn delete_workspace<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(ready(Ok(())))
    }

    fn account_profile<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountProfile> {
        Box::pin(ready(Ok(AccountProfile {
            id: "alice".to_string(),
            email: Some("alice@example.com".to_string()),
            name: Some("Alice".to_string()),
            avatar_url: None,
        })))
    }

    fn quota<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        Box::pin(ready(Ok(Quota {
            storage_used_bytes: 0,
            storage_limit_bytes: None,
        })))
    }
}

#[test]
fn cold_start_is_pure_local_first_without_login_wall_or_fake_sync() {
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-28");
    assert_eq!(state.active_workspace().scope.account_id, LOCAL_USER_ID);
    assert!(!state.active_workspace().summary.is_cloud);
    assert_eq!(
        state.active_workspace().sync_status,
        WorkspaceSyncStatus::Offline
    );
    assert!(state.settings.account_email.is_empty());
    assert!(state.cloud.active_account_info().is_none());
    assert_eq!(state.active_sheet, MobileSheet::None);

    let tree = build_accessibility_tree(&mut state, 390.0, 844.0);
    assert!(validate_accessibility_tree(&tree).is_empty());
    assert!(!tree.nodes.contains_key("mobile.banner.reauth_btn"));
}

#[test]
fn server_registry_enforces_f3_on_web_and_android_https_rules() {
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-28");
    // Web forbids adding self-hosted endpoints and hides the add button in UI/a11y tree.
    state.cloud.set_platform(PlatformKind::Web);
    assert!(!state.open_add_server_sheet(None, 10.0));
    state.cloud.server_url_field.set("https://sync.example.com");
    assert!(state.submit_add_server_local(10.0).is_err());
    state.open_sign_in_sheet(None, None, None, 20.0);
    let web_tree = build_accessibility_tree(&mut state, 390.0, 844.0);
    assert!(
        !web_tree
            .nodes
            .contains_key("mobile.sheet.sign_in.add_server_btn")
    );

    // Android rejects cleartext public http:// while permitting RFC 1918 LAN http:// and https://.
    state.cloud.set_platform(PlatformKind::Android);
    state.cloud.server_url_field.set("http://sync.example.com");
    let android_err = state.cloud.validate_server_url_error(MobileLocale::En);
    assert!(android_err.as_deref().is_some_and(|e| e.contains("HTTPS")));
    assert!(state.submit_add_server_local(30.0).is_err());

    state.cloud.server_url_field.set("http://192.168.1.20:3010");
    assert!(
        state
            .cloud
            .validate_server_url_error(MobileLocale::En)
            .is_none()
    );
    let mut probe = MockProbePort;
    let added_id = block_on(state.probe_and_add_server_with_port(&mut probe, 40.0)).unwrap();
    assert_eq!(state.cloud.selected_server_id, added_id);
}

#[test]
fn all_four_sign_in_entries_and_verification_code_cooldown_work() {
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-28");
    let mut port = MockSessionPort {
        methods: vec![LoginMethod::VerificationCode],
        resend_count: 0,
    };
    let mut vault = MemoryVault::default();

    // Entry 1: WorkspaceDrawer account button
    state.open_workspace_drawer(Some("mobile.home.workspace_btn"), 10.0);
    assert!(perform_a11y_action(
        &mut state,
        "mobile.drawer.account_btn",
        MobileA11yAction::Activate,
        20.0
    ));
    assert_eq!(state.active_sheet, MobileSheet::SignIn);
    state.close_sheet(30.0);

    // Entry 2: Settings -> Account row
    state.open_settings();
    assert!(state.activate_setting(SettingsGroupId::Account, 40.0));
    assert_eq!(state.active_sheet, MobileSheet::SignIn);
    state.close_sheet(50.0);

    // Entry 3: Local workspace Enable Cloud prompts sign-in, then automatically transitions to EnableCloud
    state.start_enable_cloud_for_workspace("ws-mobile-rust", None, 60.0);
    assert_eq!(state.active_sheet, MobileSheet::SignIn);
    assert_eq!(
        state.cloud.pending_enable_cloud_ws_id.as_deref(),
        Some("ws-mobile-rust")
    );
    state.cloud.email_field.set("alice@example.com");
    block_on(state.submit_sign_in_email_with_port(&mut port, 1_000)).unwrap();
    assert!(matches!(
        state.cloud.sign_in_flow.as_ref().map(|f| f.step()),
        Some(SignInStep::EnteringCode { .. })
    ));
    // 60s cooldown blocks immediate resend, succeeds after 61s
    assert!(state.cloud.resend_cooldown_secs(10_000).is_some());
    assert!(block_on(state.resend_code_with_port(&mut port, 10_000)).is_err());
    assert!(state.cloud.resend_cooldown_secs(62_000).is_none());
    block_on(state.resend_code_with_port(&mut port, 62_000)).unwrap();

    // Verify 6-digit code -> auto-resumes pending EnableCloud sheet!
    state.cloud.code_field.set("123456");
    block_on(state.submit_sign_in_secret_with_port(&mut port, &mut vault, 63_000.0)).unwrap();
    assert_eq!(state.active_sheet, MobileSheet::EnableCloud);
    assert!(state.cloud.enable_cloud.is_some());
    assert_eq!(
        state.setting_value(SettingsGroupId::Account),
        "alice@example.com"
    );
}

#[test]
fn vault_locked_reauth_banner_sign_out_three_choices_and_sealed_evacuation() {
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-28");
    let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
    let scope = AccountScope {
        origin: origin.clone(),
        user_id: "alice".to_string(),
    };
    state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
    let mut cloud_ws = WorkspaceData::empty(
        Scope::new("alice", "https://app.affine.pro", "ws-cloud-1"),
        WorkspaceSummary {
            id: "ws-cloud-1".into(),
            name: "Cloud Alpha".into(),
            doc_count: 1,
            is_cloud: true,
        },
        MobileLocale::En,
    );
    cloud_ws.sync_status = WorkspaceSyncStatus::Syncing { pending_updates: 2 };
    state.workspace_store.push(cloud_ws);
    let cloud_idx = state.workspace_store.len() - 1;
    state.select_workspace(cloud_idx, 10.0);

    // VaultLocked never misreports signed out
    state.mark_vault_locked(&scope);
    assert!(state.cloud.active_account_info().is_some());
    assert!(
        state
            .setting_value(SettingsGroupId::Account)
            .contains("Locked")
    );

    // ReauthRequired renders top banner + keeps page editable; Entry 4 opens SignIn prefilled
    state.mark_account_reauth_required(&scope);
    state.open_doc(
        "doc-missing-ok",
        affine_client::Origin::Direct(affine_client::DirectKind::Home),
    );
    assert!(state.cloud.first_reauth_account().is_some());
    let tree = build_accessibility_tree(&mut state, 390.0, 844.0);
    assert!(tree.nodes.contains_key("mobile.banner.reauth_btn"));
    assert!(perform_a11y_action(
        &mut state,
        "mobile.banner.reauth_btn",
        MobileA11yAction::Activate,
        20.0
    ));
    assert_eq!(state.active_sheet, MobileSheet::SignIn);
    assert_eq!(state.cloud.email_field.text, "alice@example.com");
    state.close_sheet(25.0);

    // Revocation immediately seals active cloud view & evacuates to local workspace
    state.revoke_access(&scope, Some("ws-cloud-1"), 30.0);
    assert!(!state.active_workspace().summary.is_cloud);
    assert!(!matches!(state.route, MobileRoute::Page(_)));
    assert!(
        !state
            .workspace_store
            .iter()
            .any(|w| w.summary.id == "ws-cloud-1")
    );

    // SignOutGuard with unsynced changes: SaveLocalCopyThenSignOut preserves data locally
    state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 35.0);
    state.workspace_store.push(WorkspaceData::empty(
        Scope::new("alice", "https://app.affine.pro", "ws-cloud-2"),
        WorkspaceSummary {
            id: "ws-cloud-2".into(),
            name: "Cloud Beta".into(),
            doc_count: 0,
            is_cloud: true,
        },
        MobileLocale::En,
    ));
    state.request_sign_out(&scope, 4, 40.0);
    assert_eq!(state.active_sheet, MobileSheet::ConfirmSignOut);
    state.resolve_sign_out_choice(SignOutChoice::WaitUntilSynced, 50.0);
    assert!(state.cloud.active_account_info().is_some());

    state.request_sign_out(&scope, 4, 60.0);
    state.resolve_sign_out_choice(SignOutChoice::SaveLocalCopyThenSignOut, 70.0);
    assert!(state.cloud.active_account_info().is_none());
    assert!(
        state
            .workspace_store
            .iter()
            .any(|w| w.summary.id == "ws-cloud-2-local" && !w.summary.is_cloud)
    );
}

#[test]
fn enable_cloud_pending_confirmation_and_awareness_pill_mount_in_shell() {
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-28");
    let scope = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice".to_string(),
    };
    state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
    state.start_enable_cloud_for_workspace("ws-mobile-rust", None, 10.0);
    let mut catalog = AmbiguousCatalog {
        list_calls: 0,
        last_seed: None,
    };
    block_on(advance_enable_cloud_prepare(&mut state, &mut catalog)).unwrap();
    assert!(state.cloud.enable_cloud_snapshot.is_some());
    {
        let ec = state.cloud.enable_cloud.as_mut().unwrap();
        assert_eq!(*ec.phase(), EnableCloudPhase::PendingConfirmation);
        assert_eq!(
            ec.verify_candidate_root("ws-remote-1", &[]).unwrap(),
            RootCheck::PendingRoot
        );
        let foreign_root = seed_root_update("ws-other", &[]).unwrap();
        assert_eq!(
            ec.verify_candidate_root("ws-remote-2", &foreign_root)
                .unwrap(),
            RootCheck::Foreign
        );
        let seed_root = catalog.last_seed.as_ref().expect("seed update");
        assert_eq!(
            ec.verify_candidate_root("ws-remote-1", seed_root).unwrap(),
            RootCheck::Matched
        );
        assert_eq!(*ec.phase(), EnableCloudPhase::Copying);
        assert_eq!(ec.remote_workspace_id(), Some("ws-remote-1"));
    }
    state.apply_enable_cloud_commit(SwitchCommit {
        scope: scope.clone(),
        local_workspace_id: "ws-mobile-rust".to_string(),
        remote_workspace_id: "ws-remote-1".to_string(),
    });
    assert!(state.active_workspace().summary.is_cloud);
    assert_eq!(state.active_workspace_id(), "ws-remote-1");

    // Transient AwarenessBridge peer badge mounts in Page topbar and clears cleanly on workspace switch
    struct NoopPeer;
    impl DocumentPeer for NoopPeer {
        fn state(&self) -> affine_store::PeerSyncState {
            affine_store::PeerSyncState::Offline
        }
        fn pending_pushes(&self) -> usize {
            0
        }
        fn load(&mut self, _address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn diff(
            &mut self,
            _address: DocAddress,
            _state_vector_v1: Vec<u8>,
            _now_ms: i64,
        ) -> RemoteResult<()> {
            Ok(())
        }
        fn push(
            &mut self,
            _update: affine_client::remote::PushUpdate,
            _now_ms: i64,
        ) -> RemoteResult<()> {
            Ok(())
        }
        fn subscribe(&mut self, _addresses: &[DocAddress], _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn unsubscribe(&mut self, _addresses: &[DocAddress], _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn delete(&mut self, _address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn discard(&mut self, _address: &DocAddress) {}
        fn request_inventory(&mut self, _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn request_awareness(&mut self, _address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn publish_awareness(
            &mut self,
            _address: DocAddress,
            _update_v1: Vec<u8>,
            _now_ms: i64,
        ) -> RemoteResult<()> {
            Ok(())
        }
        fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
            Vec::new()
        }
        fn on_input(
            &mut self,
            _input: affine_client::remote::PeerInput<'_>,
            _now_ms: i64,
        ) -> RemoteResult<()> {
            Ok(())
        }
        fn next_transport_action(&mut self) -> Option<affine_client::remote::PeerTransportAction> {
            None
        }
    }
    let mut peer = NoopPeer;
    let addr = DocAddress {
        scope: scope.clone(),
        route: DocRoute::Workspace {
            id: "ws-remote-1".to_string(),
            resource: WorkspaceResource::Page("doc-arch".to_string()),
        },
    };
    state
        .cloud
        .awareness
        .open(&mut peer, addr.clone(), 10)
        .unwrap();
    let mut remote_room = RoomAwareness::new(99).unwrap();
    let update_v1 = remote_room
        .set_local_payload(&AwarenessPayload::new("Bob Example", "#1E96EB"), 15)
        .unwrap();
    assert!(
        state
            .cloud
            .apply_awareness_event(
                &mut peer,
                &PeerSyncEvent::Awareness {
                    address: addr,
                    update_v1,
                },
                20,
            )
            .unwrap()
    );
    assert_eq!(state.cloud.page_collaborators.len(), 1);
    assert_eq!(state.cloud.page_collaborators[0].initials, "BE");
    state.select_workspace(1, 20.0);
    assert!(state.cloud.page_collaborators.is_empty());

    // Render one full GPU frame with MobileShellView to verify no runtime panic on new views.
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let _app = Application::with_platform(platform).run_embedded(move |cx| {
        register_mobile_fonts(cx).expect("fonts");
        let _ = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(390.0), px(844.0)),
                ))),
                ..WindowOptions::default()
            },
            move |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
        );
    });
    let _: Result<(), AuthError> = Ok(());
    let _: RemoteResult<()> = Ok(());
    let _: SignOutGuard = SignOutGuard::Clear;
    let _: HostKind = HostKind::Native;
    let _: AccountAccess = AccountAccess::Active;
    let _ = Arc::new(());
}

#[test]
fn two_phase_sign_out_saving_local_copy_keeps_session_until_copy_stored() {
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-28");
    let scope = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice".to_string(),
    };
    let mut vault = MemoryVault::default();
    let mut port = MockSessionPort {
        methods: Vec::new(),
        resend_count: 0,
    };
    let grant = SessionGrant {
        scope: scope.clone(),
        session: SessionInfo {
            id: "sess-1".into(),
            device_name: Some("iPhone".into()),
            expires_at_ms: None,
        },
        credentials: SessionCredentials::Tokens {
            access_token: "tok-1".into(),
            refresh_token: "ref-1".into(),
            access_expires_at_ms: Some(1_900_000_000_000),
        },
    };
    block_on(state.complete_sign_in_grant(&mut vault, grant, 0.0)).expect("complete sign in");
    let mut cloud_ws = WorkspaceData::empty(
        Scope::new("alice", scope.origin.as_str(), "ws-cloud-keep"),
        WorkspaceSummary {
            id: "ws-cloud-keep".into(),
            name: "Design Ops".into(),
            doc_count: 1,
            is_cloud: true,
        },
        MobileLocale::En,
    );
    cloud_ws.sync_status = WorkspaceSyncStatus::Synced;
    state.workspace_store.push(cloud_ws);

    let blocked =
        block_on(state.sign_out_with_coordinator(&mut vault, &mut port, &scope, 2, None, 10.0))
            .unwrap();
    assert!(matches!(blocked, SignOutProgress::Blocked(_)));
    assert_eq!(state.active_sheet, MobileSheet::ConfirmSignOut);
    assert_eq!(state.cloud.auth.access(&scope), AccountAccess::Active);

    // Step 1: coordinator asks host to persist local copy while session stays active.
    let progress = block_on(state.cloud.auth.sign_out(
        &mut vault,
        &mut port,
        &scope,
        2,
        Some(SignOutChoice::SaveLocalCopyThenSignOut),
    ))
    .unwrap();
    assert!(matches!(progress, SignOutProgress::SavingLocalCopy { .. }));
    assert_eq!(state.cloud.auth.access(&scope), AccountAccess::Active);

    // Step 2: host stores local copy then calls complete_local_copy_sign_out.
    let final_progress =
        block_on(state.apply_sign_out_progress(&mut vault, &mut port, &scope, progress, 20.0))
            .unwrap();
    assert!(matches!(final_progress, SignOutProgress::SignedOut { .. }));
    assert_eq!(state.cloud.auth.access(&scope), AccountAccess::SignedOut);
    assert!(
        state
            .workspace_store
            .iter()
            .any(|w| w.summary.id == "ws-cloud-keep-local" && !w.summary.is_cloud)
    );
    assert!(
        !state
            .workspace_store
            .iter()
            .any(|w| w.summary.id == "ws-cloud-keep")
    );
    let _ = LocalWorkspaceCopySource::new("ws-unused", Vec::new());
}

#[test]
fn advance_enable_cloud_prepare_runs_prepare_and_create_in_one_step() {
    struct CreatingCatalog {
        list_calls: usize,
        create_calls: usize,
    }
    impl CatalogPort for CreatingCatalog {
        fn list_workspaces<'a>(
            &'a mut self,
            _scope: &'a AccountScope,
        ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
            self.list_calls += 1;
            Box::pin(ready(Ok(Vec::new())))
        }
        fn create_workspace<'a>(
            &'a mut self,
            _scope: &'a AccountScope,
            name: &'a str,
            _init_update_v1: Option<Vec<u8>>,
        ) -> RemoteFuture<'a, RemoteWorkspace> {
            self.create_calls += 1;
            Box::pin(ready(Ok(RemoteWorkspace {
                id: "ws-remote-created".to_string(),
                name: name.to_string(),
                read_only: false,
            })))
        }
        fn delete_workspace<'a>(
            &'a mut self,
            _scope: &'a AccountScope,
            _workspace_id: &'a str,
        ) -> RemoteFuture<'a, ()> {
            Box::pin(ready(Ok(())))
        }
        fn account_profile<'a>(
            &'a mut self,
            _scope: &'a AccountScope,
        ) -> RemoteFuture<'a, AccountProfile> {
            Box::pin(ready(Err(RemoteError::Protocol("unused".into()))))
        }
        fn quota<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, Quota> {
            Box::pin(ready(Ok(Quota {
                storage_used_bytes: 0,
                storage_limit_bytes: None,
            })))
        }
    }

    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-28");
    let scope = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice".to_string(),
    };
    state.register_signed_in_account(scope, "alice@example.com", "Cloud", 0.0);
    state.start_enable_cloud_for_workspace("ws-mobile-rust", None, 10.0);

    let mut catalog = CreatingCatalog {
        list_calls: 0,
        create_calls: 0,
    };
    block_on(advance_enable_cloud_prepare(&mut state, &mut catalog)).unwrap();
    assert_eq!(catalog.create_calls, 1);
    assert!(state.cloud.enable_cloud_snapshot.is_some());
    let ec = state.cloud.enable_cloud.as_ref().unwrap();
    assert_eq!(*ec.phase(), EnableCloudPhase::Copying);
    assert_eq!(ec.remote_workspace_id(), Some("ws-remote-created"));
}

struct GateInner<T> {
    value: Option<T>,
    waker: Option<Waker>,
}

struct AsyncGate<T> {
    inner: Arc<Mutex<GateInner<T>>>,
}

impl<T> Clone for AsyncGate<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<T: 'static> AsyncGate<T> {
    fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(GateInner {
                value: None,
                waker: None,
            })),
        }
    }

    fn resolve(&self, val: T) {
        let mut g = self.inner.lock().unwrap();
        g.value = Some(val);
        if let Some(w) = g.waker.take() {
            w.wake();
        }
    }

    fn into_future(self) -> Pin<Box<dyn Future<Output = T>>> {
        let inner = self.inner;
        Box::pin(std::future::poll_fn(move |cx| {
            let mut g = inner.lock().unwrap();
            if let Some(val) = g.value.take() {
                Poll::Ready(val)
            } else {
                g.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }))
    }
}

#[derive(Default)]
struct PendingController {
    preflight_calls: usize,
    create_calls: usize,
    saved_snapshots: Vec<EnableCloudSnapshot>,
    preflight_gate: Option<AsyncGate<RemoteResult<LoginPreflight>>>,
    exchange_gate: Option<AsyncGate<RemoteResult<SessionGrant>>>,
    vault_load_gate: Option<AsyncGate<Result<AccountCredentials, VaultError>>>,
    vault_cas_gate: Option<AsyncGate<Result<(), VaultError>>>,
    vault_remove_gate: Option<AsyncGate<Result<(), VaultError>>>,
    list_ws_gate: Option<AsyncGate<RemoteResult<Vec<RemoteWorkspace>>>>,
    create_ws_gate: Option<AsyncGate<RemoteResult<RemoteWorkspace>>>,
    sign_out_gate: Option<AsyncGate<RemoteResult<()>>>,
    vault: BTreeMap<AccountScope, AccountCredentials>,
}

fn next_gate<T: Send + 'static>(
    slot: &mut Option<AsyncGate<T>>,
    fallback: T,
) -> Pin<Box<dyn Future<Output = T>>> {
    if let Some(gate) = slot.take() {
        let inner = gate.inner;
        Box::pin(std::future::poll_fn(move |cx| {
            let mut g = inner.lock().unwrap();
            if let Some(val) = g.value.take() {
                Poll::Ready(val)
            } else {
                g.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }))
    } else {
        Box::pin(ready(fallback))
    }
}

struct PendingSessionProxy {
    ctrl: Arc<Mutex<PendingController>>,
}

struct PendingVaultProxy {
    ctrl: Arc<Mutex<PendingController>>,
}

struct PendingCatalogProxy {
    ctrl: Arc<Mutex<PendingController>>,
}

struct PendingCloudHost {
    ctrl: Arc<Mutex<PendingController>>,
    session: PendingSessionProxy,
    vault: PendingVaultProxy,
    catalog: PendingCatalogProxy,
}

impl PendingCloudHost {
    fn new(ctrl: Arc<Mutex<PendingController>>) -> Self {
        Self {
            session: PendingSessionProxy { ctrl: ctrl.clone() },
            vault: PendingVaultProxy { ctrl: ctrl.clone() },
            catalog: PendingCatalogProxy { ctrl: ctrl.clone() },
            ctrl,
        }
    }
}

impl SessionPort for PendingSessionProxy {
    fn preflight<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        let mut c = self.ctrl.lock().unwrap();
        c.preflight_calls += 1;
        let fut = next_gate(
            &mut c.preflight_gate,
            Ok(LoginPreflight {
                attempt_id: "att-pending".into(),
                methods: vec![LoginMethod::VerificationCode],
            }),
        );
        Box::pin(fut)
    }

    fn send_verification_code<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        Box::pin(ready(Ok("att-1".into())))
    }

    fn send_magic_link<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _client_nonce: Option<&'a str>,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(ready(Ok(())))
    }

    fn start_oauth<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _provider: &'a str,
        _redirect_uri: &'a str,
    ) -> RemoteFuture<'a, OAuthStart> {
        Box::pin(ready(Err(RemoteError::Protocol("unused".into()))))
    }

    fn exchange<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        _exchange: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        let mut c = self.ctrl.lock().unwrap();
        let fut = next_gate(
            &mut c.exchange_gate,
            Ok(SessionGrant {
                scope: AccountScope {
                    origin: origin.clone(),
                    user_id: "alice".into(),
                },
                session: SessionInfo {
                    id: "sess-async".into(),
                    device_name: Some("iOS".into()),
                    expires_at_ms: None,
                },
                credentials: SessionCredentials::Tokens {
                    access_token: "acc-async".into(),
                    refresh_token: "ref-async".into(),
                    access_expires_at_ms: Some(2_000_000_000_000),
                },
            }),
        );
        Box::pin(fut)
    }

    fn refresh<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _attempt: RefreshAttempt,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(ready(Err(RemoteError::SessionExpired)))
    }

    fn sign_out<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _session_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        let mut c = self.ctrl.lock().unwrap();
        let fut = next_gate(&mut c.sign_out_gate, Ok(()));
        Box::pin(fut)
    }

    fn sessions<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        Box::pin(ready(Ok(Vec::new())))
    }
}

impl CredentialVault for PendingVaultProxy {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        let keys = self.ctrl.lock().unwrap().vault.keys().cloned().collect();
        Box::pin(ready(Ok(keys)))
    }

    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        let mut c = self.ctrl.lock().unwrap();
        if let Some(gate) = c.vault_load_gate.take() {
            let fut = gate.into_future();
            return Box::pin(fut);
        }
        let res = c.vault.get(scope).cloned().ok_or(VaultError::NotFound);
        Box::pin(ready(res))
    }

    fn compare_and_swap<'a>(
        &'a mut self,
        expected: Option<u64>,
        next: AccountCredentials,
    ) -> VaultFuture<'a, ()> {
        let mut c = self.ctrl.lock().unwrap();
        let current = c.vault.get(&next.scope).map(|r| r.generation);
        let cas_res = if current == expected {
            c.vault.insert(next.scope.clone(), next);
            Ok(())
        } else {
            Err(VaultError::GenerationConflict { current })
        };
        if let Some(gate) = c.vault_cas_gate.take() {
            let fut = gate.into_future();
            return Box::pin(async move {
                fut.await?;
                cas_res
            });
        }
        Box::pin(ready(cas_res))
    }

    fn remove<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        _expected_generation: u64,
    ) -> VaultFuture<'a, ()> {
        let mut c = self.ctrl.lock().unwrap();
        c.vault.remove(scope);
        let fut = next_gate(&mut c.vault_remove_gate, Ok(()));
        Box::pin(fut)
    }
}

impl CatalogPort for PendingCatalogProxy {
    fn list_workspaces<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        let mut c = self.ctrl.lock().unwrap();
        let fut = next_gate(&mut c.list_ws_gate, Ok(Vec::new()));
        Box::pin(fut)
    }

    fn create_workspace<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        name: &'a str,
        _init_update_v1: Option<Vec<u8>>,
    ) -> RemoteFuture<'a, RemoteWorkspace> {
        let mut c = self.ctrl.lock().unwrap();
        c.create_calls += 1;
        let fut = next_gate(
            &mut c.create_ws_gate,
            Ok(RemoteWorkspace {
                id: "ws-async-cloud".into(),
                name: name.to_string(),
                read_only: false,
            }),
        );
        Box::pin(fut)
    }

    fn delete_workspace<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(ready(Ok(())))
    }

    fn account_profile<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountProfile> {
        Box::pin(ready(Err(RemoteError::Protocol("unused".into()))))
    }

    fn quota<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        Box::pin(ready(Ok(Quota {
            storage_used_bytes: 0,
            storage_limit_bytes: None,
        })))
    }
}

impl MobileCloudHost for PendingCloudHost {
    fn session_port(&mut self) -> Option<&mut dyn SessionPort> {
        Some(&mut self.session)
    }
    fn catalog_port(&mut self) -> Option<&mut dyn CatalogPort> {
        Some(&mut self.catalog)
    }
    fn session_and_vault(&mut self) -> Option<(&mut dyn SessionPort, &mut dyn CredentialVault)> {
        Some((&mut self.session, &mut self.vault))
    }
    fn on_enable_cloud_snapshot(&mut self, snapshot: &EnableCloudSnapshot) {
        self.ctrl
            .lock()
            .unwrap()
            .saved_snapshots
            .push(snapshot.clone());
    }
}

#[test]
fn mobile_shell_view_async_cloud_flow_survives_poll_pending_across_sign_in_enable_cloud_and_sign_out()
 {
    let preflight_gate = AsyncGate::new();
    let exchange_gate = AsyncGate::new();
    let vault_cas_gate = AsyncGate::new();
    let list_ws_gate = AsyncGate::new();
    let create_ws_gate = AsyncGate::new();
    let sign_out_gate = AsyncGate::new();
    let vault_remove_gate = AsyncGate::new();

    let ctrl = Arc::new(Mutex::new(PendingController {
        preflight_gate: Some(preflight_gate.clone()),
        exchange_gate: Some(exchange_gate.clone()),
        vault_cas_gate: Some(vault_cas_gate.clone()),
        list_ws_gate: Some(list_ws_gate.clone()),
        create_ws_gate: Some(create_ws_gate.clone()),
        sign_out_gate: Some(sign_out_gate.clone()),
        vault_remove_gate: Some(vault_remove_gate.clone()),
        ..Default::default()
    }));

    let mut initial_state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-28");
    initial_state.cloud.email_field.set("alice@example.com");
    initial_state.open_sign_in_sheet(None, None, None, 0.0);

    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let handle_cell: Rc<RefCell<Option<ui::WindowHandle<MobileShellView>>>> =
        Rc::new(RefCell::new(None));
    let handle_out = handle_cell.clone();
    let ctrl_host = ctrl.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).expect("fonts");
        let win = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(390.0), px(844.0)),
                    ))),
                    ..WindowOptions::default()
                },
                move |_, cx| {
                    cx.new(|cx| {
                        let mut view = MobileShellView::new(initial_state, cx);
                        view.set_cloud_host(Box::new(PendingCloudHost::new(ctrl_host)));
                        view
                    })
                },
            )
            .expect("open window");
        *handle_out.borrow_mut() = Some(win);
    });
    let view = handle_cell.borrow_mut().take().unwrap();
    let win = platform.windows().into_iter().next().unwrap();
    platform.advance_clock(Duration::from_millis(400));
    platform.run_until_parked();

    let click_el = |id: &str| {
        win.request_frame();
        let pt = app
            .update(|cx| {
                view.update(cx, |_, window, _| {
                    let el = window.frame_snapshot().elements.get(id).cloned().unwrap();
                    point(
                        px(el.bounds.x + el.bounds.width * 0.5),
                        px(el.bounds.y + el.bounds.height * 0.5),
                    )
                })
            })
            .unwrap();
        win.simulate_click(pt);
        platform.run_until_parked();
    };

    // 1. Click continue -> suspends in Poll::Pending; double click is ignored while in-flight.
    click_el("mobile.sheet.sign_in.continue_btn");
    click_el("mobile.sheet.sign_in.continue_btn");
    assert_eq!(ctrl.lock().unwrap().preflight_calls, 1);
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(v.state.cloud.cloud_request_in_flight);
        })
    })
    .unwrap();

    preflight_gate.resolve(Ok(LoginPreflight {
        attempt_id: "att-pending".into(),
        methods: vec![LoginMethod::VerificationCode],
    }));
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(!v.state.cloud.cloud_request_in_flight);
            assert!(matches!(
                v.state.cloud.sign_in_flow.as_ref().map(|f| f.step()),
                Some(SignInStep::EnteringCode { .. })
            ));
            v.state.cloud.code_field.set("482910");
        })
    })
    .unwrap();

    // 2. Submit verification code -> suspends across exchange + vault CAS Poll::Pending!
    click_el("mobile.sheet.sign_in.submit_btn");
    let scope = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice".into(),
    };
    exchange_gate.resolve(Ok(SessionGrant {
        scope: scope.clone(),
        session: SessionInfo {
            id: "sess-async".into(),
            device_name: Some("iOS".into()),
            expires_at_ms: None,
        },
        credentials: SessionCredentials::Tokens {
            access_token: "acc-async".into(),
            refresh_token: "ref-async".into(),
            access_expires_at_ms: Some(2_000_000_000_000),
        },
    }));
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(v.state.cloud.cloud_request_in_flight);
        })
    })
    .unwrap();

    vault_cas_gate.resolve(Ok(()));
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(!v.state.cloud.cloud_request_in_flight);
            assert_eq!(v.state.cloud.auth.access(&scope), AccountAccess::Active);
            assert_eq!(v.state.active_sheet, MobileSheet::None);
            v.state
                .start_enable_cloud_for_workspace("ws-mobile-rust", None, 1_000.0);
        })
    })
    .unwrap();
    platform.advance_clock(Duration::from_millis(400));
    platform.run_until_parked();

    // 3. Start EnableCloud -> suspends on prepare_create, persists snapshot BEFORE create_workspace!
    click_el("mobile.sheet.enable_cloud.start_btn");
    list_ws_gate.resolve(Ok(Vec::new()));
    platform.run_until_parked();
    assert_eq!(ctrl.lock().unwrap().saved_snapshots.len(), 1);
    assert_eq!(ctrl.lock().unwrap().create_calls, 1);
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(v.state.cloud.enable_cloud_snapshot.is_some());
            assert!(v.state.cloud.cloud_request_in_flight);
        })
    })
    .unwrap();

    create_ws_gate.resolve(Ok(RemoteWorkspace {
        id: "ws-async-cloud".into(),
        name: "AFFiNE Core".into(),
        read_only: false,
    }));
    platform.run_until_parked();
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(!v.state.cloud.cloud_request_in_flight);
            let ec = v.state.cloud.enable_cloud.as_ref().unwrap();
            assert_eq!(*ec.phase(), EnableCloudPhase::Copying);
            assert_eq!(ec.remote_workspace_id(), Some("ws-async-cloud"));
            v.state.close_sheet(1_500.0);
            let mut cloud_ws = WorkspaceData::empty(
                Scope::new("alice", "https://app.affine.pro", "ws-cloud-pending"),
                WorkspaceSummary {
                    id: "ws-cloud-pending".into(),
                    name: "Pending Ops".into(),
                    doc_count: 1,
                    is_cloud: true,
                },
                MobileLocale::En,
            );
            cloud_ws.sync_status = WorkspaceSyncStatus::Synced;
            v.state.workspace_store.push(cloud_ws);
            v.state.request_sign_out(&scope, 2, 2_000.0);
        })
    })
    .unwrap();
    platform.advance_clock(Duration::from_millis(400));
    platform.run_until_parked();

    // 4. Two-phase SavingLocalCopy sign-out across Poll::Pending keeps session Active until complete_local_copy_sign_out finishes!
    click_el("mobile.sheet.sign_out.save_local_btn");
    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(
                v.state
                    .workspace_store
                    .iter()
                    .any(|w| w.summary.id == "ws-cloud-pending-local" && !w.summary.is_cloud)
            );
        })
    })
    .unwrap();
    sign_out_gate.resolve(Ok(()));
    platform.run_until_parked();
    vault_remove_gate.resolve(Ok(()));
    platform.run_until_parked();

    app.update(|cx| {
        view.update(cx, |v, _, _| {
            assert!(!v.state.cloud.cloud_request_in_flight);
            assert_eq!(v.state.cloud.auth.access(&scope), AccountAccess::SignedOut);
            assert!(
                v.state
                    .workspace_store
                    .iter()
                    .any(|w| w.summary.id == "ws-cloud-pending-local" && !w.summary.is_cloud)
            );
            assert!(
                !v.state
                    .workspace_store
                    .iter()
                    .any(|w| w.summary.id == "ws-cloud-pending")
            );
            assert_eq!(v.state.active_sheet, MobileSheet::None);
        })
    })
    .unwrap();
}
