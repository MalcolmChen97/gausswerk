//! Decimate's refine: what it trains, against what, from where. Each
//! layer's kept splats ([`RefineLayer`]) are trained against views of the
//! layer's splats before merging, in the layer's own space, from all around
//! them and closer in (`gw_plugin_kit::views`), and from the cameras of the
//! capture the layer was trained from that still see them: cleaned up since,
//! a layer may have lost what many of its capture's cameras saw.

use gw_op_decimate::RefineLayer;
use gw_plugin_api::glam::{Mat4, Vec3};
use gw_plugin_api::gw_core::SplatCloud;
use gw_plugin_api::gw_core::capture::CaptureRef;
use gw_plugin_api::gw_core::capture::depth::view_render;
use gw_plugin_api::gw_core::views::ViewCamera;
use gw_plugin_api::{RefinePart, RefineRequest};
use gw_plugin_kit::views::{self, Surface};

/// How long to train, on views how large.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RefineSettings {
    /// Steps per layer, a fresh view each.
    pub steps: usize,
    /// The views' largest size in pixels across.
    pub view_size: u32,
}

/// What the job needs of a layer it refines, taken from the document.
#[derive(Clone, Debug)]
pub struct LayerInfo {
    pub layer: usize,
    /// The scene's up, in the layer's space.
    pub up: Vec3,
    /// The capture the layer was trained from, if one is attached.
    pub capture: Option<CaptureRef>,
}

/// The most views held out of a training (as `gw_render`'s trainer holds
/// out), which the views from all around and closer in leave room for.
const HELD_OUT: usize = 32;
/// The share of a layer's splats (of `SAMPLE`) a capture's camera must see
/// for the training to use it.
const SEEN: f32 = 0.01;
/// Splat centers a capture's cameras are checked against.
const SAMPLE: usize = 2_000;
/// The share of the splats' centers left out of the bounds on each side,
/// so a few floaters far out don't move the views out with them.
const OUTLYING: f32 = 0.01;

/// `layer`'s part of the refine.
pub fn part(layer: RefineLayer, info: Option<&LayerInfo>, settings: RefineSettings) -> RefinePart {
    let up = info.map_or(Vec3::Y, |i| i.up);
    let mut cameras = around_and_closer(&layer, up, settings);
    if let Some(capture) = info.and_then(|i| i.capture.as_ref()) {
        cameras.extend(capture_cameras(
            capture,
            &layer.originals,
            settings.view_size,
        ));
    }
    let request = RefineRequest {
        steps: settings.steps,
        ..RefineRequest::new(cameras)
    };
    RefinePart::new(layer.kept, layer.originals, request)
}

/// Views from all around the layer's splats and closer in, as many as the
/// steps want, half each (as Mesh to Splats has them), with pixels about
/// half a kept splat wide at the center.
fn around_and_closer(layer: &RefineLayer, up: Vec3, settings: RefineSettings) -> Vec<ViewCamera> {
    let centers: Vec<Vec3> = layer
        .originals
        .positions
        .iter()
        .map(|&p| p.into())
        .collect();
    let Some((lo, hi)) = bounds(&centers) else {
        return Vec::new();
    };
    let pixel = 0.5 * typical_size(&layer.kept).max(1e-6);
    let half = (settings.steps + HELD_OUT).div_ceil(2).max(4);
    let mut cameras = views::cameras_around(lo, hi, up, half, pixel, settings.view_size);
    if let Some(distance) = views::close_distance(&cameras, pixel)
        && let Some(surface) = Surface::of_points(&centers, distance)
    {
        let closer = views::cameras_closer(&surface, (lo, hi), &cameras, half, distance);
        cameras.extend(closer);
    }
    cameras
}

/// The box holding `points` but the `OUTLYING` share on each side of each
/// axis.
fn bounds(points: &[Vec3]) -> Option<(Vec3, Vec3)> {
    if points.is_empty() {
        return None;
    }
    let skip = (points.len() as f32 * OUTLYING) as usize;
    let mut axis = vec![0.0f32; points.len()];
    let mut lo = Vec3::ZERO;
    let mut hi = Vec3::ZERO;
    for k in 0..3 {
        for (a, p) in axis.iter_mut().zip(points) {
            *a = p[k];
        }
        axis.sort_unstable_by(f32::total_cmp);
        lo[k] = axis[skip];
        hi[k] = axis[points.len() - 1 - skip];
    }
    Some((lo, hi))
}

/// A splat's size across, typically: the median over `cloud` of twice the
/// geometric mean of each one's two largest scales (a flat splat's disc).
fn typical_size(cloud: &SplatCloud) -> f32 {
    let mut sizes: Vec<f32> = cloud
        .scales
        .iter()
        .map(|s| {
            let mut s = Vec3::from(*s).exp().to_array();
            s.sort_unstable_by(f32::total_cmp);
            2.0 * (s[1] * s[2]).sqrt()
        })
        .collect();
    if sizes.is_empty() {
        return 0.0;
    }
    let mid = sizes.len() / 2;
    *sizes.select_nth_unstable_by(mid, f32::total_cmp).1
}

/// The cameras of `capture` (in its layer's space, as `splats` are) that
/// see at least the `SEEN` share of `splats`' centers, drawn at their
/// photo's size up to `max_size`.
fn capture_cameras(capture: &CaptureRef, splats: &SplatCloud, max_size: u32) -> Vec<ViewCamera> {
    let step = splats.len().div_ceil(SAMPLE).max(1);
    let sample: Vec<Vec3> = splats
        .positions
        .iter()
        .step_by(step)
        .map(|&p| p.into())
        .collect();
    capture
        .views
        .iter()
        .map(|view| {
            let lens = capture.lens(view);
            let size = lens.width.max(lens.height).min(max_size);
            view_render(capture, view, size)
                .camera
                .view_camera(Mat4::IDENTITY)
        })
        .filter(|camera| seen(camera, &sample) >= SEEN)
        .collect()
}

/// The share of `points` in `camera`'s view, in front of it.
fn seen(camera: &ViewCamera, points: &[Vec3]) -> f32 {
    if points.is_empty() {
        return 0.0;
    }
    let clip_from_world = camera.proj * camera.view;
    let inside = points
        .iter()
        .filter(|&&p| {
            let clip = clip_from_world * p.extend(1.0);
            clip.w > 0.0 && clip.x.abs() <= clip.w && clip.y.abs() <= clip.w
        })
        .count();
    inside as f32 / points.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_leave_out_a_few_floaters() {
        let mut points: Vec<Vec3> = (0..1000).map(|k| Vec3::splat((k % 10) as f32)).collect();
        points.extend([Vec3::splat(1000.0), Vec3::splat(-1000.0)]);
        let (lo, hi) = bounds(&points).expect("points");
        assert_eq!((lo, hi), (Vec3::ZERO, Vec3::splat(9.0)));
    }

    #[test]
    fn only_cameras_that_see_the_splats_are_kept() {
        let ahead =
            ViewCamera::look_to(Vec3::new(0.0, 0.0, 5.0), Vec3::NEG_Z, Vec3::Y, 0.7, 64, 64);
        let away = ViewCamera::look_to(Vec3::new(0.0, 0.0, 5.0), Vec3::Z, Vec3::Y, 0.7, 64, 64);
        let points: Vec<Vec3> = (0..100)
            .map(|k| Vec3::new(k as f32 * 0.01, 0.0, 0.0))
            .collect();
        assert_eq!(seen(&ahead, &points), 1.0);
        assert_eq!(seen(&away, &points), 0.0);
    }
}
