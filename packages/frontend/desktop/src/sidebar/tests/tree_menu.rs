use super::*;

#[test]
fn sidebar_tree_menus_match_navigation_panel_order() {
    use crate::{DesktopRoute, doc_store::WorkspaceKind};

    // Navigation panel sources: tree/node.tsx:342-390 and nodes/{folder/index.tsx:
    // 652-739, doc/operations.tsx:152-265, tag/operations.tsx:88-151,
    // collection/operations.tsx:113-199}.
    let cases: &[(_, &[&str])] = &[
        (
            TreeTarget::Folder("f-eng".into()),
            &[
                "rename",
                "create_subfolder",
                "add_docs",
                "add_others",
                "favorite",
                "delete_folder",
            ],
        ),
        (
            TreeTarget::Doc {
                id: "doc-sync".into(),
                folder_id: None,
                path: None,
            },
            &[
                "rename",
                "view_info",
                "add_linked_doc",
                "duplicate",
                "open_tab",
                "open_split",
                "favorite",
                "trash",
            ],
        ),
        (
            TreeTarget::Doc {
                id: "doc-sync".into(),
                folder_id: Some("f-desktop".into()),
                path: None,
            },
            &[
                "rename",
                "view_info",
                "add_linked_doc",
                "duplicate",
                "open_tab",
                "open_split",
                "favorite",
                "remove_from_folder",
                "trash",
            ],
        ),
        (
            TreeTarget::Group {
                route: DesktopRoute::Tag("rust".into()),
                in_favorites: false,
            },
            &["rename", "open_tab", "open_split", "favorite", "delete"],
        ),
        (
            TreeTarget::Group {
                route: DesktopRoute::Collection("col-rust-core".into()),
                in_favorites: false,
            },
            &[
                "rename",
                "open_split",
                "open_tab",
                "favorite",
                "add_docs",
                "edit_collection",
                "delete",
            ],
        ),
        (
            TreeTarget::FolderLink {
                link_id: "tag-link".into(),
                route: DesktopRoute::Tag("rust".into()),
            },
            &[
                "rename",
                "open_tab",
                "open_split",
                "favorite",
                "remove_from_folder",
                "delete",
            ],
        ),
        (
            TreeTarget::FolderLink {
                link_id: "collection-link".into(),
                route: DesktopRoute::Collection("col-rust-core".into()),
            },
            &[
                "rename",
                "open_split",
                "open_tab",
                "favorite",
                "add_docs",
                "edit_collection",
                "remove_from_folder",
                "delete",
            ],
        ),
    ];
    let app = TestShell::new();
    for kind in [WorkspaceKind::Local, WorkspaceKind::Cloud] {
        for readonly in [false, true] {
            for (target, expected) in cases {
                app.shell(|view, _, cx| {
                    let store = &mut view.state.store;
                    store.workspaces[store.active_workspace_idx].kind = kind;
                    store.set_workspace_frozen(
                        readonly.then(|| store.active_workspace().id.clone()),
                    );
                    assert_eq!(view.is_workspace_readonly(), readonly);
                    view.state.sidebar.popup = Some(Popup::Tree(TreeMenu::new(
                        target.clone(),
                        point(px(120.0), px(120.0)),
                        &view.state,
                    )));
                    cx.notify();
                });
                app.frame();
                app.shell(|_, window, _| {
                    let mut rows: Vec<_> = window
                        .frame_snapshot()
                        .elements
                        .values()
                        .filter_map(|row| {
                            let id = row.id.strip_prefix("desktop.sidebar.tree_menu.")?;
                            row.text.as_ref().map(|_| (id, row))
                        })
                        .collect();
                    rows.sort_by(|(_, a), (_, b)| a.bounds.y.total_cmp(&b.bounds.y));
                    let ids: Vec<_> = rows.iter().map(|(id, _)| *id).collect();
                    assert_eq!(ids, *expected, "{kind:?} readonly={readonly}, {target:?}");
                    for (id, row) in &rows {
                        let can_read = matches!(*id, "view_info" | "open_tab" | "open_split");
                        assert_eq!(row.interactive, !readonly || can_read, "{id}");
                    }
                    for (index, pair) in rows.windows(2).enumerate() {
                        let previous = pair[0].1.bounds;
                        let next = pair[1].1.bounds;
                        let gap = next.y - previous.y - previous.height;
                        assert_eq!(gap, if index + 2 == rows.len() { 9.0 } else { 0.0 });
                    }
                });
            }
        }
    }
}

