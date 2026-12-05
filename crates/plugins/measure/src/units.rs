//! The Scene's Units section: how many scene units make a meter, which
//! lengths are given in (Measure, Align) and walking sizes the player by.
//! Scans come in arbitrary units; Set length (Measure) sets them from one
//! measurement, this section by hand.

use gw_core::Edit;
use gw_plugin_api::egui;
use gw_plugin_api::{
    AppliesTo, EditorContext, Panel, PanelCategory, Section, SectionGroup, gw_core, icons,
};

/// The range offered, as walking's.
const RANGE: std::ops::RangeInclusive<f32> = 1e-3..=1e3;

/// The Units section.
#[derive(Default)]
pub struct UnitsSection {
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
    fn title(&self) -> &str {
        "Units"
    }

    fn icon(&self) -> &str {
        icons::RULER
    }

    fn hint(&self) -> Option<&str> {
        Some("How many scene units make a meter: the scene's real-world size")
    }

    fn keywords(&self) -> &[&str] {
        &["scale", "meters", "size", "units per meter", "real world"]
    }

    fn category(&self) -> PanelCategory {
        PanelCategory::Setup
    }

    fn in_properties(&self) -> bool {
        true
    }

    fn section(&self) -> Section {
        Section {
            applies_to: AppliesTo::SCENE,
            ..Section::new(SectionGroup::Placement)
        }
    }

    /// A unit's length, or that it isn't known.
    fn summary(&self, ctx: &EditorContext<'_>) -> Option<String> {
        Some(match ctx.document().units_per_meter() {
            Some(units) => format!(
                "1 unit = {}",
                gw_plugin_kit::widgets::format_length(1.0, Some(units))
            ),
            None => "Not set".to_owned(),
        })
    }

    fn edited(&self, ctx: &EditorContext<'_>) -> bool {
        ctx.document().units_per_meter().is_some()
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
        let mut value = self.dragging.or(set).unwrap_or(1.0);
        let why_not = ctx.why_no_edit();
        let slider = egui::Slider::new(&mut value, RANGE)
            .logarithmic(true)
            .text("Units per meter");
        let response = ui.add_enabled(why_not.is_none(), slider).on_hover_text(
            "How many scene units make one meter. A larger value means the scene is \
                 smaller in meters, so a walking player is bigger in it. Saved with the \
                 project; the wheel changes it while walking.",
        );
        if response.dragged() {
            self.dragging = Some(value);
        } else if response.drag_stopped() || response.changed() {
            self.dragging = None;
            Self::set(ctx, Some(value));
        }
        if set.is_some()
            && ui
                .add_enabled(why_not.is_none(), egui::Button::new("Clear"))
                .on_hover_text("Back to scene units, with the scale guessed for walking")
                .clicked()
        {
            Self::set(ctx, None);
        }
    }
}
