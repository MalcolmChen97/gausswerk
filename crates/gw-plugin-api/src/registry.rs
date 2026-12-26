//! The registry: everything the plugins registered, and their settings.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use crate::{
    Asker, Command, Commands, FileFormats, FrameHook, HeadlessRegistry, MenuItem, MeshFormat,
    Panel, Plugin, ProjectFormat, SplatFormat, Tool,
};

/// Everything the plugins registered.
#[derive(Default)]
pub struct Registry {
    plugins: Vec<Registered>,
    /// The key the next plugin registered gets.
    next_key: u64,
    tools: Vec<Box<dyn Tool>>,
    panels: Vec<Box<dyn Panel>>,
    menu_items: Vec<Box<dyn MenuItem>>,
    frame_hooks: Vec<Box<dyn FrameHook>>,
    headless: HeadlessRegistry,
    /// The id of the plugin registering now, which its commands' start with.
    registering: String,
}

/// A plugin and what it registered, as index ranges into the registry's lists.
struct Registered {
    key: PluginKey,
    plugin: Box<dyn Plugin>,
    tools: Range<usize>,
    panels: Range<usize>,
    menu_items: Range<usize>,
    frame_hooks: Range<usize>,
    formats: Range<usize>,
    mesh_formats: Range<usize>,
    project_formats: Range<usize>,
}

/// A registered plugin, as [`Registry::register`] returned it: what
/// [`Registry::unregister`] takes. Never reused for another plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PluginKey(u64);

/// What [`Registry::unregister`] took out, to map the indices kept into
/// the registry's lists (the active tool, an [`Asker`]) to where they are
/// now: those after the plugin's moved down, and the plugin's own are gone.
#[derive(Clone, Debug)]
pub struct Unregistered {
    tools: Range<usize>,
    panels: Range<usize>,
    menu_items: Range<usize>,
    frame_hooks: Range<usize>,
}

impl Unregistered {
    /// Where the tool at `i` is now: `None` if it was the plugin's.
    pub fn tool(&self, i: usize) -> Option<usize> {
        moved(&self.tools, i)
    }

    /// Where the panel at `i` is now: `None` if it was the plugin's.
    pub fn panel(&self, i: usize) -> Option<usize> {
        moved(&self.panels, i)
    }

    /// Where the menu item at `i` is now: `None` if it was the plugin's.
    pub fn menu_item(&self, i: usize) -> Option<usize> {
        moved(&self.menu_items, i)
    }

    /// Where the frame hook at `i` is now: `None` if it was the plugin's.
    pub fn frame_hook(&self, i: usize) -> Option<usize> {
        moved(&self.frame_hooks, i)
    }

    /// Who `asker` is now: `None` if it was the plugin's, whose answers
    /// have no one to go to.
    pub fn asker(&self, asker: Asker) -> Option<Asker> {
        Some(match asker {
            Asker::Tool(i) => Asker::Tool(self.tool(i)?),
            Asker::Panel(i) => Asker::Panel(self.panel(i)?),
            Asker::Hook(i) => Asker::Hook(self.frame_hook(i)?),
        })
    }
}

/// Where index `i` is once `removed` is taken out of its list.
fn moved(removed: &Range<usize>, i: usize) -> Option<usize> {
    if i < removed.start {
        Some(i)
    } else if i < removed.end {
        None
    } else {
        Some(i - removed.len())
    }
}

/// What one plugin added, for listing it.
pub struct PluginInfo<'a> {
    pub key: PluginKey,
    pub id: &'a str,
    pub name: &'a str,
    pub tools: Vec<&'a str>,
    pub panels: Vec<&'a str>,
    pub menu_items: Vec<&'a str>,
    /// Splat formats, then mesh formats, then project formats.
    pub formats: Vec<&'a str>,
}

