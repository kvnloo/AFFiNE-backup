//! PlaygroundView implementation of the Edgeless floating `Element Toolbar`:
//! single-undo-step property updates and common actions across selected Shape / Note /
//! Connector / Text / Frame items.

use blocksuite_playground_doc::{
    read::{
        BlockContent, ColorValue, EndpointStyle, NoteDisplayMode, StrokeStyle, SurfaceElementKind,
    },
    session::PageDocSession,
};
use ui::{Context, Window, WindowTextSystem};
use y_octo::{AHashMap, Any, SessionValue};

use crate::PlaygroundView;

use super::{
    DragItemInitial, EdgelessElementAction, EdgelessElementToolbarHost, ElementColorSlot,
    ShapePreset, SpatialItemKind, element_toolbar_color::apply_color_to_element,
    is_neutral_shape_text_color, measure_surface_text_xywh, parse_custom_hex_color,
};

fn endpoint_style_wire(ep: EndpointStyle) -> &'static str {
    match ep {
        EndpointStyle::None => "None",
        EndpointStyle::Arrow => "Arrow",
        EndpointStyle::Triangle => "Triangle",
        EndpointStyle::Circle => "Circle",
        EndpointStyle::Diamond => "Diamond",
    }
}

fn stroke_style_wire(style: StrokeStyle) -> &'static str {
    match style {
        StrokeStyle::Solid => "solid",
        StrokeStyle::Dash => "dash",
        StrokeStyle::None => "none",
    }
}

fn shape_preset_wire(preset: ShapePreset) -> (&'static str, f64) {
    match preset {
        ShapePreset::Rect => ("rect", 0.0),
        ShapePreset::Ellipse => ("ellipse", 0.0),
        ShapePreset::Diamond => ("diamond", 0.0),
        ShapePreset::Triangle => ("triangle", 0.0),
        ShapePreset::RoundedRect => ("rect", 0.1),
    }
}

impl EdgelessElementToolbarHost for PlaygroundView {
    fn edgeless_element_action(
        &mut self,
        action: EdgelessElementAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            action,
            EdgelessElementAction::Rename | EdgelessElementAction::AddConnectorLabel
        ) {
            if let Some(id) = self
                .edgeless
                .authoring
                .single_selected()
                .map(|s| s.id.clone())
            {
                self.edgeless_element_color_picker = None;
                self.edgeless.authoring.open_sub_menu = None;
                self.edgeless_begin_inline_edit(&id, window, cx);
            }
            return;
        }
        self.apply_edgeless_element_action(action, cx);
    }
}

