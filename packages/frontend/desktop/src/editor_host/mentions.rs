use affine_client::{
    AccountAccess, WorkspaceSyncStatus,
    mention_members::{MentionMembers, MentionQueue, MentionScope, MentionScopeRef},
    remote::{CommentDocMode, MentionInput, MentionOutcome, WorkspaceMembersPort},
};
use affine_i18n::Key;
use playground::{MentionInsertedEvent, PlaygroundMode, PlaygroundView};
use ui::{App, Context, Entity};
use ui_kit::notification::Notification;

use crate::DesktopShellView;

#[derive(Default)]
pub(super) struct DesktopMentions {
    port: Option<Box<dyn WorkspaceMembersPort>>,
    running: bool,
    online: bool,
    port_generation: u64,
    members: MentionMembers,
    notifications: MentionQueue<PendingMention>,
    history_preview: Option<(u64, ui::WeakEntity<PlaygroundView>)>,
}

struct PendingMention {
    scope: MentionScope,
    generation: u64,
    stored_instance: u64,
    source: ui::WeakEntity<PlaygroundView>,
    event: MentionInsertedEvent,
}

impl DesktopShellView {
    pub fn attach_mention_members_port(&mut self, port: Box<dyn WorkspaceMembersPort>) {
        let mentions = &mut self.editor_host.mentions;
        mentions.port_generation = mentions.port_generation.wrapping_add(1);
        mentions.port = Some(port);
        mentions.members.retry_reads();
    }

    fn mention_scope(&self) -> Option<MentionScope> {
        let (account, workspace, shell_id, _) = self.active_cloud_workspace()?;
        if self.cloud.active_access(&shell_id) != Some(AccountAccess::Active) {
            return None;
        }
        Some(MentionScope {
            account_generation: self.cloud.session_epochs.get(&account).copied(),
            account,
            workspace,
            workspace_generation: self.state.store.derived.workspace_visit,
            workspace_readonly: self.is_workspace_readonly(),
        })
    }

    fn update_inline_mention_scope(&mut self) -> bool {
        let workspace_id = &self.state.store.active_workspace().id;
        let scope = self
            .cloud
            .active_cloud_binding(workspace_id)
            .filter(|_| self.cloud.active_access(workspace_id) == Some(AccountAccess::Active))
            .map(|binding| MentionScopeRef {
                account: &binding.scope,
                workspace: &binding.remote_id,
                account_generation: self.cloud.session_epochs.get(&binding.scope).copied(),
                workspace_generation: self.state.store.derived.workspace_visit,
                workspace_readonly: self.is_workspace_readonly(),
            });
        let profile = scope
            .and_then(|scope| self.cloud.accounts.get(scope.account))
            .and_then(|account| account.profile.as_ref());
        let online = matches!(
            self.cloud.workspace_status(workspace_id),
            Some(
                WorkspaceSyncStatus::Synced
                    | WorkspaceSyncStatus::Syncing { .. }
                    | WorkspaceSyncStatus::Failed { .. }
            )
        );
        let mentions = &mut self.editor_host.mentions;
        let came_online = online && !mentions.online;
        if came_online {
            mentions.members.retry_reads();
        }
        mentions.online = online;
        let changed = mentions.members.sync_scope(
            scope,
            profile.and_then(|user| user.name.as_deref()),
            profile.and_then(|user| user.avatar_url.as_deref()),
        );
        for (id, directory) in &self.editor_host.directories {
            directory.set_mention_directory(
                (id == workspace_id).then(|| mentions.members.directory_ref()),
            );
        }
        changed || came_online
    }

    pub(crate) fn sync_inline_mention_context(&mut self, cx: &mut Context<Self>) {
        if self.update_inline_mention_scope() {
            if self.editor_host.mentions.members.publish() {
                self.wake_mention_editors(cx);
            }
            Self::defer_inline_mention_sync(cx);
        }
    }

