//! A tool's strokes: the selection step the app makes of one, and its hits
//! as the plugin gets them.

use std::sync::Arc;

use gw_plugin_api::gw_core::paint::PaintPreview;
use gw_plugin_api::gw_core::{DepthLimit, SelectionShape};
use gw_plugin_api::{SelectionSettings, SelectionStep, StrokeUse};

use super::StrokeRequest;
use crate::bindings::gausswerk::plugin::tool_control::ScreenShape;
use crate::bindings::gausswerk::plugin::types::FaceBits;
use crate::viewport::MAX_POINTS;

/// What a stroke for the tool hit, as the plugin knows it.
pub(crate) struct Hits {
    /// Indices, in order.
    pub splats: Vec<u32>,
    pub faces: Vec<FaceBits>,
}

/// The splats set in `hits` (bit `i % 32` of word `i / 32`), below `n`.
pub(super) fn indices(hits: &[u32], n: usize) -> Vec<u32> {
    let mut indices = Vec::new();
    for (w, &word) in hits.iter().enumerate() {
        let mut bits = word;
        while bits != 0 {
            let i = w * 32 + bits.trailing_zeros() as usize;
            if i < n {
                indices.push(i as u32);
            }
            // Clears the lowest bit set.
            bits &= bits - 1;
        }
    }
    indices
}

/// The selection step `stroke` asks for, with the "whole Gaussian" and depth
/// limit of `settings` (the shared ones, as they hold for the tool), and its hits shown painted as
/// `preview` says (a tool's stroke's; the app takes it from the step that
/// begins one).
pub(super) fn step(
    stroke: StrokeRequest,
    settings: &SelectionSettings,
    preview: Option<PaintPreview>,
) -> SelectionStep {
    let px = |(x, y): (f32, f32)| [x, y];
    let shape = match stroke.shape {
        ScreenShape::Rect((a, b)) => SelectionShape::Rect {
            min: [a.0.min(b.0), a.1.min(b.1)],
            max: [a.0.max(b.0), a.1.max(b.1)],
        },
        ScreenShape::Lasso(points) => {
            SelectionShape::Lasso(points.into_iter().map(px).collect::<Arc<[_]>>())
        }
        ScreenShape::Capsule((a, b, radius)) => SelectionShape::Capsule {
            a: px(a),
            b: px(b),
            radius,
        },
        ScreenShape::Click(at) => SelectionShape::Click {
            at: px(at),
            behind: stroke.behind,
        },
    };
    let purpose = match stroke.rules.for_tool {
        false => StrokeUse::Select,
        true => StrokeUse::Tool {
            preview,
            faces: stroke.rules.with_faces,
        },
    };
    SelectionStep {
        mode: stroke.mode,
        whole_gaussian: settings.whole_gaussian,
        depth: match settings.depth {
            DepthLimit::Off if stroke.rules.on_surface => DepthLimit::SURFACE,
            depth => depth,
        },
        begin: stroke.begin,
        finish: stroke.finish,
        purpose,
        ..SelectionStep::new(shape)
    }
}

/// Whether `shape` can be used: its numbers finite, a lasso not too long.
pub(super) fn check_shape(shape: &ScreenShape) -> Result<(), String> {
    let finite = |values: &[f32]| values.iter().all(|v| v.is_finite());
    let pixel = |(x, y): (f32, f32)| finite(&[x, y]);
    let ok = match shape {
        ScreenShape::Rect((a, b)) => pixel(*a) && pixel(*b),
        ScreenShape::Lasso(points) => {
            if points.len() > MAX_POINTS {
                return Err(format!("a lasso of more than {MAX_POINTS} points"));
            }
            points.iter().all(|p| pixel(*p))
        }
        ScreenShape::Capsule((a, b, r)) => pixel(*a) && pixel(*b) && *r >= 0.0 && r.is_finite(),
        ScreenShape::Click(at) => pixel(*at),
    };
    match ok {
        true => Ok(()),
        false => Err("a stroke with a position that isn't a number".into()),
    }
}

#[cfg(test)]
mod tests {
    use gw_plugin_api::gw_core::SelectionMode;

    use super::*;
    use crate::tool::StrokeRules;

    /// A click for the tool, on the surface if `on_surface`.
    fn click(on_surface: bool) -> StrokeRequest {
        StrokeRequest {
            shape: ScreenShape::Click((3.0, 4.0)),
            mode: SelectionMode::Set,
            begin: true,
            finish: true,
            rules: StrokeRules {
                for_tool: true,
                on_surface,
                ..StrokeRules::default()
            },
            behind: 2,
        }
    }

    #[test]
    fn a_stroke_keeps_to_the_surface_unless_the_user_limits_it_otherwise() {
        let range = DepthLimit::Range {
            near: 1.0,
            far: 2.0,
        };
        let cases = [
            (DepthLimit::Off, false, DepthLimit::Off),
            (DepthLimit::Off, true, DepthLimit::SURFACE),
            (range, false, range),
            (range, true, range),
        ];
        for (depth, on_surface, reaches) in cases {
            let settings = SelectionSettings {
                depth,
                ..SelectionSettings::default()
            };
            let step = step(click(on_surface), &settings, None);
            assert_eq!(
                step.depth, reaches,
                "{depth:?}, on the surface: {on_surface}"
            );
        }
    }

    #[test]
    fn a_click_takes_the_splat_as_far_behind_as_asked() {
        let step = step(click(false), &SelectionSettings::default(), None);
        let at = [3.0, 4.0];
        assert_eq!(step.shape, SelectionShape::Click { at, behind: 2 });
    }

    #[test]
    fn hits_become_indices_below_the_end() {
        // Splats 0, 31, 32 and 70; 70 is past the end of 64 splats.
        let hits = [1 | 1 << 31, 1, 1 << 6];
        assert_eq!(indices(&hits, 64), [0, 31, 32]);
        assert_eq!(indices(&hits, 71), [0, 31, 32, 70]);
    }
}
