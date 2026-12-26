//! Small widgets shared by tools, panels and the app, so they look and
//! behave alike.

use egui::{Response, RichText, Ui, WidgetInfo, WidgetType};
use gw_core::mesh::MeshScene;
use gw_core::primitive::SplatStyle;
use gw_core::{Document, Layer};
pub use gw_maths::{euler_degrees, format_count, format_length, from_euler_degrees};
use gw_plugin_api::{JobHandle, TransformSettings, icons};

/// Icon size in toggles and strip buttons, in points.
pub const ICON_SIZE: f32 = 16.0;

/// The colors of the X, Y and Z axes, as the viewport draws them (the
/// grid's axis lines, the orientation cube): red, green, blue.
pub const AXIS_COLORS: [egui::Color32; 3] = [
    egui::Color32::from_rgb(237, 69, 84),
    egui::Color32::from_rgb(135, 209, 46),
    egui::Color32::from_rgb(61, 133, 245),
];

/// `rgb` (display values, 0..1; others are clamped) as egui's color.
pub fn to_color32(rgb: glam::Vec3) -> egui::Color32 {
    let [r, g, b] = rgb
        .clamp(glam::Vec3::ZERO, glam::Vec3::ONE)
        .to_array()
        .map(|v| (v * 255.0).round() as u8);
    egui::Color32::from_rgb(r, g, b)
}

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

/// The mesh layer at `index` (the one a command works on,
/// [`crate::active_mesh_layer`]), with its index and scene. Without one,
/// shows `hint` (what making one active is for) and returns `None`, so a
/// panel working on mesh layers can return early:
/// `let Some((index, layer, scene)) = mesh_layer(ui, doc, active_mesh_layer(ctx), "..") else { return };`
///
/// The `'d` says the layer and scene are borrowed from `doc`, not from
/// `ui`: they stay usable while `ui` is borrowed again to add widgets.
pub fn mesh_layer<'d>(
    ui: &mut Ui,
    doc: &'d Document,
    index: Option<usize>,
    hint: &str,
) -> Option<(usize, &'d Layer, &'d MeshScene)> {
    let found = index.and_then(|index| {
        let layer = doc.layers().get(index).filter(|layer| !layer.removed)?;
        Some((index, layer, layer.mesh_scene()?))
    });
    if found.is_none() {
        ui.label(RichText::new(hint).small().weak());
    }
    found
}

/// The width of a tooltip that explains a control, in points.
const TOOLTIP_WIDTH: f32 = 280.0;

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
/// name (what screen readers and UI tests find it by); `help` (what it does,
/// or empty) goes under `label` in its tooltip, in one card: a further
/// `on_hover_text` would show as a second.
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

/// Like [`icon_toggle_help`], for a setting with a default (a section
/// row's on/off settings, [`gw_plugin_api::Panel::row_ui`]): while
/// `selected` isn't `default`, a badge in the accent on its corner marks it
/// as changed, as the dot on a section's row marks the section, and its
/// tooltip says so under `help`.
pub fn icon_toggle_default(
    ui: &mut Ui,
    (selected, default): (bool, bool),
    icon: &str,
    label: &str,
    help: &str,
) -> Response {
    let button = egui::Button::selectable(selected, RichText::new(icon).size(ICON_SIZE));
    let response = ui.add(button);
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::Button, response.enabled(), selected, label)
    });
    if selected == default {
        return response.on_hover_ui(help_tooltip(label, help));
    }
    // On the corner, ringed in the background's color so it reads on the
    // button's fill (the accent's own, when it's on) and off it.
    let at = response.rect.right_top() + egui::vec2(-2.0, 2.0);
    let painter = ui.painter();
    painter.circle(
        at,
        3.0,
        ui.visuals().hyperlink_color,
        egui::Stroke::new(1.5, ui.visuals().panel_fill),
    );
    let default = on_off(default);
    response.on_hover_ui(move |ui| {
        help_tooltip(label, help)(ui);
        ui.label(RichText::new(format!("Changed: {default} by default.")).weak());
    })
}

