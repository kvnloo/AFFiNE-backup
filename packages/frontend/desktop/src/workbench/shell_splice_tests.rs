use std::cell::Cell;

use playground::editor_session::{DocPoint, DocumentSelection};
use ui::{KeyDownEvent, Keystroke, PlatformInput, PlatformWindow};

use super::sidebar_retention_tests::{Harness, assert_pixels_eq, seed_multi_heading_state};
use crate::DocViewMode;

thread_local! {
    static RENDERS: Cell<usize> = const { Cell::new(0) };
}

pub(super) fn record_render() {
    RENDERS.set(RENDERS.get() + 1);
}

pub(crate) fn shell_render_count() -> usize {
    RENDERS.get()
}

fn type_key(harness: &Harness, character: &str) {
    let input = (character.chars().count() == 1).then_some(character);
    let dispatched = harness
        .window
        .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke {
                key: character.into(),
                key_char: input.map(str::to_owned),
                ..Default::default()
            },
            is_held: false,
            prefer_character_input: false,
        }));
    if dispatched.propagate
        && let Some(input) = input
    {
        let mut window = harness.window.clone();
        let mut handler = window.take_input_handler().expect("editor text input");
        handler.replace_text_in_range(None, input);
        window.set_input_handler(handler);
    }
    harness.frame();
}

#[test]
fn shell_splice_rebuilds_the_editor_for_scroll_pan_zoom_hover_and_body_text() {
    let (state, doc_id, _, _) = seed_multi_heading_state();
    let body = "ret-body-0-1";
    let h = Harness::new(true, state);
    let center = h.editor_center();
    h.hover(center);
    h.settle();
    let start = RENDERS.get();
    let scroll = |h: &Harness| {
        h.shell(|shell, _, cx| {
            let editor = shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap();
            editor.read(cx).scroll_offset()
        })
    };
    let before = scroll(&h);
    h.wheel(center, 0.0, -48.0, false);
    assert_ne!(scroll(&h), before, "Page scroll offset");
    let scroll_renders = RENDERS.get() - start;

    h.hover(h.bounds("page.block.ret-body-0-1").center());
    h.settle();
    let first_handle = h.bounds("overlay.drag_handle");
    let start = RENDERS.get();
    h.hover(h.bounds("page.block.ret-body-0-2").center());
    let hover_renders = RENDERS.get() - start;
    assert_ne!(h.bounds("overlay.drag_handle"), first_handle, "hover grip");

    select(&h, body);
    type_key(&h, "z");
    let before = h.block_text(&doc_id, body);
    let start = RENDERS.get();
    type_key(&h, "a");
    assert_eq!(
        h.block_text(&doc_id, body),
        format!("za{}", before.strip_prefix('z').unwrap())
    );
    let typing_renders = RENDERS.get() - start;

    h.shell(|shell, _, cx| {
        shell
            .state
            .split
            .active_mut()
            .set_mode(DocViewMode::Edgeless);
        cx.notify();
    });
    h.settle();
    let center = h.editor_center();
    h.hover(center);
    h.settle();
    let before = h.edgeless_viewport_bounds().unwrap();
    let start = RENDERS.get();
    h.wheel(center, 12.0, 16.0, false);
    let panned = h.edgeless_viewport_bounds().unwrap();
    assert_ne!(panned[..2], before[..2], "Edgeless pan");
    let pan_renders = RENDERS.get() - start;
    let start = RENDERS.get();
    h.wheel(center, 0.0, 8.0, true);
    let zoomed = h.edgeless_viewport_bounds().unwrap();
    assert_ne!(zoomed[2..], panned[2..], "Edgeless zoom");
    let zoom_renders = RENDERS.get() - start;
    assert_eq!(
        [
            scroll_renders,
            hover_renders,
            typing_renders,
            pan_renders,
            zoom_renders
        ],
        [0; 5],
        "shell renders for scroll, hover, body text, pan, and zoom",
    );
}

