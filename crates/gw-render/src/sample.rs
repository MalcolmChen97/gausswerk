//! The color of what's seen in a circle of a view, whatever it is: splats and
//! meshes of any layer, textures and all. The scene is drawn as a shown view is
//! ([`crate::views`]), and the pixels under the circle are read back and
//! averaged.
//!
//! All of the view is drawn, into the viewport's own target, rather than a
//! small view around the circle: `project_splat` leaves out the splats whose
//! centers are well outside a view, though big ones reach into it. At the
//! viewport's size, no image is made anew either.

use glam::{Vec2, Vec3};
use gw_core::views::ViewCamera;
use gw_gpu::readback::{Readback, padded_row};

use crate::target::ViewportTarget;
use crate::views::ShownScene;

/// The bytes of a texel of [`ViewportTarget::FORMAT`].
const TEXEL: u32 = 8;

/// Pixels covered less than this show nothing: under half a step of an 8-bit
/// screen.
const LEAST_COVERAGE: f32 = 0.5 / 255.0;

/// A circle's color, being read back.
pub struct ColorSample {
    readback: Readback,
    area: Area,
}

/// The pixels around a circle.
struct Area {
    min: [u32; 2],
    size: [u32; 2],
    center: Vec2,
    radius: f32,
}

impl Area {
    /// The pixels of a view of `view` pixels around the circle; `None` if it's
    /// outside, or isn't finite.
    fn new(center: Vec2, radius: f32, view: [u32; 2]) -> Option<Self> {
        if !(center.is_finite() && radius.is_finite()) {
            return None;
        }
        // At least the pixel under the center.
        let radius = radius.max(0.75);
        let view = Vec2::new(view[0] as f32, view[1] as f32);
        let min = (center - radius).floor().max(Vec2::ZERO);
        let max = (center + radius).ceil().min(view);
        if min.cmpge(max).any() {
            return None;
        }
        let size = max - min;
        Some(Self {
            min: [min.x as u32, min.y as u32],
            size: [size.x as u32, size.y as u32],
            center,
            radius,
        })
    }

    /// The average color of the circle's pixels, by how much is seen in each:
    /// `bytes` are the area's texels, as the target has them.
    fn average(&self, bytes: &[u8]) -> Option<Vec3> {
        let row = padded_row(self.size[0], TEXEL) as usize;
        let (mut sum, mut weight) = (Vec3::ZERO, 0.0);
        for y in 0..self.size[1] {
            for x in 0..self.size[0] {
                let middle = Vec2::new((self.min[0] + x) as f32, (self.min[1] + y) as f32) + 0.5;
                if middle.distance(self.center) > self.radius {
                    continue;
                }
                let at = y as usize * row + (x * TEXEL) as usize;
                let half = |k: usize| {
                    half::f16::from_le_bytes([bytes[at + 2 * k], bytes[at + 2 * k + 1]]).to_f32()
                };
                let coverage = half(3).clamp(0.0, 1.0);
                if coverage < LEAST_COVERAGE {
                    continue;
                }
                // Premultiplied, and clamped as the window shows it.
                let color = Vec3::new(half(0), half(1), half(2));
                sum += color.clamp(Vec3::ZERO, Vec3::splat(coverage));
                weight += coverage;
            }
        }
        (weight > 0.0).then(|| sum / weight)
    }
}

