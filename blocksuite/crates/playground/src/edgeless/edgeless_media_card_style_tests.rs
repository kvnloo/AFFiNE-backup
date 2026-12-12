use blocksuite_playground_doc::schema::BlockSpec;
use ui::{AppContext as _, Modifiers, point, px};
use y_octo::{Any, SessionValue};

use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundView, room_client::DocState,
    theme::PlaygroundTheme,
};

use super::{
    EdgelessElementAction,
    edgeless_canvas_media_tests::{click, frame, keystroke},
    edgeless_toolbar_tests::maybe_save_png,
};

const TOOLBAR: &str = "chrome.edgeless_element_toolbar";

#[test]
fn edgeless_card_style_thumbnails_update_style_and_frame_in_one_undo_step() {
    type StyleFrame = (&'static str, f32, f32);
    let fixtures: [(&str, BlockSpec, &[StyleFrame]); 3] = [
        (
            "bookmark",
            BlockSpec::Bookmark {
                url: "https://example.com".into(),
                title: Some("Project notes".into()),
                description: Some("Roadmap and meeting notes".into()),
            },
            &[
                ("horizontal", 752.0, 116.0),
                ("list", 752.0, 46.0),
                ("vertical", 364.0, 390.0),
                ("cube", 170.0, 114.0),
            ],
        ),
        (
            "linked-doc",
            BlockSpec::EmbedLinkedDoc {
                page_id: "linked-page".into(),
                style: "horizontal".into(),
                caption: String::new(),
            },
            &[
                ("horizontal", 752.0, 116.0),
                ("list", 752.0, 46.0),
                ("vertical", 364.0, 390.0),
                ("cube", 170.0, 114.0),
            ],
        ),
        (
            "attachment",
            BlockSpec::Attachment {
                name: "Project Notes.txt".into(),
                size: 24_576,
                mime_type: "text/plain".into(),
                source_id: String::new(),
                caption: String::new(),
                embed: false,
            },
            &[("horizontalThin", 752.0, 80.0), ("cubeThick", 170.0, 132.0)],
        ),
    ];
    for (id, spec, choices) in fixtures {
        let (platform, app, win, hw) = open_card(id, spec, 1.0, [240.0, 220.0, 360.0, 120.0]);
        let tick = || {
            hw.request_frame();
            platform.run_until_parked();
        };
        let snap = || {
            app.update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
                .unwrap()
        };
        let click = |id: &str| {
            let b = snap().elements[id].bounds;
            hw.simulate_click(point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5)));
            tick();
        };
        let trigger = format!("{TOOLBAR}.media_style");
        let capture_themes = |scene: &str| {
            if std::env::var_os("EDGELESS_EVIDENCE_DIR").is_none() {
                return;
            }
            maybe_save_png(&app, win, &format!("{scene}-light.png"));
            app.update(|cx| win.update(cx, |v, _, cx| v.set_theme(PlaygroundTheme::Dark, cx)))
                .unwrap();
            tick();
            maybe_save_png(&app, win, &format!("{scene}-dark.png"));
            app.update(|cx| win.update(cx, |v, _, cx| v.set_theme(PlaygroundTheme::Light, cx)))
                .unwrap();
            tick();
        };
        let card_props = || {
            app.update(|cx| {
                let view = win.read(cx).unwrap();
                let card = view.page_snapshot().unwrap().block(id).unwrap();
                (
                    card.props["prop:style"].clone(),
                    card.props["prop:xywh"].clone(),
                )
            })
        };
        let original = card_props();
        for (idx, &(style, width, height)) in choices.iter().enumerate() {
            click(&trigger);
            let frame = snap();
            for &(key, _, _) in choices {
                let b = frame.elements[&format!("{TOOLBAR}.sub.style_{key}")].bounds;
                assert_eq!((b.width, b.height), (76.0, 76.0));
            }
            assert!(frame.elements[&format!("{TOOLBAR}.sub.style_{}", choices[0].0)].focused);
            if idx == 0 {
                capture_themes(&format!("edgeless-{id}"));
            }
            click(&format!("{TOOLBAR}.sub.style_{style}"));
            let (applied_style, frame) = card_props();
            assert_eq!(applied_style.as_str(), Some(style));
            let rect = super::parse_xywh(frame.as_str().unwrap()).unwrap();
            assert_eq!((rect.x, rect.y), (240.0, 220.0));
            assert_eq!((rect.w, rect.h), (width, height));
            app.update(|cx| {
                let view = win.read(cx).unwrap();
                let layout = view.edgeless.cached_surface_block_layout(id).unwrap();
                assert_eq!(layout.block(id).unwrap().body.content_height(), height);
            });
            if matches!(
                (id, style),
                ("linked-doc", "vertical") | ("attachment", "cubeThick")
            ) {
                capture_themes(&format!("edgeless-{id}-{style}"));
            }
            app.update(|cx| win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap()))
                .unwrap();
            tick();
            assert_eq!(card_props(), original);
        }
    }
}