fn edit(
    h: &Harness,
    f: impl FnOnce(
        &mut playground::PlaygroundView,
        &mut ui::Window,
        &mut ui::Context<playground::PlaygroundView>,
    ),
) {
    h.shell(|shell, window, cx| {
        let editor = shell
            .editor_host()
            .pane_entity(shell.state.split.active().id)
            .unwrap();
        editor.update(cx, |editor, cx| f(editor, window, cx));
    });
}

fn select(h: &Harness, block: &str) {
    edit(h, |editor, window, cx| {
        editor.select_document_range(
            DocumentSelection::caret(DocPoint::new(block, 0)),
            window,
            cx,
        );
    });
    h.settle();
}

fn render_script(retain: bool) -> Vec<(&'static str, String, Vec<u8>)> {
    use affine_store::workspace_db::{DocCustomPropertyInfoRow, WorkspaceDbTableName};

    let (mut state, doc, _, heading) = seed_multi_heading_state();
    let property = "splice-label";
    state
        .store
        .directory
        .db_mut()
        .upsert_db_row(
            WorkspaceDbTableName::DocCustomPropertyInfo,
            &DocCustomPropertyInfoRow {
                id: property.into(),
                name: Some("Splice label".into()),
                property_type: "text".into(),
                show: None,
                index: Some("a9".into()),
                icon: None,
                additional_data: None,
                is_deleted: Some(false),
            },
        )
        .unwrap();
    let h = Harness::new(retain, state);
    h.shell(|_, window, _| window.set_view_retention(retain));
    h.settle();
    let mut frames = Vec::new();
    let mut frame = |name| {
        let start = RENDERS.get();
        if !retain {
            h.shell(|_, _, cx| cx.notify());
        }
        h.frame();
        if !retain {
            assert!(RENDERS.get() > start, "unretained shell at {name}");
        }
        let (snapshot, rgba) = h.capture();
        frames.push((name, snapshot, rgba));
    };
    frame("initial");

    let center = h.editor_center();
    h.hover(center);
    h.wheel(center, 0.0, -48.0, false);
    frame("page scroll");

    select(&h, "ret-body-0-1");
    type_key(&h, "a");
    frame("body edit");

    select(&h, &heading);
    let before = h.block_text(&doc, &heading);
    let start = RENDERS.get();
    type_key(&h, "b");
    assert_ne!(h.block_text(&doc, &heading), before);
    assert!(RENDERS.get() > start, "heading edit updates the shell");
    frame("heading edit");

    let (root_id, title) = h.shell(|shell, _, _| {
        let entry = shell.state.store.get_doc(&doc).unwrap();
        (
            entry.snapshot.root.as_ref().unwrap().id.clone(),
            entry.meta.title.clone(),
        )
    });
    select(&h, &root_id);
    let start = RENDERS.get();
    type_key(&h, "a");
    h.shell(|shell, _, _| {
        assert_ne!(shell.state.store.get_doc(&doc).unwrap().meta.title, title);
    });
    assert!(RENDERS.get() > start, "title edit updates the shell");
    frame("title edit");

    h.shell(|shell, _, cx| {
        assert!(
            shell
                .state
                .store
                .set_custom_property_value(&doc, property, "Updated value")
        );
        cx.notify();
    });
    frame("custom property");

    h.shell(|shell, _, cx| {
        let pane = shell.state.split.active();
        assert!(shell.toggle_pane_lock(pane.id, pane.active_tab().id, &doc));
        shell.state.set_full_width_layout(true);
        cx.notify();
    });
    frame("lock and full width");
    h.shell(|shell, _, cx| {
        let editor = shell
            .editor_host()
            .pane_entity(shell.state.split.active().id)
            .unwrap();
        assert!(editor.read(cx).page_readonly());
        assert!(editor.read(cx).is_current_page_full_width());
    });

    h.shell(|shell, _, cx| {
        shell.state.sidebar.set_width(300.0);
        cx.notify();
    });
    h.window
        .clone()
        .resize(ui::size(ui::px(1400.0), ui::px(850.0)));
    frame("window and sidebar resize");
    let pane = h.bounds("desktop.pane.0");
    h.shell(|shell, window, cx| {
        let editor = shell
            .editor_host()
            .pane_entity(shell.state.split.active().id)
            .unwrap();
        let (origin, size) = editor.read(cx).canvas_rect(window);
        assert_eq!(origin.x, pane.origin.x);
        assert_eq!(size.width, pane.size.width);
        assert_eq!(origin.y + size.height, pane.bottom());
    });

    h.shell(|shell, window, cx| {
        shell.open_settings(window, cx);
    });
    frame("settings modal shades editor");
    h.shell(|shell, _, cx| {
        shell.state.modal = None;
        cx.notify();
    });
    frame("settings closed");

    h.shell(|shell, _, cx| {
        let pane = shell.state.split.active();
        assert!(!shell.toggle_pane_lock(pane.id, pane.active_tab().id, &doc));
        shell
            .state
            .open_doc_in_split_with_mode(doc.clone(), DocViewMode::Page);
        cx.notify();
    });
    frame("split open");
    select(&h, "ret-body-0-1");
    type_key(&h, "c");
    h.shell(|shell, _, cx| {
        let editors = shell
            .state
            .split
            .panes
            .iter()
            .map(|pane| shell.editor_host().pane_entity(pane.id).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(editors.len(), 2);
        assert_eq!(
            editors[0].read(cx).page_snapshot(),
            editors[1].read(cx).page_snapshot()
        );
    });
    frame("same document sync");

    h.shell(|shell, _, cx| {
        shell.state.open_doc_in_active_pane("doc-board");
        shell
            .state
            .split
            .active_mut()
            .set_mode(DocViewMode::Edgeless);
        cx.notify();
    });
    frame("switch to Edgeless");
    edit(&h, |editor, _, cx| {
        crate::editor_host::tests::add_presentation_frames(editor, cx)
    });
    h.settle();
    let center = h.editor_center();
    h.wheel(center, 12.0, 16.0, false);
    frame("Edgeless pan");
    h.wheel(center, 0.0, 8.0, true);
    frame("Edgeless zoom");

    // Match the viewport so this presentation draws glyphs at unit scale.
    edit(&h, |editor, _, cx| {
        editor.edit_document(cx, |doc| {
            doc.workspace
                .page_mut("doc-board")
                .unwrap()
                .set_block_xywh("frame-intro", [0.0, 0.0, 1400.0, 850.0], 5_001)
                .unwrap();
        });
    });
    h.settle();
    h.window
        .simulate_click(h.bounds("chrome.edgeless_toolbar.present").center());
    h.settle();
    frame("presentation stage");
    h.shell(|shell, window, cx| {
        let editor = shell
            .editor_host()
            .pane_entity(shell.state.split.active().id)
            .unwrap();
        assert_eq!(editor.read(cx).edgeless_camera().zoom, 1.0);
        assert!(
            !window
                .frame_snapshot()
                .elements
                .contains_key("desktop.sidebar")
        );
    });
    type_key(&h, "escape");
    frame("leave presentation");
    h.shell(|_, window, _| {
        assert!(
            window
                .frame_snapshot()
                .elements
                .contains_key("desktop.sidebar")
        );
    });

    use blocksuite_editor::edgeless::{EdgelessElementAction, ElementSubMenu};
    edit(&h, |editor, _, cx| {
        editor.edgeless_set_selection(["shape-overview".into()], cx);
        editor.apply_edgeless_element_action(
            EdgelessElementAction::ToggleSubMenu(ElementSubMenu::More),
            cx,
        );
    });
    h.settle();
    h.window.simulate_click(
        h.bounds("chrome.edgeless_element_toolbar.more.copy_as_image")
            .center(),
    );
    h.settle();
    frame("return from capture");
    let clipboard = h.shell(|_, _, cx| cx.read_from_clipboard().expect("capture clipboard"));
    let [ui::ClipboardEntry::Image(img)] = clipboard.entries.as_slice() else {
        panic!("expected an image");
    };
    let rgba = image::load_from_memory(&img.bytes).unwrap().into_rgba8();

    h.shell(|shell, _, cx| {
        shell.state.split.active_mut().set_mode(DocViewMode::Page);
        cx.notify();
    });
    frame("return to Page");
    h.shell(|shell, _, cx| {
        shell.show_split_folder_warning(cx);
    });
    frame("notification card");
    frames.push((
        "clipboard image",
        format!("{:?}", rgba.dimensions()),
        rgba.into_raw(),
    ));
    frames
}

#[test]
fn shell_splice_keeps_the_shell_when_the_outline_rail_changes_heading() {
    let (mut state, doc, body, _) = seed_multi_heading_state();
    state.inspector_tab = None;
    let pane = state.split.active().id;
    let h = Harness::new(true, state);
    let center = h.editor_center();
    h.hover(center);
    h.settle();
    let tick = format!("desktop.outline.rail.tick.{pane}");
    let first_tick = h.bounds(&tick);
    let heading = || {
        h.shell(|shell, _, cx| {
            shell
                .editor_host()
                .active_outline_heading(pane, &doc, cx)
                .map(str::to_owned)
        })
    };
    let initial_heading = heading();
    let start = RENDERS.get();
    let mut current_heading = initial_heading.clone();
    for _ in 0..30 {
        h.wheel(center, 0.0, -40.0, false);
        current_heading = heading();
        if current_heading != initial_heading {
            break;
        }
    }
    assert_ne!(current_heading, initial_heading, "editor crosses a heading");
    assert_ne!(
        h.bounds(&tick),
        first_tick,
        "Outline Rail follows {current_heading:?}"
    );
    assert_eq!(RENDERS.get(), start, "scroll crossed an outline heading");

    select(&h, &body);
    type_key(&h, "z");
    let before = h.block_text(&doc, &body);
    let start = RENDERS.get();
    type_key(&h, "a");
    assert_ne!(h.block_text(&doc, &body), before);
    assert_eq!(RENDERS.get(), start, "body edit with the Outline Rail");
}

#[test]
fn shell_splice_snapshot_pixels_and_clipboard_match_unretained_frames() {
    let retained = render_script(true);
    let unretained = render_script(false);
    assert_eq!(retained.len(), unretained.len());
    for ((step, actual, rgba), (expected_step, expected, rgba_expected)) in
        retained.into_iter().zip(unretained)
    {
        assert_eq!(step, expected_step);
        assert!(actual == expected, "different frame snapshot at {step}");
        if rgba != rgba_expected {
            let first_byte = rgba.iter().zip(&rgba_expected).position(|(a, b)| a != b);
            let changed_pixels = rgba
                .chunks_exact(4)
                .zip(rgba_expected.chunks_exact(4))
                .filter(|(a, b)| a != b)
                .count();
            panic!(
                "different RGBA pixels at {step}: {changed_pixels} pixels, first changed byte {first_byte:?}"
            );
        }
    }
}

#[test]
fn shell_splice_saves_body_and_same_turn_store_edits_through_the_local_scheduler() {
    use std::{cell::RefCell, rc::Rc};

    use blocksuite_playground_doc::read::BlockContent;
    use ui_tokens::ThemeMode;

    use super::{DesktopShellView, LocalDocStore, StoredWorkspaces};
    use crate::DesktopAppState;

    #[derive(Default)]
    struct Store(RefCell<StoredWorkspaces>);

    impl LocalDocStore for Store {
        fn push_update(&self, workspace: &str, doc: &str, update: Vec<u8>) {
            self.0
                .borrow_mut()
                .entry(workspace.into())
                .or_default()
                .entry(doc.into())
                .or_default()
                .push(update);
        }

        fn delete_doc(&self, _: &str, _: &str) {}

        fn set_route(&self, _: &str, _: Option<&str>) {}
    }

    const NOW: i64 = 1_765_100_000_000;
    const TODAY: &str = "2025-12-07";
    let (mut state, sessions) =
        DesktopAppState::open_local(&StoredWorkspaces::default(), ThemeMode::Light, TODAY, NOW)
            .unwrap();
    let doc = "doc-arch";
    state.open_doc_in_active_pane(doc);
    let block = "p-1";
    let workspace = state.store.active_workspace().id.clone();
    let h = Harness::new(true, state);
    let backend = Rc::new(Store::default());
    let _workspaces =
        h.shell(|shell, _, cx| shell.bind_local_workspaces(sessions, backend.clone(), NOW, cx));
    h.settle();
    select(&h, block);
    type_key(&h, "z");

    let before = h.block_text(doc, block);
    let start = RENDERS.get();
    for text in ["a", "b", "c"] {
        type_key(&h, text);
    }
    assert_eq!(RENDERS.get(), start, "shell renders for body edits");
    let expected = format!("zabc{}", before.strip_prefix('z').unwrap());
    assert_eq!(h.block_text(doc, block), expected);

    let external_block = h.shell(|shell, window, cx| {
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

        let note = shell.state.store.get_doc(doc).unwrap().note_id.clone();
        let editor = shell
            .editor_host()
            .pane_entity(shell.state.split.active().id)
            .unwrap();
        editor.update(cx, |editor, cx| {
            editor.edit_document(cx, |document| {
                document
                    .workspace
                    .page_mut(doc)
                    .unwrap()
                    .add_block(
                        "same-turn-local",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Local text".into(),
                        },
                        Some(&note),
                        None,
                        NOW as u64 + 1,
                    )
                    .unwrap();
            });
        });
        let external = shell
            .state
            .store
            .append_paragraph(doc, "Store text", NOW + 2)
            .unwrap();
        let _ = ui::Render::render(shell, window, cx);
        assert!(
            shell
                .state
                .store
                .get_doc(doc)
                .unwrap()
                .snapshot
                .block("same-turn-local")
                .is_some()
        );
        external
    });

    h.platform
        .advance_clock(DesktopShellView::LOCAL_SAVE_INTERVAL);
    h.frame();
    let (reopened, _) =
        DesktopAppState::open_local(&backend.0.borrow(), ThemeMode::Light, TODAY, NOW).unwrap();
    assert_eq!(reopened.store.active_workspace().id, workspace);
    let entry = reopened.store.get_doc(doc).unwrap();
    for (block_id, expected_text) in [
        (block, expected.as_str()),
        ("same-turn-local", "Local text"),
        (external_block.as_str(), "Store text"),
    ] {
        assert!(
            matches!(
                &entry.snapshot.block(block_id).unwrap().content,
                BlockContent::Paragraph { text, .. } if text.plain == expected_text
            ),
            "{block_id}"
        );
    }
}

