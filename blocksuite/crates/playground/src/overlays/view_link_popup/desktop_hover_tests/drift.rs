use std::{cell::RefCell, rc::Rc};

use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use ui::EntityInputHandler;
use y_octo::{Any, TextAttributes};

use crate::{
    PlaygroundView,
    directory::EditorDocMode,
    editor_session::{DocPoint, DocumentSelection},
    overlays::{
        LinkPopupAction, OVERLAY_MOTION_MS, OpenDocRequest, OverlayEvent, ReferenceOpenMode,
    },
};

use super::{ARCH, Desktop, LinkPopupTarget, OPEN, SYNC};

/// What happens to paragraph `p` between the hover and the action.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Drift {
    /// Text goes in before the references, and no frame shows it yet.
    Insert,
    /// An input method composes before the references, so the painted offsets stay ahead of
    /// the document.
    Compose,
    /// The references go away.
    Delete,
}

#[derive(Debug, PartialEq)]
struct DriftResult {
    opened: Vec<OpenDocRequest>,
    copied: Option<String>,
    menu: bool,
    popup: bool,
    /// The action changed no text and opened no alias prompt.
    untouched: bool,
}

/// The mark of a reference to `block` in `doc-sync`.
fn reference_to_block(block: &str) -> TextAttributes {
    let params = y_octo::AHashMap::from_iter([
        ("mode".to_owned(), Any::String("page".into())),
        (
            "blockIds".to_owned(),
            Any::Array(vec![Any::String(block.into())]),
        ),
    ]);
    let reference = y_octo::AHashMap::from_iter([
        ("type".to_owned(), Any::String("LinkedPage".into())),
        ("pageId".to_owned(), Any::String(SYNC.into())),
        ("params".to_owned(), Any::Object(Box::new(params))),
    ]);
    TextAttributes::from([("reference".into(), Any::Object(Box::new(reference)))])
}

/// Hover the first of the references at 4 and 7 to `doc-sync`, apply `drift`, and run `action`.
/// `blocks` gives the target block of each reference.
fn act_after_drift(drift: Drift, blocks: [&str; 2], action: LinkPopupAction) -> DriftResult {
    let desktop = Desktop::open_with_references("See  xx here", &[(4, None), (7, None)]);
    let opened = Rc::new(RefCell::new(Vec::new()));
    let sink = opened.clone();
    desktop.editor(|v, w, cx| {
        v.set_open_doc_handler(move |request, _, _| sink.borrow_mut().push(request));
        let page = v.state.workspace.page_mut(ARCH).unwrap();
        for (offset, block) in [4, 7].into_iter().zip(blocks) {
            let mark = reference_to_block(block);
            page.format_text("p", "prop:text", offset, 1, mark, 4)
                .unwrap();
        }
        v.refresh_document();
        if drift == Drift::Compose {
            v.select_document_range(DocumentSelection::caret(DocPoint::new("p", 0)), w, cx);
            v.replace_and_mark_text_in_range(None, "abc", None, w, cx);
        }
        cx.notify();
    });
    desktop.frame();
    let painted = if drift == Drift::Compose { 7 } else { 4 };
    let chip = desktop.target_point_at(painted);
    assert!(desktop.open_hover(chip).elements.contains_key(OPEN));
    desktop.editor(|v, w, cx| {
        let popup = v.overlays.link_popup().unwrap();
        assert!(popup.from_hover);
        assert!(matches!(
            &popup.target,
            LinkPopupTarget::Reference { utf16_offset, .. } if *utf16_offset as u64 == painted
        ));
        cx.write_to_clipboard(ui::ClipboardItem::new_string("before".into()));
        let page = v.state.workspace.page_mut(ARCH).unwrap();
        match drift {
            Drift::Insert => {
                page.insert_text("p", "prop:text", 0, "a", 5).unwrap();
                v.refresh_document();
            }
            Drift::Delete => {
                page.remove_text("p", "prop:text", 4, 4, 5).unwrap();
                v.refresh_document();
            }
            Drift::Compose => {}
        }
        let content = |v: &PlaygroundView| v.page().unwrap().read_editable_text("p").unwrap().1;
        let before = content(v);
        v.dispatch_overlay(OverlayEvent::LinkPopupAction(action), w, cx);
        DriftResult {
            opened: opened.take(),
            copied: cx.read_from_clipboard().and_then(|item| item.text()),
            menu: v.overlays.is_link_open_menu_open(),
            popup: v.overlays.link_popup().is_some(),
            untouched: content(v) == before && v.overlays.bookmark_prompt().is_none(),
        }
    })
}