    pub(super) fn defer_inline_mention_sync(cx: &mut Context<Self>) {
        let shell = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = shell.update(cx, |shell, cx| shell.sync_inline_mentions(cx));
        });
    }

    pub(crate) fn sync_inline_mentions(&mut self, cx: &mut Context<Self>) {
        self.update_inline_mention_scope();
        let workspace_id = &self.state.store.active_workspace().id;
        let history = self.inline_mention_history_preview();
        let mentions = &mut self.editor_host.mentions;
        mentions.members.begin_demand();
        if mentions.members.has_scope() {
            let editors = self
                .editor_host
                .pane_editors
                .values()
                .chain(self.editor_host.peek_editor.iter())
                .filter(|editor| &editor.workspace_id == workspace_id)
                .map(|editor| &editor.entity)
                .chain(history.iter());
            for entity in editors {
                let editor = entity.read(cx);
                if let Some(ids) = editor.mentioned_members() {
                    mentions.members.include_body(&ids);
                }
                if let Some((query, request)) = editor.mention_menu_request() {
                    mentions.members.include_menu(query, request);
                }
            }
        }
        mentions.members.finish_demand();
        let generation = mentions.members.generation();
        mentions
            .notifications
            .retain(|task| task.generation == generation);
        if mentions.members.publish() {
            self.wake_mention_editors(cx);
        }
        self.run_inline_mention_work(cx);
    }

    pub(super) fn enqueue_inline_mention(
        &mut self,
        event: MentionInsertedEvent,
        (scope, generation): (MentionScope, u64),
        source: &ui::WeakEntity<PlaygroundView>,
        cx: &mut Context<Self>,
    ) {
        if self.mention_scope().as_ref() != Some(&scope) || scope.account.user_id == event.member_id
        {
            return;
        }
        let pending = source
            .read_with(cx, |view, _| view.check_pending_mention(&event))
            .unwrap_or(Ok(false));
        if !self.report_mention_check(pending, cx) {
            return;
        }
        self.sync_editors_from_observer(cx);
        self.sync_inline_mentions(cx);
        if generation != self.editor_host.mentions.members.generation() {
            return;
        }
        let Some(entry) = self.state.store.get_doc(&event.doc_id) else {
            return;
        };
        let task = PendingMention {
            scope,
            generation,
            stored_instance: entry.session_instance_id(),
            source: source.clone(),
            event,
        };
        if self.inline_mention_current(&task, cx) {
            self.editor_host.mentions.notifications.enqueue(task);
            self.run_inline_mention_work(cx);
        }
    }

    fn inline_mention_current(&mut self, task: &PendingMention, cx: &mut Context<Self>) -> bool {
        let pending = self.check_inline_mention(task, cx);
        self.report_mention_check(pending, cx)
    }

    fn check_inline_mention(
        &self,
        task: &PendingMention,
        cx: &App,
    ) -> blocksuite_playground_doc::DocResult<bool> {
        if task.generation != self.editor_host.mentions.members.generation()
            || self.mention_scope().as_ref() != Some(&task.scope)
            || self
                .cloud
                .is_workspace_write_fenced(&task.scope.account, &task.scope.workspace)
            || !self.can_edit_doc(&task.event.doc_id)
        {
            return Ok(false);
        }
        if !task
            .source
            .read_with(cx, |view, _| {
                if view.active_page_id() == Some(task.event.doc_id.as_str()) {
                    view.check_pending_mention(&task.event)
                } else {
                    Ok(true)
                }
            })
            .unwrap_or(Ok(true))?
        {
            return Ok(false);
        }
        let Some(page) = self
            .state
            .store
            .get_doc(&task.event.doc_id)
            .filter(|entry| {
                !entry.meta.trashed && entry.session_instance_id() == task.stored_instance
            })
            .and_then(|entry| entry.try_session())
        else {
            return Ok(false);
        };
        page.has_pending_mention(&task.event.anchor)
    }

    fn report_mention_check(
        &mut self,
        result: blocksuite_playground_doc::DocResult<bool>,
        cx: &mut Context<Self>,
    ) -> bool {
        match result {
            Ok(current) => current,
            Err(err) => {
                self.report_mention_write_error(&err, cx);
                false
            }
        }
    }

    fn run_inline_mention_work(&mut self, cx: &mut Context<Self>) {
        let mentions = &mut self.editor_host.mentions;
        if mentions.running
            || (mentions.notifications.is_empty() && !mentions.members.has_read_work())
        {
            return;
        }
        let Some(mut port) = mentions.port.take() else {
            return;
        };
        let port_generation = mentions.port_generation;
        let mut notification = mentions.notifications.take(true);
        while notification
            .as_ref()
            .is_some_and(|task| !self.inline_mention_current(task, cx))
        {
            notification = self.editor_host.mentions.notifications.take(true);
        }
        let read = if notification.is_none() {
            self.editor_host.mentions.members.next_read()
        } else {
            None
        };
        if notification.is_none() && read.is_none() {
            self.editor_host.mentions.port = Some(port);
            return;
        }
        self.editor_host.mentions.running = true;
        if self.editor_host.mentions.members.publish() {
            self.wake_mention_editors(cx);
        }
        cx.spawn(async move |shell, cx| {
            if let Some(task) = notification {
                let current = shell
                    .update(cx, |shell, cx| shell.inline_mention_current(&task, cx))
                    .unwrap_or(false);
                if current {
                    let input = MentionInput {
                        workspace_id: task.scope.workspace.clone(),
                        user_id: task.event.member_id.clone(),
                        doc_id: task.event.doc_id.clone(),
                        title: task.event.title.clone(),
                        block_id: task.event.block_id.clone(),
                        mode: match task.event.mode {
                            PlaygroundMode::Page => CommentDocMode::Page,
                            PlaygroundMode::Edgeless => CommentDocMode::Edgeless,
                        },
                    };
                    let outcome = port.mention_user(&task.scope.account, &input).await;
                    let _ = shell.update(cx, |shell, cx| {
                        if !shell.inline_mention_current(&task, cx) {
                            return;
                        }
                        match outcome {
                            Ok(MentionOutcome::Sent(receipt)) => {
                                match shell.state.store.attach_mention_receipt(
                                    &task.event.doc_id,
                                    task.stored_instance,
                                    &task.event.anchor,
                                    &receipt,
                                ) {
                                    Ok(true) => shell.sync_editors_from_observer(cx),
                                    Ok(false) => {}
                                    Err(err) => shell.report_mention_write_error(err.as_ref(), cx),
                                }
                            }
                            outcome => shell.show_inline_mention_error(
                                matches!(outcome, Ok(MentionOutcome::DocAccessDenied)),
                                cx,
                            ),
                        }
                    });
                }
            } else if let Some(read) = read {
                let result = read.fetch(Some(port.as_mut())).await;
                let _ = shell.update(cx, |shell, cx| {
                    shell.sync_inline_mentions(cx);
                    shell.editor_host.mentions.members.complete(&read, result);
                });
            }
            let _ = shell.update(cx, |shell, cx| {
                let mentions = &mut shell.editor_host.mentions;
                if mentions.port_generation == port_generation {
                    mentions.port = Some(port);
                }
                mentions.running = false;
                shell.sync_inline_mentions(cx);
            });
        })
        .detach();
    }

    pub(crate) fn register_inline_mention_history_preview(
        &mut self,
        generation: u64,
        editor: ui::WeakEntity<PlaygroundView>,
        cx: &mut Context<Self>,
    ) {
        self.editor_host.mentions.history_preview = Some((generation, editor));
        Self::defer_inline_mention_sync(cx);
    }

    fn inline_mention_history_preview(&self) -> Option<Entity<PlaygroundView>> {
        let (generation, editor) = self.editor_host.mentions.history_preview.as_ref()?;
        let history = self.collab.history.as_ref()?;
        if history.generation != *generation
            || history.shell_workspace_id != self.state.store.active_workspace().id
        {
            return None;
        }
        editor.upgrade()
    }

    fn wake_mention_editors(&mut self, cx: &mut Context<Self>) {
        let active = &self.state.store.active_workspace().id;
        for mounted in self
            .editor_host
            .pane_editors
            .values()
            .chain(self.editor_host.peek_editor.iter())
            .filter(|mounted| &mounted.workspace_id == active)
        {
            mounted
                .entity
                .update(cx, |editor, cx| editor.notify_member_directory_changed(cx));
        }
        if let Some(editor) = self.inline_mention_history_preview() {
            editor.update(cx, |editor, cx| editor.notify_member_directory_changed(cx));
        }
    }

    fn report_mention_write_error(&mut self, err: &dyn std::error::Error, cx: &mut Context<Self>) {
        eprintln!("Could not update the inline mention: {err}");
        self.show_inline_mention_error(false, cx);
    }

    fn show_inline_mention_error(&mut self, denied: bool, cx: &mut Context<Self>) {
        let locale = self.state.locale();
        let mut notice = Notification::error(Key::CollabMentionNotNotified.t(locale));
        if denied {
            notice = notice.message(Key::CollabMentionNoAccess.t(locale));
        }
        self.notify(notice, cx);
    }
}