#[test]
fn disabling_window_retention_rebuilds_both_sidebars_at_the_same_size() {
    let (state, _, _, _) = seed_multi_heading_state();
    let h = Harness::new(true, state);
    h.shell(|_, window, _| window.set_view_retention(false));
    h.settle();
    let sidebar = h.bounds("desktop.sidebar");
    let inspector = h.bounds("desktop.inspector");
    let selected_background = |h: &Harness| {
        h.shell(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .get("desktop.sidebar.fdoc.f-specs.doc-board")
                .and_then(|row| row.paint.as_ref()?.bg_rgba)
        })
    };
    let before = selected_background(&h);
    let has_snapshot =
        |id| h.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id));
    assert!(has_snapshot("desktop.inspector.heading.ret-heading-0"));
    h.shell(|shell, _, cx| {
        shell
            .state
            .open_doc_in_active_pane_with_mode("doc-board", Some(DocViewMode::Page));
        cx.notify();
    });
    h.frame();
    assert_eq!(h.bounds("desktop.sidebar"), sidebar);
    assert_eq!(h.bounds("desktop.inspector"), inspector);
    assert_ne!(selected_background(&h), before);
    assert!(has_snapshot("desktop.inspector.heading.h2-board"));
    assert!(!has_snapshot("desktop.inspector.heading.ret-heading-0"));
}

