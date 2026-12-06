//! Small widgets shared by tools, panels and the app, so they look and
//! behave alike.

use egui::{Response, RichText, Ui, WidgetInfo, WidgetType};

use gw_core::mesh::MeshScene;
use gw_core::primitive::SplatStyle;
use gw_core::{Document, Layer};

use gw_plugin_api::{JobHandle, Orientation, TransformSettings, icons};

/// Icon size in toggles and strip buttons, in points.
pub const ICON_SIZE: f32 = 16.0;

/// The colors of the X, Y and Z axes, as the viewport draws them (the
/// grid's axis lines, the orientation cube): red, green, blue.
pub const AXIS_COLORS: [egui::Color32; 3] = [
    egui::Color32::from_rgb(237, 69, 84),
    egui::Color32::from_rgb(135, 209, 46),
    egui::Color32::from_rgb(61, 133, 245),
];

/// Marks a number field (`field`, already added) as the value along axis
/// `axis` (0 = X, 1 = Y, 2 = Z) with a stripe of the axis's color down its
/// left edge, so rows of X/Y/Z fields read at a glance.
pub fn axis_stripe(ui: &Ui, field: &Response, axis: usize) {
    let rect = field.rect;
    let stripe = egui::Rect::from_min_max(
        rect.left_top(),
        egui::pos2(rect.left() + 2.0, rect.bottom()),
    );
    let radius = ui.visuals().widgets.inactive.corner_radius.nw.min(2);
    let corners = egui::CornerRadius {
        nw: radius,
        sw: radius,
        ne: 0,
        se: 0,
    };
    ui.painter()
        .rect_filled(stripe, corners, AXIS_COLORS[axis % 3]);
}

/// A count of splats, triangles or faces in groups of three digits:
/// 1234567 → "1 234 567". The gaps are no-break spaces (egui's default font
/// has no thin space), so a count never wraps across lines.
pub fn format_count(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() * 2);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('\u{a0}');
        }
        out.push(digit);
    }
    out
}

/// Adds `widget`, disabled if there's a reason it can't be used now; the
/// reason is then its tooltip. A disabled control should always say what
/// it's waiting for. With several reasons, chain them with `Option::or`:
/// `ctx.why_no_job().or((n == 0).then(|| "Select something first.".into()))`.
pub fn add_unless(ui: &mut Ui, why_not: Option<&str>, widget: impl egui::Widget) -> Response {
    let response = ui.add_enabled(why_not.is_none(), widget);
    match why_not {
        Some(why) => response.on_disabled_hover_text(why),
        None => response,
    }
}

/// The active layer, its index and its scene, if it's a mesh layer. If it
/// isn't, shows `hint` (what making one active is for) and returns `None`,
/// so a panel working on mesh layers can return early:
/// `let Some((index, layer, scene)) = active_mesh_layer(ui, ctx.document(), "..") else { return };`
///
/// The `'d` says the layer and scene are borrowed from `doc`, not from
/// `ui`: they stay usable while `ui` is borrowed again to add widgets.
pub fn active_mesh_layer<'d>(
    ui: &mut Ui,
    doc: &'d Document,
    hint: &str,
) -> Option<(usize, &'d Layer, &'d MeshScene)> {
    let index = doc.active_layer();
    let found = doc
        .layers()
        .get(index)
        .filter(|layer| !layer.removed)
        .and_then(|layer| Some((index, layer, layer.mesh_scene()?)));
    if found.is_none() {
        ui.label(RichText::new(hint).small().weak());
    }
    found
}

/// The width of a tooltip that explains a control, in points.
pub const TOOLTIP_WIDTH: f32 = 280.0;

/// A tooltip naming a control (`title`, with its key if it has one) above
/// what it does (`help`, left out if empty), in one card: for
/// `response.on_hover_ui(help_tooltip(..))`. egui shows each `on_hover_*`
/// call on a widget as a card of its own, stacked, so a widget's whole
/// tooltip goes in one call.
pub fn help_tooltip<'a>(title: &'a str, help: &'a str) -> impl FnOnce(&mut Ui) + 'a {
    move |ui| {
        ui.set_max_width(TOOLTIP_WIDTH);
        ui.label(RichText::new(title).strong());
        if !help.is_empty() {
            ui.label(help);
        }
    }
}

/// A toggle button showing `icon`. `label` is its tooltip and its accessible
/// name (what screen readers and UI tests find it by). For a tooltip that
/// says more, use [`icon_toggle_help`]: a further `on_hover_text` would
/// show as a second card.
pub fn icon_toggle(ui: &mut Ui, selected: bool, icon: &str, label: &str) -> Response {
    icon_toggle_help(ui, selected, icon, label, "")
}

/// Like [`icon_toggle`], with `help` (what it does) under `label` in its
/// tooltip.
pub fn icon_toggle_help(
    ui: &mut Ui,
    selected: bool,
    icon: &str,
    label: &str,
    help: &str,
) -> Response {
    let button = egui::Button::selectable(selected, RichText::new(icon).size(ICON_SIZE));
    let response = ui.add(button);
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::Button, response.enabled(), selected, label)
    });
    response.on_hover_ui(help_tooltip(label, help))
}