#[test]
fn drifted_reference_hover_keeps_read_only_actions_and_refuses_writes() {
    use LinkPopupAction as Action;
    // The target blocks of the two references, and the block that the action still knows.
    for (drift, blocks, block) in [
        (Drift::Insert, ["b-1", "b-1"], Some("b-1")),
        // Two targets in one document: the hovered one is unknown, so only the document opens.
        (Drift::Insert, ["b-1", "b-2"], None),
        // The painted offset of the first reference is the document offset of the second.
        (Drift::Compose, ["b-1", "b-2"], Some("b-1")),
    ] {
        let case = format!("{drift:?} {blocks:?}");
        for (action, open_mode) in [
            (Action::Open, ReferenceOpenMode::ActiveView),
            (Action::OpenInNewTab, ReferenceOpenMode::NewTab),
            (Action::OpenInSplitView, ReferenceOpenMode::SplitView),
            (Action::OpenInCenterPeek, ReferenceOpenMode::CenterPeek),
        ] {
            let result = act_after_drift(drift, blocks, action);
            let request = OpenDocRequest {
                doc_id: SYNC.into(),
                mode: block.map(|_| EditorDocMode::Page),
                block_ids: block.iter().map(|id| (*id).to_owned()).collect(),
                element_ids: Vec::new(),
                open_mode,
            };
            assert_eq!(result.opened, [request], "{case} {action:?}");
            assert!(!result.popup && result.untouched, "{case} {action:?}");
        }
        let copied = act_after_drift(drift, blocks, Action::Copy).copied.unwrap();
        let query = block.map_or(String::new(), |id| format!("?mode=page&blockIds={id}"));
        assert!(
            copied.starts_with("https://") && copied.ends_with(&format!("/{SYNC}{query}")),
            "{case}: {copied}"
        );
        let menu = act_after_drift(drift, blocks, Action::ToggleOpenMenu);
        assert!(menu.menu && menu.popup && menu.untouched, "{case}");
        for action in [
            Action::EditAlias,
            Action::Unlink,
            Action::ConvertToCard,
            Action::ConvertToEmbed,
        ] {
            let result = act_after_drift(drift, blocks, action);
            assert!(!result.popup && result.untouched, "{case} {action:?}");
        }
    }
}

#[test]
fn deleted_reference_hover_closes_its_popup_without_an_action() {
    use LinkPopupAction as Action;
    for action in [
        Action::Open,
        Action::OpenInCenterPeek,
        Action::Copy,
        Action::ToggleOpenMenu,
        Action::EditAlias,
        Action::Unlink,
    ] {
        let closed = DriftResult {
            opened: Vec::new(),
            copied: Some("before".into()),
            menu: false,
            popup: false,
            untouched: true,
        };
        let result = act_after_drift(Drift::Delete, ["b-1", "b-2"], action);
        assert_eq!(result, closed, "{action:?}");
    }
}

