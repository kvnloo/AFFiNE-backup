//! Native links share the desktop workbench and the cloud restore lifecycle.
#![cfg(not(target_family = "wasm"))]

use std::{rc::Rc, time::Duration};

use affine_client::{
    auth::{AccountAccess, StoredCredential},
    host::PlatformKind,
};
use blocksuite_playground_doc::{
    client_id_from_seed,
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};

use super::{
    WorkspaceLinkDestination, WorkspaceLinkRoute,
    account_ops::tests::{Fake, Harness, cookie_record, scope},
    last_workspace_tests::{
        add_replica_page, bound, other_route, release_catalog, release_open, tick_cloud, workspace,
    },
};
use crate::{DesktopRoute, DesktopShellView};

const OTHER_USER: &str = "zoe";

fn native_link_start(hold_catalog: bool, hold_open: bool) -> Harness {
    let fake = Rc::new(Fake::default());
    let mut record = cookie_record("lin", false);
    record.credential = StoredCredential::Tokens {
        access_token: "access".into(),
        refresh_token: "refresh".into(),
        access_expires_at_ms: None,
    };
    let mut second = cookie_record(OTHER_USER, false);
    second.credential = record.credential.clone();
    *fake.credentials.borrow_mut() = Some(record);
    *fake.second.borrow_mut() = Some(second);
    *fake.catalog.borrow_mut() = vec![workspace("ws-1")];
    fake.catalog_held.borrow_mut().0 = hold_catalog;
    fake.open_held.borrow_mut().0 = hold_open;
    Harness::with_cloud(PlatformKind::Desktop, fake, |cloud| cloud)
}

fn select_other_account(view: &mut DesktopShellView) {
    let mut other = scope();
    other.user_id = OTHER_USER.into();
    assert_eq!(view.cloud.access(&other), AccountAccess::Active);
    view.cloud.active_scope = Some(other);
}

fn submit_native_link(harness: &Harness, server: &str, workspace: &str, route: DesktopRoute) {
    harness.shell(|view, cx| {
        view.open_desktop_workspace_link(
            workspace,
            Some(affine_store::CanonicalOrigin::parse(server).unwrap()),
            WorkspaceLinkRoute {
                destination: WorkspaceLinkDestination::Workbench(route),
                new_tab: true,
                mode: None,
                block_ids: Vec::new(),
                element_ids: Vec::new(),
            },
            cx,
        );
    });
    harness.platform.run_until_parked();
}

#[test]
fn a_native_link_uses_the_primary_mode_and_prefers_elements_in_edgeless() {
    use std::collections::BTreeSet;

    use crate::{DesktopAppState, DocViewMode, editor_host::tests::open_test_shell};
    use ui_tokens::ThemeMode;

    for (mode, expected) in [
        (None, DocViewMode::Edgeless),
        (Some(DocViewMode::Page), DocViewMode::Page),
    ] {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-09");
        let (platform, app, shell, window) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            shell
                .update(cx, |view, _, cx| {
                    let workspace = view.state.store.active_workspace().id.clone();
                    assert!(view.open_desktop_workspace_link(
                        &workspace,
                        None,
                        WorkspaceLinkRoute {
                            destination: WorkspaceLinkDestination::Workbench(DesktopRoute::Doc(
                                "doc-board".into()
                            )),
                            new_tab: true,
                            mode,
                            block_ids: vec!["note-board".into()],
                            element_ids: vec!["shape-sidebar".into()],
                        },
                        cx,
                    ));
                })
                .unwrap();
        });
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            shell
                .update(cx, |view, _, cx| {
                    let pane = view.state.split.active();
                    assert_eq!(pane.active_mode(), expected);
                    let editor = view.editor_host().pane_entity(pane.id).unwrap();
                    let selected = if expected == DocViewMode::Edgeless {
                        BTreeSet::from(["shape-sidebar".to_owned()])
                    } else {
                        BTreeSet::new()
                    };
                    assert_eq!(editor.read(cx).edgeless_selection(), &selected);
                })
                .unwrap();
        });
    }
}

#[test]
fn a_native_link_waits_for_the_signed_in_servers_catalog_and_opens_a_late_doc_once() {
    for hold_catalog in [false, true] {
        let harness = native_link_start(hold_catalog, false);
        let origin = scope().origin;
        let doc = DesktopRoute::Doc("doc-later".into());
        submit_native_link(&harness, origin.as_str(), "ws-1", doc.clone());
        if hold_catalog {
            assert!(harness.fake.opened.borrow().is_empty());
            release_catalog(&harness);
        }
        assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
        let original_tabs = harness.shell(|view, cx| {
            assert!(view.cloud.pending_link_route.is_some());
            view.start_web_cloud_clock(|| 0, cx);
            add_replica_page(view, "doc-later");
            view.state.split.active().tabs.len()
        });
        tick_cloud(&harness);
        tick_cloud(&harness);
        harness.shell(|view, _| {
            let pane = view.state.split.active();
            assert_eq!(*pane.active_route(), doc);
            assert!(view.state.store.get_doc("doc-later").is_some());
            assert_eq!(pane.tabs.len(), original_tabs + 1);
            assert!(view.cloud.pending_link_route.is_none());
        });
        assert_eq!(*harness.fake.opened.borrow(), ["ws-1"]);
    }
}

