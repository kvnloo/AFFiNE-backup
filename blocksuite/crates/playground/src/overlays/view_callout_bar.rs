//! PlaygroundView glue for Bookmark toolbar, Callout toolbar/icon picker, `SelectBlock`
//! (2-step LaTeX selection), and Edgeless Note LaTeX click interception.

use blocksuite_editor::clipboard::sanitize::sanitize_url;
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ParagraphType},
};
use ui::{ClipboardItem, Context, Window, point, px};
use y_octo::{Any, SessionValue, TextAttributes};

use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::{FlowKind, FlowLayout, FlowTextLayout},
    rich_text::DecorationKind,
};

use super::{
    BlockMenuAction, BookmarkToolbarAction, CalloutAction, EquationTarget, OverlayEvent,
    embed_view_kind_for_url, find_parent,
};

impl PlaygroundView {
    /// Single selected `affine:bookmark` block id in Page mode, if any.
    pub(crate) fn selected_bookmark_block_id<'a>(&self, layout: &'a FlowLayout) -> Option<&'a str> {
        if self.editor.selection.is_some() || self.editor.block_selection.len() != 1 {
            return None;
        }
        layout
            .block(&self.editor.block_selection[0])
            .filter(|b| matches!(b.body.kind, FlowKind::Bookmark))
            .map(|b| b.block_id.as_str())
    }

    /// Single selected `affine:callout` block id in Page mode, if any.
    pub(crate) fn selected_callout_block_id<'a>(&self, layout: &'a FlowLayout) -> Option<&'a str> {
        if self.editor.selection.is_some() || self.editor.block_selection.len() != 1 {
            return None;
        }
        layout
            .block(&self.editor.block_selection[0])
            .filter(|b| matches!(b.body.kind, FlowKind::Callout))
            .map(|b| b.block_id.as_str())
    }

    /// Single selected `affine:latex` block id in Page or Edgeless Note mode, if any.
    pub(super) fn selected_latex_block_id<'a>(&self, layout: &'a FlowLayout) -> Option<&'a str> {
        if self.editor.selection.is_some() || self.editor.block_selection.len() != 1 {
            return None;
        }
        layout
            .block(&self.editor.block_selection[0])
            .filter(|b| matches!(b.body.kind, FlowKind::Latex))
            .map(|b| b.block_id.as_str())
    }

    /// Handle Bookmark, Callout, and `SelectBlock` overlay events in `PlaygroundView`.
    pub(super) fn handle_bookmark_and_callout_event(
        &mut self,
        event: &OverlayEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match event {
            OverlayEvent::SelectBlock(block_id) => {
                self.editor_focus.focus(window, cx);
                self.set_block_selection(vec![block_id.clone()], false, window, cx);
                cx.notify();
                true
            }
            OverlayEvent::OpenBookmarkUrl(url) => {
                if let Some(clean) = sanitize_url(url).filter(|u| !u.starts_with('#')) {
                    self.last_opened_link_url = Some(clean.clone());
                    cx.open_url(&clean);
                    cx.notify();
                }
                true
            }
            OverlayEvent::CalloutAction {
                block_id,
                action: CalloutAction::Delete,
            } => {
                if !self.page_readonly
                    && let Err(error) = self.execute_block_menu_action(
                        block_id,
                        BlockMenuAction::Delete,
                        window,
                        cx,
                    )
                {
                    eprintln!("callout delete: {error}");
                }
                true
            }
            OverlayEvent::BookmarkToolbarAction { block_id, action } => {
                self.run_bookmark_toolbar_action(block_id, *action, window, cx);
                true
            }
            _ => false,
        }
    }

    fn run_bookmark_toolbar_action(
        &mut self,
        block_id: &str,
        action: BookmarkToolbarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now_ms = self.now_ms(cx);
        let (url, bm_title, bm_desc, bm_caption) = self
            .snapshot
            .as_ref()
            .and_then(|s| s.block(block_id))
            .and_then(|n| match &n.content {
                BlockContent::Bookmark {
                    url,
                    title,
                    description,
                    caption,
                } => Some((
                    url.clone(),
                    title.clone(),
                    description.clone(),
                    caption.clone(),
                )),
                _ => None,
            })
            .unwrap_or_default();
        match action {
            BookmarkToolbarAction::Open => {
                if let Some(clean) = sanitize_url(&url).filter(|u| !u.starts_with('#')) {
                    self.last_opened_link_url = Some(clean.clone());
                    cx.open_url(&clean);
                    cx.notify();
                }
            }
            BookmarkToolbarAction::Copy => {
                if !url.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(url));
                    self.show_timed_context_toast("Link copied", cx);
                    cx.notify();
                }
            }
            BookmarkToolbarAction::Edit => {
                if !self.page_readonly {
                    self.overlays
                        .open_bookmark_edit_prompt(block_id.to_string(), url, now_ms);
                    cx.notify();
                }
            }
            BookmarkToolbarAction::Caption => {
                if !self.page_readonly {
                    self.dispatch_overlay_event(
                        OverlayEvent::EditCaption {
                            block_id: block_id.to_string(),
                        },
                        window,
                        cx,
                    );
                }
            }
            BookmarkToolbarAction::SetStyle(style) => {
                if self.page_readonly {
                    return;
                }
                let before = self.selection_snapshot();
                let now = now_ms as u64;
                if let Ok(page) = self.page_mut() {
                    let _ = page.stop_capturing();
                    let commit = match page.set_block_prop(
                        block_id,
                        "prop:style",
                        SessionValue::Any(Any::String(style.wire_value().to_string())),
                        now,
                    ) {
                        Ok(commit) => commit,
                        Err(error) => {
                            eprintln!("bookmark set style: {error}");
                            None
                        }
                    };
                    if commit.is_some()
                        && let Some(before) = before
                    {
                        let _ = page.set_undo_selection_snapshot(before);
                    }
                    let _ = page.stop_capturing();
                    self.editor.last_typing = None;
                    self.did_edit(commit, None, window, cx);
                }
            }
            BookmarkToolbarAction::ConvertToInline | BookmarkToolbarAction::ConvertToEmbed => {
                if self.page_readonly {
                    return;
                }
                let Some(clean_url) = sanitize_url(&url).filter(|u| !u.starts_with('#')) else {
                    return;
                };
                let Some(snapshot) = self.snapshot.clone() else {
                    return;
                };
                let Some((parent, slot)) = snapshot
                    .root
                    .as_ref()
                    .and_then(|root| find_parent(root, block_id))
                else {
                    return;
                };
                let is_inline = action == BookmarkToolbarAction::ConvertToInline;
                let inline_label = bm_title
                    .clone()
                    .filter(|s| !s.is_empty())
                    .or_else(|| (!bm_caption.is_empty()).then(|| bm_caption.clone()))
                    .unwrap_or_else(|| clean_url.clone());
                let spec = if is_inline {
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: inline_label.clone(),
                    }
                } else {
                    let Some(kind) = embed_view_kind_for_url(&clean_url) else {
                        return;
                    };
                    BlockSpec::ExternalEmbed {
                        kind,
                        url: clean_url.clone(),
                        title: bm_title,
                        description: bm_desc,
                        html: None,
                        caption: bm_caption,
                    }
                };
                let parent_id = parent.id.clone();
                let fresh = self.fresh_block_id();
                let now = now_ms as u64;
                let before = self.selection_snapshot();
                if let Ok(page) = self.page_mut() {
                    let _ = page.stop_capturing();
                    let commit = match page.structural_edit(now, |page| {
                        page.add_block(&fresh, spec, Some(&parent_id), Some(slot as u64 + 1), now)?;
                        if is_inline {
                            let len = inline_label.encode_utf16().count() as u64;
                            if len > 0 {
                                page.format_text(
                                    &fresh,
                                    "prop:text",
                                    0,
                                    len,
                                    TextAttributes::from([(
                                        "link".to_string(),
                                        Any::String(clean_url.clone()),
                                    )]),
                                    now,
                                )?;
                            }
                        }
                        page.delete_block_subtree(&parent_id, block_id, now)?;
                        Ok(())
                    }) {
                        Ok(commit) => commit,
                        Err(error) => {
                            eprintln!("bookmark convert: {error}");
                            None
                        }
                    };
                    if commit.is_some() {
                        if let Some(before) = before {
                            let _ = page.set_undo_selection_snapshot(before);
                        }
                        let _ = page.stop_capturing();
                        self.editor.last_typing = None;
                        self.did_edit(commit, None, window, cx);
                        self.set_block_selection(vec![fresh], false, window, cx);
                    } else {
                        let _ = page.stop_capturing();
                    }
                }
            }
            BookmarkToolbarAction::Duplicate => {
                if !self.page_readonly
                    && let Err(error) = self.execute_block_menu_action(
                        block_id,
                        BlockMenuAction::Duplicate,
                        window,
                        cx,
                    )
                {
                    eprintln!("bookmark duplicate: {error}");
                }
            }
            BookmarkToolbarAction::Delete => {
                if !self.page_readonly
                    && let Err(error) = self.execute_block_menu_action(
                        block_id,
                        BlockMenuAction::Delete,
                        window,
                        cx,
                    )
                {
                    eprintln!("bookmark delete: {error}");
                }
            }
        }
    }

    /// Intercept clicks on block-level `affine:latex` or inline `LatexChip` inside an active
    /// Edgeless Note edit session.
    pub(crate) fn try_click_edgeless_note_latex(
        &mut self,
        screen_x: f32,
        screen_y: f32,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mode != PlaygroundMode::Edgeless || self.edgeless_readonly {
            return false;
        }
        let Some((snapshot, layout, Some(transform))) = self.active_overlay_target() else {
            return false;
        };
        let (wx, wy) = transform.screen_to_local(screen_x, screen_y);
        for block in &layout.blocks {
            if !block.rect().contains(wx, wy) {
                continue;
            }
            if matches!(block.body.kind, FlowKind::Latex) {
                let already_selected = self.editor.block_selection.len() == 1
                    && self.editor.block_selection[0] == block.block_id;
                if already_selected || click_count >= 2 {
                    let initial = snapshot
                        .block(&block.block_id)
                        .and_then(|n| match &n.content {
                            BlockContent::Latex { latex } => Some(latex.clone()),
                            _ => None,
                        })
                        .unwrap_or_default();
                    self.dispatch_overlay_event(
                        OverlayEvent::OpenEquationEditor {
                            target: EquationTarget::Block {
                                block_id: block.block_id.clone(),
                            },
                            initial,
                        },
                        window,
                        cx,
                    );
                } else {
                    self.set_block_selection(vec![block.block_id.clone()], false, window, cx);
                }
                return true;
            }
            if let Some(text) = &block.body.text
                && let FlowTextLayout::Rich(rich) = &text.layout
            {
                let pt = point(px(wx - block.x - text.x), px(wy - block.y - text.y));
                for deco in rich.inline_decorations() {
                    if let DecorationKind::LatexChip(latex) = &deco.kind
                        && deco.bounds.contains(&pt)
                    {
                        self.dispatch_overlay_event(
                            OverlayEvent::OpenEquationEditor {
                                target: EquationTarget::Inline {
                                    block_id: block.block_id.clone(),
                                    utf16_offset: deco.source_utf16.start,
                                },
                                initial: latex.clone(),
                            },
                            window,
                            cx,
                        );
                        return true;
                    }
                }
            }
        }
        false
    }
}
