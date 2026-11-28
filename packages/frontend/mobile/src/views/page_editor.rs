//! Live [`playground::PlaygroundView`] host bridge for the mobile `Page` route.
//!
//! Synchronizes the active workspace document (`MobileDocRecord` or CRDT update) into a real
//! editable `Entity<PlaygroundView>` with `hide_chrome = true`, injects a live
//! [`WorkspaceDocDirectory`] backed by the active workspace, reflects edits back into
//! [`MobileAppState`], and handles `@` linked-doc open/create events.

use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc};

use affine_client::{Origin, PickedMediaInput, PickedMediaKind, ingest_media_into_doc_session};
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ParagraphType},
    session::WorkspaceSession as DocWorkspaceSession,
};
use playground::{
    FormFactor, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
    directory::{
        DirectoryError, DocQueryPage, DocQueryRequest, EditorDocId, EditorDocMode,
        EditorDocPreview, EditorDocSummary, MatchedDocSummary, WorkspaceDocDirectory,
        match_exact_substring_utf16,
    },
    room_client::DocState,
};
use ui::{Context, Entity, prelude::*};
use ui_tokens::ThemeMode;

use crate::{
    state::{MobileAppState, MobileDocBlock, MobileDocRecord},
    workspace_bridge::blocks_from_snapshot,
};

/// Host-level event emitted by the embedded `PlaygroundView` or its `WorkspaceDocDirectory`.
#[derive(Clone, Debug)]
pub(super) enum EditorShellEvent {
    OpenDoc(String),
    CreateDoc { id: String, title: String },
}

#[derive(Default)]
pub(super) struct MobileDirShared {
    docs: Vec<EditorDocSummary>,
    previews: HashMap<String, EditorDocPreview>,
    create_intents: HashMap<String, (EditorDocSummary, bool)>,
    next_seq: u64,
    pending_events: Vec<EditorShellEvent>,
}

/// Live `WorkspaceDocDirectory` adapter injected into `PlaygroundView` for `@` mention search,
/// navigation, and inline linked-doc creation against the active mobile workspace.
#[derive(Clone)]
pub(super) struct MobileShellDocDirectory {
    shared: Rc<RefCell<MobileDirShared>>,
}

impl MobileShellDocDirectory {
    pub(super) fn new(shared: Rc<RefCell<MobileDirShared>>) -> Self {
        Self { shared }
    }
}

impl WorkspaceDocDirectory for MobileShellDocDirectory {
    fn query_linked_docs(&self, req: &DocQueryRequest) -> Result<DocQueryPage, DirectoryError> {
        if req.cancel.is_cancelled() {
            return Ok(DocQueryPage {
                items: Vec::new(),
                next_cursor: None,
                cancelled: true,
            });
        }
        let shared = self.shared.borrow();
        let mut matches: Vec<MatchedDocSummary> = shared
            .docs
            .iter()
            .filter_map(|doc| {
                let (score, highlights) = match_exact_substring_utf16(&doc.title, &req.query)?;
                Some(MatchedDocSummary {
                    doc: doc.clone(),
                    score,
                    title_highlights: highlights,
                })
            })
            .collect();
        matches.sort_by(|a, b| {
            a.score
                .total_cmp(&b.score)
                .then_with(|| b.doc.updated_at_ms.cmp(&a.doc.updated_at_ms))
        });
        let limit = req.limit.max(1);
        matches.truncate(limit);
        Ok(DocQueryPage {
            items: matches,
            next_cursor: None,
            cancelled: false,
        })
    }

    fn rename_doc_title(
        &mut self,
        id: &EditorDocId,
        title: &str,
    ) -> Result<EditorDocSummary, DirectoryError> {
        let mut shared = self.shared.borrow_mut();
        let Some(doc) = shared.docs.iter_mut().find(|d| d.id == *id) else {
            return Err(DirectoryError::NotFound(id.clone()));
        };
        doc.title = title.to_string();
        Ok(doc.clone())
    }