/// A composition that puts `text` in the range between two `(block, offset)` points.
#[derive(Clone, Copy, Debug)]
struct Composition {
    from: (&'static str, u64),
    to: (&'static str, u64),
    text: &'static str,
}

impl Composition {
    fn at(offset: u64, text: &'static str) -> Self {
        Self {
            from: ("p", offset),
            to: ("p", offset),
            text,
        }
    }
}

/// A view with `text` in paragraph `p` and `"  tail"` in paragraph `q`. Each
/// `(block, offset, length, mark)` goes on the text before `composition` starts.
fn open_composed(
    text: &str,
    marks: &[(&str, u64, u64, TextAttributes)],
    composition: Option<Composition>,
) -> Desktop {
    let desktop = Desktop::open_with_references(text, &[]);
    desktop.editor(|v, _, cx| {
        let page = v.state.workspace.page_mut(ARCH).unwrap();
        let spec = BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "  tail".into(),
        };
        page.add_block("q", spec, Some("note"), None, 4).unwrap();
        for (block, offset, length, mark) in marks {
            page.format_text(block, "prop:text", *offset, *length, mark.clone(), 4)
                .unwrap();
        }
        v.refresh_document();
        cx.notify();
    });
    desktop.frame();
    desktop.editor(|v, w, cx| {
        if let Some(Composition { from, to, text }) = composition {
            let selection = DocumentSelection {
                anchor: DocPoint::new(from.0, from.1),
                focus: DocPoint::new(to.0, to.1),
            };
            v.select_document_range(selection, w, cx);
            v.replace_and_mark_text_in_range(None, text, None, w, cx);
            assert!(v.editor.composing());
        }
        cx.notify();
    });
    desktop.frame();
    // A caret beside a reference opens a popup of its own. Close it, so that the next one
    // comes from the pointer.
    desktop.editor(|v, _, cx| {
        let now_ms = v.now_ms(cx);
        v.overlays.close_link_popup(now_ms);
        cx.notify();
    });
    desktop.advance(OVERLAY_MOTION_MS + 1.0);
    desktop
}

/// Hover the link or reference painted at `painted` in paragraph `p`.
fn hover(desktop: &Desktop, painted: u64) {
    let chip = desktop.target_point_at(painted);
    assert!(desktop.open_hover(chip).elements.contains_key(OPEN));
    desktop.editor(|v, _, _| {
        let popup = v.overlays.link_popup().unwrap();
        assert!(popup.from_hover);
        let start = match &popup.target {
            LinkPopupTarget::Link { start_utf16, .. } => *start_utf16,
            LinkPopupTarget::Reference { utf16_offset, .. } => *utf16_offset,
        };
        assert_eq!(start as u64, painted);
    });
}

/// Run `action` of the open popup, and give whether the document changed.
fn act(desktop: &Desktop, action: LinkPopupAction) -> bool {
    desktop.editor(|v, w, cx| {
        let before = v.page().unwrap().encode_update_v1().unwrap();
        v.dispatch_overlay(OverlayEvent::LinkPopupAction(action), w, cx);
        v.page().unwrap().encode_update_v1().unwrap() != before
    })
}

fn hover_and_act(desktop: &Desktop, painted: u64, action: LinkPopupAction) -> bool {
    hover(desktop, painted);
    act(desktop, action)
}

#[test]
fn composed_space_before_adjacent_references_refuses_hover_writes() {
    use LinkPopupAction as Action;
    // Each composition paints a reference at 1, where the document has the one to `b-2`.
    let across = Composition {
        from: ("p", 0),
        to: ("q", 0),
        text: " ",
    };
    for (composition, peer_edit) in [
        (Composition::at(0, " "), false),
        // A peer edit that no frame shows yet drops the record of the painted composition.
        (Composition::at(0, " "), true),
        (across, false),
    ] {
        let case = format!("{composition:?}, peer edit {peer_edit}");
        for action in [
            Action::EditAlias,
            Action::Unlink,
            Action::ConvertToCard,
            Action::ConvertToEmbed,
        ] {
            let marks = [("p", 0, "b-1"), ("p", 1, "b-2"), ("q", 0, "b-3")]
                .map(|(block, offset, to)| (block, offset, 1, reference_to_block(to)));
            let desktop = open_composed("  ", &marks, Some(composition));
            hover(&desktop, 1);
            if peer_edit {
                desktop.editor(|v, _, _| {
                    let page = v.state.workspace.page_mut(ARCH).unwrap();
                    page.insert_text("q", "prop:text", 2, "a", 5).unwrap();
                    v.refresh_document();
                });
            }
            assert!(!act(&desktop, action), "{case} {action:?}");
            desktop.editor(|v, _, _| {
                assert!(v.overlays.link_popup().is_none());
                assert!(v.overlays.bookmark_prompt().is_none(), "{case} {action:?}");
            });
        }
    }
}

#[test]
fn hover_writes_change_the_reference_when_no_composition_is_before_it() {
    // The last composition starts right at the end of the hovered reference.
    for composition in [
        None,
        Some(Composition::at(7, "abc")),
        Some(Composition::at(1, "abc")),
    ] {
        let marks =
            [(0, "b-1"), (1, "b-2")].map(|(offset, to)| ("p", offset, 1, reference_to_block(to)));
        let open = || open_composed("   here", &marks, composition);

        let desktop = open();
        assert!(hover_and_act(&desktop, 0, LinkPopupAction::Unlink));
        desktop.editor(|v, _, _| {
            assert!(v.overlays.link_popup().is_none());
            let (text, json) = v.page().unwrap().read_editable_text("p").unwrap();
            assert_eq!(text.plain, "  here", "{composition:?}");
            let json = json.to_string();
            assert!(
                !json.contains("b-1") && json.contains("b-2"),
                "{composition:?}: {json}"
            );
        });

        let desktop = open();
        hover_and_act(&desktop, 0, LinkPopupAction::EditAlias);
        desktop.editor(|v, _, _| {
            assert!(v.overlays.link_popup().is_none());
            assert!(v.overlays.bookmark_prompt().is_some(), "{composition:?}");
        });
    }
}

#[test]
fn link_hover_reads_with_any_composition_and_writes_only_without_one_before_it() {
    use LinkPopupAction as Action;
    const URL: &str = "https://example.com/doc";
    for (composition, painted, writes) in [
        (None, 3, true),
        (Some(Composition::at(11, "abc")), 3, true),
        (Some(Composition::at(0, "abc")), 6, false),
    ] {
        let mark = TextAttributes::from([("link".into(), Any::String(URL.into()))]);
        let open = || open_composed("go link end", &[("p", 3, 4, mark.clone())], composition);

        let desktop = open();
        assert!(!hover_and_act(&desktop, painted, Action::Open));
        desktop.editor(|v, _, _| {
            assert_eq!(
                v.last_opened_link_url.as_deref(),
                Some(URL),
                "{composition:?}"
            );
        });

        let desktop = open();
        assert!(!hover_and_act(&desktop, painted, Action::Copy));
        desktop.editor(|_, _, cx| {
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(copied.as_deref(), Some(URL), "{composition:?}");
        });

        let desktop = open();
        hover_and_act(&desktop, painted, Action::Edit);
        desktop.editor(|v, _, _| {
            assert!(v.overlays.link_popup().is_none());
            assert_eq!(v.overlays.link_field().is_some(), writes, "{composition:?}");
        });

        let desktop = open();
        let changed = hover_and_act(&desktop, painted, Action::Unlink);
        assert_eq!(changed, writes, "{composition:?}");
        desktop.editor(|v, _, _| {
            assert!(v.overlays.link_popup().is_none());
            let (text, json) = v.page().unwrap().read_editable_text("p").unwrap();
            assert_eq!(text.plain, "go link end", "{composition:?}");
            assert_eq!(!json.to_string().contains(URL), writes, "{composition:?}");
        });
    }
}