/// Options to pick one of, side by side on one track, so they read as one
/// control rather than loose words: `add_options` adds them
/// (`ui.selectable_value`s or [`icon_value`]s) and its result is
/// returned. The track is drawn behind them, not around: a frame with a
/// margin would make the line taller than a lone button's.
pub fn choice<R>(ui: &mut Ui, add_options: impl FnOnce(&mut Ui) -> R) -> R {
    let track = ui.painter().add(egui::Shape::Noop);
    let add = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        add_options(ui)
    };
    // In a row already, a scope keeps its alignment: a row of its own
    // would centre the options on its own height, off the row's labels.
    let inner = if ui.layout().is_horizontal() {
        ui.scope(add)
    } else {
        ui.horizontal(add)
    };
    let visuals = ui.visuals();
    let shape = egui::epaint::RectShape::new(
        inner.response.rect,
        visuals.widgets.inactive.corner_radius,
        visuals.extreme_bg_color,
        visuals.widgets.noninteractive.bg_stroke,
        egui::StrokeKind::Inside,
    );
    ui.painter().set(track, shape);
    inner.inner
}

/// Like [`icon_toggle_help`], with `value` set to `option` when clicked.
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

/// A selection mode's icon, what it does, and the keys that pick it.
pub(crate) fn mode_look(
    mode: gw_core::SelectionMode,
) -> (&'static str, &'static str, &'static str) {
    use gw_core::SelectionMode as M;
    match mode {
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
    }
}

/// Set / Add / Subtract / Intersect as icon toggles. `keys` adds the
/// modifier keys of selection tools to the tooltips. Returns whether the
/// mode was changed.
pub fn selection_mode(ui: &mut Ui, mode: &mut gw_core::SelectionMode, keys: bool) -> bool {
    choice(ui, |ui| {
        let mut changed = false;
        for option in gw_core::SelectionMode::ALL {
            let (icon, what, key) = mode_look(option);
            let tip = if keys {
                format!("{what}{key}")
            } else {
                what.to_owned()
            };
            changed |= icon_value_help(ui, mode, option, icon, option.label(), &tip).changed();
        }
        changed
    })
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

    /// Whether the job is still running (as of the last [`Self::poll`]).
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
}

/// Random brightness changes per splat, for the panels that make splats,
/// with the panel's `default`.
pub fn variation_ui(ui: &mut Ui, (variation, default): (&mut f32, f32)) {
    value_line(
        ui,
        "Variation",
        (variation, &default),
        &default.to_string(),
        |ui, v| {
            ui.add(egui::Slider::new(v, 0.0..=0.5))
                .on_hover_text("Random brightness changes per splat.")
        },
    );
}

/// Settings for how generated splats look, shared by the panels that make
/// them, with the panel's defaults.
pub fn splat_style_ui(
    ui: &mut Ui,
    (style, defaults): (&mut SplatStyle, SplatStyle),
    (jitter, default_jitter): (&mut f32, f32),
) {
    value_line(
        ui,
        "Splat size",
        (&mut style.size, &defaults.size),
        &format!("{} × spacing", defaults.size),
        |ui, v| {
            ui.add(egui::Slider::new(v, 0.3..=1.5).suffix(" × spacing"))
                .on_hover_text("Around 0.7 the splats blend into a closed surface.")
        },
    );
    value_line(
        ui,
        "Thickness",
        (&mut style.thickness, &defaults.thickness),
        &defaults.thickness.to_string(),
        |ui, v| {
            ui.add(egui::Slider::new(v, 0.01..=1.0))
                .on_hover_text("1 makes round blobs, small values flat discs.")
        },
    );
    value_line(
        ui,
        "Opacity",
        (&mut style.opacity, &defaults.opacity),
        &defaults.opacity.to_string(),
        |ui, v| ui.add(egui::Slider::new(v, 0.01..=1.0)),
    );
    value_line(
        ui,
        "Jitter",
        (jitter, &default_jitter),
        &default_jitter.to_string(),
        |ui, v| {
            ui.add(egui::Slider::new(v, 0.0..=1.0))
                .on_hover_text("Moves splats randomly so their regular pattern doesn't show.")
        },
    );
}

/// The Global / Local switch of [`TransformSettings::orientation`], plus
/// editing the selection's local axes ([`TransformSettings::edit_axes`]).
/// The app shows it for tools whose [`gw_plugin_api::ToolAbout::shared_options`]
/// have `orientation`.
/// Returns `true` if Auto was clicked: go back to automatic axes
/// ([`gw_plugin_api::EditorContext::set_local_axes`] with `None`).
pub fn orientation_row(ui: &mut Ui, settings: &mut TransformSettings, has_selection: bool) -> bool {
    let mut auto = false;
    crate::form::show(ui, |form| auto = form.orientation(settings, has_selection));
    auto
}

/// The widest the label column gets, as a share of its line: the rest is
/// the value's.
const LABEL_SHARE: f32 = 0.45;

