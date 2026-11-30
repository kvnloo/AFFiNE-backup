//! Layout reuse on a page of 10,000 paragraphs, one database and one table when only the view
//! state of one block changes: the pointer hover on a Calendar day or a Kanban lane, a Kanban
//! card drag with its commit, and the table focus.

use std::rc::Rc;

use blocksuite_editor::database::DatabaseAuthoringHitKind;
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

use crate::{
    HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme, PlaygroundView, overlays::InlineTargetEnd,
};

use super::{
    tests_dnd_motion::{mouse_down, mouse_move, mouse_up},
    tests_inline_and_overflow::build_roadmap_doc,
    tests_inline_and_popovers::open_authoring_window,
};

const PARAGRAPHS: usize = 10_000;
/// Laid-out bodies that are not the changed block: the title, each paragraph, and whichever of
/// the database and the table did not change.
const OTHER_BODIES: usize = PARAGRAPHS + 2;

#[test]
fn view_state_change_of_one_block_lays_out_only_that_block_among_10k_paragraphs() {
    // A preview revision that another test changes starts a layout pass of its own.
    let _global_lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (mut state, db_id) = build_roadmap_doc();
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.inner_mut()
            .begin_tx(y_octo::SessionTxOrigin::Untracked)
            .unwrap();
        let rows = vec![vec!["A".to_string(), "B".to_string()]];
        page.add_block("tbl", BlockSpec::Table { rows }, Some("p-note"), None, 6)
            .unwrap();
        for index in 0..PARAGRAPHS {
            page.add_block(
                format!("para-{index}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "A paragraph the pointer never changes.".into(),
                },
                Some("p-note"),
                None,
                7,
            )
            .unwrap();
        }
        page.inner_mut().commit_tx().unwrap();
    }
    let (platform, app, win, headless) = open_authoring_window(
        1280,
        1000,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..Default::default()
        },
        state,
    );
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };
    let layout = || app.update(|cx| win.read(cx).unwrap().flow_layout().expect("layout"));
    // `(laid_out, reused)` of the layout pass that `action` caused, or `None` when the page
    // kept its layout.
    let pass_of = |action: &dyn Fn()| {
        let before = layout();
        action();
        tick();
        let after = layout();
        (!Rc::ptr_eq(&before, &after)).then_some((after.stats.laid_out, after.stats.reused))
    };
    let update =
        |f: &dyn Fn(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>)| {
            app.update(|cx| win.update(cx, |v, w, cx| f(v, w, cx)).unwrap())
        };
    let hit_centers = |pred: &dyn Fn(&DatabaseAuthoringHitKind) -> bool| -> Vec<(f32, f32)> {
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let kinds: Vec<_> = v
                    .flow
                    .database_authoring_hits(&db_id)
                    .iter()
                    .filter(|hit| pred(&hit.kind))
                    .map(|hit| hit.kind.clone())
                    .collect();
                kinds
                    .iter()
                    .map(|kind| {
                        v.database_authoring_hit_screen_center(&db_id, w, |k| k == kind)
                            .expect("hit center")
                    })
                    .collect()
            })
            .unwrap()
        })
    };
    let one_block = Some((1, OTHER_BODIES));
    tick();
    assert_eq!(
        layout().blocks.len(),
        PARAGRAPHS + 3,
        "title, database, table and paragraphs"
    );

    // 1. Pointer hover on Calendar days and on Kanban lanes.
    type IsTarget = fn(&DatabaseAuthoringHitKind) -> bool;
    let hover_views: [(&str, IsTarget); 2] = [
        ("v-cal", |kind| {
            matches!(kind, DatabaseAuthoringHitKind::CalendarDayDropTarget { .. })
        }),
        ("v-unnamed-kanban", |kind| {
            matches!(kind, DatabaseAuthoringHitKind::KanbanLaneDropTarget { .. })
        }),
    ];
    for (view_id, is_target) in hover_views {
        update(&|v, _, cx| v.set_database_active_view(&db_id, view_id, cx));
        tick();
        let targets = hit_centers(&is_target);
        assert!(targets.len() >= 2, "{view_id}: {} targets", targets.len());
        let (first, second) = (targets[0], targets[1]);
        let off_block = (2.0, first.1);
        let moves = [
            ("enter the first target", first, one_block),
            (
                "stay in the first target",
                (first.0 + 3.0, first.1 + 3.0),
                None,
            ),
            ("go to the second target", second, one_block),
            ("leave the database", off_block, one_block),
            (
                "stay off the database",
                (off_block.0, off_block.1 + 9.0),
                None,
            ),
        ];
        for (step, (x, y), expected) in moves {
            assert_eq!(
                pass_of(&|| mouse_move(&headless, x, y, false)),
                expected,
                "{view_id}: {step}"
            );
        }
    }

    // 2. A Kanban card drag to another lane and its commit, still in the Kanban view.
    let card = hit_centers(
        &|kind| matches!(kind, DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. } if row_id == "r1"),
    )[0];
    let lanes =
        hit_centers(&|kind| matches!(kind, DatabaseAuthoringHitKind::KanbanLaneDropTarget { .. }));
    let lane = *lanes
        .iter()
        .max_by(|a, b| (a.0 - card.0).abs().total_cmp(&(b.0 - card.0).abs()))
        .unwrap();
    let database = || app.update(|cx| win.read(cx).unwrap().database_snapshot_data(&db_id));
    let before_drag = database();
    let mut passes = vec![pass_of(&|| mouse_down(&headless, card.0, card.1))];
    for step in 1..=4 {
        let t = step as f32 / 4.0;
        let (x, y) = (
            card.0 + (lane.0 - card.0) * t,
            card.1 + (lane.1 - card.1) * t,
        );
        passes.push(pass_of(&|| mouse_move(&headless, x, y, true)));
    }
    passes.push(pass_of(&|| mouse_up(&headless, lane.0, lane.1)));
    assert_ne!(
        database(),
        before_drag,
        "the drag must move the card to the other lane"
    );
    assert!(
        passes.contains(&one_block),
        "the drag must lay the database out again: {passes:?}"
    );
    for pass in passes.iter().flatten() {
        assert!(
            pass.0 <= 1 && pass.0 + pass.1 == OTHER_BODIES + 1,
            "a drag pass must lay out at most the database: {passes:?}"
        );
    }

    // 3. The table focus: a pass lays out the table that gets or loses the focus.
    assert_eq!(
        pass_of(&|| {
            update(&|v, w, cx| {
                v.focus_table_cell("tbl".into(), "row-0".into(), "col-0".into(), None, w, cx)
            })
        }),
        one_block,
        "focus a table cell"
    );
    assert_eq!(
        pass_of(&|| {
            update(&|v, w, cx| {
                v.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(w), Some(cx));
            })
        }),
        one_block,
        "leave the table"
    );
}
