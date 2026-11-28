//! Host-shell embedding geometry (`canvas_rect` single source of truth for painting and input).

use ui::{AnyElement, Context, Pixels, Point, Size, Window, canvas, point, prelude::*, px, size};

use crate::{PlaygroundMode, PlaygroundView, TOPBAR_HEIGHT};

impl PlaygroundView {
    /// Override the viewport bounds when embedded inside a host shell (e.g. desktop or mobile).
    pub fn set_embedded_bounds(&mut self, width: f32, height: f32) {
        self.embedded_bounds = Some((width.max(1.0), height.max(1.0)));
    }

    /// Record the logical window origin `(origin_x, origin_y)` where a host shell embeds this view.
    pub fn set_embedded_origin(&mut self, origin_x: f32, origin_y: f32) {
        self.embedded_origin
            .set((origin_x.max(0.0), origin_y.max(0.0)));
    }

    /// Switch mode immediately without requiring a `Window` reference (used by host shells).
    pub fn set_mode_immediate(&mut self, mode: PlaygroundMode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            self.edgeless.camera_initialized = false;
            cx.notify();
        }
    }

    /// Select the active page id inside the workspace and rebuild layout/document snapshots.
    pub fn set_active_page_id(&mut self, page_id: &str, cx: &mut Context<Self>) {
        self.page_id = Some(page_id.to_string());
        self.refresh_document();
        cx.notify();
    }

    /// Single authoritative `(origin, size)` of the active editor canvas in window coordinates,
    /// unifying standalone topbar mode and host-embedded mode for both painting and input hit-testing.
    pub fn canvas_rect(&self, window: &Window) -> (Point<Pixels>, Size<Pixels>) {
        let vp = window.viewport_size();
        let (raw_w, raw_h) = self
            .embedded_bounds
            .unwrap_or((f32::from(vp.width), f32::from(vp.height)));
        let topbar = self.topbar_height();
        let (ox, oy) = if self.hide_chrome {
            self.embedded_origin.get()
        } else {
            (0.0, 0.0)
        };
        (
            point(px(ox), px(oy + topbar)),
            size(px(raw_w.floor()), px((raw_h - topbar).max(0.0).floor())),
        )
    }

    pub(crate) fn canvas_rect_cached(&self) -> (Point<Pixels>, Size<Pixels>) {
        let topbar = self.topbar_height();
        let (ox, oy) = if self.hide_chrome {
            self.embedded_origin.get()
        } else {
            (0.0, 0.0)
        };
        (
            point(px(ox), px(oy + topbar)),
            size(
                px(self.window_size.0),
                px((self.window_size.1 - topbar).max(0.0)),
            ),
        )
    }

    /// Monotonic revision counter bumped on every document edit in this view.
    pub fn doc_rev(&self) -> u64 {
        self.doc_rev
    }

    pub(crate) fn topbar_height(&self) -> f32 {
        if self.hide_chrome { 0.0 } else { TOPBAR_HEIGHT }
    }

    pub(crate) fn embedded_origin_probe(&self) -> AnyElement {
        let origin_cell = self.embedded_origin.clone();
        canvas(
            |bounds, _, _| bounds,
            move |bounds, _, _, _| {
                origin_cell.set((f32::from(bounds.origin.x), f32::from(bounds.origin.y)));
            },
        )
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .w(px(0.0))
        .h(px(0.0))
        .into_any_element()
    }
}