impl ColorSample {
    /// Draws `scene` seen from `camera` into `target` and starts reading back
    /// the circle around pixel `center` (from the top left) of `radius`
    /// pixels; `None` if it's outside the view. With
    /// [`crate::Lighting::unlit`], splats are left without contact shadows
    /// too.
    ///
    /// The shadows and sky light are those worked out last, by the viewport:
    /// what `scene` says of them mustn't make them anew, as they take many
    /// frames.
    pub fn start(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mut scene: ShownScene<'_>,
        camera: ViewCamera,
        target: &mut ViewportTarget,
        center: Vec2,
        radius: f32,
    ) -> Option<Self> {
        let area = Area::new(center, radius, [camera.width, camera.height])?;
        let bytes = u64::from(padded_row(area.size[0], TEXEL)) * u64::from(area.size[1]);
        let mut readback = Readback::new(device, "color sample", bytes);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("color sample"),
        });
        let unlit = scene.scene_frame.lighting.unlit;
        let strength = (scene.splats.as_deref_mut())
            .filter(|_| unlit)
            .map(|splats| std::mem::replace(&mut splats.contact_strength, 0.0));
        scene.draw(device, queue, &mut encoder, camera, target);
        if let (Some(splats), Some(strength)) = (scene.splats, strength) {
            splats.contact_strength = strength;
        }
        let texture = target.texture().expect("drawn into above");
        readback.copy_texture_area(&mut encoder, texture, area.min, area.size, TEXEL);
        queue.submit([encoder.finish()]);
        readback.start();
        Some(Self { readback, area })
    }

    /// The average color (sRGB, 0–1), once it's read back: `Some(None)` if
    /// nothing is seen in the circle.
    pub fn poll(&mut self, device: &wgpu::Device) -> Option<Option<Vec3>> {
        match self.readback.poll(device) {
            Some(bytes) => Some(self.area.average(&bytes)),
            // It failed, which the log says.
            None if !self.readback.busy() => Some(None),
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `area`'s texels, each what `color` gives for its pixel.
    fn texels(area: &Area, color: impl Fn(u32, u32) -> [f32; 4]) -> Vec<u8> {
        let row = padded_row(area.size[0], TEXEL) as usize;
        let mut bytes = vec![0; row * area.size[1] as usize];
        for y in 0..area.size[1] {
            for x in 0..area.size[0] {
                let at = y as usize * row + (x * TEXEL) as usize;
                let texel = color(area.min[0] + x, area.min[1] + y);
                for (k, v) in texel.into_iter().enumerate() {
                    let v = half::f16::from_f32(v).to_le_bytes();
                    bytes[at + 2 * k..at + 2 * k + 2].copy_from_slice(&v);
                }
            }
        }
        bytes
    }

    #[test]
    fn colors_count_by_how_much_is_seen_of_them() {
        let area = Area::new(Vec2::new(10.0, 10.0), 4.0, [100, 100]).unwrap();
        // Red on the left; on the right, green covering a quarter.
        let bytes = texels(&area, |x, _| match x < 10 {
            true => [1.0, 0.0, 0.0, 1.0],
            false => [0.0, 0.25, 0.0, 0.25],
        });
        let color = area.average(&bytes).unwrap();
        assert!(color.distance(Vec3::new(0.8, 0.2, 0.0)) < 1e-4, "{color}");
        // Brighter than a screen shows.
        let bytes = texels(&area, |_, _| [3.0, 0.5, -1.0, 1.0]);
        assert_eq!(area.average(&bytes), Some(Vec3::new(1.0, 0.5, 0.0)));
        let bytes = texels(&area, |_, _| [0.0; 4]);
        assert_eq!(area.average(&bytes), None);
    }

    #[test]
    fn a_circle_has_pixels_where_it_is_in_the_view() {
        let view = [100, 50];
        // Its corners' pixels are left out.
        let area = Area::new(Vec2::new(10.0, 10.0), 4.0, view).unwrap();
        assert_eq!((area.min, area.size), ([6, 6], [8, 8]));
        let bytes = texels(&area, |x, y| match (x, y) {
            (6 | 13, 6 | 13) => [1.0; 4],
            _ => [0.0, 0.0, 0.0, 1.0],
        });
        assert_eq!(area.average(&bytes), Some(Vec3::ZERO));
        // Cut off by the view's edge, and past it.
        let area = Area::new(Vec2::new(99.0, 49.0), 4.0, view).unwrap();
        assert_eq!((area.min, area.size), ([95, 45], [5, 5]));
        assert!(Area::new(Vec2::new(110.0, 10.0), 4.0, view).is_none());
        assert!(Area::new(Vec2::NAN, 4.0, view).is_none());
        // However small, it has a pixel.
        for center in [Vec2::new(10.0, 10.0), Vec2::new(10.5, 10.5)] {
            let area = Area::new(center, 0.0, view).unwrap();
            assert!(area.average(&texels(&area, |_, _| [1.0; 4])).is_some());
        }
    }
}