    fn create_linked_doc(
        &mut self,
        title: &str,
        mode: EditorDocMode,
        intent_id: Option<&str>,
    ) -> Result<EditorDocSummary, DirectoryError> {
        let mut shared = self.shared.borrow_mut();
        if let Some(intent) = intent_id
            && let Some((existing, _)) = shared.create_intents.get(intent)
        {
            return Ok(existing.clone());
        }
        shared.next_seq += 1;
        let id = format!("doc-linked-{}", shared.next_seq);
        let summary = EditorDocSummary {
            id: EditorDocId::new(id.clone()),
            title: title.to_string(),
            mode,
            updated_at_ms: 1_764_002_000 + (shared.next_seq as i64),
        };
        shared.docs.push(summary.clone());
        if let Some(intent) = intent_id {
            shared
                .create_intents
                .insert(intent.to_string(), (summary.clone(), false));
        }
        shared.pending_events.push(EditorShellEvent::CreateDoc {
            id,
            title: title.to_string(),
        });
        Ok(summary)
    }

    fn has_create_intent(&self, intent_id: &str) -> bool {
        self.shared.borrow().create_intents.contains_key(intent_id)
    }

    fn is_create_intent_linked(&self, intent_id: &str) -> bool {
        self.shared
            .borrow()
            .create_intents
            .get(intent_id)
            .is_some_and(|(_, linked)| *linked)
    }

    fn mark_create_intent_linked(&mut self, intent_id: &str) {
        if let Some((_, linked)) = self.shared.borrow_mut().create_intents.get_mut(intent_id) {
            *linked = true;
        }
    }

    fn mark_doc_root_registered(&mut self, _id: &EditorDocId) {}

    fn doc_preview(&self, id: &EditorDocId) -> Option<EditorDocPreview> {
        self.shared.borrow().previews.get(id.as_str()).cloned()
    }
}

/// Refresh the shared directory snapshot from the active workspace's non-trashed docs.
pub(super) fn sync_directory_snapshot(
    state: &MobileAppState,
    shared: &Rc<RefCell<MobileDirShared>>,
) {
    let locale = state.locale();
    let mut guard = shared.borrow_mut();
    guard.docs.clear();
    guard.previews.clear();
    for doc in &state.active_workspace().docs {
        if doc.trashed {
            continue;
        }
        let title = doc.display_title(locale);
        guard.docs.push(EditorDocSummary {
            id: EditorDocId::new(doc.id.clone()),
            title: title.clone(),
            mode: EditorDocMode::Page,
            updated_at_ms: doc.updated_at_ms,
        });
        guard.previews.insert(
            doc.id.clone(),
            EditorDocPreview {
                title,
                snippet: doc.body_preview.clone(),
                updated_at_ms: doc.updated_at_ms,
                revision: doc.clock,
            },
        );
    }
}

/// Drain pending open/create events emitted by the embedded `PlaygroundView` into `MobileAppState`.
pub(super) fn drain_editor_events(
    state: &mut MobileAppState,
    shared: &Rc<RefCell<MobileDirShared>>,
    now_ms: f64,
) {
    let events: Vec<EditorShellEvent> = {
        let mut guard = shared.borrow_mut();
        std::mem::take(&mut guard.pending_events)
    };
    for ev in events {
        match ev {
            EditorShellEvent::CreateDoc { id, title } => {
                let ws = state.active_workspace_mut();
                if !ws.docs.iter().any(|d| d.id == id) {
                    ws.docs.push(MobileDocRecord {
                        id: id.clone(),
                        title,
                        body_preview: String::new(),
                        tags: Vec::new(),
                        updated_at_ms: (now_ms as i64).max(1_764_002_000),
                        is_favorite: false,
                        trashed: false,
                        journal_date: None,
                        clock: 1,
                        outgoing_edges: Vec::new(),
                        blocks: Vec::new(),
                    });
                    ws.summary.doc_count = ws.docs.iter().filter(|d| !d.trashed).count();
                }
            }
            EditorShellEvent::OpenDoc(target_id) => {
                if state.doc_by_id(&target_id).is_some() {
                    let parent_seq = state
                        .active_workspace()
                        .history
                        .current()
                        .map(|e| e.seq)
                        .unwrap_or(0);
                    state.open_doc(
                        &target_id,
                        Origin::DocLink {
                            parent_seq,
                            block_id: None,
                        },
                    );
                }
            }
        }
    }
}

