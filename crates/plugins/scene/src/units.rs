//! The Scene's Units section: how many scene units make a meter, which
//! lengths are given in (Measure, Align) and walking sizes the player by.
//! Scans come in arbitrary units; Measure's Set length sets them from one
//! measurement, this section by hand.

use gw_core::Edit;
use gw_plugin_api::{
    AppliesTo, EditorContext, Panel, PanelAbout, PanelKind, Section, SectionGroup, SectionRow,
    egui, gw_core, icons,
};
use gw_plugin_kit::widgets::value_line;

/// The range offered, as walking's.
const RANGE: std::ops::RangeInclusive<f32> = 1e-3..=1e3;

/// The Units section.
#[derive(Default)]
pub(crate) struct UnitsSection {
    /// The value being dragged, committed as one edit once it's let go.
    dragging: Option<f32>,
}

impl UnitsSection {
    fn set(ctx: &mut EditorContext<'_>, per_meter: Option<f32>) {
        if ctx.document().units_per_meter() != per_meter {
            ctx.edit("Set Units", Edit::SetUnits { per_meter });
        }
    }
}

impl Panel for UnitsSection {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Section(Section {
                applies_to: AppliesTo::SCENE,
                ..Section::new(SectionGroup::Placement)
            }),
            icon: icons::RULER,
            description: "How many scene units make a meter: the scene's real-world size.",
            keywords: &["scale", "meters", "size", "units per meter", "real world"],
            order: 0,
            ..PanelAbout::new("units", "Units")
        }
    }

    fn row(&self, ctx: &EditorContext<'_>) -> SectionRow {
        let units = ctx.document().units_per_meter();
        SectionRow {
            // A unit's length, or that it isn't known.
            summary: Some(match units {
                Some(units) => format!(
                    "1 unit = {}",
                    gw_plugin_kit::widgets::format_length(1.0, Some(units))
                ),
                None => "Not set".to_owned(),
            }),
            edited: units.is_some(),
            resettable: true,
        }
    }

    fn reset(&mut self, ctx: &mut EditorContext<'_>) {
        ctx.edit("Reset Units", Edit::SetUnits { per_meter: None });
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let set = ctx.document().units_per_meter();
        if set.is_none() {
            ui.label(
                egui::RichText::new(
                    "Not set: lengths are in scene units, and walking guesses the scale from \
                     the scene's size. Set it here, or from one measurement with Measure's \
                     Set length.",
                )
                .small()
                .weak(),
            );
        }
        let mut value = set;
        let dragging = &mut self.dragging;
        let why_not = ctx.why_no_edit();
        let line = ui.add_enabled_ui(why_not.is_none(), |ui| {
            value_line(
                ui,
                "Units per meter",
                (&mut value, &None),
                "not set",
                |ui, v| {
                    // Unset, the slider shows 1 (as many units as meters).
                    let mut per_meter = dragging.or(*v).unwrap_or(1.0);
                    let slider = egui::Slider::new(&mut per_meter, RANGE).logarithmic(true);
                    let response = ui.add(slider).on_hover_text(
                        "How many scene units make one meter. A larger value means the scene is \
                     smaller in meters, so a walking player is bigger in it. Saved with the \
                     project; the wheel changes it while walking.",
                    );
                    if response.dragged() {
                        *dragging = Some(per_meter);
                    } else if response.drag_stopped() || response.changed() {
                        *dragging = None;
                        *v = Some(per_meter);
                    }
                    response
                },
            );
        });
        if let Some(why) = &why_not {
            line.response.on_disabled_hover_text(why);
        }
        if value != set {
            Self::set(ctx, value);
        }
    }
}
