use std::{cell::RefCell, rc::Rc};

use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use y_octo::{Any, TextAttributes};

use crate::{PlaygroundMode, overlays::LinkPopupAction};

use super::{
    ARCH, LinkPopupTarget, SYNC,
    drift::{act, hover, open_composed, reference_to_block},
};

#[test]
fn reference_anchor_survives_redo_unrelated_format_split_and_merge() {
    #[derive(Clone, Copy, Debug)]
    enum Edit {
        Redo,
        UnrelatedFormat,
        SplitAfter,
        MergeNext,
    }
    for edit in [
        Edit::Redo,
        Edit::UnrelatedFormat,
        Edit::SplitAfter,
        Edit::MergeNext,
    ] {
        let marks = [("p", 4, 1, reference_to_block("b-1"))];
        let desktop = open_composed("See  here", &marks, None, PlaygroundMode::Page);
        let opened = Rc::new(RefCell::new(Vec::new()));
        let sink = opened.clone();
        desktop.editor(|v, _, _| {
            v.set_open_doc_handler(move |request, _, _| sink.borrow_mut().push(request.block_ids));
        });
        hover(&desktop, 4);
        desktop.editor(|v, w, cx| {
            match edit {
                Edit::Redo => {
                    let page = v.state.workspace.page_mut(ARCH).unwrap();
                    page.stop_capturing().unwrap();
                    page.insert_text("p", "prop:text", 0, "xx", 5).unwrap();
                    v.refresh_document();
                    v.history(false, w, cx).unwrap();
                    v.history(true, w, cx).unwrap();
                }
                Edit::UnrelatedFormat => {
                    let page = v.state.workspace.page_mut(ARCH).unwrap();
                    let bold = TextAttributes::from([("bold".into(), Any::True)]);
                    page.format_text("p", "prop:text", 0, 3, bold, 5).unwrap();
                    v.refresh_document();
                }
                Edit::SplitAfter => {
                    let page = v.state.workspace.page_mut(ARCH).unwrap();
                    let spec = BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    };
                    page.split_text_block("p", "p-tail", 6, spec, 5).unwrap();
                    v.refresh_document();
                }
                Edit::MergeNext => {
                    let page = v.state.workspace.page_mut(ARCH).unwrap();
                    page.insert_text("q", "prop:text", 0, "!", 5).unwrap();
                    page.merge_with_previous_text_block("p", "q", "note", 6)
                        .unwrap();
                    v.refresh_document();
                }
            }
            cx.notify();
        });
        assert!(!act(&desktop, LinkPopupAction::Open), "{edit:?}");
        assert_eq!(*opened.borrow(), [["b-1"]], "{edit:?}");
    }
}

#[test]
fn adjacent_identical_references_resolve_both_offsets() {
    let marks = [("p", 0, 2, reference_to_block("b-same"))];
    let desktop = open_composed("  end", &marks, None, PlaygroundMode::Page);
    desktop.editor(|v, _, _| {
        let (rich, _) = v.page().unwrap().read_editable_text("p").unwrap();
        for offset in [0, 1] {
            let target = v.reference_popup_target(&rich, "p", offset, SYNC);
            assert!(
                matches!(
                    target,
                    Some(LinkPopupTarget::Reference { utf16_offset, .. }) if utf16_offset == offset
                ),
                "offset {offset}: {target:?}"
            );
        }
    });
}

#[test]
fn link_anchor_requires_surviving_endpoint_to_keep_its_url() {
    const URL: &str = "https://example.com/doc";
    const OTHER: &str = "https://example.org/other";
    let link = |url: &str| TextAttributes::from([("link".into(), Any::String(url.into()))]);
    for delete_last in [false, true] {
        let marks = [("p", 3, 4, link(URL))];
        let desktop = open_composed("go link end", &marks, None, PlaygroundMode::Page);
        hover(&desktop, 3);
        desktop.editor(|v, _, _| {
            let page = v.state.workspace.page_mut(ARCH).unwrap();
            page.format_text("p", "prop:text", 3, 1, link(OTHER), 5)
                .unwrap();
            if delete_last {
                page.remove_text("p", "prop:text", 6, 1, 5).unwrap();
            } else {
                page.format_text("p", "prop:text", 6, 1, link(OTHER), 5)
                    .unwrap();
            }
            v.refresh_document();
        });
        assert!(
            !act(&desktop, LinkPopupAction::Unlink),
            "delete_last={delete_last}"
        );
        desktop.editor(|v, _, _| {
            assert!(v.overlays.link_popup().is_none());
            let (_, json) = v.page().unwrap().read_editable_text("p").unwrap();
            assert!(
                json.to_string().contains(URL),
                "delete_last={delete_last}: middle keeps URL"
            );
        });
    }
}

#[test]
fn edgeless_readonly_blocks_popup_writes_and_closes_reference_alias_prompt() {
    let marks = [("p", 0, 1, reference_to_block("b-1"))];
    let desktop = open_composed("  end", &marks, None, PlaygroundMode::Edgeless);
    hover(&desktop, 0);
    act(&desktop, LinkPopupAction::EditAlias);
    desktop.editor(|v, w, cx| {
        assert!(v.overlays.bookmark_prompt().is_some());
        v.set_edgeless_readonly(true, w, cx);
        assert!(v.overlays.bookmark_prompt().is_none());
    });
    for action in [
        LinkPopupAction::EditAlias,
        LinkPopupAction::Unlink,
        LinkPopupAction::ConvertToCard,
    ] {
        desktop.editor(|v, _, _| {
            v.open_link_popup(
                LinkPopupTarget::Reference {
                    block_id: "p".into(),
                    utf16_offset: 0,
                    page_id: SYNC.into(),
                    title: "Sync".into(),
                    can_convert: true,
                    can_embed: true,
                },
                Some(0),
                false,
                0.0,
            );
        });
        assert!(!act(&desktop, action), "{action:?}");
        desktop.editor(|v, _, _| {
            assert!(v.overlays.link_popup().is_none(), "{action:?}");
            assert!(v.overlays.bookmark_prompt().is_none(), "{action:?}");
            let (_, json) = v.page().unwrap().read_editable_text("p").unwrap();
            assert!(json.to_string().contains("b-1"), "{action:?}");
        });
    }
}
