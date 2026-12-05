//! The command palette (Ctrl+K or Ctrl+Shift+P, or the menu bar's Search button): one search
//! box over everything the app can do, so nobody has to know which menu,
//! panel or tool strip group a feature lives in. It lists the app's own
//! commands, every plugin's menu items, tools and panels, matched by name,
//! where they live, their keywords ([`gw_plugin_api::Tool::keywords`] etc.)
//! and their hints.

use eframe::egui;
use gw_plugin_api::{PanelCategory, icons};

use super::dock::{self, Tab};
use super::{GausswerkApp, LoadMode, Theme, panel_infos};

/// Open and close the palette. Ctrl+K, unless the browser takes it (Chrome
/// and Edge focus their address bar), so Ctrl+Shift+P too.
const OPEN_PALETTE: [egui::KeyboardShortcut; 2] = [
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::K),
    egui::KeyboardShortcut::new(
        egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT),
        egui::Key::P,
    ),
];

/// The palette's shortcut to show in menus and hints: the one that works
/// here (on the web, browsers take Ctrl+K).
pub(super) fn shortcut() -> egui::KeyboardShortcut {
    OPEN_PALETTE[usize::from(cfg!(target_arch = "wasm32"))]
}

/// How many commands run from the palette it remembers, to list first.
const RECENT_LEN: usize = 8;
const WIDTH: f32 = 560.0;
const ROW_HEIGHT: f32 = 28.0;
const LIST_HEIGHT: f32 = 12.0 * ROW_HEIGHT;

/// The palette's state; `recent` is kept between sessions.
#[derive(Default)]
pub(super) struct Palette {
    open: bool,
    query: String,
    /// The row Enter runs, in the current list.
    highlighted: usize,
    /// The highlighted row changed by key: scroll it into view.
    scroll_to_highlighted: bool,
    /// [`Entry::id`]s of the commands run from it, most recent first.
    pub recent: Vec<String>,
}

impl Palette {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        self.open = true;
        self.query.clear();
        self.highlighted = 0;
    }

    fn remember(&mut self, id: &str) {
        self.recent.retain(|r| r != id);
        self.recent.insert(0, id.to_owned());
        self.recent.truncate(RECENT_LEN);
    }
}

/// Something the palette can run.
#[derive(Clone, Debug, PartialEq)]
enum Action {
    App(AppCommand),
    /// Index into `Registry::menu_items_mut`.
    MenuItem(usize),
    /// Index into `Registry::tools_mut`.
    Tool(usize),
    /// Brings the tab up (opening it where it belongs if it's closed).
    Tab(Tab),
}

/// The app's own commands (its menus' entries that aren't plugin items).
#[derive(Clone, Copy, Debug, PartialEq)]
enum AppCommand {
    Open,
    Close,
    Import,
    EnvironmentMap,
    SaveProject,
    SaveProjectAs,
    /// Indices into the registry's splat, mesh and project formats.
    SaveSplats(usize),
    SaveMeshes(usize),
    ExportScene(usize),
    Undo,
    Redo,
    Grid,
    OriginAxes,
    ViewCube,
    ResetLayout,
    HidePanels,
    NewWorkspace,
    /// Index into the workspaces.
    Workspace(usize),
    Theme(Theme),
    Controls,
    Plugins,
    Licenses,
    About,
}

/// One row of the palette.
struct Entry {
    /// Stable across sessions, for the recent list: kind and name.
    id: String,
    name: String,
    /// Where else it is: "Tool", "Edit menu", "Panel · Process"…
    place: String,
    icon: String,
    keys: Option<String>,
    hint: Option<String>,
    keywords: Vec<String>,
    enabled: bool,
    disabled_hint: Option<String>,
    /// For on/off settings: whether it's on.
    checked: Option<bool>,
    action: Action,
}

impl Entry {
    fn new(
        id: String,
        name: impl Into<String>,
        place: impl Into<String>,
        icon: &str,
        action: Action,
    ) -> Self {
        Self {
            id,
            name: name.into(),
            place: place.into(),
            icon: icon.to_owned(),
            keys: None,
            hint: None,
            keywords: Vec::new(),
            enabled: true,
            disabled_hint: None,
            checked: None,
            action,
        }
    }

    fn app(
        name: impl Into<String>,
        place: impl Into<String>,
        icon: &str,
        command: AppCommand,
    ) -> Self {
        let name = name.into();
        Self::new(
            format!("app/{name}"),
            name,
            place,
            icon,
            Action::App(command),
        )
    }