type CardWindow = (
    std::rc::Rc<ui::HeadlessPlatform>,
    ui::ApplicationHandle,
    ui::WindowHandle<PlaygroundView>,
    ui::HeadlessWindow,
);

fn open_card(id: &str, spec: BlockSpec, scale: f64, frame: [f64; 4]) -> CardWindow {
    let platform = ui::HeadlessPlatform::new(1280, 800, 2.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let mut doc = DocState::new("card-styles", 101).unwrap();
    doc.workspace
        .create_page(HOME_PAGE_ID, "Card styles", 1)
        .unwrap();
    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Card styles".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)
        .unwrap();
    page.add_block(id, spec, Some("surface"), None, 3).unwrap();
    page.set_block_prop(id, "prop:xywh", wire_frame(frame), 3)
        .unwrap();
    if scale != 1.0 {
        page.set_block_prop(
            id,
            "prop:scale",
            SessionValue::Any(Any::Float64(scale.into())),
            3,
        )
        .unwrap();
    }
    page.stop_capturing().unwrap();

    let win = app.update(|cx| {
        cx.open_window(ui::WindowOptions::default(), |_, cx| {
            cx.new(|cx| {
                let mut v = PlaygroundView::with_options(
                    PlaygroundOptions { mode: PlaygroundMode::Edgeless, ..Default::default() },
                    cx,
                );
                v.set_document(doc, cx);
                let mut directory = crate::directory::InMemoryDocDirectory::with_namespace("card-styles");
                directory.upsert_preview(
                    crate::directory::EditorDocId::from("linked-page"),
                    crate::directory::EditorDocPreview {
                        title: "Project plan".into(),
                        snippet: "The project starts with a short discovery phase. The team will map the current workflow, identify the main constraints, and review the findings with the design and engineering leads.

The next milestone is a working prototype. The team will test the core flow on desktop and mobile, then use the results to plan the release.".into(),
                        updated_at_ms: 1_796_720_400_000,
                        revision: 1,
                    },
                );
                v.set_doc_directory(Box::new(directory));
                v.set_edgeless_camera(40.0, 20.0, 1.0, cx);
                v.edgeless_set_selection([id.into()], cx);
                v
            })
        })
    }).unwrap();
    let hw = platform.windows().into_iter().next().unwrap();
    hw.request_frame();
    platform.run_until_parked();
    (platform, app, win, hw)
}

fn wire_frame([x, y, w, h]: [f64; 4]) -> SessionValue {
    SessionValue::Any(Any::String(format!("[{x},{y},{w},{h}]")))
}

#[test]
fn changing_a_scaled_bookmark_style_resets_scale_and_undo_restores_its_frame() {
    let id = "bookmark";
    let (platform, app, win, hw) = open_card(
        id,
        BlockSpec::Bookmark {
            url: "https://example.com".into(),
            title: Some("Project notes".into()),
            description: None,
        },
        2.0,
        [240.0, 220.0, 720.0, 240.0],
    );
    let read_style_frame_scale = || {
        app.update(|cx| {
            let view = win.read(cx).unwrap();
            let card = view.page_snapshot().unwrap().block(id).unwrap();
            let bounds = super::parse_xywh(card.props["prop:xywh"].as_str().unwrap()).unwrap();
            (
                card.props["prop:style"].as_str().unwrap().to_owned(),
                (bounds.w, bounds.h),
                card.props["prop:scale"].as_f64().unwrap(),
            )
        })
    };
    let apply = |action| {
        app.update(|cx| win.update(cx, |v, _, cx| v.apply_edgeless_element_action(action, cx)))
            .unwrap();
        hw.request_frame();
        platform.run_until_parked();
    };
    let original = read_style_frame_scale();
    assert_eq!(original, ("horizontal".into(), (720.0, 240.0), 2.0));
    apply(EdgelessElementAction::MediaSetCardStyle("list".into()));
    let list = ("list".into(), (752.0, 46.0), 1.0);
    assert_eq!(read_style_frame_scale(), list);
    apply(EdgelessElementAction::MediaSetScale(1.0));
    assert_eq!(read_style_frame_scale(), list);
    app.update(|cx| win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap()))
        .unwrap();
    assert_eq!(read_style_frame_scale(), original);
}

