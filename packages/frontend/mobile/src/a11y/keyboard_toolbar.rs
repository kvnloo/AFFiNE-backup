//! Accessibility nodes for the software keyboard toolbar and its host actions.

use std::collections::BTreeMap;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
    AccessibilityTree,
};
use playground::PlaygroundView;

use super::SafeAreaMetrics;
use crate::state::MobileAppState;

pub(super) fn insert_nodes(
    state: &MobileAppState,
    (left, width, viewport_height): (f32, f32, f32),
    safe: SafeAreaMetrics,
    rtl: bool,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    children: &mut Vec<String>,
) {
    let toolbar_y = (viewport_height
        - safe.keyboard.max(safe.bottom)
        - playground::overlays::KEYBOARD_TOOLBAR_HEIGHT)
        .max(safe.top);
    for (editor_slot, actions) in [
        (false, &state.contrib_keyboard_toolbar_a11y),
        (true, &state.contrib_editor_keyboard_a11y),
    ] {
        for (index, &(id, label)) in actions.iter().enumerate() {
            let inset = if editor_slot {
                5.0 + index as f32 * 46.0
            } else {
                8.0 + index as f32 * 48.0
            };
            let x = if rtl == editor_slot {
                (width - inset - 44.0).max(0.0)
            } else {
                inset
            };
            let y = if editor_slot {
                toolbar_y + 4.0
            } else {
                (toolbar_y - 48.0).max(safe.top)
            };
            nodes.insert(
                id.to_owned(),
                AccessibilityNode {
                    id: id.to_owned(),
                    role: AccessibilityRole::Button,
                    name: label.to_owned(),
                    value: None,
                    state: AccessibilityState::default(),
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: left + x,
                        y,
                        width: 44.0,
                        height: 44.0,
                    },
                    children: Vec::new(),
                },
            );
            children.push(id.to_owned());
        }
    }
}

pub(super) fn measure_nodes(tree: &mut AccessibilityTree, editor: &PlaygroundView) {
    for (index, action) in editor
        .overlays()
        .keyboard_toolbar_host_actions()
        .iter()
        .enumerate()
    {
        if let Some(node) = tree.nodes.get_mut(action.id)
            && let Some(bounds) = editor.keyboard_toolbar_host_action_bounds(index)
        {
            node.bounds = AccessibilityBounds {
                x: bounds.origin.x.into(),
                y: bounds.origin.y.into(),
                width: bounds.size.width.into(),
                height: bounds.size.height.into(),
            };
        }
    }
}