/// The widest label of the value lines laid out in one `Ui`, this pass and
/// the one before, which sizes their label column so they line up (as a
/// grid sizes its columns from the last pass).
#[derive(Clone, Copy, Default)]
struct Labels {
    /// The pass `widest` is of.
    pass: u64,
    widest: f32,
    /// The widest of the pass before.
    last: f32,
}

/// Where the value lines laid out in `ui` keep their [`Labels`].
fn labels_id(ui: &Ui) -> egui::Id {
    ui.id().with("value line labels")
}

/// The label column's width on a line `width` wide in `ui`: as wide as
/// its lines' widest label, up to [`LABEL_SHARE`] of the line.
fn label_width(ui: &Ui, width: f32) -> f32 {
    let labels = ui
        .data(|d| d.get_temp::<Labels>(labels_id(ui)))
        .unwrap_or_default();
    let widest = if labels.pass == ui.ctx().cumulative_pass_nr() {
        labels.last.max(labels.widest)
    } else {
        labels.widest
    };
    widest.min(width * LABEL_SHARE)
}

/// Counts `label`'s width among the widest of its lines in `ui`, where
/// its column is `used` wide; if it needed more than that and could have
/// had it, the pass is laid out again.
fn measure_label(ui: &Ui, label: &egui::WidgetText, used: f32, cap: f32) {
    let natural = label
        .clone()
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        )
        .size()
        .x;
    let pass = ui.ctx().cumulative_pass_nr();
    ui.data_mut(|d| {
        let labels = d.get_temp_mut_or_default::<Labels>(labels_id(ui));
        if labels.pass != pass {
            *labels = Labels {
                pass,
                widest: 0.0,
                last: labels.widest,
            };
        }
        labels.widest = labels.widest.max(natural);
    });
    if natural > used + 0.5 && used < cap - 0.5 {
        ui.ctx()
            .request_discard("a value line's label column grows");
    }
}

/// The narrowest a slider's rail gets on a value line: still a rail to
/// drag, though the line is too narrow for its value.
const MIN_RAIL: f32 = 16.0;

/// The shortest a slider's rail gets beside its label: shorter, the label
/// goes above the value ([`value_line`]).
const MIN_SIDE_RAIL: f32 = 48.0;

/// Where the parts of one value line go across the room `ui` has left: a
/// label column, the value's column and, at the end, the column of its
/// reset button. Each part is laid out in a child `Ui` clipped to its
/// column, so a value too wide for a narrow column is cut at the column's
/// edge rather than drawn over its neighbour or past the panel.
struct Line {
    label: egui::Rect,
    /// The widest the label column could have been.
    label_cap: f32,
    value: egui::Rect,
    end: egui::Rect,
    /// The lowest a part reached: a checkbox's text may wrap.
    bottom: f32,
    /// Under which the value lines of a `Ui` keep the widest that isn't a
    /// slider's rail in their value columns (its value, its text), so their
    /// rails are as long as each other.
    id: egui::Id,
}

impl Line {
    /// The columns of a line; `label` false leaves out the label column,
    /// the value starting at the line's start (a checkbox, which names
    /// itself), and `end` false the end's, the value reaching the line's
    /// end (a value without a reset button).
    fn new(ui: &Ui, label: bool, end: bool) -> Self {
        let room = ui.available_rect_before_wrap();
        let height = ui.spacing().interact_size.y;
        let gap = ui.spacing().item_spacing.x;
        let top = room.top();
        let rows = top..=top + height;
        let end_left = if end {
            (room.right() - height).max(room.left())
        } else {
            room.right()
        };
        let end = egui::Rect::from_x_y_ranges(end_left..=room.right(), rows.clone());
        let label_right = room.left()
            + if label {
                label_width(ui, room.width())
            } else {
                0.0
            };
        let value_left = if label {
            label_right + gap
        } else {
            room.left()
        };
        let value_right = if end.width() > 0.0 {
            end.left() - gap
        } else {
            end.left()
        };
        let value_right = value_right.max(value_left);
        Self {
            label: egui::Rect::from_x_y_ranges(room.left()..=label_right, rows.clone()),
            label_cap: room.width() * LABEL_SHARE,
            value: egui::Rect::from_x_y_ranges(value_left..=value_right, rows),
            end,
            bottom: top + height,
            id: ui.id().with("value line rest"),
        }
    }

