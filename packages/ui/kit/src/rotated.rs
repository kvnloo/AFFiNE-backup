//! Paint an element turned around its center.
//!
//! A turn changes only the paint transformation, so layout, hit testing, and the bounds of the
//! element stay as they are. Drive the angle from a [`crate::ScalarTransition`] with a
//! [`crate::motion::MotionPreset`], for example a disclosure arrow that turns over 200 ms:
//!
//! ```ignore
//! use ui_kit::{MotionPolicy, ScalarTransition, motion::ROW_CHEVRON_ROTATE, rotated};
//!
//! // On toggle: 0 is collapsed, 1 is expanded.
//! turn.set_target(if expanded { 1.0 } else { 0.0 }, now_ms, ROW_CHEVRON_ROTATE, policy);
//! // While rendering: CSS `rotate(-90deg)` when collapsed, `none` when expanded.
//! let angle = (turn.sample(now_ms) - 1.0) * std::f32::consts::FRAC_PI_2;
//! if turn.is_active(now_ms) {
//!     window.request_animation_frame();
//! }
//! rotated(svg().data(icons::ARROW_DOWN_SMALL.svg.as_bytes()).size(px(16.0)), angle)
//! ```

use ui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, ScaledPixels, TransformationMatrix, Window, point, radians,
};

/// An element that paints its child turned by an angle around the center of the child.
pub struct Rotated {
    child: AnyElement,
    angle: f32,
}

/// Paint `child` turned by `angle` radians around its center. A positive angle turns clockwise on
/// the screen, as a CSS `rotate()` does.
pub fn rotated(child: impl IntoElement, angle: f32) -> Rotated {
    Rotated {
        child: child.into_any_element(),
        angle,
    }
}

impl Element for Rotated {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        app: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, app), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        self.child.prepaint(window, app);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        let center = bounds.center();
        let (x, y) = (f32::from(center.x), f32::from(center.y));
        let transform = TransformationMatrix::unit()
            .translate(point(ScaledPixels(x), ScaledPixels(y)))
            .rotate(radians(self.angle))
            .translate(point(ScaledPixels(-x), ScaledPixels(-y)));
        window.with_paint_transformation(transform, |window| self.child.paint(window, app));
    }
}
