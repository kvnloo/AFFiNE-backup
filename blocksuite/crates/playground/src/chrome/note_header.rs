//! Edgeless `EdgelessNoteHeader`, Active Note `20px` halo shadow, bottom `MoreIndicator`
//! fold/unfold control, and canvas `EmbedSyncedDoc` card top header bar.

use std::collections::HashMap;

use blocksuite_playground_doc::read::{BlockContent, BlockNode};
use ui::{
    AnyElement, BorderStyle, Bounds, Context, Corners, Edges, ElementId, FontWeight, Hsla,
    MouseButton, PathBuilder, Pixels, SharedString, Window, canvas, div, point, prelude::*, px,
    size,
};

use crate::{
    DocPanelTab, PlaygroundTheme, PlaygroundView,
    edgeless::{
        self, EDGELESS_VIEWPORT_ID, NOTE_CARD_PADDING, SpatialItemInfo, SpatialItemKind, WorldRect,
    },
    theme::{IconPaint, Palette},
};

const SNAPSHOT_IDS: bool = cfg!(any(test, feature = "harness"));

const HEADER_HEIGHT: f32 = 26.0;
const HEADER_GAP: f32 = 4.0;
const HEADER_BTN_SIZE: f32 = 24.0;
const PAGE_HEADER_BUTTON: f32 = 32.0;
const MORE_BTN_SIZE: f32 = 28.0;
const FADE_MASK_HEIGHT: f32 = 34.0;

#[derive(Clone, Copy)]
struct ActiveNoteFrameStyle {
    bounds: Bounds<Pixels>,
    card_r: f32,
    extra: f32,
    dark: bool,
}

#[derive(Clone, Copy)]
struct NoteScreenGeometry {
    sx: f32,
    sy: f32,
    sw: f32,
    sh: f32,
    scale: f32,
    zoom: f32,
    world_h: f32,
    radius: f32,
}

struct HeaderBarSpec<'a> {
    id: SharedString,
    block_id: &'a str,
    readonly: bool,
    bounds: (f32, f32, f32, f32),
    scale: f32,
    px_pad: f32,
    title_size: f32,
    icon_size: f32,
    border_col: Hsla,
    icon_name: &'static str,
    title: &'a str,
    title_color: Hsla,
    bold: bool,
    leading: Option<AnyElement>,
    trailing: Vec<AnyElement>,
    snapshot_id: Option<String>,
}

fn icon_canvas(icon_name: &'static str, size_px: f32, color: Hsla) -> AnyElement {
    let painter = move |bounds, (), window: &mut Window, cx: &mut ui::App| {
        IconPaint::named(icon_name).paint(bounds, color, window, cx);
    };
    canvas(|_, _, _| (), painter)
        .w(px(size_px))
        .h(px(size_px))
        .flex_none()
        .into_any_element()
}

fn chevron_canvas(collapsed: bool, size_px: f32, color: Hsla) -> AnyElement {
    if collapsed {
        return icon_canvas("ArrowDownSmallIcon", size_px, color);
    }
    let painter = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut ui::App| {
        let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let mut pb = PathBuilder::stroke(px(1.6));
        pb.move_to(point(px(ox + w * 0.28), px(oy + h * 0.62)));
        pb.line_to(point(px(ox + w * 0.50), px(oy + h * 0.36)));
        pb.line_to(point(px(ox + w * 0.72), px(oy + h * 0.62)));
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    };
    canvas(|_, _, _| (), painter)
        .w(px(size_px))
        .h(px(size_px))
        .flex_none()
        .into_any_element()
}

fn header_icon_button(
    id: impl Into<ElementId>,
    icon: (&'static str, Hsla),
    palette: &Palette,
    scale: f32,
    snapshot_id: Option<String>,
    on_click: impl Fn(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>) + 'static,
    cx: &mut Context<PlaygroundView>,
) -> AnyElement {
    let hover_bg = palette.hover;
    let listener = cx.listener(move |this, _, window, cx| {
        cx.stop_propagation();
        on_click(this, window, cx);
    });
    let mut btn = div()
        .id(id)
        .w(px(PAGE_HEADER_BUTTON * scale))
        .h(px(PAGE_HEADER_BUTTON * scale))
        .flex_none()
        .rounded(px(4.0 * scale));
    btn = btn
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg));
    btn = btn
        .child(icon_canvas(icon.0, 24.0 * scale, icon.1))
        .on_mouse_down(MouseButton::Left, listener);
    if let Some(sid) = snapshot_id {
        btn = btn.snapshot(sid, Some(EDGELESS_VIEWPORT_ID));
    }
    btn.into_any_element()
}