    fn hint(mut self, hint: &str) -> Self {
        self.hint = Some(hint.to_owned());
        self
    }

    fn keys(mut self, keys: String) -> Self {
        self.keys = Some(keys);
        self
    }

    fn keywords(mut self, keywords: &[&str]) -> Self {
        self.keywords = keywords.iter().map(|k| (*k).to_owned()).collect();
        self
    }

    fn enabled(mut self, enabled: bool, why_not: &str) -> Self {
        self.enabled = enabled;
        if !enabled {
            self.disabled_hint = Some(why_not.to_owned());
        }
        self
    }

    fn checked(mut self, on: bool) -> Self {
        self.checked = Some(on);
        self
    }

    fn score(&self, query: &str) -> Option<i32> {
        score(
            query,
            &self.name,
            &self.place,
            &self.keywords,
            self.hint.as_deref().unwrap_or(""),
        )
    }
}

/// How well `query` matches a command, `None` if some word of it matches
/// nothing. Each word scores by its best match: the start of the name,
/// the start of a word in it, its initials ("bs" → Box Select), a keyword,
/// the place, the hint, and last letters of the name in order.
fn score(query: &str, name: &str, place: &str, keywords: &[String], hint: &str) -> Option<i32> {
    let name = name.to_lowercase();
    let place = place.to_lowercase();
    let hint = hint.to_lowercase();
    let keywords: Vec<String> = keywords.iter().map(|k| k.to_lowercase()).collect();
    let initials: String = words(&name).filter_map(|w| w.chars().next()).collect();
    let mut total = 0;
    for term in query.to_lowercase().split_whitespace() {
        let candidates = [
            (name.starts_with(term), 100),
            (starts_a_word(&name, term), 70),
            (term.len() >= 2 && initials.starts_with(term), 60),
            (keywords.iter().any(|k| starts_a_word(k, term)), 50),
            (name.contains(term), 40),
            (keywords.iter().any(|k| k.contains(term)), 25),
            (starts_a_word(&place, term), 20),
            (term.len() >= 3 && starts_a_word(&hint, term), 10),
            (term.len() >= 2 && is_subsequence(term, &name), 5),
        ];
        total += candidates
            .iter()
            .filter(|(hit, _)| *hit)
            .map(|(_, points)| *points)
            .max()?;
    }
    Some(total)
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
}

fn starts_a_word(text: &str, term: &str) -> bool {
    // A term with spaces or punctuation ("magic wa") can't be a word's start.
    text.starts_with(term) || words(text).any(|w| w.starts_with(term))
}

/// Whether `term`'s letters appear in `text` in order.
fn is_subsequence(term: &str, text: &str) -> bool {
    let mut chars = text.chars();
    term.chars().all(|c| chars.any(|t| t == c))
}

/// The entries matching `query`, best first; all of them, recent first,
/// when it's empty. Ties keep the order they were listed in.
fn ranked<'a>(entries: &'a [Entry], query: &str, recent: &[String]) -> Vec<&'a Entry> {
    let recency = |e: &Entry| recent.iter().position(|r| *r == e.id);
    if query.trim().is_empty() {
        let mut out: Vec<&Entry> = entries.iter().collect();
        // `sort_by_key` is stable; `None` (not recent) sorts after `Some`.
        out.sort_by_key(|e| recency(e).unwrap_or(usize::MAX));
        return out;
    }
    let mut scored: Vec<(i32, &Entry)> = entries
        .iter()
        .filter_map(|e| {
            let mut score = e.score(query)?;
            if recency(e).is_some() {
                score += 15;
            }
            if !e.enabled {
                score -= 30;
            }
            Some((score, e))
        })
        .collect();
    scored.sort_by_key(|(score, _)| -score);
    scored.into_iter().map(|(_, e)| e).collect()
}

/// What the palette lists for `query`, and the headings over its groups
/// (by the row they go over). With nothing typed: `repeat` first, then
/// the dialogs opened last (`opened`, by title) under Recent, then all
/// the others under All; otherwise the entries matching it, best first.
fn listed<'a>(
    entries: &'a [Entry],
    repeat: Option<&'a Entry>,
    query: &str,
    run_recently: &[String],
    opened: &[String],
) -> (Vec<&'a Entry>, Vec<(usize, &'static str)>) {
    let mut list: Vec<&Entry> = repeat.into_iter().collect();
    let mut headings = Vec::new();
    let ranked = ranked(entries, query, run_recently);
    if !query.trim().is_empty() {
        list.extend(ranked);
        return (list, headings);
    }
    let ids: Vec<String> = opened.iter().map(|t| format!("panel/{t}")).collect();
    let recent: Vec<&Entry> = ids
        .iter()
        .filter_map(|id| entries.iter().find(|e| e.id == *id))
        .collect();
    if !recent.is_empty() {
        headings.push((list.len(), "Recent"));
        list.extend(&recent);
        headings.push((list.len(), "All"));
    }
    list.extend(ranked.into_iter().filter(|e| !ids.contains(&e.id)));
    (list, headings)
}