impl crate::doc_store::DesktopDocStore {
    fn attach_mention_receipt(
        &mut self,
        doc: &str,
        instance: u64,
        anchor: &blocksuite_playground_doc::session::MentionAnchor,
        receipt: &str,
    ) -> anyhow::Result<bool> {
        self.try_commit_inline_mark(doc, |entry| {
            if entry.session_instance_id() != instance {
                return Ok(false);
            }
            Ok(entry
                .ensure_session()?
                .attach_mention_notification(anchor, receipt)?
                .is_some())
        })
    }
}

pub(super) fn bind_mention_handler(
    view: &mut PlaygroundView,
    shell: ui::WeakEntity<DesktopShellView>,
    editor: ui::WeakEntity<PlaygroundView>,
    directory: super::directory::DesktopDirectory,
) {
    view.set_mention_inserted_handler(Some(Box::new(move |event, _, app: &mut App| {
        let Some(scope) = directory.mention_scope() else {
            return;
        };
        let (shell, editor) = (shell.clone(), editor.clone());
        app.defer(move |app| {
            let _ = shell.update(app, |shell, cx| {
                shell.enqueue_inline_mention(event, scope, &editor, cx)
            });
        });
    })));
}

#[cfg(test)]
mod tests {
    use affine_store::directory::DocMode;
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    use crate::doc_store::DesktopDocStore;