fn docked_header_bar(
    spec: HeaderBarSpec<'_>,
    palette: &Palette,
    cx: &mut Context<PlaygroundView>,
) -> AnyElement {
    let display = if spec.title.trim().is_empty() {
        "Untitled".to_string()
    } else {
        spec.title.trim().to_string()
    };
    let fw = if spec.bold {
        FontWeight::SEMIBOLD
    } else {
        FontWeight::MEDIUM
    };
    let scale = spec.scale;
    let label = div()
        .flex_1()
        .min_w(px(0.0))
        .text_size(px(spec.title_size * scale))
        .font_weight(fw)
        .text_color(spec.title_color)
        .truncate()
        .child(display.clone());
    let left_row = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .items_center()
        .overflow_hidden()
        .gap(px(4.0 * scale))
        .children(spec.leading)
        .child(icon_canvas(
            spec.icon_name,
            spec.icon_size * scale,
            palette.icon,
        ))
        .child(label);
    let right_row = (!spec.trailing.is_empty()).then(|| {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.0 * scale))
            .children(spec.trailing)
    });
    let (fx, fy, fw, fh) = spec.bounds;
    let mut bar = div()
        .id(spec.id)
        .absolute()
        .left(px(fx))
        .top(px(fy))
        .w(px(fw))
        .h(px(fh));
    bar = bar
        .px(px(spec.px_pad * scale))
        .rounded(px(6.0 * scale))
        .bg(palette.panel.opacity(0.95));
    bar = bar
        .border(px(scale))
        .border_color(spec.border_col)
        .flex()
        .items_center()
        .gap(px(4.0 * scale))
        .child(left_row)
        .children(right_row);
    if !spec.readonly {
        let block_id = spec.block_id.to_string();
        bar = bar.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.handle_edgeless_header_bar_mouse_down(&block_id, window, cx);
            }),
        );
    }
    if let Some(sid) = spec.snapshot_id {
        bar = bar
            .snapshot(sid, Some(EDGELESS_VIEWPORT_ID))
            .snapshot_text(display);
    }
    bar.into_any_element()
}

fn full_overlay_canvas<F>(painter: F) -> AnyElement
where
    F: Fn(Bounds<Pixels>, (), &mut Window, &mut ui::App) + 'static,
{
    canvas(|_, _, _| (), painter)
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .size_full()
        .into_any_element()
}

fn note_resolved_fill(node: &BlockNode, theme: PlaygroundTheme, palette: &Palette) -> Hsla {
    node.props
        .get("prop:background")
        .and_then(|v| edgeless::resolve_edgeless_color(v, theme))
        .filter(|c| !c.is_transparent())
        .unwrap_or(palette.background)
}

fn paint_active_note_frame(style: ActiveNoteFrameStyle) -> AnyElement {
    let painter = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut ui::App| {
        let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
        let bx = ox + f32::from(style.bounds.origin.x);
        let by = oy + f32::from(style.bounds.origin.y);
        let bw = f32::from(style.bounds.size.width);
        let bh = f32::from(style.bounds.size.height);
        let alphas: [f32; 4] = if style.dark {
            [0.24, 0.16, 0.09, 0.04]
        } else {
            [0.045, 0.032, 0.020, 0.010]
        };
        let mut prev = 0.0_f32;
        for (idx, alpha) in alphas.into_iter().enumerate() {
            let spread = style.extra * ((idx + 1) as f32 / 4.0);
            let rb = Bounds::new(
                point(px(bx - spread), px(by - spread)),
                size(px(bw + spread * 2.0), px(bh + spread * 2.0)),
            );
            window.paint_quad(ui::quad(
                rb,
                Corners::all(px(style.card_r + spread * 0.45)),
                ui::transparent_black(),
                Edges::all(px((spread - prev).max(0.5))),
                ui::hsla(0.0, 0.0, 0.0, alpha),
                BorderStyle::Solid,
            ));
            prev = spread;
        }
    };
    full_overlay_canvas(painter)
}

