use std::{
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

use blocksuite_playground_doc::read::{BlockContent, BlockNode};
use ui::Window;

use super::{
    BlockBody, BlockFlow, FlowBlock, FlowInput, FlowKind, FlowLayout, FlowStats,
    rich_blocks::FlowEnvironment,
};

fn collect_image_targets<'a>(
    nodes: &'a [BlockNode],
    dirty_ids: &BTreeSet<String>,
    out: &mut HashMap<&'a str, &'a BlockNode>,
) {
    for node in nodes {
        if node.is_edgeless_only() {
            continue;
        }
        if dirty_ids.contains(&node.id) {
            out.insert(node.id.as_str(), node);
        }
        collect_image_targets(&node.children, dirty_ids, out);
    }
}

impl BlockFlow {
    /// Incrementally re-lay out only the Page-visible `affine:image` blocks named in `dirty_ids`
    /// over `prev`, updating downstream block `y` offsets only when an image height changes.
    ///
    /// Returns `None` if any target block cannot be patched linearly (caller falls back to
    /// [`Self::layout_changed`]).
    pub fn relayout_image_blocks(
        &mut self,
        prev: &FlowLayout,
        input: &FlowInput<'_>,
        dirty_ids: &BTreeSet<String>,
        window: &Window,
    ) -> Option<FlowLayout> {
        if dirty_ids.is_empty() {
            return Some(FlowLayout {
                blocks: prev.blocks.clone(),
                width: prev.width,
                height: prev.height,
                direction: prev.direction,
                stats: FlowStats {
                    laid_out: 0,
                    reused: prev.blocks.len(),
                },
            });
        }

        let root = input.snapshot.root.as_ref()?;
        let mut targets: HashMap<&str, &BlockNode> = HashMap::with_capacity(dirty_ids.len());
        for child in &root.children {
            if child.is_edgeless_only() {
                continue;
            }
            match &child.content {
                BlockContent::Note { hidden: true, .. } => continue,
                BlockContent::Note { .. } => {
                    collect_image_targets(&child.children, dirty_ids, &mut targets);
                }
                _ => collect_image_targets(std::slice::from_ref(child), dirty_ids, &mut targets),
            }
        }

        let mut seen_visible = BTreeSet::new();
        let mut updates: Vec<(usize, Rc<BlockBody>, f32)> = Vec::new();
        let patched = self.with_pass(
            input,
            window,
            Some(dirty_ids),
            (0, BTreeSet::new()),
            None,
            |pass, env_fp| {
                // Only image bodies are laid out here, and they do not read the calendar flag.
                let env = FlowEnvironment::new(env_fp, false);
                for (idx, block) in prev.blocks.iter().enumerate() {
                    if !dirty_ids.contains(&block.block_id) {
                        continue;
                    }
                    let node = targets.get(block.block_id.as_str())?;
                    if block.body.kind != FlowKind::Image
                        || !matches!(node.content, BlockContent::Image { .. })
                    {
                        return None;
                    }
                    seen_visible.insert(block.block_id.as_str());
                    let new_body = pass.body_for(node, block.args, env);
                    let delta_h = new_body.height - block.body.height;
                    updates.push((idx, new_body, delta_h));
                }
                Some(())
            },
        );
        patched?;

        // Hidden blocks (collapsed under a heading/toggle) are not in `prev.blocks`; drop any
        // cached body so expanding later lays them out with the updated image slot.
        for id in dirty_ids {
            if !seen_visible.contains(id.as_str()) {
                self.bodies.remove(id);
            }
        }

        let laid_out = updates.len();
        let reused = prev.blocks.len().saturating_sub(laid_out);
        let mut blocks: Vec<FlowBlock> = prev.blocks.clone();
        if updates.is_empty() {
            return Some(FlowLayout {
                blocks,
                width: prev.width,
                height: prev.height,
                direction: prev.direction,
                stats: FlowStats {
                    laid_out: 0,
                    reused,
                },
            });
        }

        let any_height_changed = updates.iter().any(|(_, _, dh)| *dh != 0.0);
        if !any_height_changed {
            for (idx, new_body, _) in updates {
                blocks[idx].body = new_body;
            }
            return Some(FlowLayout {
                blocks,
                width: prev.width,
                height: prev.height,
                direction: prev.direction,
                stats: FlowStats { laid_out, reused },
            });
        }

        let first_idx = updates[0].0;
        let mut acc_dy = 0.0_f32;
        let mut update_cursor = 0usize;
        for (idx, block) in blocks.iter_mut().enumerate().skip(first_idx) {
            block.y += acc_dy;
            if let Some((target_idx, new_body, delta_h)) = updates.get(update_cursor)
                && *target_idx == idx
            {
                block.body = Rc::clone(new_body);
                acc_dy += *delta_h;
                update_cursor += 1;
            }
        }

        Some(FlowLayout {
            blocks,
            width: prev.width,
            height: prev.height + acc_dy,
            direction: prev.direction,
            stats: FlowStats { laid_out, reused },
        })
    }
}