#[test]
fn sidebar_tree_row_hover_updates_locally_without_shell_rebuild_and_matches_unretained_pixels() {
    let run = |retained: bool| -> Vec<(&'static str, String, Vec<u8>)> {
        let (state, _, _, _) = seed_multi_heading_state();
        let h = Harness::new(retained, state);
        let mut row_ids: Vec<String> = h.shell(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .keys()
                .filter(|k| {
                    k.starts_with("desktop.sidebar.fdoc.")
                        || k.starts_with("desktop.sidebar.fav_doc.")
                })
                .cloned()
                .collect()
        });
        row_ids.sort();
        assert!(
            row_ids.len() >= 2,
            "expected at least 2 visible sidebar tree doc rows, got {row_ids:?}"
        );
        let row_a = h.bounds(&row_ids[0]).center();
        let row_b = h.bounds(&row_ids[1]).center();
        let center = h.editor_center();

        let all_docs = h.bounds("desktop.sidebar.all_docs").center();
        let mut captures = Vec::new();
        h.hover(row_a);
        h.settle();
        h.reset_render_counts();
        let mut shell_before = RENDERS.get();

        // 1. Hover second tree row from first tree row: 0 shell rebuilds, 1 left sidebar local update.
        h.hover(row_b);
        assert!(h.shell(|s, _, _| s.state.sidebar.hovered_row.is_some()));
        if retained {
            assert_eq!(RENDERS.get(), shell_before, "hover row B must skip shell");
            assert_eq!(h.render_counts(), (1, 0));
            assert!(h.shell(|s, _, _| s.retained_sidebars.sidebar_needs_clean_rebuild.get()));
        }
        let (snap, px) = h.capture();
        captures.push(("hover_row_b", snap, px));
        h.hover(row_a);
        assert!(h.shell(|s, _, _| s.state.sidebar.hovered_row.is_some()));
        if retained {
            assert_eq!(RENDERS.get(), shell_before, "hover row A must skip shell");
            assert_eq!(h.render_counts(), (2, 0));
        }
        let (snap, px) = h.capture();
        captures.push(("hover_row_a", snap, px));
        h.hover(all_docs);
        assert!(h.shell(|s, _, _| s.state.sidebar.hovered_row.is_none()));
        if retained {
            assert_eq!(RENDERS.get(), shell_before, "unhover must skip shell");
            assert_eq!(h.render_counts(), (3, 0));
        }
        let (snap, px) = h.capture();
        captures.push(("unhover_to_sidebar", snap, px));
        h.notify(|s| s.state.sidebar.workspace_menu_open = true);
        if retained {
            assert!(h.shell(|s, _, _| s.retained_sidebars.sidebar_key.is_none()));
        }
        h.hover(row_a);
        let (snap, px) = h.capture();
        captures.push(("hover_row_a_fail_open", snap, px));
        h.notify(|s| s.state.sidebar.dismiss_popups());
        h.hover(all_docs);
        h.settle();

        // 5. Hover row B, trigger a shell render, then scroll editor: verifies `needs_clean_rebuild`
        //    scrubs `shell` from `SidebarPanelView` dependencies so subsequent editor scroll skips both.
        h.hover(row_b);
        h.notify(|_| {});
        if retained {
            assert!(!h.shell(|s, _, _| s.retained_sidebars.sidebar_needs_clean_rebuild.get()));
        }
        h.hover(center);
        h.settle();
        h.reset_render_counts();
        shell_before = RENDERS.get();
        h.wheel(center, 0.0, -8.0, false);
        if retained {
            assert_eq!(RENDERS.get(), shell_before, "post-hover scroll skips shell");
            assert_eq!(h.render_counts(), (0, 0));
        }

        captures
    };

    let retained = run(true);
    let unretained = run(false);
    assert_eq!(retained.len(), unretained.len());
    for ((label_r, snap_r, px_r), (label_u, snap_u, px_u)) in retained.into_iter().zip(unretained) {
        assert_eq!(label_r, label_u);
        assert_eq!(snap_r, snap_u, "snapshot diverged at {label_r}");
        assert_pixels_eq(&px_r, &px_u, &format!("pixels diverged at {label_r}"));
    }
}