fn paint_note_collapse_fade(geom: NoteScreenGeometry, note_bg: Hsla) -> AnyElement {
    let grad_h = FADE_MASK_HEIGHT.min(geom.sh * 0.45).round();
    let gx = (geom.sx + 1.0).round();
    let gy = (geom.sy + geom.sh - grad_h - 1.0).round();
    let gw = (geom.sw - 2.0).max(1.0).round();
    let corner_r = (geom.radius * geom.scale * geom.zoom).max(2.0);
    let painter = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut ui::App| {
        let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
        let steps = 8_usize;
        let step_h = (grad_h / steps as f32).max(1.0);
        for i in 0..steps {
            let t = (i + 1) as f32 / steps as f32;
            let y = oy + gy + i as f32 * step_h;
            let h = if i + 1 == steps {
                (oy + gy + grad_h - y).max(1.0)
            } else {
                step_h + 0.5
            };
            let corners = if i + 1 == steps {
                Corners {
                    top_left: px(0.0),
                    top_right: px(0.0),
                    bottom_left: px(corner_r),
                    bottom_right: px(corner_r),
                }
            } else {
                Corners::all(px(0.0))
            };
            window.paint_quad(ui::quad(
                Bounds::new(point(px(ox + gx), px(y)), size(px(gw), px(h))),
                corners,
                note_bg.opacity(t * t * 0.96),
                Edges::all(px(0.0)),
                ui::transparent_black(),
                BorderStyle::Solid,
            ));
        }
    };
    full_overlay_canvas(painter)
}

impl PlaygroundView {
    /// BlockSuite `0.27.5` Active Note expanded outer frame padding (`20px` unscaled world units).
    pub(crate) const ACTIVE_NOTE_EXTRA_PADDING: f32 = 20.0;

    fn note_screen_geometry(&self, item: &SpatialItemInfo, radius: f32) -> NoteScreenGeometry {
        let origin = point(px(0.0), px(0.0));
        let tl = self
            .edgeless
            .camera
            .world_to_screen(point(px(item.rect.x), px(item.rect.y)), origin);
        let zoom = self.edgeless.camera.zoom;
        NoteScreenGeometry {
            sx: f32::from(tl.x),
            sy: f32::from(tl.y),
            sw: item.rect.w * zoom,
            sh: item.rect.h * zoom,
            scale: item.scale,
            zoom,
            world_h: (item.rect.h / item.scale.max(0.1)).max(1.0),
            radius,
        }
    }

