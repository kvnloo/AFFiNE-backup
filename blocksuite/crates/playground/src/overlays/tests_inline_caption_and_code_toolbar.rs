use std::time::Duration;

use blocksuite_editor::block_flow::{
    CODE_PADDING, FormFactor, code_line_number_default, code_padding_for_form_factor,
};
use blocksuite_playground_doc::{
    read::{BlockContent, ExternalEmbedKind},
    schema::BlockSpec,
};
use ui::{KeyDownEvent, Keystroke, Modifiers};

use super::tests::{element, open, open_with_options};
use super::{
    CODE_TOOLBAR_FADE_MS, CODE_TOOLBAR_LEAVE_DELAY_MS, CodeMoreActionKind, InlineTargetEnd,
    OverlayEvent, block_caption_text,
};
use crate::{PlaygroundOptions, PlaygroundTheme};

fn key_event(key: &str, shift: bool, secondary: bool) -> KeyDownEvent {
    let mut modifiers = Modifiers::default();
    modifiers.shift = shift;
    if secondary {
        modifiers.platform = true;
    }
    KeyDownEvent {
        keystroke: Keystroke {
            modifiers,
            key: key.to_string(),
            key_char: None,
        },
        is_held: false,
        prefer_character_input: false,
    }
}

#[test]
fn inline_caption_covers_all_captioned_families_live_untrimmed_empty_string_and_enter_split() {
    let session = open(1280, 1600, PlaygroundTheme::Light);

    // Seed all 8 captioned block flavours into the page.
    let specs: Vec<(&str, BlockSpec)> = vec![
        (
            "cap-img",
            BlockSpec::Image {
                source_id: "missing".into(),
                width: 200.0,
                height: 120.0,
                caption: String::new(),
                xywh: None,
            },
        ),
        (
            "cap-code",
            BlockSpec::Code {
                language: Some("rust".into()),
                text: "fn main() {}".into(),
                caption: String::new(),
            },
        ),
        (
            "cap-bm",
            BlockSpec::Bookmark {
                url: "https://affine.pro".into(),
                title: Some("AFFiNE".into()),
                description: None,
            },
        ),
        (
            "cap-att",
            BlockSpec::Attachment {
                name: "spec.pdf".into(),
                size: 1024,
                mime_type: "application/pdf".into(),
                source_id: "blob-1".into(),
                embed: false,
                caption: String::new(),
            },
        ),
        (
            "cap-linkdoc",
            BlockSpec::EmbedLinkedDoc {
                page_id: "home".into(),
                style: "horizontal".into(),
                caption: String::new(),
            },
        ),
        (
            "cap-syncdoc",
            BlockSpec::EmbedSyncedDoc {
                page_id: "home".into(),
                caption: String::new(),
            },
        ),
        (
            "cap-ext",
            BlockSpec::ExternalEmbed {
                kind: ExternalEmbedKind::Youtube,
                url: "https://youtube.com/watch?v=123".into(),
                title: Some("Demo".into()),
                description: None,
                html: None,
                caption: String::new(),
            },
        ),
        (
            "cap-sref",
            BlockSpec::SurfaceRef {
                reference: "frame-1".into(),
                ref_flavour: "affine:frame".into(),
                caption: String::new(),
            },
        ),
    ];

    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                let note_id = v
                    .page_snapshot()
                    .unwrap()
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|c| matches!(c.content, BlockContent::Note { .. }))
                    .unwrap()
                    .id
                    .clone();
                let mut now = 100u64;
                for (id, spec) in specs {
                    let page = v.page_mut().unwrap();
                    let _ = page.add_block(id, spec, Some(&note_id), Some(0), now);
                    now += 10;
                }
                v.refresh_document();
                let _ = w;
                cx.notify();
            })
            .unwrap();
    });
    let _ = session.frame();

    // 1. Every one of the 8 captioned families supports in-place editing, live untrimmed writes,
    //    empty string `""` (not null) wire format, and zero detached modal prompt.
    for id in [
        "cap-img",
        "cap-code",
        "cap-bm",
        "cap-att",
        "cap-linkdoc",
        "cap-syncdoc",
        "cap-ext",
        "cap-sref",
    ] {
        session.overlay(OverlayEvent::EditCaption {
            block_id: id.into(),
        });
        let f_open = session.frame();
        assert!(
            !f_open.elements.contains_key("overlay.caption_prompt"),
            "{id}: detached caption prompt must never mount"
        );
        assert!(
            session.view(|v, _| v.active_caption_editor().is_some_and(|e| e.block_id == id)),
            "{id}: in-place caption editor must focus"
        );

        // Live untrimmed write (leading + trailing spaces preserved).
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let _ = v.caption_editor_edit(w, cx, |ed| {
                        ed.input.replace(None, "  hello caption  ")
                    });
                })
                .unwrap();
        });
        let raw_prop = session.view(|v, _| {
            v.page_snapshot()
                .unwrap()
                .block(id)
                .unwrap()
                .props
                .get("prop:caption")
                .cloned()
        });
        assert_eq!(
            raw_prop,
            Some(serde_json::Value::String("  hello caption  ".into())),
            "{id}: caption must save live and untrimmed"
        );

        // Clearing writes `""` (not `null`), and Escape finishes & hides empty slot.
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| {
                    let _ = v.caption_editor_edit(w, cx, |ed| {
                        let len = ed.input.text.encode_utf16().count();
                        ed.input.select(0..len);
                        ed.input.replace(None, "")
                    });
                    assert!(v.caption_editor_key_down(&key_event("escape", false, false), w, cx));
                })
                .unwrap();
        });
        let cleared_prop = session.view(|v, _| {
            v.page_snapshot()
                .unwrap()
                .block(id)
                .unwrap()
                .props
                .get("prop:caption")
                .cloned()
        });
        assert_eq!(
            cleared_prop,
            Some(serde_json::Value::String(String::new())),
            "{id}: empty caption must be stored as empty string, not null"
        );
        assert!(session.view(|v, _| v.active_caption_editor().is_none()));
    }

    // 2. Page-mode Enter splits caption at caret into a new sibling paragraph in 1 undo step.
    session.overlay(OverlayEvent::EditCaption {
        block_id: "cap-code".into(),
    });
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                let _ = v.caption_editor_edit(w, cx, |ed| ed.input.replace(None, "HelloWorld"));
                let _ = v.caption_editor_input(w, cx, |ed| ed.input.select(5..5));
                assert!(v.caption_editor_key_down(&key_event("enter", false, false), w, cx));
            })
            .unwrap();
    });
    let (cap_after, sel_block, sel_text) = session.view(|v, _| {
        let snap = v.page_snapshot().unwrap();
        let cap = block_caption_text(&snap.block("cap-code").unwrap().content)
            .unwrap()
            .to_string();
        let sel = v.editor.selection.as_ref().unwrap();
        assert_eq!(
            sel.focus.offset(),
            0,
            "caret must move to start of new paragraph"
        );
        let para = match &snap.block(&sel.focus.block_id).unwrap().content {
            BlockContent::Paragraph { text, .. } => text.plain.clone(),
            other => panic!("expected paragraph, got {other:?}"),
        };
        (cap, sel.focus.block_id.clone(), para)
    });
    assert_eq!(cap_after, "Hello");
    assert_eq!(sel_text, "World");

    // 1-step Undo removes the split paragraph and restores the pre-split caption.
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, w, cx| {
                if let Ok(Some(commit)) = v.page_mut().unwrap().undo() {
                    v.did_edit(Some(commit), None, w, cx);
                }
            })
            .unwrap();
    });
    let (cap_undone, para_exists) = session.view(|v, _| {
        let snap = v.page_snapshot().unwrap();
        let cap = block_caption_text(&snap.block("cap-code").unwrap().content)
            .unwrap()
            .to_string();
        (cap, snap.block(&sel_block).is_some())
    });
    assert_eq!(cap_undone, "HelloWorld");
    assert!(!para_exists, "1-step Undo must remove the split paragraph");
}