#[test]
fn sidebar_document_trash_uses_the_navigation_panel_confirmation() {
    let app = TestShell::new();
    app.shell(|view, _, cx| {
        view.state.sidebar.popup = Some(Popup::Tree(TreeMenu::new(
            TreeTarget::Doc {
                id: "doc-sync".into(),
                folder_id: None,
                path: None,
            },
            point(px(120.0), px(120.0)),
            &view.state,
        )));
        cx.notify();
    });
    app.frame();
    app.click(TRASH);
    app.shell(|_, window, _| {
        let snapshot = window.frame_snapshot();
        for (id, text) in [
            ("title", "Move to trash"),
            ("confirm", "Delete"),
            ("cancel", "Cancel"),
        ] {
            let row = &snapshot.elements[&format!("desktop.header.trash.{id}")];
            assert_eq!(row.text.as_deref(), Some(text), "{id}");
        }
    });
    app.click("desktop.header.trash.cancel");
    app.click("desktop.topbar.more");
    app.click("desktop.header.menu.trash");
    app.shell(|_, window, _| {
        let title = &window.frame_snapshot().elements["desktop.header.trash.title"];
        assert_eq!(title.text.as_deref(), Some("Delete doc?"));
    });
}

#[test]
fn sidebar_folder_and_collection_add_buttons_and_linked_doc_setting() {
    let app = TestShell::new();
    let collection = app.shell(|view, _, _| view.state.store.collections[0].id.clone());
    app.hover(&format!("desktop.sidebar.col.{collection}"));
    app.click("desktop.sidebar.node.add");
    app.click("desktop.sidebar.collection_create.cancel");

    app.hover("desktop.sidebar.folder.f-eng");
    app.click("desktop.sidebar.node.add");
    app.shell(|view, _, cx| {
        let doc = view
            .state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("new folder document");
        assert!(
            view.state
                .store
                .docs_in_folder("f-eng")
                .iter()
                .any(|item| item.id == doc)
        );
        view.state.sidebar.set_show_linked_doc_in_sidebar(false);
        cx.notify();
    });
    app.frame();
    app.hover("desktop.sidebar.fav.doc-arch");
    app.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        assert!(elements.contains_key("desktop.sidebar.node.more"));
        assert!(!elements.contains_key("desktop.sidebar.node.add"));
    });
    app.click("desktop.sidebar.node.more");
    app.shell(|_, window, _| {
        assert!(
            window
                .frame_snapshot()
                .elements
                .contains_key(ADD_LINKED_DOC)
        );
    });
}

#[test]
fn sidebar_folder_links_have_tag_and_collection_add_buttons() {
    use affine_client::organize::LinkKind;

    for (kind, target) in [
        (LinkKind::Tag, "rust"),
        (LinkKind::Collection, "col-rust-core"),
    ] {
        let app = TestShell::new();
        let link_id = app.shell(|view, _, cx| {
            let store = &mut view.state.store;
            assert!(store.sync_folder_links(
                "f-eng",
                kind,
                &std::collections::BTreeSet::from([target.to_owned()]),
            ));
            let link = store
                .folder_rows
                .iter()
                .find(|row| {
                    row.parent_id.as_deref() == Some("f-eng")
                        && row.folder_type == kind.as_str()
                        && row.data == target
                })
                .expect("folder link");
            cx.notify();
            link.id.clone()
        });
        app.frame();
        app.hover(&format!("desktop.sidebar.fgroup.{link_id}"));
        app.click("desktop.sidebar.node.add");
        if kind == LinkKind::Collection {
            app.click("desktop.sidebar.collection_create.cancel");
        } else {
            app.shell(|view, _, _| {
                let doc = view
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .expect("new tagged document");
                assert_eq!(view.state.store.get_doc(doc).unwrap().meta.tags, [target]);
            });
        }
    }
}

