//! The app's own commands: its menus' entries that aren't plugins' items,
//! listed once. The menus draw them ([`GausswerkApp::command_entry`]) and
//! the palette lists them, from the same [`Listing`], so their names, keys,
//! hints and states can't drift apart.

use eframe::egui::{self, Key, KeyboardShortcut, Modifiers};
use gw_plugin_api::icons;
use gw_plugin_kit::widgets;

use super::shortcuts::{
    HIDE_PANELS, OPEN, PREFERENCES, SAVE_PROJECT, SAVE_PROJECT_AS, close_shortcut,
};
use super::{GausswerkApp, Theme};
use crate::loader::LoadMode;

/// Why a command that needs a scene is greyed out.
pub(super) const NO_DOC: &str = "Open a file first.";

/// One of the app's own commands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum AppCommand {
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
    Preferences,
    Theme(Theme),
    Grid,
    OriginAxes,
    ViewCube,
    WalkMode,
    HidePanels,
    Controls,
    Messages,
    Plugins,
    Licenses,
    About,
}

/// What a command shows wherever it's listed, as things stand.
pub(super) struct Listing {
    /// In Title Case, with "…" when it asks for more before it does anything.
    pub name: String,
    /// Its menu's name in the menu bar.
    pub menu: &'static str,
    /// The submenu or window of that menu it's in, if any.
    pub within: Option<&'static str>,
    /// Its label under a heading of its menu, when that says the rest of
    /// its name ("PLY…" under "Save visible splat layers as").
    pub short: Option<String>,
    pub icon: &'static str,
    /// Its tooltip: what it does, as a sentence.
    pub hint: &'static str,
    pub keywords: &'static [&'static str],
    pub keys: Option<KeyboardShortcut>,
    /// Why it can't run now; `None` when it can.
    pub why_not: Option<String>,
    /// For on/off settings: whether it's on.
    pub checked: Option<bool>,
}

impl Listing {
    fn new(
        name: impl Into<String>,
        hint: &'static str,
        menu: &'static str,
        icon: &'static str,
    ) -> Self {
        Self {
            name: name.into(),
            menu,
            within: None,
            short: None,
            icon,
            hint,
            keywords: &[],
            keys: None,
            why_not: None,
            checked: None,
        }
    }
}

/// The keywords of every save in a format.
const SAVE_KEYWORDS: &[&str] = &["export", "save", "write", "convert"];

impl GausswerkApp {
    /// Every command, in its menu's order: File, Edit, View, Help.
    pub(super) fn app_commands(&self) -> Vec<AppCommand> {
        use AppCommand as C;
        let mut out = vec![
            C::Open,
            C::Close,
            C::Import,
            C::EnvironmentMap,
            C::SaveProject,
            C::SaveProjectAs,
        ];
        out.extend(self.splat_writers().map(C::SaveSplats));
        out.extend(self.mesh_writers().map(C::SaveMeshes));
        out.extend(self.scene_writers().map(C::ExportScene));
        out.extend([C::Undo, C::Redo, C::Preferences]);
        out.extend(Theme::ALL.map(C::Theme));
        out.extend([
            C::Grid,
            C::OriginAxes,
            C::ViewCube,
            C::WalkMode,
            C::HidePanels,
            C::Controls,
            C::Messages,
            C::Plugins,
            C::Licenses,
            C::About,
        ]);
        out
    }

