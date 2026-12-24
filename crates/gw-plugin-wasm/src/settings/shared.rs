//! The options tools share, by name (`app-control.shared-setting` and
//! `set-shared-setting`): the selection tools' mode and reach, and what the
//! transform tools go by. They're the user's rather than the document's, so
//! setting one isn't an edit, and undo leaves it.

use gw_plugin_api::gw_core::{DepthLimit, SelectionMode};
use gw_plugin_api::{EditorContext, Orientation, SelectionSettings, TransformSettings};

use super::{ABOVE_ZERO, Changed, Field, no_setting};
use crate::bindings::gausswerk::plugin::host::SettingValue;

/// The selection modes' names, in [`SelectionMode::ALL`]'s order.
pub(crate) const SELECTION_MODES: [&str; 4] = ["set", "add", "subtract", "intersect"];

/// The depth limits' names, as [`depth_index`] counts them.
pub(crate) const DEPTH_LIMITS: [&str; 3] = ["off", "surface", "range"];

/// The orientations' names, in [`Orientation::ALL`]'s order.
pub(crate) const ORIENTATIONS: [&str; 2] = ["global", "local"];

/// The shared options, as plugins read them: a choice is an index into its
/// names.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shared {
    selection_mode: usize,
    whole_gaussian: bool,
    depth_limit: usize,
    orientation: usize,
    soft_selection: bool,
    soft_radius: f32,
    uniform_scale: bool,
    edit_axes: bool,
}

impl Default for Shared {
    fn default() -> Self {
        Self::new(&SelectionSettings::default(), &TransformSettings::default())
    }
}

/// Where `depth` is in [`DEPTH_LIMITS`].
fn depth_index(depth: DepthLimit) -> usize {
    match depth {
        DepthLimit::Off => 0,
        DepthLimit::Surface { .. } => 1,
        DepthLimit::Range { .. } => 2,
    }
}

impl Shared {
    fn new(selection: &SelectionSettings, transform: &TransformSettings) -> Self {
        // Without `..`, so that a field added to them doesn't compile until
        // it's here.
        let SelectionSettings {
            mode,
            whole_gaussian,
            depth,
        } = *selection;
        let TransformSettings {
            uniform_scale,
            orientation,
            edit_axes,
            soft,
            soft_radius,
        } = *transform;
        let index = |found: Option<usize>| found.unwrap_or(0);
        Self {
            selection_mode: index(SelectionMode::ALL.iter().position(|&m| m == mode)),
            whole_gaussian,
            depth_limit: depth_index(depth),
            orientation: index(Orientation::ALL.iter().position(|&o| o == orientation)),
            soft_selection: soft,
            soft_radius,
            uniform_scale,
            edit_axes,
        }
    }

    pub(crate) fn of(ctx: &EditorContext<'_>) -> Self {
        Self::new(ctx.selection(), ctx.transform())
    }

    /// Puts them in the app's settings, those that differ: the depth limit
    /// has numbers that a limit of the same kind keeps, and one just picked
    /// takes the app's first ones, a range as far as `distance` (the
    /// camera's, to what it looks at).
    fn put(
        &self,
        selection: &mut SelectionSettings,
        transform: &mut TransformSettings,
        distance: f32,
    ) {
        let depth = match self.depth_limit {
            same if same == depth_index(selection.depth) => selection.depth,
            1 => DepthLimit::SURFACE,
            2 => DepthLimit::Range {
                near: 0.0,
                far: distance,
            },
            _ => DepthLimit::Off,
        };
        *selection = SelectionSettings {
            mode: SelectionMode::ALL[self.selection_mode],
            whole_gaussian: self.whole_gaussian,
            depth,
        };
        *transform = TransformSettings {
            uniform_scale: self.uniform_scale,
            orientation: Orientation::ALL[self.orientation],
            edit_axes: self.edit_axes,
            soft: self.soft_selection,
            soft_radius: self.soft_radius,
        };
    }
}

/// Option `name`, if the app has it.
fn field(name: &str) -> Option<Field<Shared>> {
    use Field::{Choice, Flag, Number};
    Some(match name {
        "selection-mode" => Choice(|s| &mut s.selection_mode, &SELECTION_MODES),
        "whole-gaussian" => Flag(|s| &mut s.whole_gaussian),
        "depth-limit" => Choice(|s| &mut s.depth_limit, &DEPTH_LIMITS),
        "orientation" => Choice(|s| &mut s.orientation, &ORIENTATIONS),
        "soft-selection" => Flag(|s| &mut s.soft_selection),
        "soft-radius" => Number(|s| &mut s.soft_radius, |v| v > 0.0, ABOVE_ZERO),
        "uniform-scale" => Flag(|s| &mut s.uniform_scale),
        "edit-axes" => Flag(|s| &mut s.edit_axes),
        _ => return None,
    })
}