    /// Runs `add` in a child of `ui` laid out left to right in `rect`,
    /// clipped to its sides (a point past them, where a hovered or focused
    /// widget's outline goes).
    fn cell<R>(&mut self, ui: &mut Ui, rect: egui::Rect, add: impl FnOnce(&mut Ui) -> R) -> R {
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let clip = child.clip_rect();
        let sides = rect.x_range().expand(1.0).intersection(clip.x_range());
        child.set_clip_rect(egui::Rect::from_x_y_ranges(sides, clip.y_range()));
        // Text wraps at the column's end (a checkbox's), as it would in a
        // vertical layout, instead of running past it.
        child.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        let inner = add(&mut child);
        self.bottom = self.bottom.max(child.min_rect().bottom());
        inner
    }

    /// The label, cut short with "…" if its column is too narrow (the
    /// whole of it then in its tooltip).
    fn label(&mut self, ui: &mut Ui, label: impl Into<egui::WidgetText>) {
        let label = label.into();
        let rect = self.label;
        measure_label(ui, &label, rect.width(), self.label_cap);
        self.cell(ui, rect, |ui| ui.add(egui::Label::new(label).truncate()));
    }

    /// What the value's column keeps beside a slider's rail: the widest
    /// measured on the lines of its `Ui`, or a guess before any was.
    fn rest(&self, ui: &Ui) -> f32 {
        let guess = ui.spacing().interact_size.x + ui.spacing().item_spacing.x;
        ui.data(|d| d.get_temp::<f32>(self.id)).unwrap_or(guess)
    }

    /// Runs `add` in the value's column, with sliders and combo boxes
    /// made as wide as it: a slider's rail takes what its value and text
    /// leave, as measured the last time.
    fn value<R>(&mut self, ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
        let rect = self.value;
        let id = self.id;
        let rest = self.rest(ui);
        let rail = (rect.width() - rest).max(MIN_RAIL);
        self.cell(ui, rect, |ui| {
            ui.spacing_mut().slider_width = rail;
            ui.spacing_mut().combo_width = rect.width();
            let inner = add(ui);
            // Only ever wider, so a value growing a digit while dragged
            // doesn't move the rail under the pointer. What isn't a slider
            // measures less than the guess, and changes nothing.
            let measured = ui.min_rect().width() - rail;
            if measured > rest + 0.5 {
                ui.data_mut(|d| d.insert_temp(id, measured));
                ui.ctx().request_discard("a value line fits its slider");
            }
            inner
        })
    }

    /// A line with a reset button's column, its `label` laid out (none if
    /// it's empty): beside the value, or on a line of its own above it
    /// where beside it would leave a slider too short a rail.
    fn start(ui: &mut Ui, label: impl Into<egui::WidgetText>) -> Self {
        let label = label.into();
        let labelled = !label.text().is_empty();
        let mut line = Self::new(ui, labelled, true);
        if labelled && line.value.width() - line.rest(ui) < MIN_SIDE_RAIL {
            line.label = line.label.with_max_x(line.end.right());
            line.label(ui, label);
            line.finish(ui);
            line = Self::new(ui, false, true);
        } else if labelled {
            line.label(ui, label);
        }
        line
    }

    /// The button that resets the value `label` names to `default`, at the
    /// line's end; returns whether it was clicked.
    fn reset(&mut self, ui: &mut Ui, label: &str, default: &str) -> bool {
        let name = format!("Reset {label}");
        self.cell(ui, self.end, |ui| reset_button(ui, &name, default))
            .clicked()
    }

    /// Takes the line's room from `ui`.
    fn finish(self, ui: &mut Ui) {
        let rect =
            egui::Rect::from_min_max(self.label.min, egui::pos2(self.end.right(), self.bottom));
        ui.advance_cursor_after_rect(rect);
    }
}

/// One value's line in a section: `label` in a column every line shares,
/// the widget `add` makes for `value` as wide as the rest of the line
/// allows (sliders and combo boxes fill it; where that leaves a slider
/// too short a rail, the label goes on a line above), and at its end, while
/// `value` isn't `default`, a reset button: it marks the value as changed,
/// says the default in its tooltip ("Reset to `default_text`") and sets
/// `value` back to `default`, the returned response then marked changed.
/// An empty `label` gives the line's start to the widget (a checkbox,
/// which names itself, is [`checkbox_line`]). Whatever doesn't fit a narrow column is cut at its
/// edge, never drawn past the panel.
///
/// ```ignore
/// let d = LightingSettings::default();
/// value_line(ui, "Intensity", (&mut s.sun_intensity, &d.sun_intensity), "3", |ui, v| {
///     ui.add(egui::Slider::new(v, 0.0..=20.0))
/// });
/// ```
pub fn value_line<T: PartialEq + Clone>(
    ui: &mut Ui,
    label: &str,
    (value, default): (&mut T, &T),
    default_text: &str,
    add: impl FnOnce(&mut Ui, &mut T) -> Response,
) -> Response {
    let name = format!("Reset {label}");
    line_with_reset(ui, (label, &name), (value, default), default_text, add)
}