#[test]
fn sidebar_delete_folder_emits_notification_card() {
    let app = TestShell::new();
    app.frame();
    let expected_name = app.shell(|view, _, _| {
        view.state
            .store
            .folder_rows
            .iter()
            .find(|row| row.folder_type == "folder" && row.id == "f-eng")
            .map(|row| row.data.clone())
            .expect("showcase folder f-eng")
    });
    app.hover("desktop.sidebar.folder.f-eng");
    app.click("desktop.sidebar.node.more");
    app.click("desktop.sidebar.tree_menu.delete_folder");
    app.shell(|view, _, cx| {
        assert!(
            !view
                .state
                .store
                .folder_rows
                .iter()
                .any(|row| row.id == "f-eng")
        );
        let entries = view.notification_state().entries(
            crate::motion::now_ms(cx),
            crate::motion::MotionPolicy::INSTANT,
        );
        assert_eq!(
            entries[0].notification.title.as_ref(),
            format!("Delete {expected_name}")
        );
        assert_eq!(
            entries[0].notification.message.as_deref(),
            Some("Delete the folder will not delete any docs, tags, or collections.")
        );
    });
}

#[test]
fn sidebar_folder_add_docs_and_add_others_pickers_reconcile_links() {
    use affine_client::organize::LinkKind;

    let app = TestShell::new();
    app.frame();

    // Open folder menu -> Add docs -> toggle draft without mutating store -> Cancel leaves store intact.
    let before_docs =
        app.shell(|view, _, _| view.state.store.folder_link_targets("f-eng", LinkKind::Doc));
    app.hover("desktop.sidebar.folder.f-eng");
    app.click("desktop.sidebar.node.more");
    app.click("desktop.sidebar.tree_menu.add_docs");
    app.shell(|view, window, cx| {
        assert!(view.has_blocking_modal());
        assert!(view.tab_input_needs_protection(cx));
        let snap = window.frame_snapshot();
        assert!(snap.elements.contains_key("desktop.sidebar.link_picker"));
        assert!(snap.elements["desktop.sidebar.link_picker.search"].focused);
        assert_eq!(
            snap.elements["desktop.sidebar.link_picker.count"]
                .text
                .as_deref(),
            Some(before_docs.len().to_string().as_str())
        );
    });
    app.click("desktop.sidebar.link_picker.clear");
    app.shell(|view, window, _| {
        assert_eq!(
            window.frame_snapshot().elements["desktop.sidebar.link_picker.count"]
                .text
                .as_deref(),
            Some("0")
        );
        assert_eq!(
            view.state.store.folder_link_targets("f-eng", LinkKind::Doc),
            before_docs
        );
    });
    app.click("desktop.sidebar.link_picker.cancel");
    app.shell(|view, _, _| {
        assert!(!view.has_blocking_modal());
        assert_eq!(
            view.state.store.folder_link_targets("f-eng", LinkKind::Doc),
            before_docs
        );
    });

    // Re-open Add docs, select a doc already linked in another folder (f-desktop), and Confirm:
    // the doc becomes linked in f-eng without losing its link in f-desktop.
    let f_desktop_before = app.shell(|view, _, _| {
        view.state
            .store
            .folder_link_targets("f-desktop", LinkKind::Doc)
    });
    let target_doc = f_desktop_before
        .iter()
        .find(|id| !before_docs.contains(*id))
        .cloned()
        .expect("doc in f-desktop not in f-eng");
    app.hover("desktop.sidebar.folder.f-eng");
    app.click("desktop.sidebar.node.more");
    app.click("desktop.sidebar.tree_menu.add_docs");
    let target_item_id = app.shell(|view, window, _| {
        let title = view
            .state
            .store
            .get_doc(&target_doc)
            .expect("target doc")
            .meta
            .title
            .clone();
        window
            .frame_snapshot()
            .elements
            .values()
            .find(|el| {
                el.id.starts_with("desktop.sidebar.link_picker.item.")
                    && el.text.as_deref() == Some(title.as_str())
            })
            .map(|el| el.id.clone())
            .expect("picker row for target doc")
    });
    app.click(&target_item_id);
    app.click("desktop.sidebar.link_picker.confirm");
    app.shell(|view, _, _| {
        assert!(!view.has_blocking_modal());
        assert!(
            view.state
                .store
                .folder_link_targets("f-eng", LinkKind::Doc)
                .contains(&target_doc)
        );
        assert_eq!(
            view.state
                .store
                .folder_link_targets("f-desktop", LinkKind::Doc),
            f_desktop_before
        );
    });

    // Open Add others submenu -> Add tags / Add collections -> Confirm reconciles links.
    for (menu_item, kind) in [
        ("desktop.sidebar.tree_menu.add_tags", LinkKind::Tag),
        (
            "desktop.sidebar.tree_menu.add_collections",
            LinkKind::Collection,
        ),
    ] {
        app.hover("desktop.sidebar.folder.f-eng");
        app.click("desktop.sidebar.node.more");
        app.click("desktop.sidebar.tree_menu.add_others");
        app.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.sidebar.tree_menu.add_others_menu"));
            assert!(elements.contains_key("desktop.sidebar.tree_menu.add_tags"));
            assert!(elements.contains_key("desktop.sidebar.tree_menu.add_collections"));
        });
        app.click(menu_item);
        app.click("desktop.sidebar.link_picker.item.0");
        app.click("desktop.sidebar.link_picker.confirm");
        app.shell(|view, _, _| {
            assert!(
                !view
                    .state
                    .store
                    .folder_link_targets("f-eng", kind)
                    .is_empty(),
                "{kind:?} link should be added on confirm"
            );
        });
    }

    // Lifecycle guard: deleting the target folder while the picker is open closes the modal.
    app.hover("desktop.sidebar.folder.f-eng");
    app.click("desktop.sidebar.node.more");
    app.click("desktop.sidebar.tree_menu.add_docs");
    app.shell(|view, _, cx| {
        assert!(view.state.sidebar.has_link_picker_modal());
        view.state.store.delete_folder_subtree("f-eng");
        cx.notify();
    });
    app.frame();
    app.frame();
    app.shell(|view, _, _| {
        assert!(!view.state.sidebar.has_link_picker_modal());
    });
}