/// Like [`icon_toggle`], with `value` set to `option` when clicked.
pub fn icon_value<T: PartialEq>(
    ui: &mut Ui,
    value: &mut T,
    option: T,
    icon: &str,
    label: &str,
) -> Response {
    icon_value_help(ui, value, option, icon, label, "")
}

/// Like [`icon_value`], with `help` under `label` in its tooltip.
pub fn icon_value_help<T: PartialEq>(
    ui: &mut Ui,
    value: &mut T,
    option: T,
    icon: &str,
    label: &str,
    help: &str,
) -> Response {
    let mut response = icon_toggle_help(ui, *value == option, icon, label, help);
    if response.clicked() && *value != option {
        *value = option;
        response.mark_changed();
    }
    response
}

/// A compact number field for options bars, shown as "label value": drag
/// sideways to change it, click to type. Needs much less room than a slider.
pub fn value_field<N: egui::emath::Numeric>(
    ui: &mut Ui,
    value: &mut N,
    range: std::ops::RangeInclusive<N>,
    label: &str,
) -> Response {
    // About 300 points of dragging from one end of the range to the other.
    let span = range.end().to_f64() - range.start().to_f64();
    let field = egui::DragValue::new(value)
        .range(range)
        .speed(span / 300.0)
        // Whole numbers for big ranges (radii in points), else hundredths.
        .max_decimals(if span >= 20.0 { 0 } else { 2 })
        .prefix(format!("{label} "));
    let response = ui.add(field);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::DragValue, response.enabled(), label));
    response
}

/// A button that opens a popup of further options, for the end of a tool's
/// options bar: what doesn't need to be in view all the time. The popup
/// stays open while its widgets are used; a click outside closes it.
pub fn more_options<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    const LABEL: &str = "More options";
    let text = format!("{} {}", icons::SLIDERS_HORIZONTAL, icons::CARET_DOWN);
    let response = ui.button(RichText::new(text).size(ICON_SIZE));
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, response.enabled(), LABEL));
    let response = response.on_hover_text(LABEL);
    egui::Popup::menu(&response)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .layout(egui::Layout::top_down(egui::Align::Min))
        .show(add_contents)
        .map(|r| r.inner)
}

/// A section for settings most people leave alone, closed until opened:
/// keeps a panel down to the few settings that matter. egui remembers
/// whether it's open, per `id_salt`.
pub fn advanced<R>(
    ui: &mut Ui,
    id_salt: impl egui::AsIdSalt,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    egui::CollapsingHeader::new("Advanced")
        .id_salt(id_salt)
        .default_open(false)
        .show(ui, add_contents)
        .body_returned
}

/// Set / Add / Subtract / Intersect as icon toggles. `keys` adds the
/// modifier keys of selection tools to the tooltips. Returns whether the
/// mode was changed.
pub fn selection_mode(ui: &mut Ui, mode: &mut gw_core::SelectionMode, keys: bool) -> bool {
    use gw_core::SelectionMode as M;
    let mut changed = false;
    for option in M::ALL {
        let (icon, what, key) = match option {
            M::Set => (icons::SQUARE, "Replaces the selection.", ""),
            M::Add => (
                icons::UNITE_SQUARE,
                "Adds to the selection.",
                " Hold Shift.",
            ),
            M::Subtract => (
                icons::SUBTRACT_SQUARE,
                "Takes away from the selection.",
                " Hold Ctrl.",
            ),
            M::Intersect => (
                icons::INTERSECT_SQUARE,
                "Keeps only what is selected already.",
                " Hold Shift+Ctrl.",
            ),
        };
        let tip = if keys {
            format!("{what}{key}")
        } else {
            what.to_owned()
        };
        changed |= icon_value_help(ui, mode, option, icon, option.label(), &tip).changed();
    }
    changed
}

/// A panel's background job and the message about how the last one went:
/// start it with [`PanelJob::start`] (from [`gw_plugin_api::EditorContext::run_job`]),
/// then call [`PanelJob::poll`] every frame. The app shows the job's
/// progress and Cancel, in the command panel's header and footer for a
/// command's, otherwise in the top bar, so the panel doesn't.
#[derive(Default)]
pub struct PanelJob {
    running: Option<JobHandle>,
    pub status: String,
}

impl PanelJob {
    /// Follows a job that was just started.
    pub fn start(&mut self, handle: JobHandle) {
        self.status.clear();
        self.running = Some(handle);
    }

    /// Whether the job is still running (as of the last [`Self::ui`]).
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// Follows the job: whether it's still running. Once it has ended,
    /// keeps its message in `status`.
    pub fn poll(&mut self) -> bool {
        let Some(handle) = &self.running else {
            return false;
        };
        match handle.outcome() {
            None => true,
            Some(outcome) => {
                self.status = outcome.message().to_owned();
                self.running = None;
                false
            }
        }
    }

    /// [`Self::poll`], from when the panel drew the job's progress.
    #[deprecated(
        since = "0.7.0",
        note = "the app shows a job's progress: call `PanelJob::poll`"
    )]
    pub fn ui(&mut self, _ui: &mut egui::Ui) -> bool {
        self.poll()
    }
}

