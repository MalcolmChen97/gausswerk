//! Taking a plugin out of the running app ([`Registry::unregister`]): what
//! the app keeps by index into the registry's lists (the active tool, who
//! asked for what's on its way back) moves to where those are now, and
//! what was the plugin's goes.
//!
//! [`Registry::unregister`]: gw_plugin_api::Registry::unregister

use gw_plugin_api::{AppEvent, PluginKey};

use super::column::Page;
use super::{GausswerkApp, panel_infos};

impl GausswerkApp {
    /// Takes the plugin registered as `key` out of the app, with its tools,
    /// panels, menu items, frame hooks and formats. Its tool, if active,
    /// gives way to the one the app starts on without applying what it had
    /// pending (the plugin is going), and its command or page closes; what
    /// it asked for is dropped when it comes. Its settings are kept, for a
    /// version of it registered later. Returns the id of its tool that
    /// was active, if one was.
    pub(super) fn forget_plugin(&mut self, key: PluginKey) -> Option<String> {
        let active_id = self.session.shared.active_tool.clone();
        (self.plugins.settings).extend(self.registry.save_settings());
        let gone = self.registry.unregister(key)?;
        let was_active = self.tool.active.is_some();
        self.tool.active = self.tool.active.and_then(|i| gone.tool(i));
        self.tool.last_on_key.retain(|_, i| match gone.tool(*i) {
            Some(now) => {
                *i = now;
                true
            }
            None => false,
        });
        self.command_panel.forget(&gone);
        let ids: Vec<String> = (panel_infos(&mut self.registry).into_iter())
            .map(|p| p.id)
            .collect();
        let here = |id: &str| ids.iter().any(|p| p == id);
        if self.command_panel.command().is_some_and(|id| !here(id)) {
            self.command_panel.close_command();
        }
        if matches!(self.command_panel.page(), Some(Page::Panel(id)) if !here(id)) {
            self.command_panel.close_page();
        }
        if let Some(i) = self.session.shared.splat_colors_panel {
            self.session.shared.splat_colors_panel = gone.panel(i);
            if self.session.shared.splat_colors_panel.is_none() {
                self.session.shared.splat_colors = None;
            }
        }
        self.selecting.forget(&gone);
        self.picking.forget(&gone);
        self.sampling.forget(&gone);
        self.readbacks.forget(&gone);
        self.jobs
            .waiting
            .retain_mut(|(_, asker, _)| match gone.asker(*asker) {
                Some(now) => {
                    *asker = now;
                    true
                }
                None => false,
            });
        self.loader
            .set_formats(self.registry.file_formats().clone());
        if !(was_active && self.tool.active.is_none()) {
            return None;
        }
        self.session.shared.active_tool = None;
        match self.rest_tool() {
            Some(rest) => self.set_tool(Some(rest)),
            None => self
                .session
                .events
                .push(AppEvent::ToolChanged { tool: None }),
        }
        active_id
    }
}