#[test]
fn sidebar_hover_with_stationary_pointer_rebuilds_sidebar_without_shell() {
    let run = |retained: bool| {
        let (state, _, _, _) = seed_multi_heading_state();
        let h = Harness::new(retained, state);
        let row_id = h.shell(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .keys()
                .filter(|k| k.starts_with("desktop.sidebar.fdoc."))
                .min()
                .cloned()
                .expect("visible folder doc row")
        });
        h.hover(h.bounds(&row_id).center());
        let row_key = h
            .shell(|s, _, _| s.state.sidebar.hovered_row.clone())
            .expect("hovered_row");
        let center = h.editor_center();
        h.hover(center);
        h.settle();
        h.notify(|_| {});
        let (snap_rest, px_rest) = h.capture();
        h.reset_render_counts();
        let shell_before = RENDERS.get();
        let set_hover = |row| {
            h.app.update(|cx| {
                let root = h.handle.root(cx).expect("shell root");
                root.update(cx, |s, cx| {
                    s.state.sidebar.hovered_row = row;
                    s.notify_sidebar_hover(cx);
                });
            });
            h.frame();
        };
        set_hover(Some(row_key.clone()));
        if retained {
            assert_eq!(RENDERS.get(), shell_before, "stationary hover skips shell");
            assert_eq!(h.render_counts(), (1, 0));
        }
        let (snap_on, px_on) = h.capture();
        assert_ne!(snap_on, snap_rest, "stationary hover must update snapshot");
        assert_ne!(px_on, px_rest, "stationary hover must update pixels");
        set_hover(None);
        if retained {
            assert_eq!(RENDERS.get(), shell_before, "stationary clear skips shell");
            assert_eq!(h.render_counts(), (2, 0));
        }
        let (snap_off, px_off) = h.capture();
        assert_eq!(snap_off, snap_rest);
        assert_pixels_eq(&px_off, &px_rest, "stationary clear pixels");
        (snap_on, px_on)
    };
    let (snap_r, px_r) = run(true);
    let (snap_u, px_u) = run(false);
    assert_eq!(snap_r, snap_u, "stationary hover snapshot diverged");
    assert_pixels_eq(&px_r, &px_u, "stationary hover pixels diverged");
}

#[cfg(test)]
mod collection_tooltip {
    use super::{Harness, RENDERS};

    #[test]
    fn collection_hover_and_tooltip_skip_shell_rebuilds() {
        let mut state =
            crate::DesktopAppState::seed_showcase(ui_tokens::ThemeMode::Light, "2026-12-02");
        state.sidebar.expanded_sections = [crate::SidebarSection::Collections].into();
        let h = Harness::new(true, state);
        let row = h.bounds("desktop.sidebar.col.col-rust-core").center();
        let off_row = h.bounds("desktop.sidebar.all_docs").center();

        h.hover(off_row);
        h.settle();
        let before = RENDERS.get();
        for _ in 0..24 {
            h.hover(row);
            h.hover(off_row);
        }
        assert_eq!(
            RENDERS.get(),
            before,
            "shell rebuilds across 48 row transitions"
        );

        h.hover(row);
        h.hover(h.bounds("desktop.sidebar.node.add").center());
        h.platform
            .advance_clock(std::time::Duration::from_millis(600));
        h.settle();
        assert_eq!(RENDERS.get(), before, "tooltip must skip the shell");
        h.bounds("desktop.sidebar.node.add.tooltip");
    }
}
