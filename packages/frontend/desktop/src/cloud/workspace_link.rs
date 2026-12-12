//! Open a native desktop workspace link in the workbench.

use crate::{DesktopRoute, DesktopShellView, DocViewMode, views_extra::Destination};

/// The destination within the workspace named by a native desktop link.
pub enum WorkspaceLinkDestination {
    Workspace,
    Workbench(DesktopRoute),
    Collections,
    Tags,
    Settings,
}

/// The route and selection parameters of a native desktop link.
pub struct WorkspaceLinkRoute {
    pub destination: WorkspaceLinkDestination,
    pub new_tab: bool,
    pub mode: Option<DocViewMode>,
    pub block_ids: Vec<String>,
    pub element_ids: Vec<String>,
}

impl WorkspaceLinkRoute {
    fn selection(&self, mode: DocViewMode) -> (&[String], &[String]) {
        if mode == DocViewMode::Edgeless && !self.element_ids.is_empty() {
            (&[], &self.element_ids)
        } else {
            (&self.block_ids, &[])
        }
    }
}

impl DesktopShellView {
    pub(super) fn workspace_link_doc_to_hydrate<'a>(
        &self,
        link: &'a WorkspaceLinkRoute,
    ) -> Option<&'a str> {
        let WorkspaceLinkDestination::Workbench(DesktopRoute::Doc(doc)) = &link.destination else {
            return None;
        };
        let mode = link.mode.or_else(|| self.state.openable_doc_mode(doc))?;
        let (blocks, elements) = link.selection(mode);
        let entry = self.state.store.get_doc(doc)?;
        (!entry.is_hydrated() && (!blocks.is_empty() || !elements.is_empty()))
            .then_some(doc.as_str())
    }

    /// Include a linked selection in the replica's document requests before it has a pane.
    pub(super) fn pending_native_link_doc_to_hydrate(&mut self) -> Option<String> {
        let (_, _, route) = self.cloud.pending_link_route.as_ref()?;
        route.native.as_ref()?;
        self.cancel_cloud_link_route_if_left();
        let (_, _, route) = self.cloud.pending_link_route.as_ref()?;
        let (link, _) = route.native.as_ref()?;
        self.workspace_link_doc_to_hydrate(link).map(str::to_owned)
    }

    pub(super) fn apply_workspace_link_route(&mut self, link: &WorkspaceLinkRoute) -> bool {
        use WorkspaceLinkDestination as Link;

        let route = match &link.destination {
            Link::Workspace if !link.new_tab => return true,
            Link::Workbench(route) => route.clone(),
            _ => DesktopRoute::AllDocs,
        };
        let doc_mode = match route.doc_id() {
            Some(doc) => {
                let Some(default) = self.state.openable_doc_mode(doc) else {
                    return false;
                };
                Some(link.mode.unwrap_or(default))
            }
            None => None,
        };
        if link.new_tab {
            self.state
                .open_route_in_new_app_tab(route.clone(), doc_mode.unwrap_or(DocViewMode::Page));
        }
        if let (Some(doc), Some(mode)) = (route.doc_id(), doc_mode) {
            if !link.new_tab {
                self.state
                    .open_doc_in_active_pane_with_mode(doc, Some(mode));
            }
            let (blocks, elements) = link.selection(mode);
            if !blocks.is_empty() || !elements.is_empty() {
                self.reveal_link_targets(
                    self.state.store.active_workspace().id.clone(),
                    doc.to_owned(),
                    blocks.to_vec(),
                    elements.to_vec(),
                    mode == DocViewMode::Edgeless,
                );
            }
        } else {
            self.state.navigate_active_pane(route);
            match link.destination {
                Link::Collections => self.show_explorer_overview(Destination::Collections),
                Link::Tags => self.show_explorer_overview(Destination::Tags),
                Link::Settings => self.state.open_settings(),
                _ => {}
            }
        }
        true
    }
}