/// A checkbox on a line of its own, its `text` naming it, with a
/// [`value_line`]'s reset button while `value` isn't `default`; the
/// button's name ("Reset `text`") tells it from other checkboxes'.
pub fn checkbox_line(ui: &mut Ui, text: &str, (value, default): (&mut bool, bool)) -> Response {
    let name = format!("Reset {text}");
    line_with_reset(
        ui,
        ("", &name),
        (value, &default),
        on_off(default),
        |ui, v| ui.checkbox(v, text),
    )
}

/// A [`value_line`] labelled `label` (none if empty), its reset button
/// named `name`: for a widget that names itself.
pub fn line_with_reset<T: PartialEq + Clone>(
    ui: &mut Ui,
    (label, name): (&str, &str),
    (value, default): (&mut T, &T),
    default_text: &str,
    add: impl FnOnce(&mut Ui, &mut T) -> Response,
) -> Response {
    let mut line = Line::start(ui, label);
    let mut response = line.value(ui, |ui| add(ui, value));
    if *value != *default {
        let end = line.end;
        let reset = line.cell(ui, end, |ui| reset_button(ui, name, default_text));
        if reset.clicked() {
            *value = default.clone();
            response.mark_changed();
        }
    }
    line.finish(ui);
    response
}

/// "on" or "off": a switch's default as a [`value_line`] says it.
pub fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// A line laid out as a [`value_line`] for what has no default to reset
/// to (a measurement's readout, a size matched to the selection): `label`
/// in the label column, `add`'s widgets in the value column, which ends
/// where value lines' do, so the two line up. Its widgets are laid out
/// left to right; put several that may not fit side by side in
/// `ui.horizontal_wrapped`.
pub fn labeled_line<R>(
    ui: &mut Ui,
    label: impl Into<egui::WidgetText>,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    labeled_line_with_reset(ui, label, None, add).0
}

/// A [`labeled_line`] that ends in a reset button if there's a `reset`, the
/// default as text. Returns whether it was clicked, too.
pub(crate) fn labeled_line_with_reset<R>(
    ui: &mut Ui,
    label: impl Into<egui::WidgetText>,
    reset: Option<&str>,
    add: impl FnOnce(&mut Ui) -> R,
) -> (R, bool) {
    let label = label.into();
    let name = label.text().to_owned();
    let mut line = Line::start(ui, label);
    let inner = line.value(ui, add);
    let was_reset = reset.is_some_and(|default| line.reset(ui, &name, default));
    line.finish(ui);
    (inner, was_reset)
}

/// The button at the end of a changed value's line, in the accent the
/// section row's dot has, named `name` for assistive technology and
/// tests; its tooltip says "Reset to `default_text`". [`value_line`] and its
/// kin have it built in.
pub fn reset_button(ui: &mut Ui, name: &str, default_text: &str) -> Response {
    let icon = RichText::new(icons::ARROW_COUNTER_CLOCKWISE).color(ui.visuals().hyperlink_color);
    let response = ui.add(egui::Button::new(icon).frame(false));
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, response.enabled(), name));
    response.on_hover_text(format!("Reset to {default_text}"))
}

/// The narrowest an X, Y or Z field gets beside its label: narrower, the
/// label goes above the fields ([`xyz_line`]).
const MIN_XYZ_FIELD: f32 = 44.0;

const AXES: [&str; 3] = ["X", "Y", "Z"];

/// The columns of a line of X, Y and Z fields laid out now in `ui` (with a
/// reset button's column if `reset`), and whether their label goes on a
/// line above them, the line being too narrow for them beside it.
fn xyz_layout(ui: &Ui, reset: bool) -> (bool, Line) {
    let line = Line::new(ui, true, reset);
    let gap = xyz_gap(ui);
    let stacked = line.value.width() < 3.0 * MIN_XYZ_FIELD + 2.0 * gap;
    (stacked, line)
}

