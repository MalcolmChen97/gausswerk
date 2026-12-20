//! The registry: everything the plugins registered, and their settings.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use crate::{FrameHook, MenuItem, MeshFormat, Panel, Plugin, ProjectFormat, SplatFormat, Tool};

/// Everything the plugins registered.
#[derive(Default)]
pub struct Registry {
    plugins: Vec<Registered>,
    tools: Vec<Box<dyn Tool>>,
    panels: Vec<Box<dyn Panel>>,
    menu_items: Vec<Box<dyn MenuItem>>,
    frame_hooks: Vec<Box<dyn FrameHook>>,
    /// Shared with the threads that read and write files.
    formats: Vec<Arc<dyn SplatFormat>>,
    mesh_formats: Vec<Arc<dyn MeshFormat>>,
    project_formats: Vec<Arc<dyn ProjectFormat>>,
}

/// A plugin and what it registered, as index ranges into the registry's lists.
struct Registered {
    plugin: Box<dyn Plugin>,
    tools: Range<usize>,
    panels: Range<usize>,
    menu_items: Range<usize>,
    formats: Range<usize>,
    mesh_formats: Range<usize>,
    project_formats: Range<usize>,
}

/// What one plugin added, for listing it.
pub struct PluginInfo<'a> {
    pub name: &'a str,
    pub tools: Vec<&'a str>,
    pub panels: Vec<&'a str>,
    pub menu_items: Vec<&'a str>,
    /// Splat formats, then mesh formats, then project formats.
    pub formats: Vec<&'a str>,
}

impl Registry {
    /// Loads `plugin`: it registers its tools, panels, menu items and file
    /// formats.
    pub fn register(&mut self, plugin: impl Plugin + 'static) {
        let start = (
            self.tools.len(),
            self.panels.len(),
            self.menu_items.len(),
            self.formats.len(),
            self.mesh_formats.len(),
            self.project_formats.len(),
        );
        plugin.register(self);
        self.plugins.push(Registered {
            plugin: Box::new(plugin),
            tools: start.0..self.tools.len(),
            panels: start.1..self.panels.len(),
            menu_items: start.2..self.menu_items.len(),
            formats: start.3..self.formats.len(),
            mesh_formats: start.4..self.mesh_formats.len(),
            project_formats: start.5..self.project_formats.len(),
        });
    }

    /// Adds a splat file format.
    pub fn register_format(&mut self, format: impl SplatFormat + 'static) {
        self.formats.push(Arc::new(format));
    }

    /// The registered splat formats, in registration order (which also
    /// decides which reads a file that several recognize).
    pub fn formats(&self) -> &[Arc<dyn SplatFormat>] {
        &self.formats
    }

    /// Adds a mesh file format.
    pub fn register_mesh_format(&mut self, format: impl MeshFormat + 'static) {
        self.mesh_formats.push(Arc::new(format));
    }

    /// The registered mesh formats, in registration order; see the kit's
    /// `formats::FileFormats::reader_for` for which reads a file.
    pub fn mesh_formats(&self) -> &[Arc<dyn MeshFormat>] {
        &self.mesh_formats
    }

    /// Adds a project (whole scene) file format.
    pub fn register_project_format(&mut self, format: impl ProjectFormat + 'static) {
        self.project_formats.push(Arc::new(format));
    }

    /// The registered project formats, in registration order.
    pub fn project_formats(&self) -> &[Arc<dyn ProjectFormat>] {
        &self.project_formats
    }

    pub fn register_tool(&mut self, tool: impl Tool + 'static) {
        self.tools.push(Box::new(tool));
    }

    pub fn register_panel(&mut self, panel: impl Panel + 'static) {
        self.panels.push(Box::new(panel));
    }

    pub fn register_menu_item(&mut self, item: impl MenuItem + 'static) {
        self.menu_items.push(Box::new(item));
    }

