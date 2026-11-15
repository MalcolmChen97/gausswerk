//! Capturing an environment map from the splats: what the captured scene
//! looks like from a point (say, where a modeled porch goes), to light
//! meshes there with. The app draws the six faces of a cube from there
//! (`EditorContext::run_view_job`); they're resampled into an
//! equirectangular [`HdrImage`] here, over a base environment (an HDRI or
//! the default sky) where the splats don't cover the view, usually the sky.

use gw_core::environment::HdrImage;
use gw_core::views::{ColorView, ViewCamera};
use gw_plugin_api::glam::{Mat3, Vec2, Vec3};
use gw_plugin_api::gw_core;

/// The cube's faces: the direction each looks in, and its up.
const FACES: [(Vec3, Vec3); 6] = [
    (Vec3::X, Vec3::Y),
    (Vec3::NEG_X, Vec3::Y),
    (Vec3::Y, Vec3::Z),
    (Vec3::NEG_Y, Vec3::NEG_Z),
    (Vec3::Z, Vec3::Y),
    (Vec3::NEG_Z, Vec3::Y),
];

/// The cameras of the cube's faces seen from `center` (world space),
/// `size` × `size` pixels each.
pub fn face_cameras(center: Vec3, size: u32) -> Vec<ViewCamera> {
    FACES
        .iter()
        .map(|&(dir, up)| {
            ViewCamera::look_to(center, dir, up, std::f32::consts::FRAC_PI_2, size, size)
        })
        .collect()
}

/// The faces drawn from [`face_cameras`] (in its order) as an
/// equirectangular image `width` × `width / 2` in environment directions:
/// `world_to_env` turns world directions into them (the scene's up axis to
/// +Y). Where the splats don't cover the view, `base` shows through, turned
/// by `base_world_to_env`.
pub fn panorama(
    faces: &[ColorView],
    name: impl Into<String>,
    width: u32,
    world_to_env: Mat3,
    base: &HdrImage,
    base_world_to_env: Mat3,
) -> HdrImage {
    assert_eq!(faces.len(), FACES.len(), "a view per face");
    let height = (width / 2).max(1);
    let views: Vec<Mat3> = FACES
        .iter()
        .map(|&(dir, up)| {
            Mat3::from_mat4(gw_plugin_api::glam::camera::rh::view::look_to_mat4(
                Vec3::ZERO,
                dir,
                up,
            ))
        })
        .collect();
    let env_to_world = world_to_env.transpose();
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        let theta = std::f32::consts::PI * (y as f32 + 0.5) / height as f32;
        for x in 0..width {
            let phi = std::f32::consts::TAU * ((x as f32 + 0.5) / width as f32 - 0.5);
            // The inverse of `equirect_uv` in `frame.wgsl`.
            let env = Vec3::new(
                theta.sin() * phi.sin(),
                theta.cos(),
                -theta.sin() * phi.cos(),
            );
            let world = env_to_world * env;
            let (color, alpha) = sample(faces, &views, world);
            let behind = base.sample(base_world_to_env * world);
            pixels.push((color + behind * (1.0 - alpha)).to_array());
        }
    }
    HdrImage::new(name, width, height, pixels)
}

/// The faces' linear color (premultiplied by coverage) and coverage
/// towards world direction `dir`.
fn sample(faces: &[ColorView], views: &[Mat3], dir: Vec3) -> (Vec3, f32) {
    // The face looking most nearly that way.
    let (face, p) = views
        .iter()
        .map(|v| *v * dir)
        .enumerate()
        .max_by(|(_, a), (_, b)| (-a.z).total_cmp(&-b.z))
        .expect("six faces");
    let face = &faces[face];
    let ndc = Vec2::new(p.x, p.y) / -p.z;
    let (w, h) = (face.width as f32, face.height as f32);
    let px = ((ndc.x * 0.5 + 0.5) * w - 0.5).clamp(0.0, w - 1.0);
    let py = ((0.5 - ndc.y * 0.5) * h - 0.5).clamp(0.0, h - 1.0);
    // Bilinear, between the four nearest texels.
    let (x0, y0) = (px.floor() as u32, py.floor() as u32);
    let (x1, y1) = ((x0 + 1).min(face.width - 1), (y0 + 1).min(face.height - 1));
    let (fx, fy) = (px.fract(), py.fract());
    let mut color = Vec3::ZERO;
    let mut alpha = 0.0;
    for (x, y, weight) in [
        (x0, y0, (1.0 - fx) * (1.0 - fy)),
        (x1, y0, fx * (1.0 - fy)),
        (x0, y1, (1.0 - fx) * fy),
        (x1, y1, fx * fy),
    ] {
        let [r, g, b, a] = face.pixel(x, y);
        color += Vec3::new(r, g, b) * weight;
        alpha += a * weight;
    }
    (color, alpha)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A face of `size` pixels all `pixel`.
    fn face(size: u32, pixel: [f32; 4]) -> ColorView {
        ColorView {
            width: size,
            height: size,
            pixels: vec![pixel; (size * size) as usize],
        }
    }

    #[test]
    fn each_face_shows_where_it_looks_over_the_base() {
        // Red where the +X face looks, half-covered green where +Y's does,
        // nothing elsewhere.
        let mut faces: Vec<ColorView> = (0..6).map(|_| face(8, [0.0; 4])).collect();
        faces[0] = face(8, [1.0, 0.0, 0.0, 1.0]);
        faces[2] = face(8, [0.0, 0.5, 0.0, 0.5]);
        let base = HdrImage::new("blue", 8, 4, vec![[0.0, 0.0, 1.0]; 32]);
        let image = panorama(&faces, "probe", 64, Mat3::IDENTITY, &base, Mat3::IDENTITY);
        assert_eq!([image.width, image.height], [64, 32]);
        assert!(image.sample(Vec3::X).abs_diff_eq(Vec3::X, 1e-4));
        assert!(image.sample(Vec3::NEG_X).abs_diff_eq(Vec3::Z, 1e-4));
        let up = image.sample(Vec3::Y);
        assert!(up.abs_diff_eq(Vec3::new(0.0, 0.5, 0.5), 1e-4), "{up}");
    }

    #[test]
    fn the_scene_up_axis_and_the_base_turn_apart() {
        // The scene's +Z is up: the +Z face (index 4) ends up at the
        // environment's +Y. The base is turned on its own.
        let mut faces: Vec<ColorView> = (0..6).map(|_| face(4, [0.0; 4])).collect();
        faces[4] = face(4, [1.0, 1.0, 1.0, 1.0]);
        let z_up = Mat3::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        assert!((z_up * Vec3::Z).abs_diff_eq(Vec3::Y, 1e-6));
        let half = HdrImage::new(
            "left red",
            4,
            2,
            [[1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0; 3], [0.0; 3]].repeat(2),
        );
        let image = panorama(&faces, "probe", 32, z_up, &half, Mat3::IDENTITY);
        assert!(image.sample(Vec3::Y).abs_diff_eq(Vec3::ONE, 1e-4));
        // World −Y (the environment's +Z here) sees the base as it would
        // without the scene's turn.
        let world = Vec3::NEG_Y;
        let expected = half.sample(world);
        assert!(image.sample(z_up * world).abs_diff_eq(expected, 0.05));
    }
}