/// The id of the entry that reopens the command opened last.
const REPEAT_ID: &str = "app/Repeat";

/// Why an entry that needs a scene is greyed out.
const NO_DOC: &str = "Open a scene first";

impl GausswerkApp {
    /// Everything the palette lists, in the order shown when nothing is typed.
    fn palette_entries(&mut self, ctx: &egui::Context) -> Vec<Entry> {
        let mut out = Vec::new();
        // Tools first: what a novice most likely looks for.
        self.tool_entries(&mut out);
        self.panel_entries(&mut out);
        self.menu_item_entries(ctx, &mut out);
        // Then the app's own menus' entries.
        self.file_entries(ctx, &mut out);
        self.app_entries(ctx, &mut out);
        out
    }

    fn tool_entries(&mut self, out: &mut Vec<Entry>) {
        let has_doc = self.document.is_some();
        for (i, tool) in self.registry.tools_mut().iter().enumerate() {
            let name = tool.name();
            out.push(
                Entry {
                    keys: tool.shortcut().map(|k| k.name().to_owned()),
                    hint: tool
                        .description()
                        .map(str::to_owned)
                        .or_else(|| tool.hint()),
                    ..Entry::new(
                        format!("tool/{name}"),
                        name,
                        "Tool",
                        tool.icon(),
                        Action::Tool(i),
                    )
                }
                .keywords(tool.keywords())
                .enabled(has_doc, NO_DOC),
            );
        }
    }

    /// The panels and the app's own tabs, and the Properties sections and
    /// dialogs among the panels.
    fn panel_entries(&mut self, out: &mut Vec<Entry>) {
        let panels = panel_infos(&mut self.registry);
        let hints: Vec<(Option<String>, Vec<String>)> = self
            .registry
            .panels_mut()
            .iter()
            .map(|p| {
                let keywords = p.keywords().iter().map(|k| (*k).to_owned()).collect();
                (p.hint().map(str::to_owned), keywords)
            })
            .collect();
        for tab in dock::closable_tabs(&panels) {
            let category = tab.category(&panels).unwrap_or(PanelCategory::Other);
            let (hint, keywords) = match &tab {
                Tab::Scene => (
                    Some("What the scene holds, and render and camera options".to_owned()),
                    vec!["info".into(), "statistics".into(), "settings".into()],
                ),
                Tab::Properties => (
                    Some("The selection's and active layer's settings, and the tool's".to_owned()),
                    vec!["inspector".into(), "settings".into(), "details".into()],
                ),
                Tab::History => (
                    Some("The undo history: click a step to go back to it".to_owned()),
                    vec!["undo".into(), "redo".into(), "steps".into()],
                ),
                Tab::Panel(title) => panels
                    .iter()
                    .position(|p| p.title == *title)
                    .map(|i| hints[i].clone())
                    .unwrap_or_default(),
                _ => (None, Vec::new()),
            };
            let title = tab.title().to_owned();
            out.push(Entry {
                hint,
                keywords,
                ..Entry::new(
                    format!("panel/{title}"),
                    title,
                    format!("Panel · {}", category.label()),
                    tab.icon(&panels),
                    Action::Tab(tab),
                )
            });
        }
        // Sections of Properties open it at the section.
        for (panel, (hint, keywords)) in panels.iter().zip(&hints).filter(|(p, _)| p.section) {
            out.push(Entry {
                hint: hint.clone(),
                keywords: keywords.clone(),
                ..Entry::new(
                    format!("panel/{}", panel.title),
                    panel.title.clone(),
                    format!("Properties {} {}", icons::CARET_RIGHT, panel.title),
                    &panel.icon,
                    Action::Tab(Tab::Panel(panel.title.clone())),
                )
            });
        }
        for (panel, (hint, keywords)) in panels.iter().zip(hints).filter(|(p, _)| p.dialog) {
            out.push(Entry {
                hint,
                keywords,
                ..Entry::new(
                    format!("panel/{}", panel.title),
                    panel.title.clone(),
                    format!("Splats {} {}", icons::CARET_RIGHT, panel.category.label()),
                    &panel.icon,
                    Action::Tab(Tab::Panel(panel.title.clone())),
                )
            });
        }
    }

