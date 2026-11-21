//! Records of direct edits whose undo and redo can reuse the cached snapshot.

use std::collections::VecDeque;

const MAX_HISTORY_SPLICE_ORIGINS: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::session) enum DirectHistoryOp {
    Split,
    Merge,
}

impl DirectHistoryOp {
    pub(in crate::session) fn inverse(self) -> Self {
        match self {
            Self::Split => Self::Merge,
            Self::Merge => Self::Split,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::session) enum HistorySpliceOrigin {
    SplitMerge {
        transient_id: String,
        parent_id: String,
        survivor_id: String,
        expected_op: DirectHistoryOp,
    },
    /// The first edit moved `block_id` from `before_slot` to `after_slot` in `parent_id`.
    Reorder {
        parent_id: String,
        block_id: String,
        before_slot: usize,
        after_slot: usize,
    },
}

#[derive(Default)]
pub(in crate::session) struct HistorySpliceOriginTable {
    undo_origins: VecDeque<HistorySpliceOrigin>,
    redo_origins: VecDeque<HistorySpliceOrigin>,
}

impl HistorySpliceOriginTable {
    fn push_bounded(stack: &mut VecDeque<HistorySpliceOrigin>, origin: HistorySpliceOrigin) {
        stack.push_back(origin);
        while stack.len() > MAX_HISTORY_SPLICE_ORIGINS {
            stack.pop_front();
        }
    }

    pub(in crate::session) fn push_direct(&mut self, origin: HistorySpliceOrigin) {
        Self::push_bounded(&mut self.undo_origins, origin);
        self.redo_origins.clear();
    }

    pub(in crate::session) fn pop_for_history(
        &mut self,
        redo: bool,
    ) -> Option<HistorySpliceOrigin> {
        if redo {
            self.redo_origins.pop_back()
        } else {
            self.undo_origins.pop_back()
        }
    }

    pub(in crate::session) fn push_after_history(
        &mut self,
        redo: bool,
        origin: HistorySpliceOrigin,
    ) {
        let target = if redo {
            &mut self.undo_origins
        } else {
            &mut self.redo_origins
        };
        Self::push_bounded(target, origin);
    }

    pub(in crate::session) fn clear(&mut self) {
        self.undo_origins.clear();
        self.redo_origins.clear();
    }
}
