//! The group header and `Select all` of a grouped document list report their states to the
//! harness (`expanded`, `select_mode`, `checked`).

use ui_tokens::ThemeMode;

use super::tests::ExplorerShell;
use crate::DesktopAppState;

/// The states of `id` that the views recorded, as sorted `name=value` pairs.
fn state(shell: &ExplorerShell, id: &str) -> String {
    shell.update(|_, window, _| {
        let mut snap = window.frame_snapshot().clone();
        ui_kit::apply_snapshot_meta(&mut snap);
        let states = &snap.elements[id].state;
        let pairs = states
            .iter()
            .map(|(name, value)| format!("{name}={}", serde_json::to_string(value).unwrap()));
        pairs.collect::<Vec<_>>().join(" ")
    })
}

#[test]
fn group_header_and_select_all_report_collapse_and_selection_states() {
    let shell = ExplorerShell::open(
        1280,
        800,
        DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03"),
    );
    shell.click("desktop.explorer.display");
    shell.click("desktop.explorer.display.grouping");
    shell.click("desktop.explorer.display.group.tags");
    shell.key("escape");

    let header = "desktop.explorer.group_header.rust";
    let select = "desktop.explorer.group_select.rust";
    // (action, header states, `Select all` states)
    let cases: [(Option<&str>, &str, &str); 4] = [
        (
            None,
            "expanded=true",
            "checked=false expanded=true select_mode=false",
        ),
        (
            Some(header),
            "expanded=false",
            "checked=false expanded=false select_mode=false",
        ),
        (
            Some(header),
            "expanded=true",
            "checked=false expanded=true select_mode=false",
        ),
        (
            Some(select),
            "expanded=true",
            "checked=true expanded=true select_mode=true",
        ),
    ];
    for (click, header_states, select_states) in cases {
        if let Some(id) = click {
            shell.click(id);
        }
        assert_eq!(state(&shell, header), header_states, "after {click:?}");
        assert_eq!(state(&shell, select), select_states, "after {click:?}");
    }
}
