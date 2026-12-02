//! `wasm32-unknown-unknown` Web Desktop mount entry and configuration.
//!
//! Provides the desktop shell mount (`wasm_desktop_main`) that `hosts/web/desktop/start.js`
//! calls with the IndexedDB document store of the local workspaces.

use affine_client::WorkspaceSession;
use ui_tokens::ThemeMode;

use crate::{
    split_view::DesktopRoute,
    workbench::{DesktopAppState, StoredWorkspaces},
};

/// Configuration parsed from host query parameters or host bridge for Web Desktop boot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebDesktopMountOptions {
    pub theme: ThemeMode,
    pub initial_workspace_id: Option<String>,
    pub initial_doc_id: Option<String>,
    pub split_view: bool,
    pub today_date: String,
}

impl Default for WebDesktopMountOptions {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Light,
            initial_workspace_id: None,
            initial_doc_id: None,
            split_view: false,
            today_date: "2026-11-28".to_string(),
        }
    }
}

impl WebDesktopMountOptions {
    /// Build a ready-to-render [`DesktopAppState`] from mount options.
    ///
    /// With `stored` workspaces, opens the workspaces they hold (and seeds the ones they do
    /// not) and returns the session that writes each workspace. Without them, seeds the
    /// showcase in memory only.
    pub fn build_state(
        &self,
        stored: Option<&StoredWorkspaces>,
        now_ms: i64,
    ) -> anyhow::Result<(DesktopAppState, Vec<(String, WorkspaceSession)>)> {
        let (mut state, sessions) = match stored {
            Some(stored) => {
                DesktopAppState::open_local(stored, self.theme, &self.today_date, now_ms)?
            }
            None => (
                DesktopAppState::seed_showcase(self.theme, &self.today_date),
                Vec::new(),
            ),
        };
        if let Some(index) = self
            .initial_workspace_id
            .as_ref()
            .and_then(|id| state.store.workspaces.iter().position(|ws| &ws.id == id))
        {
            state.switch_workspace(index);
        }
        if let Some(doc_id) = &self.initial_doc_id
            && state.store.get_doc(doc_id).is_some()
        {
            state.navigate_active_pane(DesktopRoute::Doc(doc_id.clone()));
        }
        if self.split_view {
            state.open_split_edgeless_for_active_doc();
        }
        Ok((state, sessions))
    }
}

/// Register a fetched static font payload before calling [`wasm_desktop_main`].
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn register_web_desktop_font(bytes: Vec<u8>) -> Result<(), wasm_bindgen::JsError> {
    blocksuite_editor::theme::register_web_font_bytes(bytes)
        .map_err(|err| wasm_bindgen::JsError::new(&format!("{err:#}")))
}

#[cfg(target_arch = "wasm32")]
mod web_store {
    use std::{cell::RefCell, rc::Rc};

    use wasm_bindgen::prelude::wasm_bindgen;

    use crate::workbench::{LocalDocStore, LocalWorkspaces, StoredWorkspaces};

    #[wasm_bindgen]
    extern "C" {
        /// Host document store of the Web Desktop workspaces (`desktop/start.js`).
        pub type WebDesktopStore;

        #[wasm_bindgen(method, js_name = docIds)]
        fn doc_ids(this: &WebDesktopStore, workspace_id: &str) -> Vec<String>;

        #[wasm_bindgen(method, js_name = docFrames)]
        fn doc_frames(
            this: &WebDesktopStore,
            workspace_id: &str,
            doc_id: &str,
        ) -> Vec<js_sys::Uint8Array>;

        #[wasm_bindgen(method, js_name = pushUpdate)]
        fn push_update(this: &WebDesktopStore, workspace_id: &str, doc_id: &str, update: Vec<u8>);

        #[wasm_bindgen(method, js_name = deleteDoc)]
        fn delete_doc(this: &WebDesktopStore, workspace_id: &str, doc_id: &str);

        #[wasm_bindgen(method, js_name = setRoute)]
        fn set_route(this: &WebDesktopStore, workspace_id: &str, doc_id: Option<String>);

        #[wasm_bindgen(method, js_name = reportError)]
        pub fn report_error(this: &WebDesktopStore, message: &str);
    }

    thread_local! {
        static BOUND: RefCell<Option<Rc<LocalWorkspaces>>> = const { RefCell::new(None) };
    }

