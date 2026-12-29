//! Contributed settings section mounting, per-open-cycle caching, and in-modal navigation.

use std::rc::Rc;

use ui::{App, Div, Entity, InteractiveElement, ParentElement, Styled, Window, div};

use super::{MODAL_ID, Page, SettingsModal, controls::section, navigation};
use crate::{
    DesktopModal, SettingsNavigationTarget, SettingsSectionAnchor, SettingsSectionContext,
};

impl SettingsModal {
    /// Render all visible contributed sections anchored at `anchor`, caching each constructed
    /// view for the active Settings open cycle and account/session identity.
    pub(super) fn contributed_settings_sections(
        &self,
        anchor: SettingsSectionAnchor,
        selection: &Entity<Page>,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        if self
            .shell
            .read(app)
            .contributions
            .settings_sections
            .iter()
            .all(|(entry_anchor, _, _)| *entry_anchor != anchor)
        {
            return Vec::new();
        }
        let (open_gen, scope, theme, locale, server_features, entries) = {
            let view = self.shell.read(app);
            let entries: Vec<_> = view
                .contributions
                .settings_sections
                .iter()
                .filter(|(entry_anchor, _, _)| *entry_anchor == anchor)
                .map(|(_, section_def, cached)| {
                    (
                        section_def.clone(),
                        cached.as_ref().map(|entry| entry.cache_key()),
                        cached.as_ref().map(|entry| entry.view.clone()),
                    )
                })
                .collect();
            (
                view.state.settings_open_gen,
                view.settings_scope(),
                view.contributions.theme.clone(),
                view.contributions.locale.clone(),
                view.contributions.server_features.clone(),
                entries,
            )
        };
        let shell_weak = self.shell.downgrade();
        let selection_for_nav = selection.clone();
        let navigate: Rc<dyn Fn(SettingsNavigationTarget, &mut Window, &mut App)> =
            Rc::new(move |target, _window, app| match target {
                SettingsNavigationTarget::Billing => {
                    let allowed = shell_weak.upgrade().is_some_and(|shell| {
                        let view = shell.read(app);
                        view.state.modal == Some(DesktopModal::Settings)
                            && view.state.settings_open_gen == open_gen
                            && view.account_billing_key().is_some()
                    });
                    if allowed {
                        navigation::select(&selection_for_nav, Page::Billing, app);
                    }
                }
            });
        let expected_key = (open_gen, scope.account().cloned(), scope.session_epoch());
        let mut out = Vec::new();
        for (section_def, cached_key, cached_view) in entries {
            if !section_def.shows(&scope, app) {
                if cached_view.is_some() {
                    self.shell.update(app, |view, _| {
                        view.contributions
                            .clear_settings_section_view(section_def.id);
                    });
                }
                continue;
            }
            let view = if let Some(view) =
                cached_view.filter(|_| cached_key.as_ref() == Some(&expected_key))
            {
                view
            } else {
                let ctx = SettingsSectionContext {
                    account: scope.account().cloned(),
                    theme: theme.clone(),
                    locale: locale.clone(),
                    server_features: server_features.clone(),
                    navigate: navigate.clone(),
                };
                let built = (section_def.build)(ctx, window, app);
                self.shell.update(app, |shell, _| {
                    if shell.state.modal == Some(DesktopModal::Settings)
                        && shell.state.settings_open_gen == open_gen
                    {
                        shell.contributions.store_settings_section_view(
                            section_def.id,
                            open_gen,
                            scope.account().cloned(),
                            scope.session_epoch(),
                            built.clone(),
                        );
                    }
                });
                built
            };
            let id = section_def.id;
            out.push(section(
                None,
                [div()
                    .w_full()
                    .snapshot(ui::snap_id!("{id}"), Some(ui::snap_id!("{MODAL_ID}")))
                    .child(view)],
                self.palette,
            ));
        }
        out
    }
}