/// A length in the scene's units as meters or centimeters, if the scene's
/// scale is known (`units_per_meter`, [`gw_core::Document::units_per_meter`]),
/// else in units: "25.0 cm", "2.500 m", "0.1234 units".
pub fn format_length(length: f32, units_per_meter: Option<f32>) -> String {
    match units_per_meter {
        Some(u) => {
            let meters = length / u;
            // Where it would round to "100.0 cm", meters instead.
            if meters.abs() < 0.9995 {
                format!("{:.1} cm", meters * 100.0)
            } else {
                format!("{meters:.3} m")
            }
        }
        None => format!("{length:.4} units"),
    }
}

/// Random brightness changes per splat, for the panels that make splats.
pub fn variation_ui(ui: &mut Ui, variation: &mut f32) {
    ui.horizontal(|ui| {
        ui.label("Variation");
        ui.add(egui::Slider::new(variation, 0.0..=0.5))
            .on_hover_text("Random brightness changes per splat.");
    });
}

/// Settings for how generated splats look, shared by the panels that make
/// them (`id`: the grid's, unique in the panel).
pub fn splat_style_ui(ui: &mut Ui, id: &str, style: &mut SplatStyle, jitter: &mut f32) {
    egui::Grid::new(id).num_columns(2).show(ui, |ui| {
        ui.label("Splat size");
        ui.add(egui::Slider::new(&mut style.size, 0.3..=1.5).suffix(" × spacing"))
            .on_hover_text("Around 0.7 the splats blend into a closed surface.");
        ui.end_row();
        ui.label("Thickness");
        ui.add(egui::Slider::new(&mut style.thickness, 0.01..=1.0))
            .on_hover_text("1 makes round blobs, small values flat discs.");
        ui.end_row();
        ui.label("Opacity");
        ui.add(egui::Slider::new(&mut style.opacity, 0.01..=1.0));
        ui.end_row();
        ui.label("Jitter");
        ui.add(egui::Slider::new(jitter, 0.0..=1.0))
            .on_hover_text("Moves splats randomly so their regular pattern doesn't show.");
        ui.end_row();
    });
}

/// The soft selection toggle and radius ([`TransformSettings::soft`]). The
/// app shows it for tools whose [`gw_plugin_api::Tool::shared_options`] have
/// `soft_selection`.
/// `scale` is a length typical of the scene in view (such as the camera's
/// distance), for how fast dragging the radius changes it.
pub fn soft_selection_row(ui: &mut Ui, settings: &mut TransformSettings, scale: f32) {
    ui.horizontal(|ui| {
        ui.toggle_value(&mut settings.soft, "Soft").on_hover_text(
            "Soft selection: moving, turning or scaling the selection also moves the \
                 splats and mesh vertices near it, less the farther they are, so it stays \
                 joined to what's around it.",
        );
        ui.add_enabled(
            settings.soft,
            egui::DragValue::new(&mut settings.soft_radius)
                .speed(scale.max(1e-3) * 0.005)
                .range(1e-4..=f32::MAX)
                .max_decimals(3)
                .prefix("Radius "),
        )
        .on_hover_text("How far it reaches from the selection, in scene units. [ and ] change it.");
    });
}

/// The Global / Local switch of [`TransformSettings::orientation`], plus
/// editing the selection's local axes ([`TransformSettings::edit_axes`]).
/// The app shows it for tools whose [`gw_plugin_api::Tool::shared_options`]
/// have `orientation`.
/// Returns `true` if Auto was clicked: go back to automatic axes
/// ([`gw_plugin_api::EditorContext::set_local_axes`] with `None`).
pub fn orientation_row(ui: &mut Ui, settings: &mut TransformSettings, has_selection: bool) -> bool {
    let mut auto = false;
    ui.horizontal_wrapped(|ui| {
        ui.label("Axes");
        for o in Orientation::ALL {
            ui.selectable_value(&mut settings.orientation, o, o.label())
                .on_hover_text(o.description());
        }
        ui.add_enabled_ui(has_selection, |ui| {
            let edit = ui
                .toggle_value(&mut settings.edit_axes, "Edit (D)")
                .on_hover_text(
                    "Turn the selection's local axes with a gizmo, without moving it. \
                     Hold D to edit briefly; Ctrl snaps to 15°.",
                );
            if edit.changed() && settings.edit_axes {
                settings.orientation = Orientation::Local;
            }
            auto = ui
                .button("Auto")
                .on_hover_text("Go back to the axes worked out from the selection's shape.")
                .clicked();
        })
        .response
        .on_disabled_hover_text("Only for a selection's local axes. Select something first.");
    });
    auto
}

#[cfg(test)]
mod tests {
    use super::format_count;

    #[test]
    fn counts_are_grouped_in_thousands() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_000), "1\u{a0}000");
        assert_eq!(format_count(65_536), "65\u{a0}536");
        assert_eq!(format_count(1_234_567), "1\u{a0}234\u{a0}567");
    }
}
