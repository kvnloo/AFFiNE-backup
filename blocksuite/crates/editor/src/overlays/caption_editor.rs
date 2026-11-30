//! In-place live editing state for a focused captioned block (`prop:caption`).

use std::ops::{Deref, DerefMut};

use blocksuite_playground_doc::read::BlockContent;

use crate::inline_input::AnchoredInlineInput;

use super::TableCellDragMode;

/// Return `Some(caption)` for every block flavour that owns a `prop:caption` slot.
pub fn block_caption_text(content: &BlockContent) -> Option<&str> {
    match content {
        BlockContent::Image { caption, .. }
        | BlockContent::Code { caption, .. }
        | BlockContent::Bookmark { caption, .. }
        | BlockContent::Attachment { caption, .. }
        | BlockContent::EmbedLinkedDoc { caption, .. }
        | BlockContent::EmbedSyncedDoc { caption, .. }
        | BlockContent::ExternalEmbed { caption, .. }
        | BlockContent::SurfaceRef { caption, .. } => Some(caption.as_str()),
        _ => None,
    }
}

/// Focused caption editor edited directly in place under any captioned block.
#[derive(Clone, Debug)]
pub struct InlineCaptionEditor {
    pub block_id: String,
    pub anchored: AnchoredInlineInput,
    pub goal_x: Option<f32>,
    pub dragging: bool,
    pub drag_mode: TableCellDragMode,
}

impl Deref for InlineCaptionEditor {
    type Target = AnchoredInlineInput;

    fn deref(&self) -> &Self::Target {
        &self.anchored
    }
}

impl DerefMut for InlineCaptionEditor {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.anchored
    }
}

impl InlineCaptionEditor {
    pub fn new(block_id: String, initial: String) -> Self {
        Self {
            block_id,
            anchored: AnchoredInlineInput::new(initial, false),
            goal_x: None,
            dragging: false,
            drag_mode: TableCellDragMode::Character,
        }
    }
}