#[test]
fn collection_creation_expands_only_the_source_row() {
    use std::collections::BTreeSet;

    use affine_client::organize::LinkKind;
    use affine_store::workspace_db::{FavoriteKind, FavoriteRef};

    use crate::sidebar_tree::{FavoriteExpansion, TreeGroup};

    #[derive(Clone, Copy, Debug)]
    enum Source {
        Favorite,
        Collection,
        FolderLink,
    }

    const COLLECTION: &str = "col-rust-core";
    let group = TreeGroup::Collection(COLLECTION.into());
    let favorite = FavoriteRef::new(FavoriteKind::Collection, COLLECTION);
    let favorite_group = FavoriteExpansion::Group(favorite.clone());

    for source in [Source::Favorite, Source::Collection, Source::FolderLink] {
        for (from_menu, was_expanded) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let app = TestShell::new();
            let case = format!("{source:?} menu={from_menu} other expanded={was_expanded}");
            let (row, mut groups, mut favorites) = app.shell(|view, _, cx| {
                let state = &mut view.state;
                assert!(state.store.toggle_favorite_target(&favorite));
                state.sidebar.expanded_sections = [
                    SidebarSection::Favorites,
                    SidebarSection::Folders,
                    SidebarSection::Collections,
                ]
                .into();
                if was_expanded {
                    if !matches!(source, Source::Collection) {
                        state.sidebar.expanded_groups.insert(group.clone());
                    }
                    if !matches!(source, Source::Favorite) {
                        state
                            .sidebar
                            .expanded_favorites
                            .insert(favorite_group.clone());
                    }
                }
                let row = match source {
                    Source::Favorite => format!("desktop.sidebar.fav_group.{COLLECTION}"),
                    Source::Collection => format!("desktop.sidebar.col.{COLLECTION}"),
                    Source::FolderLink => {
                        assert!(state.store.sync_folder_links(
                            "f-eng",
                            LinkKind::Collection,
                            &BTreeSet::from([COLLECTION.to_owned()]),
                        ));
                        let link = state
                            .store
                            .folder_rows
                            .iter()
                            .find(|row| {
                                row.parent_id.as_deref() == Some("f-eng")
                                    && row.folder_type == LinkKind::Collection.as_str()
                                    && row.data == COLLECTION
                            })
                            .expect("folder link");
                        format!("desktop.sidebar.fgroup.{}", link.id)
                    }
                };
                cx.notify();
                (
                    row,
                    state.sidebar.expanded_groups.clone(),
                    state.sidebar.expanded_favorites.clone(),
                )
            });
            match source {
                Source::Favorite => {
                    favorites.insert(favorite_group.clone());
                }
                Source::Collection => {
                    groups.insert(group.clone());
                }
                Source::FolderLink => {}
            }
            app.frame();
            app.hover(&row);
            if from_menu {
                app.click("desktop.sidebar.node.more");
                app.click("desktop.sidebar.tree_menu.add_docs");
            } else {
                app.click("desktop.sidebar.node.add");
            }
            app.click("desktop.sidebar.collection_create.confirm");
            app.shell(|view, _, _| {
                let doc = view
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .expect("new document");
                assert!(
                    view.state
                        .store
                        .collection_record(COLLECTION)
                        .unwrap()
                        .allow_list
                        .iter()
                        .any(|id| id == doc),
                    "{case}"
                );
                assert_eq!(view.state.sidebar.expanded_groups, groups, "{case}");
                assert_eq!(view.state.sidebar.expanded_favorites, favorites, "{case}");
            });
        }
    }
}

