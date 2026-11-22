//! Where the training views look from: all around what's baked.

use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::views::ViewCamera;

/// Each view's field of view, top to bottom (40°).
const FOV: f32 = 0.698;
/// The lowest view, below the horizon: things are mostly seen from above
/// and from the side, so views from underneath would spend the training on
/// what's rarely seen (and, on the ground, what's never seen).
const LOWEST: f32 = -30.0;
/// The views' smallest size, in pixels across.
const MIN_SIZE: u32 = 64;

/// `count` square cameras around the box `lo`..`hi`, each seeing all of it,
/// spread evenly over the directions from 30° below the horizon (`up`
/// being up) to straight above. Each is as many pixels across as makes a
/// pixel `pixel` wide at the box's center, up to `max_size`.
pub fn cameras_around(
    lo: Vec3,
    hi: Vec3,
    up: Vec3,
    count: usize,
    pixel: f32,
    max_size: u32,
) -> Vec<ViewCamera> {
    let center = (lo + hi) * 0.5;
    let radius = ((hi - lo).length() * 0.5).max(1e-6);
    let distance = radius / (FOV * 0.5).sin();
    let across = 2.0 * distance * (FOV * 0.5).tan();
    let size = ((across / pixel.max(1e-9)).ceil() as u32).clamp(MIN_SIZE, max_size.max(MIN_SIZE));
    let up = up.normalize_or(Vec3::Y);
    let (a, b) = up.any_orthonormal_pair();
    let lowest = LOWEST.to_radians().sin();
    (0..count)
        .map(|i| {
            // A Fibonacci spiral over the band of heights: even spacing.
            let h = 1.0 + (lowest - 1.0) * (i as f32 + 0.5) / count as f32;
            let ring = (1.0 - h * h).max(0.0).sqrt();
            let phi = i as f32 * 2.399_963;
            let dir = up * h + (a * phi.cos() + b * phi.sin()) * ring;
            let camera_up = if dir.dot(up).abs() > 0.999 { a } else { up };
            ViewCamera::look_to(center + dir * distance, -dir, camera_up, FOV, size, size)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_camera_sees_the_whole_box() {
        let (lo, hi) = (Vec3::new(-1.0, 0.0, -2.0), Vec3::new(3.0, 1.0, 0.5));
        let cameras = cameras_around(lo, hi, Vec3::Y, 20, 0.01, 512);
        assert_eq!(cameras.len(), 20);
        for camera in &cameras {
            assert_eq!([camera.width, camera.height], [512, 512]);
            for corner in 0..8 {
                let pick = |bit: usize, l: f32, h: f32| if corner & bit == 0 { l } else { h };
                let p = Vec3::new(
                    pick(1, lo.x, hi.x),
                    pick(2, lo.y, hi.y),
                    pick(4, lo.z, hi.z),
                );
                let clip = camera.proj * camera.view * p.extend(1.0);
                let ndc = clip.truncate() / clip.w;
                assert!(ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0, "{ndc}");
            }
        }
    }
}