/// The X, Y and Z over the fields of the [`xyz_line`]s under it, each
/// centred over its field. `reset`: whether the lines have a default, and
/// so a reset button's column.
pub fn xyz_header(ui: &mut Ui, reset: bool) {
    let (stacked, mut line) = xyz_layout(ui, reset);
    if stacked {
        line = Line::new(ui, false, reset);
    }
    for (axis, rect) in AXES.into_iter().zip(xyz_columns(ui, line.value)) {
        line.cell(ui, rect, |ui| {
            ui.centered_and_justified(|ui| ui.label(RichText::new(axis).weak()));
        });
    }
    line.finish(ui);
}

/// What an [`xyz_line`] did this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XyzEdit {
    /// A field changed the value, or the reset button did.
    pub changed: bool,
    /// A field is still being dragged or typed into.
    pub editing: bool,
    /// The reset button set the value to its default.
    pub reset: bool,
}

/// A line of X, Y and Z number fields for `v`, under `label` (the label
/// column [`value_line`]s have): the three share the rest of the line,
/// each marked with its axis's color ([`axis_stripe`]). With a `default`,
/// the line ends in a reset button while `v` isn't it, as a value line
/// does. Where the line is too narrow for the fields beside the label, the
/// label takes a line of its own above them.
pub fn xyz_line(
    ui: &mut Ui,
    label: &str,
    (v, default): (
        &mut gw_plugin_api::glam::Vec3,
        Option<gw_plugin_api::glam::Vec3>,
    ),
    speed: f64,
    suffix: &str,
) -> XyzEdit {
    let mut edit = XyzEdit::default();
    let (mut line, _) = xyz_fields(ui, label, default.is_some(), |ui, axis| {
        let field = egui::DragValue::new(&mut v[axis])
            .speed(speed)
            .suffix(suffix)
            .max_decimals(XYZ_DECIMALS);
        let r = ui.add(field);
        edit.changed |= r.changed();
        edit.editing |= r.dragged() || r.has_focus();
        r
    });
    if let Some(default) = default
        && *v != default
        && line.reset(ui, label, &xyz_text(default.to_array(), suffix))
    {
        *v = default;
        edit.changed = true;
        edit.reset = true;
    }
    line.finish(ui);
    edit
}

/// The most decimals an [`xyz_line`]'s fields have.
pub(crate) const XYZ_DECIMALS: usize = 4;

/// Three values as an [`xyz_line`]'s ↺ says them, each with its `suffix`.
pub(crate) fn xyz_text(values: [f32; 3], suffix: &str) -> String {
    values.map(|v| format!("{v}{suffix}")).join(", ")
}

/// An [`xyz_line`] of the fields `add` adds, one for each axis (0 for X), with
/// a reset button (whose column it has if `resets`) while there's a `reset`, the
/// default as text. Returns the fields' responses as one, and whether the button
/// was clicked.
pub(crate) fn xyz_line_of(
    ui: &mut Ui,
    (label, resets): (&str, bool),
    reset: Option<&str>,
    add: impl FnMut(&mut Ui, usize) -> Response,
) -> (Response, bool) {
    let (mut line, fields) = xyz_fields(ui, label, resets || reset.is_some(), add);
    let was_reset = reset.is_some_and(|default| line.reset(ui, label, default));
    line.finish(ui);
    (fields, was_reset)
}

/// Starts a line of X, Y and Z: its `label`, on a line above where the line is
/// too narrow for both, and the columns (`reset`: a reset button's too).
fn xyz_start(ui: &mut Ui, label: &str, reset: bool) -> Line {
    let (stacked, mut line) = xyz_layout(ui, reset);
    if !stacked {
        line.label(ui, label);
        return line;
    }
    line.label = line.label.with_max_x(line.end.right());
    line.label(ui, label);
    line.finish(ui);
    Line::new(ui, false, reset)
}

/// An [`xyz_line`] up to its reset button, and its fields' responses as one.
/// Each field fills its column, is marked with its axis's color and named
/// "`label` X" and so on, for assistive technology and tests.
fn xyz_fields(
    ui: &mut Ui,
    label: &str,
    reset: bool,
    mut add: impl FnMut(&mut Ui, usize) -> Response,
) -> (Line, Response) {
    let mut line = xyz_start(ui, label, reset);
    let columns = xyz_columns(ui, line.value);
    let [x, y, z] = std::array::from_fn(|axis| {
        let rect = columns[axis];
        line.cell(ui, rect, |ui| {
            let fill = egui::Layout::centered_and_justified(ui.layout().main_dir());
            let field = ui.allocate_ui_with_layout(rect.size(), fill, |ui| add(ui, axis));
            mark_axis(ui, &field.inner, label, axis);
            field.inner
        })
    });
    (line, x | y | z)
}