impl Registry {
    /// Loads `plugin`: it registers its tools, panels, menu items, frame
    /// hooks and file formats. What it registers goes after what's there.
    pub fn register(&mut self, plugin: impl Plugin + 'static) -> PluginKey {
        let start = (
            self.tools.len(),
            self.panels.len(),
            self.menu_items.len(),
            self.frame_hooks.len(),
            self.headless.formats.splats.len(),
            self.headless.formats.meshes.len(),
            self.headless.formats.projects.len(),
        );
        self.registering = plugin.id().into();
        plugin.register(self);
        let key = PluginKey(self.next_key);
        self.next_key += 1;
        self.plugins.push(Registered {
            key,
            plugin: Box::new(plugin),
            tools: start.0..self.tools.len(),
            panels: start.1..self.panels.len(),
            menu_items: start.2..self.menu_items.len(),
            frame_hooks: start.3..self.frame_hooks.len(),
            formats: start.4..self.headless.formats.splats.len(),
            mesh_formats: start.5..self.headless.formats.meshes.len(),
            project_formats: start.6..self.headless.formats.projects.len(),
        });
        key
    }

    /// Takes the plugin registered as `key` out, with all it registered,
    /// and drops them; `None` if it isn't registered. What came after it
    /// moves down its lists: map the indices kept into them with what's
    /// returned. (A format being read or written on another thread is
    /// dropped once that's done.)
    pub fn unregister(&mut self, key: PluginKey) -> Option<Unregistered> {
        let k = self.plugins.iter().position(|p| p.key == key)?;
        let gone = self.plugins.remove(k);
        self.headless.commands.remove(gone.plugin.id());
        self.tools.drain(gone.tools.clone());
        self.panels.drain(gone.panels.clone());
        self.menu_items.drain(gone.menu_items.clone());
        self.frame_hooks.drain(gone.frame_hooks.clone());
        self.headless.formats.splats.drain(gone.formats.clone());
        self.headless
            .formats
            .meshes
            .drain(gone.mesh_formats.clone());
        self.headless
            .formats
            .projects
            .drain(gone.project_formats.clone());
        let down = |range: &mut Range<usize>, by: &Range<usize>| {
            if range.start >= by.end {
                *range = range.start - by.len()..range.end - by.len();
            }
        };
        for later in &mut self.plugins {
            down(&mut later.tools, &gone.tools);
            down(&mut later.panels, &gone.panels);
            down(&mut later.menu_items, &gone.menu_items);
            down(&mut later.frame_hooks, &gone.frame_hooks);
            down(&mut later.formats, &gone.formats);
            down(&mut later.mesh_formats, &gone.mesh_formats);
            down(&mut later.project_formats, &gone.project_formats);
        }
        Some(Unregistered {
            tools: gone.tools,
            panels: gone.panels,
            menu_items: gone.menu_items,
            frame_hooks: gone.frame_hooks,
        })
    }

    /// Every registered format, and which of them reads a file
    /// ([`FileFormats::reader_for`]).
    pub fn file_formats(&self) -> &FileFormats {
        &self.headless.formats
    }

    /// Adds a command, which the app shows where its
    /// [`crate::CommandAbout::place`] says.
    pub fn register_command(&mut self, command: impl Command + 'static) {
        self.headless
            .commands
            .add(&self.registering, Arc::new(command));
    }

    /// The registered commands, by their full ids.
    pub fn commands(&self) -> &Commands {
        &self.headless.commands
    }

    /// For a [`crate::HeadlessPlugin`], which registers in this alone.
    pub(crate) fn headless_mut(&mut self) -> &mut HeadlessRegistry {
        &mut self.headless
    }

    /// Adds a splat file format.
    pub fn register_format(&mut self, format: impl SplatFormat + 'static) {
        self.headless.formats.register_format(format);
    }

    /// The registered splat formats, in registration order (which also
    /// decides which reads a file that several recognize).
    pub fn formats(&self) -> &[Arc<dyn SplatFormat>] {
        &self.headless.formats.splats
    }

    /// Adds a mesh file format.
    pub fn register_mesh_format(&mut self, format: impl MeshFormat + 'static) {
        self.headless.formats.register_mesh_format(format);
    }

    /// The registered mesh formats, in registration order; see
    /// [`FileFormats::reader_for`] for which reads a file.
    pub fn mesh_formats(&self) -> &[Arc<dyn MeshFormat>] {
        &self.headless.formats.meshes
    }

    /// Adds a project (whole scene) file format.
    pub fn register_project_format(&mut self, format: impl ProjectFormat + 'static) {
        self.headless.formats.register_project_format(format);
    }