#[test]
fn edgeless_linked_doc_scale_uses_stored_geometry_and_supports_custom_input_undo_and_reopen() {
    const ID: &str = "linked-card";
    const NEIGHBOR: &str = "neighbor";
    const SCALE: &str = "chrome.edgeless_element_toolbar.media_scale";
    const INPUT: &str = "chrome.edgeless_element_toolbar.sub.scale_input";
    const BEFORE: [f64; 4] = [240.125, 220.625, 364.0, 390.0];
    const HALF: [f64; 4] = [240.125, 220.625, 182.0, 195.0];
    const CUSTOM: [f64; 4] = [240.125, 220.625, 273.0, 292.5];
    const PEER: [f64; 4] = [680.0, 220.625, 364.0, 390.0];

    let spec = BlockSpec::EmbedLinkedDoc {
        page_id: "linked-page".into(),
        style: "vertical".into(),
        caption: String::new(),
    };
    let (platform, app, win, hw) = open_card(ID, spec.clone(), 1.0, BEFORE);
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edit_page(cx, move |p| {
                p.add_block(NEIGHBOR, spec, Some("surface"), None, 4)?;
                p.set_block_prop(NEIGHBOR, "prop:xywh", wire_frame(PEER), 4)?;
                Ok(())
            })
            .unwrap();
            v.edgeless_set_selection([ID.into(), NEIGHBOR.into()], cx);
        })
        .unwrap();
    });
    let press = |id| click(&app, win, &hw, &platform, id);
    let key = |key| keystroke(&app, win, &hw, &platform, key, Modifiers::default());
    let snap = || frame(&app, win, &hw);
    let check_doc = |expected: [f64; 4]| {
        app.update(|cx| {
            let view = win.read(cx).unwrap();
            let snap = view.page_snapshot().unwrap();
            for (id, expected) in [(ID, expected), (NEIGHBOR, PEER)] {
                let card = snap.block(id).unwrap();
                let raw = card.props["prop:xywh"].as_str().unwrap();
                assert_eq!(serde_json::from_str::<[f64; 4]>(raw).unwrap(), expected);
                assert!(!card.props.contains_key("prop:scale"));
            }
        });
    };
    assert!(!snap().elements.contains_key(SCALE));
    app.update(|cx| win.update(cx, |v, _, cx| v.edgeless_set_selection([], cx)))
        .unwrap();
    press("edgeless.block.linked-card");
    assert_eq!(snap().elements[SCALE].text.as_deref(), Some("100%"));
    maybe_save_png(&app, win, "card-scale-before-action.png");
    press(SCALE);
    let menu = snap();
    for percent in [50, 100, 200] {
        let row = &menu.elements[&format!("{TOOLBAR}.sub.scale_{percent}")];
        assert_eq!(row.text.as_deref(), Some(format!("{percent}%").as_str()));
    }
    assert!(
        !menu
            .elements
            .contains_key(&format!("{TOOLBAR}.sub.scale_75"))
    );
    maybe_save_png(&app, win, "card-scale-menu.png");
    press("chrome.edgeless_element_toolbar.sub.scale_50");
    check_doc(HALF);
    let after = snap();
    assert_eq!(after.elements[SCALE].text.as_deref(), Some("50%"));
    let card = &after.elements["edgeless.block.linked-card"].bounds;
    assert_eq!((card.width, card.height), (182.0, 195.0));
    let peer = &after.elements["edgeless.block.neighbor"].bounds;
    assert_eq!((peer.width, peer.height), (364.0, 390.0));
    maybe_save_png(&app, win, "card-scale-half.png");
    press(SCALE);
    press(INPUT);
    key("2");
    key("escape");
    check_doc(HALF);
    assert!(!snap().elements.contains_key(INPUT));
    press(SCALE);
    press(INPUT);
    for value in ["7", "5", "enter"] {
        key(value);
    }
    check_doc(CUSTOM);
    assert_eq!(snap().elements[SCALE].text.as_deref(), Some("75%"));
    app.update(|cx| win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap()))
        .unwrap();
    check_doc(HALF);
    app.update(|cx| win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap()))
        .unwrap();
    check_doc(BEFORE);
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.history(true, w, cx).unwrap();
            let update = v.page_mut().unwrap().encode_update_v1().unwrap();
            let mut reopened = DocState::new("reopened", 102).unwrap();
            reopened
                .workspace
                .create_page(HOME_PAGE_ID, "Card styles", 1)
                .unwrap();
            reopened
                .workspace
                .ensure_page(HOME_PAGE_ID)
                .unwrap()
                .apply_remote_update_v1(&update)
                .unwrap();
            v.set_document(reopened, cx);
            v.set_edgeless_camera(40.0, 20.0, 1.0, cx);
            v.edgeless_set_selection([ID.into()], cx);
        })
        .unwrap();
    });
    check_doc(HALF);
    assert_eq!(snap().elements[SCALE].text.as_deref(), Some("50%"));
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.set_edgeless_readonly(true, w, cx);
            v.apply_edgeless_element_action(EdgelessElementAction::MediaSetScale(2.0), cx);
        })
        .unwrap();
    });
    assert!(!snap().elements.contains_key(SCALE));
    check_doc(HALF);
}
