//! Relighting splats (`docs/design/relighting.md`): each relit splat's
//! diffuse color is scaled by the light the scene's environment and sun give
//! a surface facing its normal, divided by the light a reference overcast sky
//! gave it when it was captured. Occlusion in the capture is in both and
//! cancels; a new light like the reference changes nothing.

use std::f32::consts::PI;
use std::sync::OnceLock;

use glam::{Mat3, Vec3};
use gw_core::environment::HdrImage;

pub use crate::scene::environment::irradiance_sh;
use crate::scene::{Lighting, ToneMapping};

/// Irradiance / π as degree-2 spherical harmonics in environment-map
/// directions (+Y up): rgb per coefficient, padded to vec4. See
/// [`irradiance_sh`].
pub type IrradianceSh = [[f32; 4]; 9];

/// The light splats are relit with, for [`crate::FrameParams::relight`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Relight {
    /// World directions to environment-map directions.
    pub environment_rotation: Mat3,
    /// The environment's irradiance / π, times its intensity.
    pub sky: IrradianceSh,
    /// Unit vector towards the sun (world) and its irradiance / π on a
    /// surface facing it.
    pub sun: Option<(Vec3, Vec3)>,
    /// The light at capture time: the reference overcast sky, scaled.
    pub captured: IrradianceSh,
    /// The sphere (center, radius) around the scene that sun shadows and
    /// sky occlusion are worked out over; `None`: neither. Splats outside
    /// it are lit as if nothing were in the way.
    pub region: Option<(Vec3, f32)>,
    /// The sun casts shadows (from splats and meshes) over `region`.
    pub sun_shadows: bool,
    /// Splats find how much of the sky is open around them (over `region`),
    /// so the new light reaches them as the captured light did.
    pub sky_occlusion: bool,
    /// How relit splats are shown, as meshes are ([`Lighting::tone_mapping`]).
    pub tone_mapping: ToneMapping,
}

impl Relight {
    /// Relights with `lighting`, whose environment map has irradiance
    /// `environment` (without its intensity). The capture's light is taken
    /// to be as bright on upward-facing surfaces as the environment map,
    /// times `captured_light`.
    pub fn new(lighting: &Lighting, environment: &IrradianceSh, captured_light: f32) -> Self {
        let reference = overcast_sh();
        let level = luma(eval(environment, Vec3::Y)) / luma(eval(reference, Vec3::Y)).max(1e-6);
        let scale = |sh: &IrradianceSh, s: f32| sh.map(|c| [c[0] * s, c[1] * s, c[2] * s, 0.0]);
        Self {
            environment_rotation: lighting.environment_rotation,
            sky: scale(environment, lighting.environment_intensity),
            sun: lighting
                .sun
                .map(|s| (s.direction.normalize(), s.color * s.intensity / PI)),
            captured: scale(reference, level * captured_light.max(1e-3)),
            region: None,
            sun_shadows: false,
            sky_occlusion: false,
            tone_mapping: lighting.tone_mapping,
        }
    }
}

/// The sun's shadow map of the splats and meshes, as the splat shader
/// samples it (`scene::sun` draws it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SunShadowParams {
    /// World to the map: xy in NDC, z the depth (0–1).
    pub matrix: glam::Mat4,
    /// Texel size in world units.
    pub texel: f32,
    /// Depth units per world unit.
    pub depth_scale: f32,
    /// Bumped whenever the map changes, so the splats are shaded again.
    pub version: u32,
}

/// Mirrors `Relight` in `splat.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct RelightGpu {
    /// A WGSL `mat3x3` pads each column to 16 bytes.
    env_rotation: [[f32; 4]; 3],
    sky: IrradianceSh,
    captured: IrradianceSh,
    sun_dir: [f32; 4],
    sun_color: [f32; 4],
    sun_matrix: [[f32; 4]; 4],
    shadow: [f32; 4],
    params: [f32; 4],
}

impl RelightGpu {
    /// `shadow`: the sun's shadow map, if the splats have one; `sky_light`:
    /// the version of their sky occlusion, if they have it
    /// (`splat/sky_light.rs`).
    pub(crate) fn new(
        relight: Option<&Relight>,
        shadow: Option<&SunShadowParams>,
        sky_light: Option<u32>,
    ) -> Self {
        let Some(r) = relight else {
            return bytemuck::Zeroable::zeroed();
        };
        let m = r.environment_rotation;
        let (dir, color) = r.sun.unwrap_or((Vec3::Y, Vec3::ZERO));
        Self {
            env_rotation: [m.x_axis, m.y_axis, m.z_axis].map(|c| c.extend(0.0).to_array()),
            sky: r.sky,
            captured: r.captured,
            sun_dir: dir.extend(r.sun.is_some() as u32 as f32).to_array(),
            sun_color: color.extend(0.0).to_array(),
            sun_matrix: shadow.map_or([[0.0; 4]; 4], |s| s.matrix.to_cols_array_2d()),
            shadow: shadow.map_or([0.0; 4], |s| {
                [1.0, s.texel, s.depth_scale, s.version as f32]
            }),
            params: [
                1.0,
                sky_light.is_some() as u32 as f32,
                sky_light.unwrap_or(0) as f32,
                crate::scene::tone_mapping_mode(r.tone_mapping) as f32,
            ],
        }
    }
}

