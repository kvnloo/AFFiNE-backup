//! Descriptions of the direct structural commits that the snapshot cache can apply.

/// A checked change of one child list that a caller can also apply to its own layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DirectTopologyPatch {
    Split {
        parent_id: String,
        slot: usize,
        edited_id: String,
        new_id: String,
    },
    Merge {
        target_id: String,
        source_parent_id: String,
        source_slot: usize,
        source_id: String,
    },
    /// One leaf moved between two slots of its parent. `new_slot` counts the children
    /// without the moved leaf.
    Reorder {
        parent_id: String,
        old_slot: usize,
        new_slot: usize,
    },
}

// The cache applies a `Reorder` patch from history as a `Reparent` hint with one parent.
pub(crate) enum DirectTopologyHint {
    History(DirectTopologyPatch),
    DeleteRange {
        parent_id: String,
        edited_id: Option<String>,
        removed_ids: Vec<String>,
    },
    Reparent {
        old_parent_id: String,
        new_parent_id: String,
        moved_id: String,
        old_slot: usize,
        new_slot: usize,
    },
    InsertBatch {
        parent_id: String,
        anchor_id: String,
        inserted_ids: Vec<String>,
        anchor_changed: bool,
        before: bool,
    },
}

impl DirectTopologyHint {
    pub(in crate::read) fn expects_new_split(&self, id: &str) -> bool {
        matches!(self, Self::History(DirectTopologyPatch::Split { new_id, .. }) if new_id == id)
    }
}

impl DirectTopologyPatch {
    pub(super) fn parent_id(&self) -> &str {
        match self {
            Self::Split { parent_id, .. } | Self::Reorder { parent_id, .. } => parent_id,
            Self::Merge {
                source_parent_id, ..
            } => source_parent_id,
        }
    }
}
