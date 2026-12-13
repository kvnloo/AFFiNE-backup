//! Typing in the pane editor of a mounted shell.

use super::*;

#[test]
fn shell_keystroke_replaces_the_block_body_in_the_previous_page_layout() {
    let ui = Ui::new();
    ui.platform.advance_clock(Duration::from_millis(600));
    ui.select("p-1", 0, 0);
    let layout = || ui.view(|view, _, _| view.flow_layout().unwrap());
    let first = layout();
    let (buffer, blocks) = (first.blocks.as_ptr(), first.blocks.len());
    drop(first);
    let mut typed = String::new();
    for key in ["x", "y", "z"] {
        ui.view(|view, window, cx| view.replace_text_in_range(None, key, window, cx));
        ui.frame();
        typed.push_str(key);
        let layout = layout();
        // The shell keeps no other reference to the page layout, so the edit changes the
        // previous layout in place and lays out only the typed block.
        assert_eq!(layout.blocks.as_ptr(), buffer, "{typed}");
        assert_eq!(
            (layout.stats.laid_out, layout.stats.reused),
            (1, blocks - 1),
            "{typed}"
        );
        let shown = &layout.block("p-1").unwrap().body.plain;
        assert!(shown.starts_with(&typed), "{typed}: {shown}");
        assert!(ui.text("p-1").starts_with(&typed), "{typed}");
    }
}