/// Option `name` of `shared`, if the app has it.
pub(crate) fn get(shared: &Shared, name: &str) -> Option<SettingValue> {
    Some(field(name)?.read(shared))
}

/// Sets option `name` of `shared` to `value`, or says why it can't.
pub(crate) fn set(shared: &mut Shared, name: &str, value: SettingValue) -> Result<(), String> {
    let field = field(name).ok_or_else(|| no_setting(name))?;
    field.write(shared, name, value)
}

/// Sets the options `changed` names, and leaves the others as they are: the
/// user may have changed those since the call was made.
pub(crate) fn apply(ctx: &mut EditorContext<'_>, changed: &Changed<Shared>) {
    let mut shared = Shared::of(ctx);
    changed.onto(&mut shared, get, set);
    let distance = ctx.camera().distance;
    let (mut selection, mut transform) = (*ctx.selection(), *ctx.transform());
    shared.put(&mut selection, &mut transform, distance);
    *ctx.selection_mut() = selection;
    *ctx.transform_mut() = transform;
}

#[cfg(test)]
mod tests {
    use super::super::{kind, listed};
    use super::*;

    const LISTED: (&str, &str) = ("interface app-control", "shared-setting");

    #[test]
    fn the_wit_file_lists_each_shared_setting_with_its_kind() {
        let listed = listed(LISTED);
        // As many as `Shared` has fields.
        assert_eq!(listed.len(), 8);
        for (name, listed) in &listed {
            let value = get(&Shared::default(), name).unwrap_or_else(|| panic!("no {name}"));
            assert_eq!(kind(&value), listed, "{name}");
        }
        // Those a tool can show are among them, by the same names.
        for (name, _) in crate::registry::SHARED_OPTIONS {
            assert!(listed.iter().any(|(n, _)| n == name), "{name}");
        }
    }

    #[test]
    fn each_shared_setting_reaches_the_apps_settings_and_back() {
        assert_eq!(SELECTION_MODES.len(), SelectionMode::ALL.len());
        assert_eq!(ORIENTATIONS.len(), Orientation::ALL.len());
        let (mut selection, mut transform) = Default::default();
        for (name, _) in listed(LISTED) {
            let mut shared = Shared::new(&selection, &transform);
            let before = shared;
            let value = match get(&shared, &name).unwrap() {
                SettingValue::Flag(v) => SettingValue::Flag(!v),
                SettingValue::Number(_) => SettingValue::Number(0.25),
                _ => {
                    let Some(Field::Choice(_, names)) = field(&name) else {
                        panic!("{name} is a color");
                    };
                    SettingValue::Choice((*names.last().unwrap()).into())
                }
            };
            set(&mut shared, &name, value).unwrap();
            assert_ne!(shared, before, "{name}");
            shared.put(&mut selection, &mut transform, 4.0);
            assert_eq!(Shared::new(&selection, &transform), shared, "{name}");
        }
        assert_eq!(selection.mode, SelectionMode::Intersect);
        assert_eq!(transform.orientation, Orientation::Local);
        let range = DepthLimit::Range {
            near: 0.0,
            far: 4.0,
        };
        assert_eq!(selection.depth, range);
    }

    /// Another option set leaves the limit's numbers, which plugins don't see.
    #[test]
    fn a_depth_limit_keeps_its_numbers() {
        let depth = DepthLimit::Range {
            near: 1.0,
            far: 2.0,
        };
        let mut selection = SelectionSettings {
            depth,
            ..Default::default()
        };
        let mut transform = TransformSettings::default();
        let mut shared = Shared::new(&selection, &transform);
        for (name, value) in [
            ("whole-gaussian", SettingValue::Flag(false)),
            ("depth-limit", SettingValue::Choice("range".into())),
        ] {
            set(&mut shared, name, value).unwrap();
            shared.put(&mut selection, &mut transform, 9.0);
        }
        assert_eq!(selection.depth, depth);
        assert!(!selection.whole_gaussian);
    }

    #[test]
    fn a_shared_setting_that_cant_be_is_refused() {
        let mut shared = Shared::default();
        for (name, value, why) in [
            (
                "soft-radius",
                SettingValue::Number(0.0),
                "soft-radius takes a number above 0",
            ),
            (
                "orientation",
                SettingValue::Choice("view".into()),
                "orientation takes one of global, local",
            ),
            ("snap", SettingValue::Flag(true), "no setting snap"),
        ] {
            assert_eq!(set(&mut shared, name, value).unwrap_err(), why);
        }
        assert_eq!(shared, Shared::default());
    }
}
