//! The UI state saved between sessions, in eframe's storage (a file
//! natively, the browser's local storage on the web): the column's divider,
//! theme, view, camera, lighting, walk and mouse options, the
//! plugins' settings and approvals, the palette's and the recent files, and
//! the environment map's file.
//!
//! Each part reads on its own ([`Lenient`]): one that no longer reads (its
//! type changed in an update, say a settings struct) keeps the app's
//! default, and the others still load. Read as one, a part that fails would
//! lose them all, the sandboxed plugins' approvals among them, and the next
//! save would write the defaults over them.
//!
//! To save something new, add a field here (it's absent in state saved
//! before it, and reads as `None`), fill it in [`GausswerkApp::persisted`]
//! and apply it in [`GausswerkApp::restore`]. Never rename a field: the old
//! name's value would be dropped. Settings structs saved inside (like
//! `ViewSettings`) carry `#[serde(default)]`, so adding to them keeps the
//! rest of them.

use std::collections::BTreeMap;

use gw_plugin_api::LightingSettings;
use gw_render::{Projection, UpAxis};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{GausswerkApp, MAX_FOV_DEGREES, MIN_FOV_DEGREES, plugins};
use crate::theme::Theme;
use crate::viewport::{NavigationSettings, ViewSettings};
use crate::walk::WalkSettings;

/// Key for the UI state saved between sessions.
pub(super) const STORAGE_KEY: &str = "gausswerk_ui_v1";

/// UI state saved between sessions: every part `None` if it's missing or
/// doesn't read.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Persisted {
    pub(super) theme: Lenient<Theme>,
    /// The Floating theme's cards' ([`crate::theme::Appearance`]).
    pub(super) card_opacity: Lenient<f32>,
    /// The user's own, as sRGB; `None` inside: the theme's.
    pub(super) selection_color: Lenient<Option<[u8; 3]>>,
    pub(super) view: Lenient<ViewSettings>,
    /// How new scenes start ([`super::environment::NewScene::up_axis`]): an
    /// index in [`UpAxis::ALL`].
    pub(super) up_axis: Lenient<usize>,
    pub(super) fly_speed: Lenient<f32>,
    pub(super) orthographic: Lenient<bool>,
    pub(super) fov_degrees: Lenient<f32>,
    pub(super) lighting: Lenient<LightingSettings>,
    pub(super) walk: Lenient<WalkSettings>,
    pub(super) navigation: Lenient<NavigationSettings>,
    /// Tools' and panels' own settings, by id (`Registry::save_settings`).
    pub(super) item_settings: Lenient<BTreeMap<String, String>>,
    /// The rights the user allowed sandboxed plugins, by plugin id
    /// ([`super::plugins::Approvals`]).
    pub(super) plugin_approvals: Lenient<plugins::Approvals>,
    /// The commands last run from the command palette, most recent first.
    pub(super) palette_recent: Lenient<Vec<String>>,
    /// The ids of the commands opened last, most recent first.
    pub(super) recent_commands: Lenient<Vec<String>>,
    /// The height the column's divider was dragged to (`None`: it fits the
    /// outliner).
    pub(super) column_divider: Lenient<Option<f32>>,
    /// Files opened and projects saved, most recent first (natively).
    pub(super) recent_files: Lenient<Vec<std::path::PathBuf>>,
    /// The environment map's file, natively, if it was read from one
    /// ([`super::GausswerkApp::environment_file`]).
    pub(super) environment_file: Lenient<Option<std::path::PathBuf>>,
}

/// One part of the saved state, `None` if it was missing or didn't read.
/// Written as its value alone, so the saved text is as for a plain field.
pub(super) struct Lenient<T>(pub(super) Option<T>);

impl<T> Default for Lenient<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T> From<T> for Lenient<T> {
    fn from(value: T) -> Self {
        Self(Some(value))
    }
}

impl<T: Serialize> Serialize for Lenient<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.0 {
            Some(value) => value.serialize(serializer),
            // Not written by the app, which saves every part.
            None => serializer.serialize_unit(),
        }
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Lenient<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // RON's raw value is the part's text, checked only for being RON:
        // what it holds is read from it on its own, so a part that doesn't
        // read fails alone. (It works with the RON deserializer only, which
        // is what eframe's storage uses.)
        let raw = Box::<ron::value::RawValue>::deserialize(deserializer)?;
        let value = raw.into_rust().inspect_err(|e| {
            let text: String = raw.get_ron().trim().chars().take(60).collect();
            log::warn!(
                "A part of the saved UI state doesn't read ({e}), the default is used: {text}…"
            );
        });
        Ok(Self(value.ok()))
    }
}

/// Reads the saved state: `None` if there is none, or it isn't RON at all.
pub(super) fn load(storage: Option<&dyn eframe::Storage>) -> Option<Persisted> {
    let text = storage?.get_string(STORAGE_KEY)?;
    ron::from_str(&text)
        .inspect_err(|e| {
            log::warn!("The saved UI state doesn't read ({e}): the defaults are used.")
        })
        .ok()
}