    /// The splat formats that can write, by index.
    pub(super) fn splat_writers(&self) -> impl Iterator<Item = usize> + use<'_> {
        let formats = self.registry.formats();
        (0..formats.len()).filter(|&i| formats[i].can_write())
    }

    /// The mesh formats that can write, by index.
    pub(super) fn mesh_writers(&self) -> impl Iterator<Item = usize> + use<'_> {
        let formats = self.registry.mesh_formats();
        (0..formats.len()).filter(|&i| formats[i].can_write())
    }

    /// The plugins' project formats that can write, by index: Save Project
    /// writes Gausswerk's own.
    pub(super) fn scene_writers(&self) -> impl Iterator<Item = usize> + use<'_> {
        let formats = self.registry.project_formats();
        (0..formats.len())
            .filter(|&i| formats[i].can_write() && !crate::loader::is_native(&*formats[i]))
    }

    /// What `command` shows, as things stand.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per command, each its own listing"
    )]
    pub(super) fn listing(&self, command: AppCommand) -> Listing {
        use AppCommand as C;
        let no_doc = self.session.document().is_none().then(|| NO_DOC.to_owned());
        let view = &self.session.shared.view_settings;
        let keys = KeyboardShortcut::new;
        match command {
            C::Open => Listing {
                keywords: &["load", "file", "ply", "spz", "splat", "sog", "gltf", "obj"],
                keys: Some(OPEN),
                ..Listing::new(
                    "Open…",
                    "Replaces the scene with a splat, mesh or project file.",
                    "File",
                    icons::FOLDER_OPEN,
                )
            },
            C::Close => Listing {
                keywords: &["new", "clear", "empty", "unload", "scene"],
                keys: close_shortcut(),
                why_not: no_doc,
                ..Listing::new(
                    "Close",
                    "Closes the scene, back to the welcome screen.",
                    "File",
                    icons::FILE_X,
                )
            },
            C::Import => Listing {
                keywords: &["add", "layer", "load", "merge"],
                why_not: no_doc,
                ..Listing::new(
                    "Import…",
                    "Adds a file to the scene as a new layer.",
                    "File",
                    icons::FILE_PLUS,
                )
            },
            C::EnvironmentMap => Listing {
                keywords: &["hdri", "sky", "lighting", "ibl"],
                ..Listing::new(
                    "Environment Map…",
                    "Lights meshes with an HDRI (.hdr, .exr).",
                    "File",
                    icons::GLOBE_HEMISPHERE_WEST,
                )
            },
            C::SaveProject => Listing {
                keywords: &["gwproj", "write", "store"],
                keys: Some(SAVE_PROJECT),
                why_not: no_doc,
                ..Listing::new(
                    "Save Project",
                    "Saves all layers, splat states, camera and lighting as a .gwproj file, \
                     to carry on later.",
                    "File",
                    icons::FLOPPY_DISK,
                )
            },
            C::SaveProjectAs => Listing {
                keywords: &["gwproj", "write", "copy"],
                keys: Some(SAVE_PROJECT_AS),
                why_not: no_doc,
                ..Listing::new(
                    "Save Project As…",
                    "Saves the project as another file.",
                    "File",
                    icons::FLOPPY_DISK_BACK,
                )
            },
            C::SaveSplats(i) => {
                let format = self.registry.formats()[i].name();
                Listing {
                    short: Some(format!("{format}…")),
                    keywords: SAVE_KEYWORDS,
                    why_not: no_doc,
                    ..Listing::new(
                        format!("Save Splats as {format}…"),
                        "Saves the visible splat layers in this format.",
                        "File",
                        icons::EXPORT,
                    )
                }
            }
            C::SaveMeshes(i) => {
                let format = self.registry.mesh_formats()[i].name();
                Listing {
                    short: Some(format!("{format}…")),
                    keywords: SAVE_KEYWORDS,
                    why_not: no_doc,
                    ..Listing::new(
                        format!("Save Meshes as {format}…"),
                        "Saves the visible mesh layers in this format.",
                        "File",
                        icons::EXPORT,
                    )
                }
            }
            C::ExportScene(i) => {
                let format = self.registry.project_formats()[i].name();
                Listing {
                    short: Some(format!("{format}…")),
                    keywords: SAVE_KEYWORDS,
                    why_not: no_doc,
                    ..Listing::new(
                        format!("Export Scene as {format}…"),
                        "Saves the whole scene, in another program's format.",
                        "File",
                        icons::EXPORT,
                    )
                }
            }
            C::Undo => {
                let step = self.session.history().undo_name();
                Listing {
                    keywords: &["back", "revert"],
                    keys: Some(keys(Modifiers::COMMAND, Key::Z)),
                    why_not: self.why_no_edit().or_else(|| {
                        step.is_none()
                            .then(|| "There's nothing to undo.".to_owned())
                    }),
                    ..Listing::new(
                        step.map_or("Undo".to_owned(), |s| format!("Undo {s}")),
                        "Takes back the last change.",
                        "Edit",
                        icons::ARROW_COUNTER_CLOCKWISE,
                    )
                }
            }
            C::Redo => {
                let step = self.session.history().redo_name();
                Listing {
                    keywords: &["again"],
                    keys: Some(keys(Modifiers::COMMAND, Key::Y)),
                    why_not: self.why_no_edit().or_else(|| {
                        step.is_none()
                            .then(|| "There's nothing to redo.".to_owned())
                    }),
                    ..Listing::new(
                        step.map_or("Redo".to_owned(), |s| format!("Redo {s}")),
                        "Makes the change taken back last again.",
                        "Edit",
                        icons::ARROW_CLOCKWISE,
                    )
                }
            }
            C::Preferences => Listing {
                keywords: &["settings", "options", "camera", "theme"],
                keys: Some(PREFERENCES),
                ..Listing::new(
                    "Preferences",
                    "The theme, how see-through the panels are, and how the camera moves.",
                    "Edit",
                    icons::GEAR,
                )
            },
            C::Theme(theme) => Listing {
                within: Some("Preferences"),
                keywords: &["colors", "appearance", "dark", "light"],
                checked: Some(self.appearance.theme == theme),
                ..Listing::new(
                    format!("Theme: {}", theme.label()),
                    "Changes the app's colors.",
                    "Edit",
                    icons::PALETTE,
                )
            },
            C::Grid => Listing {
                keywords: &["floor", "show", "hide"],
                checked: Some(view.grid),
                ..Listing::new(
                    "Grid",
                    "Shows a grid on the ground.",
                    "View",
                    icons::GRID_FOUR,
                )
            },
            C::OriginAxes => Listing {
                keywords: &["xyz", "show", "hide"],
                checked: Some(view.origin_axes),
                ..Listing::new(
                    "Origin Axes",
                    "Shows the scene's axes at its origin.",
                    "View",
                    icons::VECTOR_THREE,
                )
            },
            C::ViewCube => Listing {
                keywords: &["navigation", "show", "hide"],
                checked: Some(view.view_cube),
                ..Listing::new(
                    "View Cube",
                    "Shows the cube that turns the view, at the top right.",
                    "View",
                    icons::CUBE_FOCUS,
                )
            },
            C::WalkMode => Listing {
                keywords: &["fly", "gravity", "collision", "first person", "navigation"],
                why_not: no_doc,
                checked: Some(self.walk.enabled),
                ..Listing::new(
                    "Walk Mode",
                    "Right-drag walks on the ground, with gravity and collisions, rather than \
                     flying. Tab while right-dragging switches too.",
                    "View",
                    icons::PERSON_SIMPLE_WALK,
                )
            },
            C::HidePanels => Listing {
                keywords: &["fullscreen", "focus", "maximize", "column", "show", "hide"],
                keys: Some(HIDE_PANELS),
                ..Listing::new(
                    if self.panels_hidden {
                        "Show Panels"
                    } else {
                        "Hide Panels"
                    },
                    "Leaves only the viewport, or brings the panels back.",
                    "View",
                    icons::CORNERS_OUT,
                )
            },
            C::Controls => Listing {
                keywords: &["keys", "shortcuts", "keyboard", "mouse", "help"],
                keys: Some(keys(Modifiers::NONE, Key::F1)),
                ..Listing::new(
                    "Controls",
                    "Every mouse and keyboard control.",
                    "Help",
                    icons::QUESTION,
                )
            },
            C::Messages => Listing {
                keywords: &["errors", "warnings", "log", "notices"],
                ..Listing::new(
                    "Messages",
                    "The warnings and errors so far, closed ones too.",
                    "Help",
                    icons::WARNING_CIRCLE,
                )
            },
            C::Plugins => Listing {
                keywords: &["extensions", "addons"],
                ..Listing::new(
                    "Plugins",
                    "The plugins in this build and what they add.",
                    "Help",
                    icons::PUZZLE_PIECE,
                )
            },
            C::Licenses => Listing {
                keywords: &["legal", "third party", "notices"],
                ..Listing::new(
                    "Licenses",
                    "The licenses of the libraries the app is built with.",
                    "Help",
                    icons::SCALES,
                )
            },
            C::About => Listing {
                keywords: &["version", "release", "build"],
                ..Listing::new(
                    "About Gausswerk",
                    "The version, and where to find more.",
                    "Help",
                    icons::INFO,
                )
            },
        }
    }

    /// Draws `command` as an entry of its menu: a checkbox for an on/off
    /// setting (the keys in its label: a checkbox has no shortcut column),
    /// else a button, greyed out with the reason when it can't run. Runs
    /// it when clicked.
    pub(super) fn command_entry(&mut self, ui: &mut egui::Ui, command: AppCommand) {
        let ctx = ui.ctx().clone();
        let listing = self.listing(command);
        let label = listing.short.unwrap_or(listing.name);
        let keys = listing.keys.map(|k| ctx.format_shortcut(&k));
        let mut response = match listing.checked {
            Some(mut on) => {
                let label = match keys {
                    Some(keys) => format!("{label} ({keys})"),
                    None => label,
                };
                let checkbox = egui::Checkbox::new(&mut on, label);
                widgets::add_unless(ui, listing.why_not.as_deref(), checkbox)
            }
            None => {
                let mut button = egui::Button::new(label);
                if let Some(keys) = keys {
                    button = button.shortcut_text(keys);
                }
                widgets::add_unless(ui, listing.why_not.as_deref(), button)
            }
        };
        response = response.on_hover_text(listing.hint);
        if response.clicked() {
            // A setting's menu stays open, to set the others too.
            if listing.checked.is_none() {
                ui.close();
            }
            self.run_app_command(&ctx, command);
        }
    }

    pub(super) fn run_app_command(&mut self, ctx: &egui::Context, command: AppCommand) {
        use AppCommand as C;
        match command {
            C::Open => self.loader.open_dialog(ctx, LoadMode::Open),
            C::Close => self.close_scene(),
            C::Import => self.loader.open_dialog(ctx, LoadMode::Import),
            C::EnvironmentMap => self.loader.open_dialog(ctx, LoadMode::Environment),
            C::SaveProject => {
                self.save_project(ctx, false);
            }
            C::SaveProjectAs => {
                self.save_project(ctx, true);
            }
            C::SaveSplats(i) => {
                let format = self.registry.formats()[i].clone();
                self.save_as(ctx, format);
            }
            C::SaveMeshes(i) => {
                let format = self.registry.mesh_formats()[i].clone();
                self.save_mesh_as(ctx, format);
            }
            C::ExportScene(i) => {
                let format = self.registry.project_formats()[i].clone();
                self.export_scene(ctx, format);
            }
            C::Undo => self.undo(),
            C::Redo => self.redo(),
            C::Preferences => self.windows.preferences = true,
            C::Theme(theme) => {
                self.appearance.set_theme(ctx, theme);
            }
            C::Grid => self.session.shared.view_settings.grid ^= true,
            C::OriginAxes => self.session.shared.view_settings.origin_axes ^= true,
            C::ViewCube => self.session.shared.view_settings.view_cube ^= true,
            C::WalkMode => self.walk.toggle(),
            C::HidePanels => self.toggle_panels(ctx),
            C::Controls => self.windows.controls = true,
            C::Messages => self.windows.messages = true,
            C::Plugins => self.open_plugins_window(),
            C::Licenses => self.windows.licenses = true,
            C::About => self.windows.about = true,
        }
    }
}