    /// The plugins' menu items, enabled and checked as their menus would
    /// show them.
    fn menu_item_entries(&mut self, ctx: &egui::Context, out: &mut Vec<Entry>) {
        let has_doc = self.document.is_some();
        let camera = self.camera_focus();
        let busy = self.busy();
        let editor = match (&self.document, self.target.frame) {
            (Some(doc), Some(target)) => {
                Some(
                    self.shared
                        .context(doc, busy, target, camera, &mut self.frame_actions),
                )
            }
            _ => None,
        };
        for (i, item) in self.registry.menu_items_mut().iter().enumerate() {
            let place = match item.submenu() {
                Some(submenu) => format!(
                    "{} {} {submenu}",
                    super::menus::label(item.menu()),
                    icons::CARET_RIGHT
                ),
                None => format!("{} menu", super::menus::label(item.menu())),
            };
            let name = item.name().trim_end_matches('…');
            let enabled = editor.as_ref().is_some_and(|e| item.enabled(e));
            let mut entry = Entry {
                keys: super::menus::item_shortcut(item.as_ref()).map(|s| ctx.format_shortcut(&s)),
                hint: item.hint().map(str::to_owned),
                checked: editor.as_ref().and_then(|e| item.checked(e)),
                ..Entry::new(
                    format!("menu/{name}"),
                    name,
                    place,
                    icons::LIGHTNING,
                    Action::MenuItem(i),
                )
            }
            .keywords(item.keywords());
            if !enabled {
                let why = item.disabled_hint().unwrap_or(if has_doc {
                    "Not available now"
                } else {
                    NO_DOC
                });
                entry = entry.enabled(false, why);
            }
            out.push(entry);
        }
    }

    /// The File menu's entries: opening, saving and exporting.
    fn file_entries(&self, ctx: &egui::Context, out: &mut Vec<Entry>) {
        let has_doc = self.document.is_some();
        let mut close = Entry::app("Close", "File menu", icons::FILE_X, AppCommand::Close)
            .hint("Close the scene, back to the welcome screen")
            .keywords(&["new", "clear", "empty", "unload", "scene"])
            .enabled(has_doc, NO_DOC);
        if let Some(shortcut) = super::close_shortcut() {
            close = close.keys(ctx.format_shortcut(&shortcut));
        }
        out.extend([
            Entry::app("Open", "File menu", icons::FOLDER_OPEN, AppCommand::Open)
                .hint("Replace the scene with a splat, mesh or project file")
                .keys(ctx.format_shortcut(&super::OPEN))
                .keywords(&["load", "file", "ply", "spz", "splat", "sog", "gltf", "obj"]),
            close,
            Entry::app("Import", "File menu", icons::FILE_PLUS, AppCommand::Import)
                .hint("Add a file to the scene as a new layer")
                .keywords(&["add", "layer", "load", "merge"])
                .enabled(has_doc, NO_DOC),
            Entry::app(
                "Environment Map",
                "File menu",
                icons::GLOBE_HEMISPHERE_WEST,
                AppCommand::EnvironmentMap,
            )
            .hint("Light meshes with an HDRI (.hdr, .exr)")
            .keywords(&["hdri", "sky", "lighting", "ibl"]),
            Entry::app(
                "Save Project",
                "File menu",
                icons::FLOPPY_DISK,
                AppCommand::SaveProject,
            )
            .hint("Save all layers, splat states, camera and lighting as a .gwproj file")
            .keys(ctx.format_shortcut(&super::SAVE_PROJECT))
            .keywords(&["gwproj", "write", "store"])
            .enabled(has_doc, NO_DOC),
            Entry::app(
                "Save Project As",
                "File menu",
                icons::FLOPPY_DISK_BACK,
                AppCommand::SaveProjectAs,
            )
            .keys(ctx.format_shortcut(&super::SAVE_PROJECT_AS))
            .keywords(&["gwproj", "write", "copy"])
            .enabled(has_doc, NO_DOC),
        ]);
        let save_keywords = ["export", "save", "write", "convert"];
        for (i, format) in self.registry.formats().iter().enumerate() {
            if format.can_write() {
                out.push(
                    Entry::app(
                        format!("Save Splats as {}", format.name()),
                        "File menu",
                        icons::EXPORT,
                        AppCommand::SaveSplats(i),
                    )
                    .hint("Save the visible splat layers in this format")
                    .keywords(&save_keywords)
                    .enabled(has_doc, NO_DOC),
                );
            }
        }
        for (i, format) in self.registry.mesh_formats().iter().enumerate() {
            if format.can_write() {
                out.push(
                    Entry::app(
                        format!("Save Meshes as {}", format.name()),
                        "File menu",
                        icons::EXPORT,
                        AppCommand::SaveMeshes(i),
                    )
                    .hint("Save the visible mesh layers in this format")
                    .keywords(&save_keywords)
                    .enabled(has_doc, NO_DOC),
                );
            }
        }
        for (i, format) in self.registry.project_formats().iter().enumerate() {
            if format.can_write() && !crate::loader::is_native(&**format) {
                out.push(
                    Entry::app(
                        format!("Export Scene as {}", format.name()),
                        "File menu",
                        icons::EXPORT,
                        AppCommand::ExportScene(i),
                    )
                    .hint("The whole scene, in another program's format")
                    .keywords(&save_keywords)
                    .enabled(has_doc, NO_DOC),
                );
            }
        }
    }