fn deliver_linked_page_body(view: &DesktopShellView, id: &str) {
    let mut page = PageDocSession::new(id, client_id_from_seed(83)).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Replica document".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        2,
    )
    .unwrap();
    page.add_block(
        "target",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "The body arrived after the catalog.".into(),
        },
        Some("note"),
        None,
        3,
    )
    .unwrap();
    view.cloud
        .binding
        .as_ref()
        .unwrap()
        .session
        .lock()
        .unwrap()
        .register_loaded_doc(id, page);
}

#[test]
fn a_native_selection_link_hydrates_the_doc_before_opening_once_unless_cancelled() {
    const DOC: &str = "doc-later";

    for scenario in ["success", "navigation", "timeout", "account"] {
        let harness = native_link_start(false, false);
        harness.shell(|view, cx| {
            assert!(view.open_desktop_workspace_link(
                "ws-1",
                Some(scope().origin),
                WorkspaceLinkRoute {
                    destination: WorkspaceLinkDestination::Workbench(DesktopRoute::Doc(DOC.into())),
                    new_tab: true,
                    mode: None,
                    block_ids: vec!["target".into()],
                    element_ids: Vec::new(),
                },
                cx,
            ));
        });
        harness.platform.run_until_parked();
        assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
        let original_tabs = harness.shell(|view, cx| {
            view.start_web_cloud_clock(|| 0, cx);
            add_replica_page(view, DOC);
            view.state.split.active().tabs.len()
        });
        tick_cloud(&harness);
        let shown = harness.shell(|view, _| {
            assert!(
                !view.state.store.get_doc(DOC).unwrap().is_hydrated(),
                "{scenario}"
            );
            assert!(view.cloud.pending_link_route.is_some(), "{scenario}");
            assert_eq!(
                view.state.split.active().active_route(),
                &DesktopRoute::AllDocs
            );
            assert_eq!(view.state.split.active().tabs.len(), original_tabs);
            if scenario == "navigation" {
                view.state.navigate_active_pane(other_route(view));
            } else if scenario == "account" {
                select_other_account(view);
            }
            view.state.split.active().active_route().clone()
        });
        if scenario == "timeout" {
            harness.platform.advance_clock(Duration::from_secs(30));
        }
        harness.shell(|view, _| deliver_linked_page_body(view, DOC));
        tick_cloud(&harness);
        tick_cloud(&harness);
        let window = harness.platform.windows().into_iter().next().unwrap();
        window.request_frame();
        harness.platform.run_until_parked();
        harness.shell(|view, cx| {
            let pane = view.state.split.active();
            assert!(view.cloud.pending_link_route.is_none(), "{scenario}");
            if scenario == "success" {
                assert_eq!(pane.active_route().doc_id(), Some(DOC));
                assert_eq!(pane.tabs.len(), original_tabs + 1);
                assert!(view.state.store.get_doc(DOC).unwrap().is_hydrated());
                let editor = view.editor_host().pane_entity(pane.id).unwrap();
                assert_eq!(editor.read(cx).block_selection(), ["target"]);
            } else {
                assert_eq!(pane.active_route(), &shown, "{scenario}");
                assert_eq!(pane.tabs.len(), original_tabs, "{scenario}");
                assert!(
                    !view.state.store.get_doc(DOC).unwrap().is_hydrated(),
                    "{scenario}"
                );
            }
        });
        assert_eq!(*harness.fake.opened.borrow(), ["ws-1"]);
    }
}

#[test]
fn a_native_link_drops_an_unlisted_workspace_or_a_late_open_after_navigation_or_account_change() {
    for scenario in [
        "missing",
        "wrong server",
        "navigation",
        "account",
        "new sign-in",
    ] {
        let during_open = matches!(scenario, "account" | "new sign-in");
        let harness = native_link_start(!during_open, during_open);
        let origin = scope().origin;
        let server = if scenario == "wrong server" {
            "https://other.example"
        } else {
            origin.as_str()
        };
        let id = if scenario == "missing" {
            "not-listed"
        } else {
            "ws-1"
        };
        submit_native_link(&harness, server, id, DesktopRoute::Trash);
        let shown = harness.shell(|view, cx| {
            if scenario == "navigation" {
                view.state.navigate_active_pane(other_route(view));
            } else if scenario == "account" {
                select_other_account(view);
            } else if scenario == "new sign-in" {
                view.note_sign_in(&scope());
            }
            cx.notify();
            view.state.split.active().active_route().clone()
        });
        if during_open {
            release_open(&harness);
        } else {
            release_catalog(&harness);
            assert!(harness.fake.opened.borrow().is_empty(), "{scenario}");
        }
        assert_eq!(bound(&harness), None, "{scenario}");
        harness.shell(|view, _| {
            assert_eq!(
                *view.state.split.active().active_route(),
                shown,
                "{scenario}"
            );
            assert!(view.cloud.restore.is_none(), "{scenario}");
            assert!(view.cloud.pending_link_route.is_none(), "{scenario}");
        });
    }
}