impl GausswerkApp {
    /// Applies the parts of the saved state that read; the others keep the
    /// app's defaults. (`plugin_approvals` is taken out before: plugins
    /// start with it.)
    pub(super) fn restore(&mut self, saved: Persisted) {
        // Taken apart in full, so a new field can't be forgotten here.
        let Persisted {
            theme,
            card_opacity,
            selection_color,
            view,
            up_axis,
            fly_speed,
            orthographic,
            fov_degrees,
            lighting,
            walk,
            navigation,
            item_settings,
            plugin_approvals: _,
            palette_recent,
            recent_commands,
            column_divider,
            recent_files,
            environment_file,
        } = saved;
        if let Some(divider) = column_divider.0 {
            self.column.dragged = divider;
        }
        if let Some(files) = recent_files.0 {
            self.welcome.recent_files = files;
        }
        if let Some(file) = environment_file.0 {
            self.environment.reloading = file;
        }
        if let Some(theme) = theme.0 {
            self.appearance.theme = theme;
        }
        if let Some(opacity) = card_opacity.0 {
            self.appearance.set_card_opacity(opacity);
        }
        if let Some(color) = selection_color.0 {
            let color = color.map(|[r, g, b]| eframe::egui::Color32::from_rgb(r, g, b));
            self.appearance.set_own_selection_color(color);
        }
        if let Some(view) = view.0 {
            self.session.shared.view_settings = view;
        }
        if let Some(up) = up_axis.0.and_then(|i| UpAxis::ALL.get(i)) {
            self.new_scene.up_axis = *up;
        }
        if let Some(speed) = fly_speed.0 {
            self.camera.fly_speed = speed;
        }
        if orthographic.0 == Some(true) {
            self.camera.projection = Projection::Orthographic;
        }
        if let Some(fov) = fov_degrees.0 {
            self.camera.fov_y = fov.clamp(MIN_FOV_DEGREES, MAX_FOV_DEGREES).to_radians();
        }
        if let Some(lighting) = lighting.0 {
            self.new_scene.lighting = lighting;
        }
        if let Some(walk) = walk.0 {
            self.walk.settings = walk;
        }
        if let Some(navigation) = navigation.0 {
            self.navigation.settings = navigation;
        }
        if let Some(settings) = item_settings.0 {
            self.registry.load_settings(&settings);
            self.plugins.settings = settings;
        }
        if let Some(recent) = recent_commands.0 {
            self.command_panel.recent = recent;
        }
        if let Some(recent) = palette_recent.0 {
            self.palette.recent = recent;
        }
    }

    /// The state to save.
    pub(super) fn persisted(&mut self) -> Persisted {
        let mut item_settings = self.plugins.settings.clone();
        item_settings.extend(self.registry.save_settings());
        let up_axis = UpAxis::ALL.iter().position(|a| *a == self.up_axis());
        Persisted {
            theme: self.appearance.theme.into(),
            card_opacity: self.appearance.card_opacity().into(),
            selection_color: self
                .appearance
                .own_selection_color()
                .map(|c| [c.r(), c.g(), c.b()])
                .into(),
            view: self.session.shared.view_settings.clone().into(),
            up_axis: up_axis.unwrap_or(1).into(),
            fly_speed: self.camera.fly_speed.into(),
            orthographic: (self.camera.projection == Projection::Orthographic).into(),
            fov_degrees: self.camera.fov_y.to_degrees().into(),
            lighting: self.scene_lighting().clone().into(),
            walk: self.walk.settings.clone().into(),
            navigation: self.navigation.settings.clone().into(),
            item_settings: item_settings.into(),
            plugin_approvals: self.plugins.approvals.clone().into(),
            palette_recent: self.palette.recent.clone().into(),
            recent_commands: self.command_panel.recent.clone().into(),
            column_divider: self.column.dragged.into(),
            recent_files: self.welcome.recent_files.clone().into(),
            environment_file: self.environment_file().into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Saved state with parts this build can't read: a theme it doesn't
    /// have, and a field it doesn't know (`dock`).
    const OLD: &str = r#"(
        dock: (surfaces: [Gone(1)], translations: ()),
        theme: NoSuchTheme,
        up_axis: 2,
        fly_speed: 3.5,
        fov_degrees: 40.0,
        item_settings: {"tool/gausswerk.select/brush-select": "40"},
        palette_recent: ["Invert Selection"],
        recent_commands: ["gausswerk.decimate/decimate"],
        something_from_a_newer_build: (a: 1),
    )"#;

    #[test]
    fn a_part_that_does_not_read_loses_only_itself() {
        let saved: Persisted = ron::from_str(OLD).expect("reads");
        assert!(saved.theme.0.is_none());
        assert_eq!(saved.up_axis.0, Some(2));
        assert_eq!(saved.fly_speed.0, Some(3.5));
        assert_eq!(saved.fov_degrees.0, Some(40.0));
        let settings = saved.item_settings.0.expect("settings");
        assert_eq!(settings["tool/gausswerk.select/brush-select"], "40");
        assert_eq!(
            saved.palette_recent.0.expect("recent"),
            ["Invert Selection"]
        );
        assert_eq!(
            saved.recent_commands.0.expect("recent"),
            ["gausswerk.decimate/decimate"]
        );
        // Missing parts are `None`, not their type's default.
        assert!(saved.orthographic.0.is_none());
        assert!(saved.recent_files.0.is_none());
    }

    #[test]
    fn parts_are_written_as_plain_values() {
        let saved = Persisted {
            theme: Theme::Midnight.into(),
            fly_speed: 2.0.into(),
            ..Persisted::default()
        };
        let text = ron::to_string(&saved).expect("writes");
        assert!(text.contains("theme:Midnight"), "{text}");
        assert!(text.contains("fly_speed:2.0"), "{text}");
        let back: Persisted = ron::from_str(&text).expect("reads");
        assert_eq!(back.theme.0, Some(Theme::Midnight));
        assert_eq!(back.fly_speed.0, Some(2.0));
        // Never written by the app, but reads back as missing.
        assert!(back.column_divider.0.is_none());
    }
}