/// Build a deterministic lightweight solid-accent PNG for showcase image blocks that do not
/// carry external blob bytes, so `BlockFlow` renders a crisp image preview without panicking.
#[cfg(not(target_family = "wasm"))]
fn deterministic_preview_png(width: u32, height: u32) -> Vec<u8> {
    let w = width.clamp(16, 128);
    let h = height.clamp(16, 96);
    let mut img = image::RgbaImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        let fx = (x as f32) / (w as f32);
        let fy = (y as f32) / (h as f32);
        let r = (36.0 + 70.0 * fx) as u8;
        let g = (118.0 + 62.0 * fy) as u8;
        let b = (218.0 + 28.0 * (1.0 - fx)) as u8;
        *px = image::Rgba([r, g, b, 255]);
    }
    let mut out = Vec::new();
    let _ = image::DynamicImage::ImageRgba8(img)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png);
    out
}

#[cfg(target_family = "wasm")]
fn deterministic_preview_png(_width: u32, _height: u32) -> Vec<u8> {
    Vec::new()
}

/// Populate `DocState` from `doc` inside a real `PageDocSession` with a clean undo stack.
pub(super) fn load_doc_into_playground_state(
    doc_state: &mut DocState,
    ws_id: &str,
    doc: &MobileDocRecord,
    crdt_update: Option<&[u8]>,
) {
    let client_id = doc_state.awareness.local_client_id();
    let Ok(mut ws) = DocWorkspaceSession::new(ws_id, client_id) else {
        return;
    };
    let now_i64 = doc.updated_at_ms.max(1);
    let now_ms = now_i64 as u64;
    let _ = ws.create_page(&doc.id, &doc.title, now_i64);
    if let Ok(page) = ws.ensure_page(&doc.id) {
        if let Some(update) = crdt_update
            && !update.is_empty()
        {
            let _ = page.apply_remote_update_v1(update);
        } else {
            let _ = page.add_block(
                "page-root",
                BlockSpec::Page {
                    title: doc.title.clone(),
                },
                None,
                None,
                now_ms,
            );
            let _ = page.add_block(
                "note-root",
                BlockSpec::Note { xywh: None },
                Some("page-root"),
                None,
                now_ms,
            );
            if doc.blocks.is_empty() {
                let _ = page.add_block(
                    "body-p-0",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: doc.body_preview.clone(),
                    },
                    Some("note-root"),
                    None,
                    now_ms,
                );
            } else {
                for block in &doc.blocks {
                    match block {
                        MobileDocBlock::Paragraph { id, text } => {
                            let _ = page.add_block(
                                id,
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: text.clone(),
                                },
                                Some("note-root"),
                                None,
                                now_ms,
                            );
                        }
                        MobileDocBlock::Image {
                            id,
                            blob_key,
                            caption,
                            width,
                            height,
                            ..
                        } => {
                            let _ = page.add_block(
                                id,
                                BlockSpec::Image {
                                    source_id: blob_key.clone(),
                                    caption: caption.clone(),
                                    width: f64::from(*width),
                                    height: f64::from(*height),
                                    xywh: None,
                                },
                                Some("note-root"),
                                None,
                                now_ms,
                            );
                            if !doc_state.blobs.contains_key(blob_key) && !blob_key.is_empty() {
                                let png = deterministic_preview_png(*width, *height);
                                if !png.is_empty() {
                                    doc_state.blobs.insert(blob_key.clone(), Arc::new(png));
                                }
                            }
                        }
                        MobileDocBlock::Attachment {
                            id,
                            blob_key,
                            name,
                            mime_type,
                            byte_size,
                            ..
                        } => {
                            let _ = page.add_block(
                                id,
                                BlockSpec::Attachment {
                                    name: name.clone(),
                                    size: *byte_size as i64,
                                    mime_type: mime_type.clone(),
                                    source_id: blob_key.clone(),
                                    caption: String::new(),
                                    embed: false,
                                },
                                Some("note-root"),
                                None,
                                now_ms,
                            );
                        }
                    }
                }
            }
        }
        let history = page.undo_stack_id();
        let _ = page.inner_mut().clear_stack_history(history, true, true);
    }
    doc_state.workspace = ws;
}

