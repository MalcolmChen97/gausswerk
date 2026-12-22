//! The Scene's Up Axis section: which world axis points up. Scans come with
//! any of them, and nothing in most files says which, so the user does: the
//! camera then stands upright by it, and Level, heights and files written
//! Y-up go by it. The scene itself doesn't move (Level turns that).

use gw_core::{Edit, UpAxis};
use gw_plugin_api::{
    AppliesTo, EditorContext, Panel, PanelAbout, PanelKind, Section, SectionGroup, SectionRow,
    egui, gw_core, icons,
};
use gw_plugin_kit::widgets::choice;

/// The Up Axis section.
pub(crate) struct UpAxisSection;

/// Which scenes have `axis` up, for its tooltip.
fn usual_for(axis: UpAxis) -> &'static str {
    match axis {
        UpAxis::PosY => "Usual for glTF and most mesh files.",
        UpAxis::NegY => "Usual for splats trained from COLMAP cameras.",
        UpAxis::PosZ => "Usual for photogrammetry, CAD and Blender.",
        UpAxis::NegZ => "For a scene that's upside down with +Z up.",
    }
}

impl Panel for UpAxisSection {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Section(Section {
                applies_to: AppliesTo::SCENE,
                ..Section::new(SectionGroup::Placement)
            }),
            icon: icons::ARROW_LINE_UP,
            description: "Which way is up in the scene, if it opens on its side or upside down.",
            keywords: &[
                "upside down",
                "sideways",
                "y-up",
                "z-up",
                "vertical",
                "orientation",
            ],
            order: 1,
            ..PanelAbout::new("up-axis", "Up Axis")
        }
    }

    /// Never marked as edited: any axis is as good a start as another, and a
    /// new scene starts with the last one's.
    fn row(&self, ctx: &EditorContext<'_>) -> SectionRow {
        SectionRow {
            summary: Some(ctx.document().up_axis().label().to_owned()),
            ..SectionRow::default()
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let set = ctx.document().up_axis();
        let mut up = set;
        let why_not = ctx.why_no_edit();
        let row = ui.add_enabled_ui(why_not.is_none(), |ui| {
            choice(ui, |ui| {
                for axis in UpAxis::ALL {
                    ui.selectable_value(&mut up, axis, axis.label())
                        .on_hover_text(usual_for(axis));
                }
            });
        });
        if let Some(why) = &why_not {
            row.response.on_disabled_hover_text(why);
        }
        if up != set {
            ctx.edit("Set Up Axis", Edit::SetUpAxis { up });
        }
    }
}