    /// The loaded plugins, in load order, with what each one added.
    pub fn plugins(&self) -> impl Iterator<Item = PluginInfo<'_>> {
        self.plugins.iter().map(|p| PluginInfo {
            name: p.plugin.name(),
            tools: self.tools[p.tools.clone()]
                .iter()
                .map(|t| t.about().name)
                .collect(),
            panels: self.panels[p.panels.clone()]
                .iter()
                .map(|p| p.about().name)
                .collect(),
            menu_items: self.menu_items[p.menu_items.clone()]
                .iter()
                .map(|m| m.about().name)
                .collect(),
            formats: self.formats[p.formats.clone()]
                .iter()
                .map(|f| f.name())
                .chain(
                    self.mesh_formats[p.mesh_formats.clone()]
                        .iter()
                        .map(|f| f.name()),
                )
                .chain(
                    self.project_formats[p.project_formats.clone()]
                        .iter()
                        .map(|f| f.name()),
                )
                .collect(),
        })
    }

    /// The registered tools; the app keeps track of which one is active by index.
    pub fn tools_mut(&mut self) -> &mut [Box<dyn Tool>] {
        &mut self.tools
    }

    /// The registered panels, in registration order.
    pub fn panels_mut(&mut self) -> &mut [Box<dyn Panel>] {
        &mut self.panels
    }

    /// The registered menu items, in registration order.
    pub fn menu_items_mut(&mut self) -> &mut [Box<dyn MenuItem>] {
        &mut self.menu_items
    }

    /// Adds work to do every frame ([`FrameHook`]).
    pub fn register_frame_hook(&mut self, hook: impl FrameHook + 'static) {
        self.frame_hooks.push(Box::new(hook));
    }

    /// The registered frame hooks, in registration order, which is the
    /// order they're called in.
    pub fn frame_hooks_mut(&mut self) -> &mut [Box<dyn FrameHook>] {
        &mut self.frame_hooks
    }

    /// Every tool's, panel's and menu item's settings to keep between
    /// sessions ([`Tool::save_settings`]), by a key naming its owner.
    pub fn save_settings(&self) -> BTreeMap<String, String> {
        let tools = self
            .tools
            .iter()
            .map(|t| (settings_key("tool", t.about().name), t.save_settings()));
        let panels = self
            .panels
            .iter()
            .map(|p| (settings_key("panel", p.about().name), p.save_settings()));
        let items = self
            .menu_items
            .iter()
            .map(|m| (settings_key("menu", m.about().name), m.save_settings()));
        tools
            .chain(panels)
            .chain(items)
            .filter_map(|(key, saved)| Some((key, saved?)))
            .collect()
    }

    /// Hands settings saved by [`Self::save_settings`] back to their owners.
    pub fn load_settings(&mut self, saved: &BTreeMap<String, String>) {
        let all = (0..self.tools.len(), 0..self.panels.len());
        self.load_settings_of(all.0, all.1, 0..self.menu_items.len(), saved);
    }

    /// As [`Self::load_settings`], for what the plugin registered last
    /// added only: one registered after the others had theirs, which keep
    /// the settings they have now.
    pub fn load_last_plugin_settings(&mut self, saved: &BTreeMap<String, String>) {
        if let Some(last) = self.plugins.last() {
            let (tools, panels) = (last.tools.clone(), last.panels.clone());
            self.load_settings_of(tools, panels, last.menu_items.clone(), saved);
        }
    }

    fn load_settings_of(
        &mut self,
        tools: Range<usize>,
        panels: Range<usize>,
        menu_items: Range<usize>,
        saved: &BTreeMap<String, String>,
    ) {
        for tool in &mut self.tools[tools] {
            if let Some(s) = saved.get(&settings_key("tool", tool.about().name)) {
                tool.load_settings(s);
            }
        }
        for panel in &mut self.panels[panels] {
            if let Some(s) = saved.get(&settings_key("panel", panel.about().name)) {
                panel.load_settings(s);
            }
        }
        for item in &mut self.menu_items[menu_items] {
            if let Some(s) = saved.get(&settings_key("menu", item.about().name)) {
                item.load_settings(s);
            }
        }
    }
}

fn settings_key(kind: &str, name: &str) -> String {
    format!("{kind}/{name}")
}