    /// The Edit, View, Window and Help menus' entries.
    fn app_entries(&self, ctx: &egui::Context, out: &mut Vec<Entry>) {
        let can_edit = self.can_edit();
        let undo = self.history.undo_name().map(|n| format!("Undo {n}"));
        let redo = self.history.redo_name().map(|n| format!("Redo {n}"));
        let view = &self.shared.view_settings;
        out.extend([
            Entry::app(
                undo.as_deref().unwrap_or("Undo"),
                "Edit menu",
                icons::ARROW_COUNTER_CLOCKWISE,
                AppCommand::Undo,
            )
            .keys("Ctrl+Z".into())
            .keywords(&["back", "revert"])
            .enabled(can_edit && undo.is_some(), "Nothing to undo"),
            Entry::app(
                redo.as_deref().unwrap_or("Redo"),
                "Edit menu",
                icons::ARROW_CLOCKWISE,
                AppCommand::Redo,
            )
            .keys("Ctrl+Y".into())
            .keywords(&["again"])
            .enabled(can_edit && redo.is_some(), "Nothing to redo"),
            Entry::app("Grid", "View menu", icons::GRID_FOUR, AppCommand::Grid)
                .keywords(&["floor", "show", "hide"])
                .checked(view.grid),
            Entry::app(
                "Origin Axes",
                "View menu",
                icons::VECTOR_THREE,
                AppCommand::OriginAxes,
            )
            .keywords(&["xyz", "show", "hide"])
            .checked(view.origin_axes),
            Entry::app(
                "View Cube",
                "View menu",
                icons::CUBE_FOCUS,
                AppCommand::ViewCube,
            )
            .keywords(&["navigation", "show", "hide"])
            .checked(view.view_cube),
            Entry::app(
                "Hide Panels",
                "Window menu",
                icons::CORNERS_OUT,
                AppCommand::HidePanels,
            )
            .hint("Leave only the viewport, or bring the panels back")
            .keys(ctx.format_shortcut(&super::HIDE_PANELS))
            .keywords(&["fullscreen", "focus", "maximize", "dock", "show"])
            .checked(self.panels_hidden),
            Entry::app(
                "Reset Layout",
                "Window menu",
                icons::LAYOUT,
                AppCommand::ResetLayout,
            )
            .hint("Put the workspace's panels back where they were at first")
            .keywords(&["panels", "dock", "default", "restore"]),
            Entry::app(
                "New Workspace",
                "Window menu",
                icons::PLUS,
                AppCommand::NewWorkspace,
            )
            .hint("A workspace with this layout, to change as you like")
            .keywords(&["layout", "panels", "add"]),
        ]);
        let workspaces = &self.workspaces;
        for (i, ws) in workspaces.list.iter().enumerate() {
            out.push(
                Entry {
                    hint: Some(ws.hint().to_owned()),
                    ..Entry::new(
                        format!("workspace/{}", ws.name),
                        format!("Workspace: {}", ws.name),
                        "Workspace",
                        icons::LAYOUT,
                        Action::App(AppCommand::Workspace(i)),
                    )
                }
                .keywords(&["layout", "switch", "panels"])
                .checked(i == workspaces.active),
            );
        }
        for theme in Theme::ALL {
            out.push(
                Entry::app(
                    format!("Theme: {}", theme.label()),
                    format!("Window {} Theme", icons::CARET_RIGHT),
                    icons::PALETTE,
                    AppCommand::Theme(theme),
                )
                .keywords(&["colors", "appearance", "dark", "light"])
                .checked(self.theme == theme),
            );
        }
        out.extend([
            Entry::app(
                "Controls",
                "Help menu",
                icons::QUESTION,
                AppCommand::Controls,
            )
            .hint("Every mouse and keyboard control")
            .keys("F1".into())
            .keywords(&["keys", "shortcuts", "keyboard", "mouse", "help"]),
            Entry::app(
                "Plugins",
                "Help menu",
                icons::PUZZLE_PIECE,
                AppCommand::Plugins,
            )
            .hint("The plugins in this build and what they add")
            .keywords(&["extensions", "addons"]),
            Entry::app("Licenses", "Help menu", icons::SCALES, AppCommand::Licenses).keywords(&[
                "legal",
                "third party",
                "notices",
            ]),
            Entry::app(
                "About Gausswerk",
                "Help menu",
                icons::INFO,
                AppCommand::About,
            )
            .hint("The version, and where to find more")
            .keywords(&["version", "release", "build"]),
        ]);
    }

