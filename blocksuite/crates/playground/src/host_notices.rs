use blocksuite_playground_doc::DocResult;
use ui::{App, Context, EntityId, Window};
use ui_kit::notification::Notification;

use crate::{PlaygroundMode, PlaygroundView};

/// A notice the host can show, or an instruction to close an obsolete Undo notice.
#[derive(Clone, Debug, PartialEq)]
pub enum HostNotice {
    Show {
        notification: Notification,
        undo: Option<UndoNotice>,
    },
    DismissUndo(UndoNotice),
}

/// Identifies the editor, page visit, and document state of one undo step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UndoNotice {
    editor: EntityId,
    page_generation: u64,
    session: u64,
    revision: u64,
}

pub type HostNoticeHandler = Box<dyn Fn(HostNotice, &mut App)>;

#[derive(Default)]
pub(super) struct HostNotices {
    handler: Option<HostNoticeHandler>,
    undo: Option<UndoNotice>,
}

impl PlaygroundView {
    /// Set the host callback for notice delivery and dismissal.
    ///
    /// The callback can run while the host updates the editor. Defer host entity updates.
    pub fn set_on_host_notice(&mut self, handler: HostNoticeHandler, cx: &mut Context<Self>) {
        self.dismiss_host_undo_notice(cx);
        if self.host_notices.handler.replace(handler).is_none() {
            let editor = cx.entity();
            App::observe(cx, &editor, |editor, app| {
                let view = editor.read(app);
                if view
                    .host_notices
                    .undo
                    .is_some_and(|undo| !view.can_undo_host_notice(undo))
                {
                    editor.update(app, |view, cx| view.dismiss_host_undo_notice(cx));
                }
            })
            .detach();
            cx.on_release(|view, app| view.dismiss_host_undo_notice(app))
                .detach();
        }
    }

    /// Show a notification after a successful edit. Set `with_undo` after an isolated undo step.
    pub(crate) fn emit_host_notice(
        &mut self,
        notification: Notification,
        with_undo: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.host_notices.handler.is_none() {
            return false;
        }
        let undo = if with_undo {
            self.dismiss_host_undo_notice(cx);
            let undo = self.undo_notice_at(cx.entity_id());
            self.host_notices.undo = undo;
            undo
        } else {
            None
        };
        if let Some(handler) = &self.host_notices.handler {
            handler(HostNotice::Show { notification, undo }, cx);
        }
        true
    }

    fn undo_notice_at(&self, editor: EntityId) -> Option<UndoNotice> {
        let page = self.page()?;
        let readonly = match self.mode {
            PlaygroundMode::Page => self.page_readonly,
            PlaygroundMode::Edgeless => self.page_readonly || self.edgeless_readonly,
        };
        (!readonly && page.can_undo()).then(|| UndoNotice {
            editor,
            page_generation: self.page_generation(),
            session: page.instance_id(),
            revision: page.revision(),
        })
    }

    /// Check the step again before delivery or before an action runs.
    pub fn can_undo_host_notice(&self, undo: UndoNotice) -> bool {
        self.host_notices.undo == Some(undo) && self.undo_notice_at(undo.editor) == Some(undo)
    }

    pub(crate) fn refresh_host_undo_notice(&mut self, app: &mut App) {
        if self
            .host_notices
            .undo
            .is_some_and(|undo| !self.can_undo_host_notice(undo))
        {
            self.dismiss_host_undo_notice(app);
        }
    }

    /// Close an Undo notice when the host hides or detaches this editor.
    pub fn dismiss_host_undo_notice(&mut self, app: &mut App) {
        if let Some(undo) = self.host_notices.undo.take()
            && let Some(handler) = &self.host_notices.handler
        {
            handler(HostNotice::DismissUndo(undo), app);
        }
    }

    /// Undo this notice's step if the same editor still shows it and no input method composes.
    pub fn undo_host_notice(
        &mut self,
        undo: UndoNotice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if !self.can_undo_host_notice(undo) || self.has_active_ime_composition(cx) {
            return Ok(false);
        }
        self.history(false, window, cx)?;
        Ok(true)
    }
}
