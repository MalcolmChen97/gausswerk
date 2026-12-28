//! The Paint tool's settings as they're kept from one run to the next.

use glam::Vec3;
use gw_core::paint::PaintMode;
use gw_plugin_api::serde::{Deserialize, Serialize};
use gw_plugin_api::{glam, gw_core};

use super::{Effect, PaintTool};

/// What the tool remembers between sessions: its options, not strokes.
/// `default` lets settings saved by older versions (with fewer fields) load.
/// (The serde derives come through the plugin API, so `crate` tells them
/// where serde is.)
#[derive(Serialize, Deserialize)]
#[serde(crate = "gw_plugin_api::serde", default)]
pub(super) struct Settings {
    radius: f32,
    hardness: f32,
    only_selected: bool,
    recolor: bool,
    color: [f32; 3],
    tint: bool,
    strength: f32,
    flatten: f32,
    set_opacity: bool,
    opacity: f32,
    blend: bool,
    stamp: bool,
    aligned: bool,
    pick_lit: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self::from(&PaintTool::default())
    }
}

impl From<&PaintTool> for Settings {
    fn from(tool: &PaintTool) -> Self {
        let p = &tool.paint;
        Self {
            radius: tool.radius,
            hardness: tool.hardness,
            only_selected: tool.only_selected,
            recolor: p.recolor,
            color: p.color.to_array(),
            tint: p.mode == PaintMode::Tint,
            strength: p.strength,
            flatten: p.flatten,
            set_opacity: p.set_opacity,
            opacity: p.opacity,
            blend: tool.effect == Effect::Blend,
            stamp: tool.effect == Effect::Stamp,
            aligned: tool.aligned,
            pick_lit: tool.pick_lit,
        }
    }
}

impl Settings {
    /// Gives the tool these settings, clamped to what its widgets allow.
    pub(super) fn apply(&self, tool: &mut PaintTool) {
        let unit = |v: f32, default: f32| {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                default
            }
        };
        let defaults = PaintTool::default();
        if self.radius.is_finite() && self.radius > 0.0 {
            tool.radius = self.radius;
        }
        tool.hardness = unit(self.hardness, defaults.hardness);
        tool.only_selected = self.only_selected;
        let p = &mut tool.paint;
        // Neither would leave a brush that does nothing.
        p.recolor = self.recolor || !self.set_opacity;
        p.color = Vec3::from_array(self.color.map(|c| unit(c, 0.5)));
        p.mode = if self.tint {
            PaintMode::Tint
        } else {
            PaintMode::Paint
        };
        p.strength = unit(self.strength, defaults.paint.strength);
        p.flatten = unit(self.flatten, defaults.paint.flatten);
        p.set_opacity = self.set_opacity;
        p.opacity = unit(self.opacity, defaults.paint.opacity);
        tool.effect = match (self.blend, self.stamp) {
            (_, true) => Effect::Stamp,
            (true, _) => Effect::Blend,
            _ => Effect::Paint,
        };
        tool.aligned = self.aligned;
        tool.pick_lit = self.pick_lit;
    }
}
