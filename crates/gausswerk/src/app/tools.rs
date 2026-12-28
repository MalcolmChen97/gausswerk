//! The tool in use: picking one, by its place in the registry, its id or its
//! key, and the one the app starts on.

use eframe::egui;
use gw_plugin_api::AppEvent;

use super::{GausswerkApp, rail};

impl GausswerkApp {
    pub(super) fn active_tool_mut(&mut self) -> Option<&mut dyn gw_plugin_api::Tool> {
        let i = self.tool.active?;
        Some(self.registry.tools_mut()[i].as_mut())
    }

    pub(super) fn set_tool(&mut self, tool: Option<usize>) {
        if tool == self.tool.active {
            return;
        }
        // The tool a command with handles goes back to: the one before it,
        // unless that was one too.
        if self.command_panel.tool_command() != self.tool.active {
            self.command_panel.tool_before = self.tool.active;
        }
        // A handle on the document, so the tool can read it while borrowed.
        let doc = self.session.share();
        if let Some(old) = self.active_tool_mut() {
            // Apply what the tool had pending rather than lose it; it can be undone.
            let pending = doc.and_then(|doc| old.take_pending(&doc));
            old.deactivate();
            // A stroke the tool won't finish now would keep the selection
            // busy for good. (A finished one is still read back and applied.)
            self.selecting.drop_unfinished();
            if let Some(named) = pending
                && self.tool_can_edit()
            {
                self.apply_edit(named);
            }
        }
        self.tool.active = tool;
        self.session.shared.active_tool = tool.map(|i| self.registry.tool_id(i));
        self.session.events.push(AppEvent::ToolChanged {
            tool: self.session.shared.active_tool.clone(),
        });
        if let Some(i) = tool {
            let tool = &self.registry.tools_mut()[i];
            let about = tool.about();
            self.session.shared.use_depth_of(about.shared_options);
            if let Some(key) = about.shortcut {
                self.tool.last_on_key.insert(key, i);
            }
        }
    }

    /// Picks the tool `id` (`EditorContext::set_tool`), or none.
    pub(super) fn set_tool_with_id(&mut self, id: Option<&str>) {
        let Some(id) = id else {
            self.set_tool(None);
            return;
        };
        match self.registry.tool_with_id(id) {
            Some(i) => self.set_tool(Some(i)),
            None => log::warn!("no tool has the id {id:?}: the active tool stays"),
        }
    }

    /// The tool a press of `key` (`back`: with Shift) picks among
    /// `sharing`, the tools on that key in rail order: the next one if one
    /// of them is active (the previous one with Shift), else the one used
    /// last.
    pub(super) fn tool_on_key(&self, key: egui::Key, sharing: &[usize], back: bool) -> usize {
        match self
            .tool
            .active
            .and_then(|a| sharing.iter().position(|&i| i == a))
        {
            Some(at) => {
                let n = sharing.len();
                sharing[if back { (at + n - 1) % n } else { (at + 1) % n }]
            }
            None => self
                .tool
                .last_on_key
                .get(&key)
                .copied()
                .filter(|i| sharing.contains(i))
                .unwrap_or(sharing[0]),
        }
    }

    /// The tool the app starts on: the tools rail's first selection tool
    /// (found by its group, as the app doesn't name plugins), or any tool in
    /// a build without one. `None` only when no tool is registered at all;
    /// the left button then moves the camera as the middle one does.
    pub(super) fn rest_tool(&mut self) -> Option<usize> {
        let tools = self.registry.tools_mut();
        let order = rail::tool_order(tools);
        let select =
            (order.iter().copied()).find(|&i| tools[i].about().role == gw_plugin_api::Role::Select);
        select.or(order.first().copied())
    }

    pub(super) fn active_tool_name(&mut self) -> Option<String> {
        let i = self.tool.active?;
        Some(self.registry.tools_mut()[i].about().name.to_owned())
    }
}