    /// Opens the palette on its shortcut, and draws it while it's open.
    /// Runs what the user picks.
    pub(super) fn palette_ui(&mut self, ctx: &egui::Context) {
        // Both consumed (`any` would stop at the first one pressed).
        let pressed = OPEN_PALETTE.map(|s| super::menus::consume_exact(ctx, s));
        if pressed.contains(&true) {
            if self.palette.is_open() {
                self.palette.open = false;
            } else {
                self.palette.open();
            }
        }
        if !self.palette.is_open() {
            return;
        }
        let entries = self.palette_entries(ctx);
        let repeat = self.repeat_entry(ctx);
        let palette = &mut self.palette;
        let (list, headings) = listed(
            &entries,
            repeat.as_ref(),
            &palette.query,
            &palette.recent,
            &self.dialogs.recent,
        );
        palette.highlighted = palette.highlighted.min(list.len().saturating_sub(1));

        // The keys that move through the list and run, taken before the text
        // field sees them (Enter would end its editing, ↑/↓ move its cursor).
        let (up, down, enter) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            )
        });
        if !list.is_empty() {
            if up {
                palette.highlighted = (palette.highlighted + list.len() - 1) % list.len();
            }
            if down {
                palette.highlighted = (palette.highlighted + 1) % list.len();
            }
            palette.scroll_to_highlighted |= up || down;
        }
        let mut chosen = None;
        if enter && let Some(entry) = list.get(palette.highlighted) {
            chosen = Some(*entry);
        }

        let area = egui::Modal::default_area(egui::Id::new("command_palette"))
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 64.0));
        let response = egui::Modal::new(egui::Id::new("command_palette"))
            .area(area)
            .backdrop_color(egui::Color32::from_black_alpha(60))
            .show(ctx, |ui| {
                ui.set_width(WIDTH);
                let search = egui::TextEdit::singleline(&mut palette.query)
                    .hint_text(format!(
                        "{}  Search commands, tools and panels…",
                        icons::MAGNIFYING_GLASS
                    ))
                    .font(egui::TextStyle::Heading)
                    .desired_width(f32::INFINITY)
                    .margin(egui::vec2(8.0, 6.0));
                let field = ui.add(search);
                // Typing always goes to the search, even after a click in the list.
                field.request_focus();
                if field.changed() {
                    palette.highlighted = 0;
                    // The list was ranked by the old text: show the new one's.
                    ui.ctx().request_repaint();
                }
                ui.add_space(4.0);

                if list.is_empty() {
                    ui.add_space(8.0);
                    ui.vertical_centered(|ui| ui.weak("Nothing matches"));
                    ui.add_space(8.0);
                }
                // Hovering moves the highlight only when the mouse moves, so
                // a resting pointer doesn't fight the arrow keys.
                let pointer_moved = ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO);
                egui::ScrollArea::vertical()
                    .max_height(LIST_HEIGHT)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (row, entry) in list.iter().enumerate() {
                            if let Some((_, heading)) = headings.iter().find(|(at, _)| *at == row) {
                                ui.add_space(2.0);
                                ui.label(egui::RichText::new(*heading).small().weak());
                            }
                            let highlighted = row == palette.highlighted;
                            let response = entry_row(ui, entry, highlighted);
                            if highlighted && palette.scroll_to_highlighted {
                                response.scroll_to_me(None);
                            }
                            if response.hovered() && pointer_moved {
                                palette.highlighted = row;
                            }
                            if response.clicked() {
                                chosen = Some(*entry);
                            }
                        }
                    });
                palette.scroll_to_highlighted = false;

                // What the highlighted command does (or what it waits for).
                ui.separator();
                let about = list.get(palette.highlighted).and_then(|e| {
                    if e.enabled {
                        e.hint.clone()
                    } else {
                        e.disabled_hint.clone()
                    }
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(about.unwrap_or_default()).small())
                            .truncate(),
                    );
                });
                ui.weak(
                    egui::RichText::new(format!(
                        "{}{} choose · Enter run · Esc close · {} anywhere",
                        icons::ARROW_UP,
                        icons::ARROW_DOWN,
                        ctx.format_shortcut(&shortcut())
                    ))
                    .small(),
                );
            });

        let chosen = chosen
            .filter(|e| e.enabled)
            .map(|e| (e.id.clone(), e.action.clone()));
        if response.should_close() || chosen.is_some() {
            self.palette.open = false;
        }
        if let Some((id, action)) = chosen {
            // Repeat is always first already.
            if id != REPEAT_ID {
                self.palette.remember(&id);
            }
            self.run_palette_action(ctx, action);
        }
    }

    /// With nothing typed, the entry that reopens the command opened last,
    /// which comes first.
    fn repeat_entry(&mut self, ctx: &egui::Context) -> Option<Entry> {
        if !self.palette.query.trim().is_empty() {
            return None;
        }
        let title = self.last_command()?;
        let panels = panel_infos(&mut self.registry);
        let tab = Tab::Panel(title.clone());
        let entry = Entry::new(
            REPEAT_ID.to_owned(),
            format!("Repeat {title}"),
            "Last command",
            tab.icon(&panels),
            Action::Tab(tab),
        )
        .hint("Opens it again with its settings, to run it once more.")
        .keys(ctx.format_shortcut(&super::dialogs::REPEAT));
        Some(entry)
    }

    fn run_palette_action(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Tool(tool) => self.set_tool(Some(tool)),
            Action::Tab(tab) => self.show_tab(tab),
            Action::MenuItem(i) => {
                let camera = self.camera_focus();
                let busy = self.busy();
                let (Some(doc), Some(target)) = (&self.document, self.target.frame) else {
                    return;
                };
                let mut editor =
                    self.shared
                        .context(doc, busy, target, camera, &mut self.frame_actions);
                let item = &mut self.registry.menu_items_mut()[i];
                if item.enabled(&editor) {
                    item.run(&mut editor);
                }
            }
            Action::App(command) => self.run_app_command(ctx, command),
        }
    }

    fn run_app_command(&mut self, ctx: &egui::Context, command: AppCommand) {
        match command {
            AppCommand::Open => self.loader.open_dialog(ctx, LoadMode::Open),
            AppCommand::Close => self.close_scene(),
            AppCommand::Import => self.loader.open_dialog(ctx, LoadMode::Import),
            AppCommand::EnvironmentMap => self.loader.open_dialog(ctx, LoadMode::Environment),
            AppCommand::SaveProject => {
                self.save_project(ctx, false);
            }
            AppCommand::SaveProjectAs => {
                self.save_project(ctx, true);
            }
            AppCommand::SaveSplats(i) => {
                let format = self.registry.formats()[i].clone();
                self.save_as(ctx, format);
            }
            AppCommand::SaveMeshes(i) => {
                let format = self.registry.mesh_formats()[i].clone();
                self.save_mesh_as(ctx, format);
            }
            AppCommand::ExportScene(i) => {
                let format = self.registry.project_formats()[i].clone();
                self.export_scene(ctx, format);
            }
            AppCommand::Undo => self.undo(),
            AppCommand::Redo => self.redo(),
            AppCommand::Grid => self.shared.view_settings.grid ^= true,
            AppCommand::OriginAxes => self.shared.view_settings.origin_axes ^= true,
            AppCommand::ViewCube => self.shared.view_settings.view_cube ^= true,
            AppCommand::ResetLayout => self.reset_layout(),
            AppCommand::HidePanels => self.toggle_panels(ctx),
            AppCommand::NewWorkspace => self.new_workspace(),
            AppCommand::Workspace(i) => self.switch_workspace(i),
            AppCommand::Theme(theme) => {
                self.theme = theme;
                theme.apply(ctx);
            }
            AppCommand::Controls => self.windows.controls = true,
            AppCommand::Plugins => self.windows.plugins = true,
            AppCommand::Licenses => self.windows.licenses = true,
            AppCommand::About => self.windows.about = true,
        }
    }
}