    /// Keep `workspaces` for [`flush_web_desktop`].
    pub fn keep_bound(workspaces: Rc<LocalWorkspaces>) {
        BOUND.with(|bound| *bound.borrow_mut() = Some(workspaces));
    }

    /// Write every queued change of the Web Desktop workspaces to the host store now. The
    /// host calls this before its page is hidden or unloaded.
    #[wasm_bindgen]
    pub fn flush_web_desktop() {
        BOUND.with(|bound| {
            if let Some(workspaces) = &*bound.borrow() {
                workspaces.save();
            }
        });
    }

    impl WebDesktopStore {
        /// The update frames that the store held at startup for each of `workspace_ids`.
        pub fn stored_workspaces(&self, workspace_ids: &[String]) -> StoredWorkspaces {
            workspace_ids
                .iter()
                .map(|ws| {
                    let docs = self
                        .doc_ids(ws)
                        .into_iter()
                        .map(|id| {
                            let frames = self
                                .doc_frames(ws, &id)
                                .iter()
                                .map(|f| f.to_vec())
                                .collect();
                            (id, frames)
                        })
                        .collect();
                    (ws.clone(), docs)
                })
                .collect()
        }
    }

    impl LocalDocStore for WebDesktopStore {
        fn push_update(&self, workspace_id: &str, doc_id: &str, update: &[u8]) {
            WebDesktopStore::push_update(self, workspace_id, doc_id, update.to_vec());
        }

        fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
            WebDesktopStore::delete_doc(self, workspace_id, doc_id);
        }

        fn set_route(&self, workspace_id: &str, doc_id: Option<&str>) {
            WebDesktopStore::set_route(self, workspace_id, doc_id.map(str::to_owned));
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub use web_store::{WebDesktopStore, flush_web_desktop};

/// IDs of the workspaces that Web Desktop keeps in its document store.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn web_desktop_workspace_ids() -> Vec<String> {
    crate::showcase::SHOWCASE_WORKSPACE_IDS
        .map(str::to_owned)
        .to_vec()
}

/// Mount the full multi-document [`crate::workbench::DesktopShellView`] on WebAssembly.
///
/// `store` keeps the workspaces in the browser. When it is absent, or when its documents do
/// not decode, the shell shows the showcase workspaces in memory only.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn wasm_desktop_main(
    dark: bool,
    split_view: bool,
    workspace_id: Option<String>,
    doc_id: Option<String>,
    store: Option<WebDesktopStore>,
    now_ms: f64,
) -> Result<(), wasm_bindgen::JsError> {
    use ui::AppContext as _;

    blocksuite_editor::theme::check_web_fonts()
        .map_err(|err| wasm_bindgen::JsError::new(&format!("{err:#}")))?;

    let options = WebDesktopMountOptions {
        theme: if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        },
        initial_workspace_id: workspace_id,
        initial_doc_id: doc_id,
        split_view,
        ..WebDesktopMountOptions::default()
    };
    let now_ms = now_ms as i64;
    let stored = store
        .as_ref()
        .map(|store| store.stored_workspaces(&web_desktop_workspace_ids()));
    let (state, local) = match options.build_state(stored.as_ref(), now_ms) {
        Ok((state, sessions)) => (state, store.map(|store| (sessions, store))),
        Err(err) => {
            if let Some(store) = &store {
                store.report_error(&format!("{err:#}"));
            }
            let (state, _) = options
                .build_state(None, now_ms)
                .map_err(|err| wasm_bindgen::JsError::new(&format!("{err:#}")))?;
            (state, None)
        }
    };
    let platform = std::rc::Rc::new(ui::WebPlatform::new(false));
    ui::Application::with_platform(platform).run(move |cx| {
        if let Err(err) = crate::register_desktop_fonts(cx) {
            wasm_bindgen::throw_str(&format!("failed to register desktop fonts on web: {err:#}"));
        }
        if let Err(err) = cx.open_window(ui::WindowOptions::default(), |_, cx| {
            cx.new(|cx| {
                let mut shell = crate::workbench::DesktopShellView::new(state, cx);
                if let Some((sessions, store)) = local {
                    web_store::keep_bound(shell.bind_local_workspaces(
                        sessions,
                        std::rc::Rc::new(store),
                        now_ms,
                        cx,
                    ));
                }
                shell
            })
        }) {
            wasm_bindgen::throw_str(&format!("failed to open desktop web window: {err:#}"));
        }
    });
    Ok(())
}
