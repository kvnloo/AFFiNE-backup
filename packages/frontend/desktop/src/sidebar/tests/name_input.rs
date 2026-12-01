use super::*;

#[test]
fn sidebar_new_tag_selects_the_default_and_submits_it_on_enter_or_outside_press() {
    for submit_with_enter in [true, false] {
        let app = TestShell::new();
        app.open_tag_input();
        app.input(|handler| {
            assert_eq!(
                handler.text_for_range(0..7, &mut None).as_deref(),
                Some("New tag")
            );
            assert_eq!(handler.selected_text_range(false).unwrap().range, 0..7);
        });
        if submit_with_enter {
            app.key("enter");
        } else {
            app.window.simulate_click(point(px(1050.0), px(560.0)));
            app.frame();
        }
        assert!(!app.name_is_open());
        app.shell(|view, _, _| {
            assert!(
                view.state
                    .sidebar
                    .expanded_sections
                    .contains(&SidebarSection::Tags)
            );
        });
        let reopened = app.reopen();
        assert_eq!(
            reopened
                .store
                .views()
                .tags
                .iter()
                .filter(|tag| tag.definition.name == "New tag")
                .count(),
            1
        );
    }
}

#[test]
fn sidebar_escape_cancels_new_tag_and_outside_press_commits_changed_doc_name() {
    let app = TestShell::new();
    let (updated_at, tag_count) = app.shell(|view, _, _| {
        (
            view.state
                .store
                .get_doc("doc-arch")
                .unwrap()
                .meta
                .updated_at_ms,
            view.state.store.views().tags.len(),
        )
    });
    app.open_tag_input();
    app.key("escape");
    assert!(!app.name_is_open());
    app.right_click("desktop.sidebar.fav.doc-arch");
    app.click("desktop.sidebar.tree_menu.rename");
    app.window.simulate_click(point(px(1050.0), px(560.0)));
    app.frame();
    app.shell(|view, _, _| {
        assert_eq!(
            view.state
                .store
                .get_doc("doc-arch")
                .unwrap()
                .meta
                .updated_at_ms,
            updated_at
        );
    });
    app.right_click("desktop.sidebar.fav.doc-arch");
    app.click("desktop.sidebar.tree_menu.rename");
    app.key("a");
    app.window.simulate_click(point(px(1050.0), px(560.0)));
    app.frame();
    assert!(!app.name_is_open());

    let reopened = app.reopen();
    assert_eq!(reopened.store.views().tags.len(), tag_count);
    assert_eq!(reopened.store.get_doc("doc-arch").unwrap().meta.title, "a");
}

#[test]
fn sidebar_document_rename_with_trailing_space_does_not_write_on_enter() {
    assert_trailing_space_does_not_write(|app| app.key("enter"));
}

#[test]
fn sidebar_document_rename_with_trailing_space_does_not_write_on_outside_press() {
    assert_trailing_space_does_not_write(|app| {
        app.window.simulate_click(point(px(1050.0), px(560.0)));
        app.frame();
    });
}

fn assert_trailing_space_does_not_write(submit: impl FnOnce(&TestShell)) {
    let app = TestShell::new();
    let doc_state = || {
        app.shell(|view, _, _| {
            let meta = &view.state.store.get_doc("doc-arch").unwrap().meta;
            (
                meta.title.clone(),
                view.state.logical_clock_ms,
                meta.updated_at_ms,
            )
        })
    };
    let before = doc_state();
    assert_eq!(before.0.trim(), before.0);
    app.right_click("desktop.sidebar.fav.doc-arch");
    app.click("desktop.sidebar.tree_menu.rename");
    app.input(|handler| handler.replace_text_in_range(None, &format!("{} ", before.0)));
    submit(&app);
    assert!(!app.name_is_open());
    assert_eq!(doc_state(), before);
}