#[test]
fn code_toolbar_hover_only_more_menu_leave_delay_and_tablet_mobile_defaults() {
    assert!(code_line_number_default(FormFactor::Desktop));
    assert!(!code_line_number_default(FormFactor::Tablet));
    assert!(!code_line_number_default(FormFactor::Phone));
    assert_eq!(
        code_padding_for_form_factor(FormFactor::Desktop),
        CODE_PADDING
    );
    assert_eq!(
        code_padding_for_form_factor(FormFactor::Tablet),
        (12.0, 12.0)
    );
    assert_eq!(
        code_padding_for_form_factor(FormFactor::Phone),
        (12.0, 12.0)
    );

    // 1. Desktop code block at rest has no toolbar; hover mounts borderless icon toolbar + Collapse
    //    even on short blocks (<= 8 lines) + More menu with Wrap & Line number toggles.
    let session = open(1280, 1400, PlaygroundTheme::Light);
    let code_id = "showcase-code";
    let idle = session.frame();
    assert!(
        !idle
            .elements
            .contains_key(&format!("page.block.{code_id}.toolbar")),
        "code block at rest must not show toolbar"
    );
    assert!(
        !idle
            .elements
            .contains_key(&format!("page.block.{code_id}.language")),
        "code block at rest must not show language button"
    );

    let code_bounds = element(&idle, &format!("page.block.{code_id}")).bounds;
    session.pointer(code_bounds.x + 20.0, code_bounds.y + 20.0, false);
    session
        .platform
        .advance_clock(Duration::from_millis(CODE_TOOLBAR_FADE_MS as u64 + 10));
    let hovered = session.frame();
    for suffix in [
        "toolbar",
        "language",
        "copy",
        "collapse",
        "caption_btn",
        "more",
    ] {
        assert!(
            hovered
                .elements
                .contains_key(&format!("page.block.{code_id}.{suffix}")),
            "hovered desktop code block must mount .{suffix}"
        );
    }

    // Open More ⋮ menu and toggle Wrap + Line number.
    session.click(&hovered, &format!("page.block.{code_id}.more"));
    session.platform.advance_clock(Duration::from_millis(160));
    let more_open = session.frame();
    for id in [
        "overlay.code_more_menu",
        "overlay.code_more_menu.wrap",
        "overlay.code_more_menu.line_number",
        "overlay.code_more_menu.duplicate",
        "overlay.code_more_menu.delete",
    ] {
        assert!(more_open.elements.contains_key(id), "missing {id}");
    }

    session.overlay(OverlayEvent::CodeMoreAction {
        block_id: code_id.into(),
        action: CodeMoreActionKind::Wrap,
    });
    session.overlay(OverlayEvent::CodeMoreAction {
        block_id: code_id.into(),
        action: CodeMoreActionKind::LineNumber,
    });
    let (wrapped, line_num) = session.view(|v, _| {
        let n = v.page_snapshot().unwrap().block(code_id).unwrap().clone();
        let wrap = match &n.content {
            BlockContent::Code { wrap, .. } => *wrap,
            _ => false,
        };
        let ln = n.props.get("prop:lineNumber").and_then(|v| v.as_bool());
        (wrap, ln)
    });
    assert!(
        !wrapped,
        "Wrap action in More menu must toggle prop:wrap from true -> false"
    );
    assert_eq!(
        line_num,
        Some(false),
        "Line number action in More menu must toggle desktop default true -> false"
    );

    // Close More menu, move pointer off code block, verify 250ms leave delay + 100ms fade.
    session.overlay(OverlayEvent::CloseCodeMoreMenu);
    session.pointer(4.0, 4.0, false);
    let during_delay = session.frame();
    assert!(
        during_delay
            .elements
            .contains_key(&format!("page.block.{code_id}.toolbar")),
        "toolbar must remain visible during 250ms leave delay"
    );
    session.platform.advance_clock(Duration::from_millis(
        (CODE_TOOLBAR_LEAVE_DELAY_MS + CODE_TOOLBAR_FADE_MS) as u64 + 20,
    ));
    let after_fade = session.frame();
    assert!(
        !after_fade
            .elements
            .contains_key(&format!("page.block.{code_id}.toolbar")),
        "toolbar must unmount after 250ms leave delay + 100ms fade"
    );

    // 2. Tablet & Phone never render the desktop code toolbar.
    for ff in [FormFactor::Tablet, FormFactor::Phone] {
        let opts = PlaygroundOptions {
            form_factor: ff,
            ..PlaygroundOptions::default()
        };
        let s = open_with_options(768, 1024, opts);
        let f0 = s.frame();
        let cb = element(&f0, &format!("page.block.{code_id}")).bounds;
        s.pointer(cb.x + 12.0, cb.y + 12.0, false);
        let f1 = s.frame();
        assert!(
            !f1.elements
                .contains_key(&format!("page.block.{code_id}.toolbar")),
            "{ff:?} must not render the desktop code toolbar"
        );
    }

    // Silence unused import if any.
    let _ = InlineTargetEnd::CommitPreedit;
}