    /// The registered project formats, in registration order.
    pub fn project_formats(&self) -> &[Arc<dyn ProjectFormat>] {
        &self.headless.formats.projects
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
            key: p.key,
            id: p.plugin.id(),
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
            formats: self.headless.formats.splats[p.formats.clone()]
                .iter()
                .map(|f| f.name())
                .chain(
                    self.headless.formats.meshes[p.mesh_formats.clone()]
                        .iter()
                        .map(|f| f.name()),
                )
                .chain(
                    self.headless.formats.projects[p.project_formats.clone()]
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

    /// The id of the tool at `i`: its plugin's and its own
    /// ("gausswerk.select/box-select"). One registered outside a plugin's
    /// [`Plugin::register`] has its own alone. Panics if there's no tool at
    /// `i`, as indexing does.
    pub fn tool_id(&self, i: usize) -> String {
        self.full_id(|p| &p.tools, i, self.tools[i].about().id)
    }

    /// The id of the panel at `i`, as [`Self::tool_id`].
    pub fn panel_id(&self, i: usize) -> String {
        self.full_id(|p| &p.panels, i, self.panels[i].about().id)
    }

    /// The id of the menu item at `i`, as [`Self::tool_id`].
    pub fn menu_item_id(&self, i: usize) -> String {
        self.full_id(|p| &p.menu_items, i, self.menu_items[i].about().id)
    }

    /// Where the tool `id` ([`Self::tool_id`]) is, if it's registered.
    pub fn tool_with_id(&self, id: &str) -> Option<usize> {
        (0..self.tools.len()).find(|&i| self.tool_id(i) == id)
    }

    /// Where the panel `id` ([`Self::panel_id`]) is, if it's registered.
    pub fn panel_with_id(&self, id: &str) -> Option<usize> {
        (0..self.panels.len()).find(|&i| self.panel_id(i) == id)
    }

    /// The id of an item that is `item` within its plugin, at `i` in the
    /// list whose range `of` gives.
    fn full_id(&self, of: impl Fn(&Registered) -> &Range<usize>, i: usize, item: &str) -> String {
        match self.plugins.iter().find(|p| of(p).contains(&i)) {
            Some(p) => format!("{}/{item}", p.plugin.id()),
            None => item.to_owned(),
        }
    }

    /// Every tool's and panel's settings to keep between sessions
    /// ([`Tool::save_settings`]), by its kind and id.
    pub fn save_settings(&self) -> BTreeMap<String, String> {
        let tools = (0..self.tools.len())
            .map(|i| (tool_key(&self.tool_id(i)), self.tools[i].save_settings()));
        let panels = (0..self.panels.len())
            .map(|i| (panel_key(&self.panel_id(i)), self.panels[i].save_settings()));
        tools
            .chain(panels)
            .filter_map(|(key, saved)| Some((key, saved?)))
            .collect()
    }

    /// Hands settings saved by [`Self::save_settings`] back to their owners.
    pub fn load_settings(&mut self, saved: &BTreeMap<String, String>) {
        let all = (0..self.tools.len(), 0..self.panels.len());
        self.load_settings_of(all.0, all.1, saved);
    }

    /// As [`Self::load_settings`], for what the plugin registered last
    /// added only: one registered after the others had theirs, which keep
    /// the settings they have now.
    pub fn load_last_plugin_settings(&mut self, saved: &BTreeMap<String, String>) {
        if let Some(last) = self.plugins.last() {
            let (tools, panels) = (last.tools.clone(), last.panels.clone());
            self.load_settings_of(tools, panels, saved);
        }
    }

    fn load_settings_of(
        &mut self,
        tools: Range<usize>,
        panels: Range<usize>,
        saved: &BTreeMap<String, String>,
    ) {
        for i in tools {
            if let Some(s) = saved.get(&tool_key(&self.tool_id(i))) {
                self.tools[i].load_settings(s);
            }
        }
        for i in panels {
            if let Some(s) = saved.get(&panel_key(&self.panel_id(i))) {
                self.panels[i].load_settings(s);
            }
        }
    }
}

/// What the settings of the tool `id` are saved under. A plugin's tool and
/// panel may have the same id, so their kind comes first.
fn tool_key(id: &str) -> String {
    format!("tool/{id}")
}

/// What the settings of the panel `id` are saved under.
fn panel_key(id: &str) -> String {
    format!("panel/{id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EditorContext, Menu, MenuAbout, PanelAbout, ToolAbout, ToolContext, egui};

    struct Named(&'static str);

    impl Tool for Named {
        fn about(&self) -> ToolAbout<'_> {
            ToolAbout::new(self.0, "A tool")
        }

        fn update(&mut self, _ctx: &mut ToolContext<'_>) {}
    }

    impl Panel for Named {
        fn about(&self) -> PanelAbout<'_> {
            PanelAbout::new(self.0, "A panel")
        }

        fn ui(&mut self, _ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {}
    }

    impl MenuItem for Named {
        fn about(&self) -> MenuAbout<'_> {
            MenuAbout::new(self.0, "An item", Menu::Edit)
        }

        fn run(&mut self, _ctx: &mut EditorContext<'_>) {}
    }

    /// A plugin of `tools` tools, a panel and a menu item, all named after it.
    struct Adds(&'static str, usize);

    impl Plugin for Adds {
        fn id(&self) -> &str {
            self.0
        }

        fn name(&self) -> &str {
            self.0
        }

        fn register(&self, registry: &mut Registry) {
            for _ in 0..self.1 {
                registry.register_tool(Named(self.0));
            }
            registry.register_panel(Named(self.0));
            registry.register_menu_item(Named(self.0));
        }
    }

    #[test]
    fn a_plugin_unregistered_takes_its_items_and_the_later_ones_move_down() {
        let mut registry = Registry::default();
        let a = registry.register(Adds("a", 1));
        let b = registry.register(Adds("b", 2));
        let c = registry.register(Adds("c", 1));
        let gone = registry.unregister(b).expect("b is registered");
        let tools: Vec<_> = registry
            .tools_mut()
            .iter()
            .map(|t| t.about().id.to_owned())
            .collect();
        assert_eq!(tools, ["a", "c"]);
        // a's tool stays, b's two go, c's moves down from 3 to 1.
        let moved: Vec<_> = (0..4).map(|i| gone.tool(i)).collect();
        assert_eq!(moved, [Some(0), None, None, Some(1)]);
        assert_eq!(gone.asker(Asker::Panel(2)), Some(Asker::Panel(1)));
        assert_eq!(gone.asker(Asker::Panel(1)), None);
        assert!(registry.unregister(b).is_none(), "once only");
        // The ranges kept for c moved too: it can go as well.
        registry.unregister(c).expect("c is registered");
        let names: Vec<_> = registry
            .plugins()
            .map(|p| (p.key, p.name, p.tools))
            .collect();
        assert_eq!(names, [(a, "a", vec!["A tool"])]);
        assert_eq!(registry.menu_items_mut().len(), 1);
        assert_eq!(registry.tool_id(0), "a/a");
    }

    /// Two plugins may give their items the same id, and name them alike.
    #[test]
    fn items_are_found_and_keep_their_settings_by_their_plugins_id_and_their_own() {
        /// Registers a tool "brush" that keeps `size`.
        struct Brushes(&'static str, &'static str);

        struct Brush(&'static str);

        impl Tool for Brush {
            fn about(&self) -> ToolAbout<'_> {
                ToolAbout::new("brush", "Brush")
            }

            fn update(&mut self, _ctx: &mut ToolContext<'_>) {}

            fn save_settings(&self) -> Option<String> {
                Some(self.0.to_owned())
            }
        }

        impl Plugin for Brushes {
            fn id(&self) -> &str {
                self.0
            }

            fn name(&self) -> &str {
                "Brushes"
            }

            fn register(&self, registry: &mut Registry) {
                registry.register_tool(Brush(self.1));
            }
        }

        let mut registry = Registry::default();
        registry.register(Brushes("some.one", "10"));
        registry.register(Brushes("another.one", "20"));
        assert_eq!(registry.tool_id(1), "another.one/brush");
        assert_eq!(registry.tool_with_id("another.one/brush"), Some(1));
        assert_eq!(registry.tool_with_id("brush"), None);
        assert_eq!(registry.panel_with_id("another.one/brush"), None);
        let saved: Vec<_> = registry.save_settings().into_iter().collect();
        let kept = |id: &str, size: &str| (format!("tool/{id}/brush"), size.to_owned());
        assert_eq!(saved, [kept("another.one", "20"), kept("some.one", "10")]);
    }
}