impl PlaygroundView {
    /// Apply one floating `Element Toolbar` action across the current Edgeless selection
    /// in a single atomic, undoable `structural_edit` transaction.
    pub fn apply_edgeless_element_action(
        &mut self,
        action: EdgelessElementAction,
        cx: &mut Context<Self>,
    ) {
        if self.is_edgeless_write_readonly() {
            return;
        }
        match action {
            EdgelessElementAction::ToggleColorPicker(slot) => {
                let same = self
                    .edgeless_element_color_picker
                    .as_ref()
                    .is_some_and(|(s, sel)| {
                        *s == slot && *sel == self.edgeless.authoring.selection
                    });
                self.edgeless.authoring.open_sub_menu = None;
                self.edgeless.authoring.custom_color_editing = false;
                self.edgeless.authoring.custom_color_hex.clear();
                self.edgeless_element_color_picker = if same {
                    None
                } else {
                    Some((slot, self.edgeless.authoring.selection.clone()))
                };
                cx.notify();
                return;
            }
            EdgelessElementAction::ToggleSubMenu(menu) => {
                self.edgeless_element_color_picker = None;
                self.edgeless.authoring.custom_color_editing = false;
                self.edgeless.authoring.custom_color_hex.clear();
                self.edgeless.authoring.open_sub_menu =
                    if self.edgeless.authoring.open_sub_menu == Some(menu) {
                        None
                    } else {
                        Some(menu)
                    };
                cx.notify();
                return;
            }
            EdgelessElementAction::BeginCustomColorInput => {
                self.edgeless.authoring.custom_color_editing = true;
                cx.notify();
                return;
            }
            EdgelessElementAction::ApplyCustomColor(slot) => {
                if let Some(hex) = parse_custom_hex_color(&self.edgeless.authoring.custom_color_hex)
                {
                    self.edgeless.authoring.custom_color_editing = false;
                    self.edgeless.authoring.custom_color_hex.clear();
                    self.apply_edgeless_element_action(
                        EdgelessElementAction::SetColor {
                            slot,
                            color: ColorValue::Single(hex),
                        },
                        cx,
                    );
                }
                return;
            }
            EdgelessElementAction::ToggleLock => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_toggle_lock_selection(cx);
                return;
            }
            EdgelessElementAction::BringToFront => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_reorder_selection(true, cx);
                return;
            }
            EdgelessElementAction::SendToBack => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_reorder_selection(false, cx);
                return;
            }
            EdgelessElementAction::Copy => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_copy_selection(false, cx);
                return;
            }
            EdgelessElementAction::Group => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_group_selection(cx);
                return;
            }
            EdgelessElementAction::Ungroup => {
                self.dismiss_edgeless_element_popovers();
                if !self.edgeless_ungroup_selection(cx) {
                    self.edgeless_ungroup_frame(cx);
                }
                return;
            }
            EdgelessElementAction::Align(op) => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_align_selection(op, cx);
                return;
            }
            EdgelessElementAction::InsertFrameIntoPage => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_insert_frame_into_page(cx);
                return;
            }
            EdgelessElementAction::SliceNoteAt(idx) => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_slice_selected_note(idx, cx);
                return;
            }
            EdgelessElementAction::SetMindmapLayout(layout) => {
                self.edgeless.authoring.open_sub_menu = None;
                self.edgeless_set_mindmap_layout(layout, cx);
                return;
            }
            EdgelessElementAction::SetMindmapStyle(style) => {
                self.edgeless.authoring.open_sub_menu = None;
                self.edgeless_set_mindmap_style(style, cx);
                return;
            }
            EdgelessElementAction::ToggleMindmapCollapse => {
                self.edgeless.authoring.open_sub_menu = None;
                self.edgeless_toggle_mindmap_collapse(cx);
                return;
            }
            EdgelessElementAction::AddMindmapChild => {
                self.edgeless_add_mindmap_node(true, cx);
                return;
            }
            EdgelessElementAction::AddMindmapSibling => {
                self.edgeless_add_mindmap_node(false, cx);
                return;
            }
            EdgelessElementAction::Rename | EdgelessElementAction::AddConnectorLabel => {
                return;
            }
            EdgelessElementAction::Delete => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_delete_selection(cx);
                return;
            }
            EdgelessElementAction::Duplicate => {
                self.dismiss_edgeless_element_popovers();
                let initial: Vec<DragItemInitial> = self
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .filter(|i| self.edgeless.authoring.selection.contains(&i.id) && !i.locked)
                    .map(|i| DragItemInitial {
                        id: i.id.clone(),
                        kind: i.kind,
                        surface_id: i.surface_id.clone(),
                        rect: i.rect,
                        rotate_deg: i.rotate_deg,
                        points: None,
                        connector_source: None,
                        connector_target: None,
                        connector_label_xywh: None,
                    })
                    .collect();
                if !initial.is_empty() {
                    self.edgeless_clone_items_by_delta(&initial, 24.0, 24.0, cx);
                }
                return;
            }
            _ => {}
        }

        if matches!(
            action,
            EdgelessElementAction::SetColor { .. }
                | EdgelessElementAction::SetFillColor(_)
                | EdgelessElementAction::SetStrokeColor(_)
                | EdgelessElementAction::SetTextColor(_)
        ) {
            self.edgeless_element_color_picker = None;
            self.edgeless.authoring.custom_color_editing = false;
        }
        if matches!(
            action,
            EdgelessElementAction::SetNoteShadow(_)
                | EdgelessElementAction::SetConnectorFrontEndpoint(_)
                | EdgelessElementAction::SetConnectorRearEndpoint(_)
                | EdgelessElementAction::FlipConnectorDirection
                | EdgelessElementAction::SetStrokeWidth(_)
                | EdgelessElementAction::SetFontSize(_)
        ) {
            self.edgeless.authoring.open_sub_menu = None;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let selected: Vec<(String, SpatialItemKind, Option<String>)> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|i| self.edgeless.authoring.selection.contains(&i.id) && !i.locked)
            .map(|i| (i.id.clone(), i.kind, i.surface_id.clone()))
            .collect();
        if selected.is_empty() {
            return;
        }
        let summary = super::summarize_element_toolbar(
            &snapshot,
            &self.edgeless.authoring,
            self.theme,
            &self.theme.palette(),
        );
        let next_scribbled = !summary.as_ref().is_some_and(|s| s.scribbled);
        let next_note_mode = if summary.as_ref().is_some_and(|s| s.note_in_page) {
            NoteDisplayMode::EdgelessOnly.as_str()
        } else {
            NoteDisplayMode::Both.as_str()
        };

        // Pre-read connector label styles and recompute SurfaceText bounds for font-size updates.
        let mut connector_label_styles: Vec<(String, Any)> = Vec::new();
        let mut surface_text_xywhs: Vec<(String, String)> = Vec::new();
        if let EdgelessElementAction::SetFontSize(fs) = &action
            && let Some(root) = snapshot.root.as_ref()
        {
            let ts = WindowTextSystem::new(cx.text_system().clone());
            for node in root.walk() {
                if let BlockContent::Surface { elements, .. } = &node.content {
                    for el in elements {
                        if !self.edgeless.authoring.selection.contains(&el.id) {
                            continue;
                        }
                        match &el.kind {
                            SurfaceElementKind::Connector(conn) => {
                                let mut map = AHashMap::default();
                                let color_any = match &conn.label_style.color {
                                    blocksuite_playground_doc::read::ColorValue::Single(s) => {
                                        Any::String(s.clone())
                                    }
                                    blocksuite_playground_doc::read::ColorValue::Themed {
                                        light,
                                        dark,
                                    } => {
                                        let mut c = AHashMap::default();
                                        c.insert("light".into(), Any::String(light.clone()));
                                        c.insert("dark".into(), Any::String(dark.clone()));
                                        Any::Object(Box::new(c))
                                    }
                                };
                                map.insert("color".into(), color_any);
                                map.insert("fontSize".into(), Any::Float64((*fs).into()));
                                map.insert(
                                    "fontFamily".into(),
                                    Any::String(conn.label_style.font_family.clone()),
                                );
                                map.insert(
                                    "fontWeight".into(),
                                    Any::String(conn.label_style.font_weight.clone()),
                                );
                                map.insert(
                                    "fontStyle".into(),
                                    Any::String(conn.label_style.font_style.clone()),
                                );
                                map.insert(
                                    "textAlign".into(),
                                    Any::String(conn.label_style.text_align.as_str().into()),
                                );
                                connector_label_styles
                                    .push((el.id.clone(), Any::Object(Box::new(map))));
                            }
                            SurfaceElementKind::Text(t) => {
                                let xywh = measure_surface_text_xywh(t, *fs, self.theme, &ts);
                                surface_text_xywhs
                                    .push((el.id.clone(), PageDocSession::format_xywh(xywh)));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        let mut flipped_connectors: Vec<(String, Any, Any)> = Vec::new();
        if matches!(action, EdgelessElementAction::FlipConnectorDirection)
            && let Some(root) = snapshot.root.as_ref()
        {
            for node in root.walk() {
                if let BlockContent::Surface { elements, .. } = &node.content {
                    for el in elements {
                        if !self.edgeless.authoring.selection.contains(&el.id) {
                            continue;
                        }
                        if let SurfaceElementKind::Connector(conn) = &el.kind {
                            let ep_to_any =
                                |ep: &blocksuite_playground_doc::read::ConnectorEndpoint| {
                                    let mut m = AHashMap::default();
                                    if let Some(id) = &ep.id {
                                        m.insert("id".into(), Any::String(id.clone()));
                                    }
                                    if let Some([x, y]) = ep.position {
                                        m.insert(
                                            "position".into(),
                                            Any::Array(vec![
                                                Any::Float64(x.into()),
                                                Any::Float64(y.into()),
                                            ]),
                                        );
                                    }
                                    Any::Object(Box::new(m))
                                };
                            flipped_connectors.push((
                                el.id.clone(),
                                ep_to_any(&conn.target),
                                ep_to_any(&conn.source),
                            ));
                        }
                    }
                }
            }
        }
        let mut auto_shape_text_ids = std::collections::HashSet::new();
        if matches!(
            action,
            EdgelessElementAction::SetColor {
                slot: ElementColorSlot::Fill,
                ..
            } | EdgelessElementAction::SetFillColor(_)
        ) && let Some(root) = snapshot.root.as_ref()
        {
            for node in root.walk() {
                if let BlockContent::Surface { elements, .. } = &node.content {
                    for el in elements {
                        if self.edgeless.authoring.selection.contains(&el.id)
                            && let SurfaceElementKind::Shape(s) = &el.kind
                            && is_neutral_shape_text_color(&s.color)
                        {
                            auto_shape_text_ids.insert(el.id.clone());
                        }
                    }
                }
            }
        }
        let mixed_highlighter_and_standard = selected
            .iter()
            .any(|(_, k, _)| *k == SpatialItemKind::Highlighter)
            && selected.iter().any(|(_, k, _)| {
                matches!(
                    k,
                    SpatialItemKind::Brush | SpatialItemKind::Shape | SpatialItemKind::Connector
                )
            });

        let now_ms = self.now_ms(cx) as u64;
        let Ok(page) = self.page_mut() else {
            return;
        };
        let commit_res = page.structural_edit(now_ms, move |page| {
            for (id, kind, surface_id) in &selected {
                match (&action, kind) {
                    (EdgelessElementAction::SetColor { slot, color }, _) => {
                        apply_color_to_element(
                            page,
                            id,
                            *kind,
                            surface_id.as_deref(),
                            *slot,
                            color,
                            false,
                            auto_shape_text_ids.contains(id),
                            now_ms,
                        )?;
                    }
                    (EdgelessElementAction::SetFillColor(token), _) => {
                        apply_color_to_element(
                            page,
                            id,
                            *kind,
                            surface_id.as_deref(),
                            ElementColorSlot::Fill,
                            &ColorValue::Single(token.clone()),
                            true,
                            auto_shape_text_ids.contains(id),
                            now_ms,
                        )?;
                    }
                    (EdgelessElementAction::SetStrokeColor(token), _) => {
                        apply_color_to_element(
                            page,
                            id,
                            *kind,
                            surface_id.as_deref(),
                            ElementColorSlot::Stroke,
                            &ColorValue::Single(token.clone()),
                            false,
                            false,
                            now_ms,
                        )?;
                    }
                    (EdgelessElementAction::SetTextColor(token), _) => {
                        apply_color_to_element(
                            page,
                            id,
                            *kind,
                            surface_id.as_deref(),
                            ElementColorSlot::Text,
                            &ColorValue::Single(token.clone()),
                            false,
                            false,
                            now_ms,
                        )?;
                    }
                    (
                        EdgelessElementAction::SetStrokeStyle(style),
                        SpatialItemKind::Shape | SpatialItemKind::Connector,
                    ) => {
                        if let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "strokeStyle",
                                SessionValue::Any(Any::String(stroke_style_wire(*style).into())),
                                now_ms,
                            )?;
                        }
                    }
                    (
                        EdgelessElementAction::SetStrokeWidth(width),
                        SpatialItemKind::Shape | SpatialItemKind::Connector,
                    ) => {
                        if !mixed_highlighter_and_standard && let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "strokeWidth",
                                SessionValue::Any(Any::Float64((*width).into())),
                                now_ms,
                            )?;
                        }
                    }
                    (
                        EdgelessElementAction::SetStrokeWidth(width),
                        SpatialItemKind::Brush | SpatialItemKind::Highlighter,
                    ) => {
                        if !mixed_highlighter_and_standard && let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "lineWidth",
                                SessionValue::Any(Any::Float64((*width).into())),
                                now_ms,
                            )?;
                        }
                    }
                    (EdgelessElementAction::ToggleRoughStyle, SpatialItemKind::Shape) => {
                        if let Some(sid) = surface_id {
                            let style = if next_scribbled {
                                "Scribbled"
                            } else {
                                "General"
                            };
                            page.set_surface_element_field(
                                sid,
                                id,
                                "shapeStyle",
                                SessionValue::Any(Any::String(style.into())),
                                now_ms,
                            )?;
                        }
                    }
                    (EdgelessElementAction::ToggleRoughStyle, SpatialItemKind::Connector) => {
                        if let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "rough",
                                SessionValue::Any(if next_scribbled {
                                    Any::True
                                } else {
                                    Any::False
                                }),
                                now_ms,
                            )?;
                        }
                    }
                    (EdgelessElementAction::SetShapeType(preset), SpatialItemKind::Shape) => {
                        if let Some(sid) = surface_id {
                            let (shape_type, radius) = shape_preset_wire(*preset);
                            page.set_surface_element_field(
                                sid,
                                id,
                                "shapeType",
                                SessionValue::Any(Any::String(shape_type.into())),
                                now_ms,
                            )?;
                            page.set_surface_element_field(
                                sid,
                                id,
                                "radius",
                                SessionValue::Any(Any::Float64(radius.into())),
                                now_ms,
                            )?;
                        }
                    }
                    (EdgelessElementAction::ToggleNoteDisplayMode, SpatialItemKind::Note) => {
                        page.set_block_prop(
                            id,
                            "prop:displayMode",
                            SessionValue::Any(Any::String(next_note_mode.into())),
                            now_ms,
                        )?;
                    }
                    (EdgelessElementAction::SetFontSize(fs), SpatialItemKind::Shape) => {
                        if let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "fontSize",
                                SessionValue::Any(Any::Float64((*fs).into())),
                                now_ms,
                            )?;
                        }
                    }
                    (EdgelessElementAction::SetFontSize(fs), SpatialItemKind::SurfaceText) => {
                        if let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "fontSize",
                                SessionValue::Any(Any::Float64((*fs).into())),
                                now_ms,
                            )?;
                            if let Some((_, xywh)) =
                                surface_text_xywhs.iter().find(|(tid, _)| tid == id)
                            {
                                page.set_surface_element_field(
                                    sid,
                                    id,
                                    "xywh",
                                    SessionValue::Any(Any::String(xywh.clone())),
                                    now_ms,
                                )?;
                            }
                        }
                    }
                    (EdgelessElementAction::SetFontSize(_), SpatialItemKind::Connector) => {
                        if let Some(sid) = surface_id
                            && let Some((_, style_any)) =
                                connector_label_styles.iter().find(|(cid, _)| cid == id)
                        {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "labelStyle",
                                SessionValue::Any(style_any.clone()),
                                now_ms,
                            )?;
                        }
                    }
                    (
                        EdgelessElementAction::SetTextAlign(align),
                        SpatialItemKind::Shape | SpatialItemKind::SurfaceText,
                    ) => {
                        if let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "textAlign",
                                SessionValue::Any(Any::String(align.as_str().into())),
                                now_ms,
                            )?;
                        }
                    }
                    (EdgelessElementAction::SetTextAlign(align), SpatialItemKind::EdgelessText) => {
                        page.set_block_prop(
                            id,
                            "prop:textAlign",
                            SessionValue::Any(Any::String(align.as_str().into())),
                            now_ms,
                        )?;
                    }
                    (EdgelessElementAction::SetConnectorMode(mode), SpatialItemKind::Connector) => {
                        if let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "mode",
                                SessionValue::Any(Any::Float64((*mode as i32 as f64).into())),
                                now_ms,
                            )?;
                        }
                    }
                    (
                        EdgelessElementAction::SetConnectorFrontEndpoint(ep),
                        SpatialItemKind::Connector,
                    ) => {
                        if let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "frontEndpointStyle",
                                SessionValue::Any(Any::String(endpoint_style_wire(*ep).into())),
                                now_ms,
                            )?;
                        }
                    }
                    (
                        EdgelessElementAction::SetConnectorRearEndpoint(ep),
                        SpatialItemKind::Connector,
                    ) => {
                        if let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "rearEndpointStyle",
                                SessionValue::Any(Any::String(endpoint_style_wire(*ep).into())),
                                now_ms,
                            )?;
                        }
                    }
                    (EdgelessElementAction::FlipConnectorDirection, SpatialItemKind::Connector) => {
                        if let Some(sid) = surface_id
                            && let Some((_, new_src, new_dst)) =
                                flipped_connectors.iter().find(|(cid, _, _)| cid == id)
                        {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "source",
                                SessionValue::Any(new_src.clone()),
                                now_ms,
                            )?;
                            page.set_surface_element_field(
                                sid,
                                id,
                                "target",
                                SessionValue::Any(new_dst.clone()),
                                now_ms,
                            )?;
                        }
                    }
                    (EdgelessElementAction::SetNoteShadow(shadow), SpatialItemKind::Note) => {
                        page.set_block_prop(
                            id,
                            "prop:edgeless.style.shadowType",
                            SessionValue::Any(Any::String(shadow.clone())),
                            now_ms,
                        )?;
                    }
                    _ => {}
                }
            }
            Ok(())
        });
        if let Ok(Some(commit)) = commit_res {
            self.did_edgeless_doc_commit(commit, cx);
        }
    }

    /// Currently open Edgeless element toolbar color picker slot, if any.
    pub fn edgeless_element_color_picker(&self) -> Option<ElementColorSlot> {
        self.edgeless_element_color_picker
            .as_ref()
            .filter(|(_, sel)| *sel == self.edgeless.authoring.selection)
            .map(|(slot, _)| *slot)
    }
}