/// Draws one row: icon, name (with a check box for on/off settings), and on
/// the right the keys and where it lives.
fn entry_row(ui: &mut egui::Ui, entry: &Entry, highlighted: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ROW_HEIGHT),
        egui::Sense::click(),
    );
    let visuals = ui.visuals();
    let painter = ui.painter();
    if highlighted {
        painter.rect_filled(rect, 4.0, visuals.selection.bg_fill.gamma_multiply(0.6));
    }
    let strong = if entry.enabled {
        visuals.strong_text_color()
    } else {
        visuals.weak_text_color()
    };
    let weak = visuals.weak_text_color();
    let body = egui::TextStyle::Body.resolve(ui.style());
    let small = egui::TextStyle::Small.resolve(ui.style());
    let mid = rect.center().y;

    let icon_font = egui::FontId::proportional(16.0);
    painter.text(
        egui::pos2(rect.left() + 14.0, mid),
        egui::Align2::CENTER_CENTER,
        &entry.icon,
        icon_font.clone(),
        strong,
    );
    let mut x = rect.left() + 30.0;
    if let Some(on) = entry.checked {
        let mark = if on {
            icons::CHECK_SQUARE
        } else {
            icons::SQUARE
        };
        let r = painter.text(
            egui::pos2(x, mid),
            egui::Align2::LEFT_CENTER,
            mark,
            icon_font,
            strong,
        );
        x = r.right() + 6.0;
    }
    painter.text(
        egui::pos2(x, mid),
        egui::Align2::LEFT_CENTER,
        &entry.name,
        body.clone(),
        strong,
    );

    let mut right = rect.right() - 8.0;
    let r = painter.text(
        egui::pos2(right, mid),
        egui::Align2::RIGHT_CENTER,
        &entry.place,
        small.clone(),
        weak,
    );
    right = r.left() - 12.0;
    if let Some(keys) = &entry.keys {
        let galley =
            painter.layout_no_wrap(keys.clone(), egui::FontId::monospace(small.size), weak);
        let key_rect = egui::Rect::from_min_size(
            egui::pos2(
                right - galley.size().x - 8.0,
                mid - galley.size().y / 2.0 - 2.0,
            ),
            galley.size() + egui::vec2(8.0, 4.0),
        );
        painter.rect_stroke(
            key_rect,
            3.0,
            egui::Stroke::new(1.0, weak.gamma_multiply(0.5)),
            egui::StrokeKind::Inside,
        );
        painter.galley(key_rect.min + egui::vec2(4.0, 2.0), galley, weak);
    }

    // The accessible name, for screen readers and the UI tests.
    let label = entry.name.clone();
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, entry.enabled, &label));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(query: &str, name: &str, keywords: &[&str]) -> Option<i32> {
        let keywords: Vec<String> = keywords.iter().map(|k| (*k).to_owned()).collect();
        score(query, name, "Tool", &keywords, "Drag to select")
    }

    #[test]
    fn names_beat_keywords_and_every_word_must_match() {
        assert!(s("dec", "Decimate", &[]) > s("dec", "Undecided", &[]));
        assert!(s("sel", "Select Similar", &[]) > s("sel", "Box Select", &[]));
        assert!(s("box", "Box Select", &[]) > s("box", "Crop", &["box"]));
        assert!(s("reduce", "Decimate", &["reduce"]).is_some());
        assert_eq!(s("reduce", "Crop", &["trim"]), None);
        assert!(s("box sel", "Box Select", &[]).is_some());
        assert_eq!(s("box move", "Box Select", &[]), None);
    }

    #[test]
    fn initials_place_hint_and_scattered_letters_match() {
        assert!(s("bs", "Box Select", &[]).is_some());
        assert!(s("bs", "Box Select", &[]) > s("bs", "Bones", &[]));
        assert!(s("tool", "Crop", &[]).is_some());
        assert!(s("drag", "Crop", &[]).is_some());
        assert!(s("dcmt", "Decimate", &[]).is_some());
        // Case doesn't matter.
        assert!(s("DECIMATE", "decimate", &[]).is_some());
    }

    #[test]
    fn empty_query_lists_recent_first() {
        let entries: Vec<Entry> = ["a", "b", "c"]
            .iter()
            .map(|n| Entry::new(format!("x/{n}"), *n, "Tool", "", Action::Tool(0)))
            .collect();
        let recent = vec!["x/c".to_owned()];
        let names: Vec<&str> = ranked(&entries, " ", &recent)
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(names, ["c", "a", "b"]);
    }
}
