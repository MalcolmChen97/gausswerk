//! Where a picture's frame sits in the viewport, and the camera that draws
//! it: the largest rectangle of the picture's shape the viewport holds,
//! centred, so the picture shows what the frame drawn over the viewport
//! holds, whatever its shape.

use gw_plugin_api::glam::{Mat4, Vec3};
use gw_plugin_api::{ViewCamera, ViewInfo};

/// The frame's half width and half height in the viewport's normalized
/// device coordinates (each 0–1, 1 reaching its edge), for a `viewport`
/// and a `picture` of these sizes (in any units, the same for both sides).
pub fn frame_in_viewport(viewport: [f32; 2], picture: [u32; 2]) -> [f32; 2] {
    let viewport_aspect = viewport[0] / viewport[1].max(1e-6);
    let picture_aspect = picture[0] as f32 / picture[1].max(1) as f32;
    if picture_aspect >= viewport_aspect {
        [1.0, viewport_aspect / picture_aspect]
    } else {
        [picture_aspect / viewport_aspect, 1.0]
    }
}

/// The camera drawing a picture `size` pixels big of what the frame
/// holds, from the viewport's camera `view` and size `viewport`. Its
/// projection is the viewport's with the frame stretched to fill clip
/// space, which holds for perspective and orthographic views alike.
pub fn picture_camera(view: ViewInfo, viewport: [f32; 2], size: [u32; 2]) -> ViewCamera {
    let [x, y] = frame_in_viewport(viewport, size);
    let stretch = Mat4::from_scale(Vec3::new(1.0 / x, 1.0 / y, 1.0));
    ViewCamera {
        view: view.view,
        proj: stretch * view.proj,
        width: size[0],
        height: size[1],
    }
}

#[cfg(test)]
mod tests {
    use gw_plugin_api::glam::Vec4Swizzles as _;

    use super::*;

    fn ndc(proj: Mat4, view: Mat4, p: Vec3) -> Vec3 {
        let clip = proj * view * p.extend(1.0);
        clip.xyz() / clip.w
    }

    #[test]
    fn the_frame_is_the_largest_of_its_shape_the_viewport_holds() {
        assert_eq!(frame_in_viewport([1600.0, 900.0], [1920, 1080]), [1.0, 1.0]);
        // Wider than the viewport: as wide, less high.
        assert_eq!(
            frame_in_viewport([1000.0, 1000.0], [2000, 1000]),
            [1.0, 0.5]
        );
        // Narrower: as high, less wide.
        assert_eq!(
            frame_in_viewport([2000.0, 1000.0], [1000, 1000]),
            [0.5, 1.0]
        );
    }

    /// What lies at the frame's edge in the viewport lies at the picture's,
    /// in perspective and orthographic views.
    #[test]
    fn the_picture_shows_what_the_frame_holds() {
        let view = gw_plugin_api::glam::camera::rh::view::look_to_mat4(
            Vec3::new(0.0, 0.0, 5.0),
            Vec3::NEG_Z,
            Vec3::Y,
        );
        let projections = [
            gw_plugin_api::glam::camera::rh::proj::directx::perspective(1.0, 2.0, 0.1, 100.0),
            gw_plugin_api::glam::camera::rh::proj::directx::orthographic(
                -4.0, 4.0, -2.0, 2.0, 0.1, 100.0,
            ),
        ];
        for proj in projections {
            let info = ViewInfo { view, proj };
            // A square picture of a 2:1 viewport: its frame is half as wide.
            let camera = picture_camera(info, [2000.0, 1000.0], [512, 512]);
            assert_eq!([camera.width, camera.height], [512, 512]);
            let inverse = (proj * view).inverse();
            let corner = inverse.project_point3(Vec3::new(0.5, 1.0, 0.5));
            let seen = ndc(camera.proj, camera.view, corner);
            assert!(
                (seen.x - 1.0).abs() < 1e-4 && (seen.y - 1.0).abs() < 1e-4,
                "{seen}"
            );
        }
    }
}
