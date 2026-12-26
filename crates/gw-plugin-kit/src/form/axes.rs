//! Which axes things are moved along, as data.

use gw_plugin_api::{Orientation, TransformSettings};

use super::{CheckboxLook, Form};

/// What the selection's local axes are for, where there's none.
const NO_SELECTION: &str = "Only for a selection's local axes. Select something first.";

impl Form {
    /// The Global / Local switch of [`TransformSettings::orientation`], plus
    /// editing the selection's local axes ([`TransformSettings::edit_axes`]).
    /// Returns `true` if Auto was clicked: go back to automatic axes
    /// ([`gw_plugin_api::EditorContext::set_local_axes`] with `None`).
    pub fn orientation(&mut self, settings: &mut TransformSettings, has_selection: bool) -> bool {
        let mut auto = false;
        self.wrapped_row(|form| {
            form.text("Axes");
            let options = Orientation::ALL.map(|o| (o, o.label(), o.description()));
            form.choice("", &mut settings.orientation, options)
                .side_by_side();
            let hint = |hint| if has_selection { hint } else { NO_SELECTION };
            let edit = form
                .checkbox("Edit", &mut settings.edit_axes)
                .look(CheckboxLook::Pressed)
                .enabled(has_selection)
                .hint(hint(
                    "Turn the selection's local axes with a gizmo, without moving it. Hold D to \
                     edit briefly; Ctrl snaps to 15°.",
                ));
            if edit.changed() && settings.edit_axes {
                settings.orientation = Orientation::Local;
            }
            auto = form
                .button("Auto")
                .enabled(has_selection)
                .hint(hint(
                    "Go back to the axes worked out from the selection's shape.",
                ))
                .clicked();
        });
        auto
    }
}