#[test]
fn collection_hover_add_uses_localized_text_and_respects_read_only() {
    const ROW: &str = "desktop.sidebar.col.col-rust-core";
    const ADD: &str = "desktop.sidebar.node.add";

    for readonly in [false, true] {
        let app = TestShell::new();
        app.shell(|view, _, cx| {
            view.state.display_language = "ja".into();
            let store = &mut view.state.store;
            store.set_workspace_frozen(readonly.then(|| store.active_workspace().id.clone()));
            assert_eq!(view.is_workspace_readonly(), readonly);
            cx.notify();
        });
        app.frame();
        app.shell(|_, window, _| assert!(!window.frame_snapshot().elements.contains_key(ADD)));
        app.hover(ROW);
        app.shell(|_, window, _| {
            let rows = &window.frame_snapshot().elements;
            let add = &rows[ADD];
            let more = &rows["desktop.sidebar.node.more"];
            assert_eq!(add.text.as_deref(), Some("新規ドキュメント"));
            assert_eq!(add.bounds.width, more.bounds.width);
            assert_eq!(add.bounds.height, more.bounds.height);
            assert_eq!(add.interactive, !readonly);
            assert!(more.interactive);
        });
        app.hover(ADD);
        app.platform
            .advance_clock(std::time::Duration::from_millis(600));
        app.frame();
        app.shell(|_, window, _| {
            let rows = &window.frame_snapshot().elements;
            let tooltip = rows.get("desktop.sidebar.node.add.tooltip");
            if readonly {
                assert!(tooltip.is_none());
            } else {
                let tooltip = tooltip.expect("collection add tooltip");
                assert_eq!(tooltip.text.as_deref(), Some("新規ドキュメント"));
                let add = rows[ADD].bounds;
                assert_eq!(tooltip.bounds.y + tooltip.bounds.height, add.y - 5.0);
            }
        });
        if readonly {
            app.click(ADD);
            app.shell(|view, _, _| assert!(view.state.sidebar.confirm_modal().is_none()));
        }
    }
}

#[test]
fn collection_add_tooltip_resets_on_row_change_dialog_and_read_only() {
    use std::time::Duration;

    const ADD: &str = "desktop.sidebar.node.add";
    const TIP: &str = "desktop.sidebar.node.add.tooltip";
    let app = TestShell::new();
    app.shell(|view, _, cx| {
        view.state.sidebar.expanded_sections = [SidebarSection::Collections].into();
        cx.notify();
    });
    app.frame();
    let hover_add = |collection: &str| {
        app.hover(&format!("desktop.sidebar.col.{collection}"));
        app.hover(ADD);
    };
    let advance = |ms| {
        app.platform.advance_clock(Duration::from_millis(ms));
        app.frame();
    };
    let tip_visible =
        || app.shell(|_, window, _| window.frame_snapshot().elements.contains_key(TIP));

    hover_add("col-rust-core");
    advance(499);
    assert!(!tip_visible(), "first row waits 500 ms");
    hover_add("col-whiteboards");
    advance(499);
    assert!(!tip_visible(), "second row starts its own delay");
    advance(1);
    assert!(tip_visible(), "second row reaches 500 ms");

    app.click(ADD);
    assert!(
        !tip_visible(),
        "confirmation hides the tooltip in its first frame"
    );
    app.click("desktop.sidebar.collection_create.cancel");
    hover_add("col-whiteboards");
    advance(499);
    assert!(!tip_visible(), "cancelling confirmation restarts the delay");
    advance(1);
    assert!(tip_visible());

    app.shell(|view, _, cx| {
        let store = &mut view.state.store;
        store.set_workspace_frozen(Some(store.active_workspace().id.clone()));
        cx.notify();
    });
    app.frame();
    assert!(
        !tip_visible(),
        "switching to read-only hides the active tooltip"
    );
}