/// Marks `field`, of what `label` names, as its X, Y or Z: with the axis's
/// color, and for assistive technology.
pub(crate) fn mark_axis(ui: &Ui, field: &Response, label: &str, axis: usize) {
    axis_stripe(ui, field, axis);
    let name = format!("{label} {}", AXES[axis]);
    ui.ctx()
        .accesskit_node_builder(field.id, |node| node.set_label(name));
}

/// A line of X, Y and Z buttons under `label`, laid out as an
/// [`xyz_line`]'s fields are (`reset`: whether the lines around it have a
/// reset button's column), each marked with its axis's color and showing
/// its `hints` entry on hover. Each is named "`label` X" and so on, for
/// assistive technology and tests. Returns the axis clicked (0 for X).
pub fn xyz_buttons(ui: &mut Ui, label: &str, reset: bool, hints: [&str; 3]) -> Option<usize> {
    xyz_buttons_of(ui, (label, reset), true, hints).1
}

/// [`xyz_buttons`], greyed out unless `enabled`, and their responses as one.
pub(crate) fn xyz_buttons_of(
    ui: &mut Ui,
    (label, reset): (&str, bool),
    enabled: bool,
    hints: [&str; 3],
) -> (Response, Option<usize>) {
    let mut line = xyz_start(ui, label, reset);
    let mut clicked = None;
    let columns = xyz_columns(ui, line.value);
    let [x, y, z] = std::array::from_fn(|axis| {
        let rect = columns[axis];
        let button = line.cell(ui, rect, |ui| {
            if !enabled {
                ui.disable();
            }
            xyz_button(ui, (label, axis), Some(rect.size()), hints[axis])
        });
        if button.clicked() {
            clicked = Some(axis);
        }
        button
    });
    line.finish(ui);
    (x | y | z, clicked)
}

/// The button of `axis` among those named `label`, of `size` or as small as it gets.
pub(crate) fn xyz_button(
    ui: &mut Ui,
    (label, axis): (&str, usize),
    size: Option<egui::Vec2>,
    hint: &str,
) -> Response {
    let name = AXES[axis];
    let button = egui::Button::new(name);
    let response = match size {
        Some(size) => ui.add_sized(size, button),
        None => ui.add(button),
    };
    axis_stripe(ui, &response, axis);
    let named = format!("{label} {name}");
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, response.enabled(), &named));
    match hint {
        "" => response,
        hint => response.on_hover_text(hint),
    }
}

/// The gap between X, Y and Z fields.
fn xyz_gap(ui: &Ui) -> f32 {
    ui.spacing().item_spacing.x.min(6.0)
}