/// Create the embedded `Entity<PlaygroundView>` configured for the mobile shell.
pub(super) fn create_mobile_playground(
    theme: ThemeMode,
    viewport_w: f32,
    readonly: bool,
    shared: Rc<RefCell<MobileDirShared>>,
    cx: &mut Context<super::MobileShellView>,
) -> Entity<PlaygroundView> {
    let form_factor = if viewport_w >= 720.0 {
        FormFactor::Tablet
    } else {
        FormFactor::Phone
    };
    let mut options = PlaygroundOptions::for_form_factor(form_factor);
    options.theme = match theme {
        ThemeMode::Light => PlaygroundTheme::Light,
        ThemeMode::Dark => PlaygroundTheme::Dark,
    };
    options.mode = PlaygroundMode::Page;
    options.hide_chrome = true;
    options.page_readonly = readonly;
    options.edgeless_readonly = true;
    options.database_readonly = true;

    let open_shared = shared.clone();
    cx.new(|cx| {
        let mut pv = PlaygroundView::with_options(options, cx);
        pv.set_doc_directory(Box::new(MobileShellDocDirectory::new(shared)));
        pv.set_on_active_doc_changed(Box::new(move |doc_id| {
            open_shared
                .borrow_mut()
                .pending_events
                .push(EditorShellEvent::OpenDoc(doc_id.to_string()));
        }));
        pv
    })
}