/// Luminance of linear RGB.
fn luma(c: Vec3) -> f32 {
    c.dot(Vec3::new(0.2126, 0.7152, 0.0722))
}

/// The SH irradiance / π of a surface facing environment direction `d`.
pub(crate) fn eval(sh: &IrradianceSh, d: Vec3) -> Vec3 {
    let basis = [
        0.282095,
        0.488603 * d.y,
        0.488603 * d.z,
        0.488603 * d.x,
        1.092548 * d.x * d.y,
        1.092548 * d.y * d.z,
        0.315392 * (3.0 * d.z * d.z - 1.0),
        1.092548 * d.x * d.z,
        0.546274 * (d.x * d.x - d.y * d.y),
    ];
    sh.iter()
        .zip(basis)
        .map(|(c, b)| Vec3::new(c[0], c[1], c[2]) * b)
        .sum()
}

/// Ground albedo of the reference sky: what the ground reflects back up.
const GROUND_ALBEDO: f32 = 0.2;

/// Irradiance of the reference overcast sky: the CIE standard overcast sky
/// (radiance (1 + 2 cos θ) / 3 from zenith angle θ) over a gray ground.
pub fn overcast_sh() -> &'static IrradianceSh {
    static SH: OnceLock<IrradianceSh> = OnceLock::new();
    SH.get_or_init(|| irradiance_sh(&overcast_sky()))
}

fn overcast_sky() -> HdrImage {
    let (w, h) = (64u32, 32u32);
    // A level surface gets 2π ∫ (1 + 2 cos θ) / 3 · cos θ sin θ dθ = 7π / 9
    // from it, and reflects GROUND_ALBEDO of that evenly: radiance E a / π.
    let ground = GROUND_ALBEDO * 7.0 / 9.0;
    let mut pixels = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let up = (PI * (y as f32 + 0.5) / h as f32).cos();
        let radiance = if up >= 0.0 {
            (1.0 + 2.0 * up) / 3.0
        } else {
            ground
        };
        pixels.extend(std::iter::repeat_n([radiance; 3], w as usize));
    }
    HdrImage::new("Overcast sky", w, h, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::Sun;

    #[test]
    fn the_reference_sky_relights_to_the_capture() {
        let lighting = Lighting::default();
        let relight = Relight::new(&lighting, overcast_sh(), 1.0);
        for d in [
            Vec3::Y,
            Vec3::X,
            Vec3::NEG_Y,
            Vec3::new(0.3, 0.8, -0.5).normalize(),
        ] {
            let gain = eval(&relight.sky, d) / eval(&relight.captured, d);
            assert!(gain.abs_diff_eq(Vec3::ONE, 1e-4), "{d}: {gain}");
        }
    }

    #[test]
    fn upward_surfaces_keep_their_brightness_under_any_sky() {
        // Twice as bright everywhere: the calibration takes that out.
        let bright = overcast_sh().map(|c| c.map(|v| v * 2.0));
        let lighting = Lighting {
            environment_intensity: 1.5,
            ..Default::default()
        };
        let relight = Relight::new(&lighting, &bright, 1.0);
        let gain = eval(&relight.sky, Vec3::Y) / eval(&relight.captured, Vec3::Y);
        assert!(gain.abs_diff_eq(Vec3::splat(1.5), 1e-3), "{gain}");
        // A brighter capture darkens the relit splats.
        let relight = Relight::new(&lighting, &bright, 3.0);
        let gain = eval(&relight.sky, Vec3::Y) / eval(&relight.captured, Vec3::Y);
        assert!(gain.abs_diff_eq(Vec3::splat(0.5), 1e-3), "{gain}");
    }

    #[test]
    fn the_overcast_sky_lights_tops_more_than_sides_and_bottoms() {
        let sh = overcast_sh();
        let (up, side, down) = (
            eval(sh, Vec3::Y).x,
            eval(sh, Vec3::X).x,
            eval(sh, Vec3::NEG_Y).x,
        );
        // Irradiance / π of a level surface: 7/9.
        assert!((up - 7.0 / 9.0).abs() < 0.03, "{up}");
        assert!(up > side && side > down && down > 0.0, "{up} {side} {down}");
        let sun = Lighting {
            sun: Some(Sun {
                direction: Vec3::Y,
                color: Vec3::ONE,
                intensity: PI,
                shadows: false,
            }),
            ..Default::default()
        };
        let relight = Relight::new(&sun, sh, 1.0);
        assert_eq!(relight.sun, Some((Vec3::Y, Vec3::ONE)));
    }
}
