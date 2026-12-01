use super::*;

impl Shell {
    fn open_mention_doc(&self) -> (String, String) {
        let doc = self.update(|view, cx| {
            let doc = view.state.store.create_doc(
                "Draft",
                affine_store::directory::DocMode::Page,
                None,
                20,
            );
            view.state
                .store
                .append_paragraph(&doc, "Excerpt", 21)
                .unwrap();
            let block = view.state.store.append_paragraph(&doc, "Body", 22).unwrap();
            view.state.open_doc_in_active_pane(&doc);
            view.attach_mention_members_port(Box::new(Members(self.foreground.clone())));
            cx.notify();
            (doc, block)
        });
        self._window.request_frame();
        self.platform.run_until_parked();
        doc
    }

    fn mention_editor(
        &self,
        f: impl FnOnce(
            &mut playground::PlaygroundView,
            &mut ui::Window,
            &mut Context<playground::PlaygroundView>,
        ),
    ) {
        self.app
            .update(|cx| {
                self.handle.update(cx, |shell, window, cx| {
                    let id = shell.state.split.active().id;
                    let editor = shell.editor_host().pane_entity(id).unwrap().clone();
                    editor.update(cx, |editor, cx| f(editor, window, cx));
                    shell.sync_inline_mentions(cx);
                })
            })
            .unwrap();
        self.platform.run_until_parked();
    }
}

#[test]
fn avatar_changes_preserve_queued_mentions_but_workspace_return_drops_old_receipts() {
    use blocksuite_editor::overlays::OverlayEvent;
    for switch_workspace in [false, true] {
        let shell = Shell::open(Server::default(), false);
        let (doc, block) = shell.open_mention_doc();
        let open = |editor: &mut playground::PlaygroundView,
                    window: &mut ui::Window,
                    cx: &mut Context<playground::PlaygroundView>| {
            assert_eq!(editor.active_page_id(), Some(doc.as_str()));
            editor.dispatch_overlay(
                OverlayEvent::OpenLinkedDocMenu {
                    block_id: block.clone(),
                    query: "Bert".into(),
                },
                window,
                cx,
            );
        };
        shell.mention_editor(open);
        assert!(
            shell
                .foreground
                .log
                .borrow()
                .iter()
                .any(|entry| entry == "members:0")
        );
        shell.foreground.held.set(true);
        for index in 0..2 {
            shell.mention_editor(|editor, window, cx| {
                if index != 0 {
                    open(editor, window, cx);
                }
                assert_eq!(
                    editor.mention_menu_request().map(|(query, _)| query),
                    Some("Bert")
                );
                editor.dispatch_overlay(OverlayEvent::LinkedDocSelect(0), window, cx);
                assert!(editor.mentioned_members().unwrap().contains("bert"));
            });
            assert_eq!(shell.foreground.mention_calls.get(), 1);
        }
        shell.update(|view, cx| {
            if switch_workspace {
                shell.bind(view, 1);
                view.sync_inline_mentions(cx);
                shell.bind(view, 0);
                view.sync_inline_mentions(cx);
            } else {
                view.state
                    .store
                    .set_workspace_avatar_key("updated-avatar")
                    .unwrap();
                view.sync_inline_mentions(cx);
            }
        });
        shell.foreground.release();
        shell.platform.run_until_parked();
        assert_eq!(
            shell.foreground.mention_calls.get(),
            if switch_workspace { 1 } else { 2 }
        );
        shell.update(|view, _| {
            let page = view
                .state
                .store
                .get_doc(&doc)
                .unwrap()
                .try_session()
                .unwrap();
            let (_, delta) = page.read_editable_text(&block).unwrap();
            let mut receipts = delta
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|span| {
                    span.pointer("/attributes/mention/notification")
                        .and_then(serde_json::Value::as_str)
                })
                .collect::<Vec<_>>();
            receipts.sort_unstable();
            if switch_workspace {
                assert!(receipts.is_empty());
            } else {
                assert_eq!(receipts, ["notice-1", "notice-2"]);
            }
        });
    }
}

#[test]
fn shell_splice_plain_cloud_edit_adds_no_shell_render_for_stable_mention_demand() {
    use playground::editor_session::{DocPoint, DocumentSelection};
    use ui::PlatformWindow;
    let shell = Shell::open(Server::default(), false);
    let (doc, block) = shell.open_mention_doc();
    shell.mention_editor(|editor, window, cx| {
        editor.select_document_range(
            DocumentSelection::caret(DocPoint::new(&block, 4)),
            window,
            cx,
        );
    });
    shell._window.request_frame();
    shell.platform.run_until_parked();
    let type_letter = |letter: &str| {
        let mut window = shell._window.clone();
        let mut handler = window.take_input_handler().unwrap();
        handler.replace_text_in_range(None, letter);
        window.set_input_handler(handler);
        shell.platform.run_until_parked();
        shell._window.request_frame();
        shell.platform.run_until_parked();
    };
    type_letter("a");
    let before = crate::workbench::shell_splice_tests::shell_render_count();
    type_letter("b");
    assert_eq!(
        crate::workbench::shell_splice_tests::shell_render_count(),
        before
    );
    shell.update(|view, _| {
        let page = view
            .state
            .store
            .get_doc(&doc)
            .unwrap()
            .try_session()
            .unwrap();
        assert_eq!(page.read_editable_text(&block).unwrap().0.plain, "Bodyab");
    });
}