    fn build_more_indicator(
        &self,
        note_id: &str,
        geom: NoteScreenGeometry,
        collapsed: bool,
        palette: &Palette,
        vp: (f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bx = (geom.sx + (geom.sw - MORE_BTN_SIZE) * 0.5).round();
        let by = (geom.sy + geom.sh - MORE_BTN_SIZE - 4.0).round();
        let fully_visible =
            bx >= 0.0 && by >= 0.0 && bx + MORE_BTN_SIZE <= vp.0 && by + MORE_BTN_SIZE <= vp.1;
        let hover_bg = palette.hover;
        let note_id_owned = note_id.to_string();
        let shadows = palette.theme.shadows("--affine-toolbar-shadow");
        let listener = cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.toggle_note_more_collapse(&note_id_owned, Some(window), cx);
        });
        let mut pill = div()
            .id(SharedString::from(format!("note-more-{note_id}")))
            .absolute()
            .left(px(bx))
            .top(px(by))
            .w(px(MORE_BTN_SIZE))
            .h(px(MORE_BTN_SIZE));
        pill = pill
            .rounded(px(MORE_BTN_SIZE * 0.5))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer();
        pill = pill
            .hover(move |s| s.bg(hover_bg))
            .child(chevron_canvas(collapsed, 16.0, palette.icon))
            .on_mouse_down(MouseButton::Left, listener);
        if !shadows.is_empty() {
            pill = pill.shadow(shadows.into());
        }
        if SNAPSHOT_IDS && fully_visible {
            pill = pill.snapshot(
                format!("edgeless.note.{note_id}.more_indicator"),
                Some(EDGELESS_VIEWPORT_ID),
            );
        }
        pill.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn build_page_note_header(
        &self,
        note_id: &str,
        geom: NoteScreenGeometry,
        flags: (bool, bool, bool),
        can_fold: bool,
        readonly: bool,
        doc_title: &str,
        frame_pills: &[(f32, f32, f32, f32)],
        palette: &Palette,
        vp: (f32, f32),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (folded_only, is_active, _) = flags;
        let (hx, hy, hw, hh) = Self::compute_page_note_header_bounds(
            (geom.sx, geom.sy, geom.sw, geom.sh),
            geom.scale,
            geom.zoom,
            flags,
            frame_pills,
        )?;

        let vis = hx >= 0.0 && hy >= 0.0 && hx + hw <= vp.0 && hy + hh <= vp.1;
        let scale = hh / Self::PAGE_NOTE_HEADER_HEIGHT;
        let model_width = hw / scale;
        let leading = can_fold.then(|| {
            let id_fold = note_id.to_string();
            header_icon_button(
                SharedString::from(format!("note-hdr-fold-{note_id}")),
                (
                    if folded_only {
                        "ToggleRightIcon"
                    } else {
                        "ToggleDownIcon"
                    },
                    palette.icon,
                ),
                palette,
                scale,
                (SNAPSHOT_IDS && vis).then(|| format!("edgeless.note.{note_id}.header.toggle")),
                move |this, window, cx| {
                    this.toggle_note_header_collapse(&id_fold, Some(window), cx);
                },
                cx,
            )
        });
        let mut trailing = Vec::new();
        if model_width >= 156.0 {
            trailing.push(header_icon_button(
                SharedString::from(format!("note-hdr-info-{note_id}")),
                ("InformationIcon", palette.icon),
                palette,
                scale,
                (SNAPSHOT_IDS && vis).then(|| format!("edgeless.note.{note_id}.header.info")),
                move |this, _, cx| {
                    this.set_doc_panel_tab(Some(DocPanelTab::Info), cx);
                },
                cx,
            ));
        }
        if model_width >= 120.0 {
            let id_page = note_id.to_string();
            trailing.push(header_icon_button(
                SharedString::from(format!("note-hdr-page-{note_id}")),
                (
                    "LinkedPageIcon",
                    if is_active {
                        palette.brand
                    } else {
                        palette.icon
                    },
                ),
                palette,
                scale,
                (SNAPSHOT_IDS && vis)
                    .then(|| format!("edgeless.note.{note_id}.header.view_in_page")),
                move |this, window, cx| {
                    this.open_note_in_page(&id_page, window, cx);
                },
                cx,
            ));
        }
        Some(docked_header_bar(
            HeaderBarSpec {
                id: SharedString::from(format!("note-hdr-{note_id}")),
                block_id: note_id,
                readonly,
                bounds: (hx, hy, hw, hh),
                scale,
                px_pad: 7.0,
                title_size: 16.0,
                icon_size: 20.0,
                border_col: if is_active {
                    palette.brand.opacity(0.65)
                } else {
                    palette.border
                },
                icon_name: "PageIcon",
                title: doc_title,
                title_color: if is_active || folded_only {
                    palette.text_primary
                } else {
                    palette.text_secondary
                },
                bold: is_active || folded_only,
                leading,
                trailing,
                snapshot_id: (SNAPSHOT_IDS && vis)
                    .then(|| format!("edgeless.note.{note_id}.header")),
            },
            palette,
            cx,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_embed_synced_header(
        &self,
        block_id: &str,
        page_id: &str,
        geom: NoteScreenGeometry,
        readonly: bool,
        palette: &Palette,
        vp: (f32, f32),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if geom.sw < 96.0 {
            return None;
        }
        let hx = geom.sx.round();
        let hw = geom.sw.round();
        let hh = HEADER_HEIGHT;
        let hy = if geom.sy >= hh + HEADER_GAP {
            (geom.sy - hh - HEADER_GAP).round()
        } else {
            (geom.sy + 4.0).round()
        };
        let vis = hx >= 0.0 && hy >= 0.0 && hx + hw <= vp.0 && hy + hh <= vp.1;
        let title = self.resolve_embed_doc_title(page_id);
        let compact = hw < 170.0;
        let open_w = if compact { HEADER_BTN_SIZE } else { 56.0 };
        let target_id = page_id.to_string();
        let hover_bg = palette.hover;
        let listener = cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.open_embed_header_doc(&target_id, Some(window), cx);
        });
        let mut open_btn = div()
            .id(SharedString::from(format!("embed-hdr-open-{block_id}")))
            .w(px(open_w))
            .h(px(HEADER_BTN_SIZE))
            .flex_none();
        open_btn = open_btn
            .rounded(px(4.0))
            .px(px(if compact { 0.0 } else { 6.0 }))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .cursor_pointer();
        open_btn = open_btn
            .hover(move |s| s.bg(hover_bg))
            .child(icon_canvas("LinkIcon", 12.0, palette.brand))
            .on_mouse_down(MouseButton::Left, listener);
        if !compact {
            open_btn = open_btn.child(
                div()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.brand)
                    .child("Open"),
            );
        }
        if SNAPSHOT_IDS && vis {
            open_btn = open_btn.snapshot(
                format!("edgeless.block.{block_id}.header.open"),
                Some(EDGELESS_VIEWPORT_ID),
            );
        }

        Some(docked_header_bar(
            HeaderBarSpec {
                id: SharedString::from(format!("embed-hdr-{block_id}")),
                block_id,
                readonly,
                bounds: (hx, hy, hw, hh),
                scale: 1.0,
                px_pad: 6.0,
                title_size: 12.0,
                icon_size: 14.0,
                border_col: palette.border,
                icon_name: "LinkedPageIcon",
                title: &title,
                title_color: palette.text_secondary,
                bold: false,
                leading: None,
                trailing: vec![open_btn.into_any_element()],
                snapshot_id: (SNAPSHOT_IDS && vis)
                    .then(|| format!("edgeless.block.{block_id}.header")),
            },
            palette,
            cx,
        ))
    }

