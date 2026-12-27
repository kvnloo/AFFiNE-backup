use ui::{Bounds, Pixels, TransformationMatrix};

use crate::block_flow::{FlowBlock, FlowLayout};

// Allow for ink outside the block box, including glyphs and decorations.
const BLOCK_PAINT_MARGIN: f32 = 128.0;

pub(super) fn visible_blocks(
    layout: &FlowLayout,
    viewport: Bounds<Pixels>,
    inner: Bounds<Pixels>,
    transform: TransformationMatrix,
    device_scale: f32,
) -> &[FlowBlock] {
    // The layout index starts at 64 blocks.
    if layout.blocks.len() < 64 {
        return &layout.blocks;
    }
    match visible_y_range(viewport, inner, transform, device_scale) {
        Some((top, bottom)) if top > bottom => &[],
        Some((top, bottom)) => FlowLayout::blocks_intersecting_y(layout, top, bottom),
        None => &layout.blocks,
    }
}

fn visible_y_range(
    viewport: Bounds<Pixels>,
    inner: Bounds<Pixels>,
    transform: TransformationMatrix,
    device_scale: f32,
) -> Option<(f32, f32)> {
    let [[sx, skew_x], [skew_y, sy]] = transform.rotation_scale;
    let [tx, ty] = transform.translation;
    let determinant = sx * sy;
    if skew_x != 0.0
        || skew_y != 0.0
        || sx <= 0.0
        || sy <= 0.0
        || !(determinant.is_finite() && determinant > 1e-12)
        || !tx.is_finite()
        || !ty.is_finite()
        || !(device_scale.is_finite() && device_scale > 0.0)
    {
        return None;
    }

    let origin = f32::from(inner.origin.y);
    let height = f32::from(inner.size.height);
    let screen_top = f32::from(viewport.origin.y);
    let screen_bottom = f32::from(viewport.bottom());
    // Include device pixel rounding and rounding in the transform at large coordinates.
    let screen_margin = 2.0 / device_scale
        + 8.0 * f32::EPSILON * (screen_top.abs().max(screen_bottom.abs()) + ty.abs());
    let top = (screen_top - screen_margin - ty) / sy - origin;
    let bottom = (screen_bottom + screen_margin - ty) / sy - origin;
    let paint_margin = BLOCK_PAINT_MARGIN + 8.0 * f32::EPSILON * (origin.abs() + height);
    if ![top, bottom, height, paint_margin]
        .into_iter()
        .all(f32::is_finite)
        || height < 0.0
        || screen_top >= screen_bottom
    {
        return None;
    }
    if height == 0.0 || bottom < 0.0 || top > height {
        return Some((1.0, 0.0));
    }
    let top = top.max(0.0) - paint_margin;
    let bottom = bottom.min(height) + paint_margin;
    (top.is_finite() && bottom.is_finite()).then_some((top, bottom))
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use ui::{ScaledPixels, point, px, size};

    use super::*;
    use crate::block_flow::BlockBody;
    use crate::edgeless::{EdgelessCamera, NOTE_CARD_PADDING};

    fn bounds(y: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(30.0), px(y)), size(px(800.0), px(h)))
    }

    fn layout(count: usize) -> FlowLayout {
        let body = Rc::new(BlockBody::test_paragraph(300.0, 18.0));
        FlowLayout {
            width: 300.0,
            height: count as f32 * 20.0,
            direction: ui::Direction::Ltr,
            stats: Default::default(),
            lookup: Default::default(),
            blocks: (0..count)
                .map(|i| FlowBlock {
                    block_id: i.to_string(),
                    is_title_block: false,
                    x: 0.0,
                    y: i as f32 * 20.0,
                    has_gutter_chevron: false,
                    args: Default::default(),
                    body: body.clone(),
                })
                .collect(),
        }
    }

    #[test]
    fn note_body_slice_matches_visible_blocks_in_draw_order_at_each_scale() {
        let layout = layout(1000);
        let note_y = -60.0;
        let body_y = note_y + NOTE_CARD_PADDING;
        let inner = bounds(body_y, layout.height);
        let view_y = 80.0;
        // The first and last visible blocks are both partly visible.
        let (first_y, last_y) = (4013.0, 4072.0);
        for (note_scale, zoom) in [(1.0, 1.0), (0.5, 4.0), (2.0, 0.25)] {
            let pan = note_y + note_scale * (NOTE_CARD_PADDING + first_y);
            let camera = EdgelessCamera::new(0.0, pan, zoom);
            let note_transform = TransformationMatrix::unit()
                .translate(point(ScaledPixels(0.0), ScaledPixels(note_y)))
                .scale(size(note_scale, note_scale))
                .translate(point(ScaledPixels(0.0), ScaledPixels(-note_y)));
            let transform = camera
                .to_transformation_matrix(point(px(30.0), px(view_y)))
                .compose(note_transform);
            let viewport = bounds(view_y, (last_y - first_y) * note_scale * zoom);
            let blocks = visible_blocks(&layout, viewport, inner, transform, 2.0);
            assert!(blocks.len() < 24, "{} candidates", blocks.len());
            let visible: Vec<_> = blocks
                .iter()
                .filter(|block| block.rect().bottom() >= first_y && block.y <= last_y)
                .map(|block| block.block_id.as_str())
                .collect();
            assert_eq!(visible, ["200", "201", "202", "203"]);
        }
    }

    #[test]
    fn note_body_slice_respects_the_inner_mask_and_empty_viewports() {
        let layout = layout(1000);
        let inner = bounds(24.0, 100.0);
        let transform = TransformationMatrix::unit();
        let blocks = visible_blocks(&layout, bounds(-10.0, 780.0), inner, transform, 1.0);
        assert_eq!(blocks.len(), 12);
        for viewport in [bounds(-200.0, 100.0), bounds(200.0, 100.0)] {
            assert!(visible_blocks(&layout, viewport, inner, transform, 1.0).is_empty());
        }
    }

    #[test]
    fn note_body_slice_keeps_the_full_layout_for_degenerate_geometry() {
        let layout = layout(1000);
        let inner = bounds(24.0, layout.height);
        let viewport = bounds(500.0, 100.0);
        for scale in [0.0, -1.0, 1e-9, f32::NAN, f32::INFINITY] {
            let transform = TransformationMatrix::unit().scale(size(scale, scale));
            assert_eq!(
                visible_blocks(&layout, viewport, inner, transform, 1.0).len(),
                1000
            );
        }
        let transform = TransformationMatrix {
            rotation_scale: [[1.0, 0.2], [0.0, 1.0]],
            ..TransformationMatrix::unit()
        };
        assert_eq!(
            visible_blocks(&layout, viewport, inner, transform, 1.0).len(),
            1000
        );
        assert_eq!(
            visible_blocks(
                &layout,
                bounds(f32::NAN, 100.0),
                inner,
                TransformationMatrix::unit(),
                1.0,
            )
            .len(),
            1000,
        );
        let short = self::layout(8);
        assert_eq!(
            visible_blocks(&short, viewport, inner, TransformationMatrix::unit(), 1.0).len(),
            8
        );
    }
}