/// The value column `value` cut into three fields with gaps between.
fn xyz_columns(ui: &Ui, value: egui::Rect) -> [egui::Rect; 3] {
    let gap = xyz_gap(ui);
    let width = ((value.width() - 2.0 * gap) / 3.0).max(0.0);
    std::array::from_fn(|i| {
        let left = value.left() + i as f32 * (width + gap);
        egui::Rect::from_x_y_ranges(left..=left + width, value.y_range())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `add` in a panel `width` points wide (in a wider window, which
    /// doesn't clip it), three times (value lines fit their sliders to what
    /// the last pass measured), and returns the shapes drawn and the
    /// panel's rect.
    fn shapes_in(
        width: f32,
        mut add: impl FnMut(&mut Ui),
    ) -> (Vec<egui::epaint::ClippedShape>, egui::Rect) {
        let ctx = egui::Context::default();
        let panel = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(width, 400.0));
        let mut shapes = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 400.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                ui.scope_builder(egui::UiBuilder::new().max_rect(panel), &mut add);
            });
            // No renderer takes the font atlas: dropping it unhandled panics.
            out.textures_delta.clear();
            shapes = out.shapes;
        }
        (shapes, panel)
    }

    /// What's drawn of each shape: its bounds, cut to its clip rect if
    /// `clipped`; the empty ones left out.
    fn drawn(shapes: &[egui::epaint::ClippedShape], clipped: bool) -> Vec<egui::Rect> {
        shapes
            .iter()
            .map(|s| {
                let bounds = s.shape.visual_bounding_rect();
                if clipped {
                    bounds.intersect(s.clip_rect)
                } else {
                    bounds
                }
            })
            .filter(|r| r.is_positive())
            .collect()
    }

    /// A slider, a checkbox with a long text and X, Y and Z fields.
    fn lines(ui: &mut Ui, position: f32) {
        let mut value = -123.5_f32;
        value_line(ui, "Elevation", (&mut value, &50.0), "50°", |ui, v| {
            ui.add(egui::Slider::new(v, -180.0..=180.0).suffix("°"))
        });
        let mut on = false;
        value_line(ui, "", (&mut on, &true), "on", |ui, v| {
            ui.checkbox(v, "Exposure applies to splats too")
        });
        let mut v = gw_plugin_api::glam::Vec3::new(position, 0.0, 1.0);
        xyz_header(ui, true);
        xyz_line(
            ui,
            "Position",
            (&mut v, Some(gw_plugin_api::glam::Vec3::ZERO)),
            0.01,
            "",
        );
    }

    /// As narrow as the column gets, the lines fit whole: the X, Y and Z
    /// fields under their label.
    #[test]
    fn value_lines_fit_a_narrow_column() {
        for width in [190.0, 300.0] {
            let (shapes, panel) = shapes_in(width, |ui| lines(ui, -12.5));
            for rect in drawn(&shapes, false) {
                assert!(
                    panel.expand(1.0).contains_rect(rect),
                    "{rect:?} past a panel {width} wide"
                );
            }
        }
    }

    /// Narrower still, what doesn't fit is cut at the panel's edge.
    #[test]
    fn value_lines_too_wide_are_cut_at_the_edge() {
        let (shapes, panel) = shapes_in(120.0, |ui| {
            lines(ui, -1234.5678);
            let mut on = false;
            value_line(ui, "Wide", (&mut on, &true), "on", |ui, _| {
                ui.add_sized(
                    [300.0, 18.0],
                    egui::Button::new("A widget wider than the panel"),
                )
            });
        });
        let unclipped = drawn(&shapes, false);
        assert!(
            unclipped.iter().any(|r| r.right() > panel.right() + 1.0),
            "nothing to cut"
        );
        for rect in drawn(&shapes, true) {
            assert!(
                panel.expand(1.0).contains_rect(rect),
                "{rect:?} drawn past the panel"
            );
        }
    }

    /// The right end of everything drawn, clip rects and all.
    fn right_end(shapes: &[egui::epaint::ClippedShape]) -> f32 {
        drawn(shapes, true)
            .iter()
            .map(|r| r.right())
            .fold(f32::MIN, f32::max)
    }

    /// In a wide panel the slider's value ends where the line's value
    /// column does, a reset button's width from the panel's edge.
    #[test]
    fn a_slider_fills_its_line() {
        let (shapes, panel) = shapes_in(300.0, |ui| {
            let mut value = 3.0_f32;
            value_line(ui, "Intensity", (&mut value, &3.0), "3", |ui, v| {
                ui.add(egui::Slider::new(v, 0.0..=20.0))
            });
        });
        let end = right_end(&shapes);
        assert!(
            end > panel.right() - 40.0 && end <= panel.right(),
            "ends at {end}"
        );
    }

    /// A toggle off its default has a badge; at its default, none.
    #[test]
    fn a_toggle_off_its_default_has_a_badge() {
        let circles = |on: bool| {
            let (shapes, _) = shapes_in(200.0, |ui| {
                icon_toggle_default(ui, (on, false), icons::SUN, "Sun", "");
            });
            shapes
                .iter()
                .filter(|s| matches!(s.shape, egui::Shape::Circle(_)))
                .count()
        };
        assert_eq!(circles(false), 0);
        assert_eq!(circles(true), 1);
    }

    #[test]
    fn the_reset_button_sets_the_default() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 200.0));
        let mut value = 7.0_f32;
        let mut button = egui::Pos2::ZERO;
        let mut changed = false;
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for frame in 0..4 {
            let events = match frame {
                2 => vec![egui::Event::PointerMoved(button), press(button, true)],
                3 => vec![press(button, false)],
                _ => Vec::new(),
            };
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let r = value_line(ui, "Intensity", (&mut value, &3.0), "3", |ui, v| {
                    ui.add(egui::Slider::new(v, 0.0..=20.0))
                });
                changed |= r.changed();
                // The reset button: the line's end, level with the slider.
                let end = ui.max_rect().right() - ui.spacing().interact_size.y / 2.0;
                button = egui::pos2(end, r.rect.center().y);
            });
            out.textures_delta.clear();
        }
        assert_eq!(value, 3.0);
        assert!(changed);
    }
}