    pub(super) fn render_edgeless_note_headers(
        &self,
        palette: &Palette,
        viewport_width: f32,
        viewport_height: f32,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(snap) = self.snapshot.as_ref() else {
            return Vec::new();
        };
        let Some(root) = snap.root.as_ref() else {
            return Vec::new();
        };
        let page_note = Self::page_note_with_header(root);
        let doc_title = snap.title().to_string();
        let active_edit_id = self
            .edgeless
            .authoring
            .editing_spatial_block()
            .and_then(|(id, is_note)| is_note.then(|| id.to_string()));
        let origin = point(px(0.0), px(0.0));
        let zoom = self.edgeless.camera.zoom.max(0.05);
        let vis = self
            .edgeless
            .camera
            .visible_world_bounds(size(px(viewport_width), px(viewport_height)));
        let margin = 80.0 / zoom;
        let cull = WorldRect::new(
            vis.x - margin,
            vis.y - margin,
            vis.w + margin * 2.0,
            vis.h + margin * 2.0,
        );

        let notes_by_id: HashMap<&str, &BlockNode> = root
            .children
            .iter()
            .filter(|n| matches!(n.content, BlockContent::Note { .. }))
            .map(|n| (n.id.as_str(), n))
            .collect();
        let surface_embeds: HashMap<&str, &str> = root
            .children
            .iter()
            .filter(|n| matches!(n.content, BlockContent::Surface { .. }))
            .flat_map(|s| s.children.iter())
            .filter_map(|c| match &c.content {
                BlockContent::EmbedSyncedDoc { page_id, .. } => {
                    Some((c.id.as_str(), page_id.as_str()))
                }
                _ => None,
            })
            .collect();
        let frame_pills: Vec<(f32, f32, f32, f32)> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|item| item.kind == SpatialItemKind::Frame)
            .filter_map(|item| {
                let pill = item.title_pill_rect?;
                let tl = self
                    .edgeless
                    .camera
                    .world_to_screen(point(px(pill.x), px(pill.y)), origin);
                Some((
                    f32::from(tl.x),
                    f32::from(tl.y),
                    pill.w * zoom,
                    pill.h * zoom,
                ))
            })
            .collect();
        let readonly = self.is_edgeless_write_readonly();
        let dark = self.theme == PlaygroundTheme::Dark;

