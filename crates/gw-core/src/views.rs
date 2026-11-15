//! Views of the splats from cameras of a plugin's choosing, as the renderer
//! hands them back (`gw_plugin_api::EditorContext::run_view_job`,
//! `gw_render::views`): what several crates share, so it's plain data here.

use glam::{Mat4, Vec3};

use crate::capture::depth::ViewDepth;

/// A camera to draw the splats from, `width` × `height` pixels, in the
/// renderer's conventions: `view` takes world space to the camera's
/// (right-handed, looking along −z, y up), `proj` the camera's to clip space
/// with Direct3D's 0..1 depth range (`glam::camera::rh::proj::directx`).
/// [`ViewOutput::Depth`] is in the units of `view`'s camera space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewCamera {
    pub view: Mat4,
    pub proj: Mat4,
    pub width: u32,
    pub height: u32,
}

impl ViewCamera {
    /// Nearest and furthest depth [`ViewCamera::look_to`] draws.
    pub const NEAR: f32 = 0.01;
    pub const FAR: f32 = 1.0e5;

    /// A perspective camera at `eye` looking along `dir` with `up` up,
    /// `fov_y` radians high, `width` × `height` pixels.
    pub fn look_to(eye: Vec3, dir: Vec3, up: Vec3, fov_y: f32, width: u32, height: u32) -> Self {
        let aspect = width as f32 / height.max(1) as f32;
        Self {
            view: glam::camera::rh::view::look_to_mat4(eye, dir, up),
            proj: glam::camera::rh::proj::directx::perspective(
                fov_y,
                aspect,
                Self::NEAR,
                Self::FAR,
            ),
            width,
            height,
        }
    }
}

/// What a view of the splats is drawn as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewOutput {
    /// Color, as [`ColorView`].
    Color,
    /// Depth along the camera's view direction, blended like a color, as
    /// [`ViewDepth`].
    Depth,
}

/// A view drawn in color: per pixel, the splats' linear color premultiplied
/// by their coverage, and the coverage (0 where no splat is seen), rows top
/// first.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorView {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[f32; 4]>,
}

impl ColorView {
    /// The pixel at `x`, `y` (`x` < `width`, `y` < `height`).
    pub fn pixel(&self, x: u32, y: u32) -> [f32; 4] {
        self.pixels[(y * self.width + x) as usize]
    }
}

/// A view of the splats, as [`ViewOutput`] asked for.
///
/// `#[non_exhaustive]`: the renderer may come to draw views in other ways,
/// so a `match` on it outside this crate needs a `_` arm. The methods cover
/// every kind.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ViewImage {
    Color(ColorView),
    Depth(ViewDepth),
}

impl ViewImage {
    /// Its width and height in pixels.
    pub fn size(&self) -> [u32; 2] {
        match self {
            Self::Color(c) => [c.width, c.height],
            Self::Depth(d) => [d.width, d.height],
        }
    }

    /// The color view, if it is one.
    pub fn into_color(self) -> Option<ColorView> {
        match self {
            Self::Color(c) => Some(c),
            Self::Depth(_) => None,
        }
    }

    /// The depth map, if it is one.
    pub fn into_depth(self) -> Option<ViewDepth> {
        match self {
            Self::Depth(d) => Some(d),
            Self::Color(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn look_to_puts_what_it_looks_at_in_the_middle() {
        let camera = ViewCamera::look_to(Vec3::ONE, Vec3::X, Vec3::Y, 1.0, 200, 100);
        let clip = camera.proj * camera.view * Vec3::new(5.0, 1.0, 1.0).extend(1.0);
        let ndc = clip.truncate() / clip.w;
        assert!(ndc.x.abs() < 1e-6 && ndc.y.abs() < 1e-6, "{ndc}");
        assert!((0.0..1.0).contains(&ndc.z));
        // Four units ahead, in the camera's units.
        let z = (camera.view * Vec3::new(5.0, 1.0, 1.0).extend(1.0)).z;
        assert!((z + 4.0).abs() < 1e-5);
    }
}