    #[test]
    fn stored_mention_receipt_checks_instance_and_changes_only_the_original_doc() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-21");
        let original = store.create_doc("Original", DocMode::Page, None, 100_000);
        let block = store.append_paragraph(&original, "Text", 100_001).unwrap();
        let other = store.create_doc("Other", DocMode::Page, None, 100_002);
        let other_rev = store.get_doc(&other).unwrap().revision;
        let page = store
            .docs
            .get_mut(&original)
            .unwrap()
            .try_session_mut()
            .unwrap();
        page.apply_text_delta(
            &block,
            "prop:text",
            &[
                TextDeltaOp::Retain {
                    retain: 4,
                    format: None,
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(" ".into()),
                    format: Some(TextAttributes::from([(
                        "mention".into(),
                        Any::Object(Box::new(
                            [("member".into(), Any::String("recipient".into()))]
                                .into_iter()
                                .collect(),
                        )),
                    )])),
                },
            ],
            100_003,
        )
        .unwrap();
        let anchor = page
            .capture_mention_anchor(&block, None, 4, "recipient")
            .unwrap()
            .unwrap();
        let instance = page.instance_id();
        assert!(
            !store
                .attach_mention_receipt(&original, instance + 1, &anchor, "stale")
                .unwrap()
        );
        assert!(
            store
                .attach_mention_receipt(&original, instance, &anchor, "notice")
                .unwrap()
        );
        assert_eq!(store.get_doc(&other).unwrap().revision, other_rev);
        let page = store.get_doc(&original).unwrap().try_session().unwrap();
        let (_, delta) = page.read_editable_text(&block).unwrap();
        assert_eq!(delta[1]["attributes"]["mention"]["notification"], "notice");
    }
}