/// Reflect edits made inside `PlaygroundView` back into `MobileAppState`'s active `MobileDocRecord`.
pub(super) fn sync_playground_edits_back(
    state: &mut MobileAppState,
    doc_id: &str,
    pv: &PlaygroundView,
) {
    let Some(snap) = pv.page_snapshot() else {
        return;
    };
    let title = snap
        .root
        .as_ref()
        .and_then(|root| match &root.content {
            BlockContent::Page { title } => Some(title.plain.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let blocks = blocks_from_snapshot(snap, &|_| None);
    let body_preview = blocks
        .iter()
        .find_map(|b| match b {
            MobileDocBlock::Paragraph { text, .. } if !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default();
    if let Some(doc) = state
        .active_workspace_mut()
        .docs
        .iter_mut()
        .find(|d| d.id == doc_id)
    {
        doc.title = title;
        doc.body_preview = body_preview;
        doc.blocks = blocks;
    }
}

fn doc_content_fingerprint(doc: &MobileDocRecord) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    mix(&mut h, &doc.clock.to_le_bytes());
    mix(&mut h, doc.title.as_bytes());
    mix(&mut h, &[0xff]);
    mix(&mut h, doc.body_preview.as_bytes());
    mix(&mut h, &[0xfe]);
    mix(&mut h, &(doc.blocks.len() as u64).to_le_bytes());
    for block in &doc.blocks {
        match block {
            MobileDocBlock::Paragraph { id, text } => {
                mix(&mut h, b"P");
                mix(&mut h, id.as_bytes());
                mix(&mut h, text.as_bytes());
            }
            MobileDocBlock::Image {
                id,
                blob_key,
                caption,
                ..
            } => {
                mix(&mut h, b"I");
                mix(&mut h, id.as_bytes());
                mix(&mut h, blob_key.as_bytes());
                mix(&mut h, caption.as_bytes());
            }
            MobileDocBlock::Attachment {
                id, blob_key, name, ..
            } => {
                mix(&mut h, b"A");
                mix(&mut h, id.as_bytes());
                mix(&mut h, blob_key.as_bytes());
                mix(&mut h, name.as_bytes());
            }
        }
    }
    h
}

/// Encapsulates `MobileShellView`'s embedded `PlaygroundView` entity and sync bookkeeping.
#[derive(Default)]
pub(super) struct EmbeddedPageEditor {
    entity: Option<Entity<PlaygroundView>>,
    dir: Rc<RefCell<MobileDirShared>>,
    key: Option<(String, String, u64)>,
    last_doc_rev: u64,
}

impl EmbeddedPageEditor {
    pub(super) fn entity(&self) -> Option<&Entity<PlaygroundView>> {
        self.entity.as_ref()
    }

    pub(super) fn drain_events(&self, state: &mut MobileAppState, now_ms: f64) {
        drain_editor_events(state, &self.dir, now_ms);
    }

    pub(super) fn sync(
        &mut self,
        state: &mut MobileAppState,
        doc_id: &str,
        content_w: f32,
        avail_h: f32,
        cx: &mut Context<super::MobileShellView>,
    ) -> Option<Entity<PlaygroundView>> {
        let resolved_theme = state.resolved_theme();
        let derivation = state.derive_breadcrumb();
        let ws_id = state.active_workspace_id().to_string();
        let doc = state.doc_by_id(doc_id).cloned()?;
        sync_directory_snapshot(state, &self.dir);

        let form_factor = if content_w >= 720.0 {
            FormFactor::Tablet
        } else {
            FormFactor::Phone
        };
        if self
            .entity
            .as_ref()
            .is_some_and(|e| e.read(cx).form_factor() != form_factor)
        {
            self.entity = None;
            self.key = None;
        }

        let entity = self
            .entity
            .get_or_insert_with(|| {
                create_mobile_playground(
                    resolved_theme,
                    content_w,
                    derivation.in_trash,
                    self.dir.clone(),
                    cx,
                )
            })
            .clone();
        let pg_theme = match resolved_theme {
            ThemeMode::Light => PlaygroundTheme::Light,
            ThemeMode::Dark => PlaygroundTheme::Dark,
        };
        let chrome_h =
            52.0 + if !derivation.should_hide_bar_on_mobile && !derivation.crumbs.is_empty() {
                45.0
            } else {
                0.0
            } + if derivation.in_trash { 68.0 } else { 0.0 }
                + 60.0;
        let editor_h = (avail_h - chrome_h).max(120.0);
        let target_key = (ws_id.clone(), doc.id.clone(), doc_content_fingerprint(&doc));
        let needs_load = self.key.as_ref() != Some(&target_key);
        let doc_rev = entity.update(cx, |pv, cx| {
            pv.set_theme(pg_theme, cx);
            pv.set_page_readonly(derivation.in_trash, cx);
            pv.set_embedded_origin(0.0, chrome_h);
            pv.set_embedded_bounds(content_w, editor_h);
            if needs_load {
                pv.edit_document(cx, |doc_state| {
                    load_doc_into_playground_state(doc_state, &ws_id, &doc, None);
                });
                pv.set_active_page_id(&doc.id, cx);
            }
            pv.doc_rev()
        });
        if needs_load {
            self.key = Some(target_key);
            self.last_doc_rev = doc_rev;
        } else if doc_rev != self.last_doc_rev {
            sync_playground_edits_back(state, doc_id, entity.read(cx));
            if let Some(updated) = state.doc_by_id(doc_id) {
                self.key = Some((ws_id, updated.id.clone(), doc_content_fingerprint(updated)));
            }
            self.last_doc_rev = doc_rev;
        }
        Some(entity)
    }

    pub(super) fn ingest_media(
        &mut self,
        state: &mut MobileAppState,
        input: &PickedMediaInput,
        block_id: &str,
        now_ms: i64,
        cx: &mut Context<super::MobileShellView>,
    ) -> Option<affine_client::InsertedMediaBlock> {
        let crate::state::MobileRoute::Page(doc_id) = state.route.clone() else {
            return None;
        };
        let editor = self.entity.clone()?;
        let res = editor.update(cx, |pv, cx| {
            ingest_media_into_playground(pv, &doc_id, input, block_id, now_ms, cx)
        });
        if res.is_some() {
            let pv = editor.read(cx);
            let doc_rev = pv.doc_rev();
            sync_playground_edits_back(state, &doc_id, pv);
            let ws_id = state.active_workspace_id().to_string();
            if let Some(updated) = state.doc_by_id(&doc_id) {
                self.key = Some((ws_id, updated.id.clone(), doc_content_fingerprint(updated)));
            }
            self.last_doc_rev = doc_rev;
            cx.notify();
        }
        res
    }
}

/// Insert a local image or attachment directly through `PlaygroundView`'s real `PageDocSession`
/// so it is rendered immediately and reverted by a single `undo()`.
pub(super) fn ingest_media_into_playground(
    pv: &mut PlaygroundView,
    doc_id: &str,
    input: &PickedMediaInput,
    block_id: &str,
    now_ms: i64,
    cx: &mut Context<PlaygroundView>,
) -> Option<affine_client::InsertedMediaBlock> {
    let mut inserted = None;
    pv.edit_document(cx, |doc_state| {
        if let Some(page) = doc_state.workspace.page_mut(doc_id) {
            if let Ok(res) =
                ingest_media_into_doc_session(page, input, "note-root", None, block_id, now_ms)
            {
                if matches!(res.blob.kind, PickedMediaKind::Image) && !input.bytes.is_empty() {
                    doc_state
                        .blobs
                        .insert(res.blob.key.clone(), Arc::new(input.bytes.clone()));
                }
                inserted = Some(res);
            }
        }
    });
    inserted
}