        let mut elements = Vec::new();
        for item in self.edgeless.authoring.painted_items.iter() {
            if !item.rect.intersects(cull) {
                continue;
            }
            match item.kind {
                SpatialItemKind::Note => {
                    let Some(&node) = notes_by_id.get(item.id.as_str()) else {
                        continue;
                    };
                    let geom = self.note_screen_geometry(item, edgeless::note_border_radius(node));
                    let note_bg = note_resolved_fill(node, self.theme, palette);
                    let is_active = active_edit_id.as_deref() == Some(item.id.as_str());
                    let is_selected = self.edgeless.authoring.selection.contains(&item.id);
                    let collapse = edgeless::note_collapse(node);
                    let collapsed_h = edgeless::note_collapsed_height(node);
                    let can_fold = !readonly && !item.locked;
                    let has_header = page_note.is_some_and(|note| note.id == item.id);
                    let folded_only = has_header && Self::note_is_title_only(collapse, collapsed_h);
                    let layout_content_h = self
                        .edgeless
                        .cached_note_layout(&item.id)
                        .map(|l| l.height + 2.0 * NOTE_CARD_PADDING)
                        .unwrap_or(0.0);

                    if is_active {
                        let extra = Self::ACTIVE_NOTE_EXTRA_PADDING * geom.scale * geom.zoom;
                        elements.push(paint_active_note_frame(ActiveNoteFrameStyle {
                            bounds: Bounds::new(
                                point(px(geom.sx), px(geom.sy)),
                                size(px(geom.sw.max(1.0)), px(geom.sh.max(1.0))),
                            ),
                            card_r: geom.radius * geom.scale * geom.zoom,
                            extra,
                            dark,
                        }));
                    }
                    let show_fade =
                        !folded_only && collapse && layout_content_h > geom.world_h + 2.0;
                    if show_fade && geom.sh >= 48.0 && geom.sw >= 60.0 {
                        elements.push(paint_note_collapse_fade(geom, note_bg));
                    }
                    if can_fold
                        && !has_header
                        && collapsed_h.is_some_and(|h| h != f64::from(layout_content_h))
                        && geom.sh >= 36.0
                        && geom.sw >= 64.0
                    {
                        elements.push(self.build_more_indicator(
                            &item.id,
                            geom,
                            if collapse {
                                layout_content_h >= geom.world_h
                            } else {
                                collapsed_h.is_some_and(|h| h >= f64::from(geom.world_h))
                            },
                            palette,
                            (viewport_width, viewport_height),
                            cx,
                        ));
                    }
                    if has_header
                        && let Some(hdr) = self.build_page_note_header(
                            &item.id,
                            geom,
                            (folded_only, is_active, is_selected),
                            can_fold,
                            readonly,
                            &doc_title,
                            &frame_pills,
                            palette,
                            (viewport_width, viewport_height),
                            cx,
                        )
                    {
                        elements.push(hdr);
                    }
                }
                SpatialItemKind::SurfaceBlock => {
                    let Some(&page_id) = surface_embeds.get(item.id.as_str()) else {
                        continue;
                    };
                    let geom = self.note_screen_geometry(item, 8.0);
                    if let Some(hdr) = self.build_embed_synced_header(
                        &item.id,
                        page_id,
                        geom,
                        readonly,
                        palette,
                        (viewport_width, viewport_height),
                        cx,
                    ) {
                        elements.push(hdr);
                    }
                }
                _ => {}
            }
        }
        elements
    }
}
