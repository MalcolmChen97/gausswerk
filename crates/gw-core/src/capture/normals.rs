//! Reading normal priors whose convention isn't known.
//!
//! Normal maps are stored as `n · 0.5 + 0.5` per channel, but tools disagree
//! on everything else: camera space with OpenCV axes (MoGe) or OpenGL axes
//! (y up, z backward), world space in some frame, and sometimes written
//! through the sRGB transfer curve like a picture. [`detect`] works it out from
//! the data: the gamma from how close decoded normals are to unit length, the
//! frame from agreement with normals computed from the depth (if there are
//! depths) or else from visibility, since a surface a camera sees faces it.

use glam::{Quat, Vec3};

/// A signed permutation of the axes: output axis `i` is input axis
/// `axis[i]` times `sign[i]`. The 24 proper ones (rotations) cover every
/// axis-convention difference between frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Axes {
    pub axis: [u8; 3],
    pub sign: [i8; 3],
}

impl Axes {
    pub const IDENTITY: Self = Self {
        axis: [0, 1, 2],
        sign: [1, 1, 1],
    };

    pub fn apply(&self, v: Vec3) -> Vec3 {
        let v = v.to_array();
        Vec3::from_array(std::array::from_fn(|i| {
            v[self.axis[i] as usize] * self.sign[i] as f32
        }))
    }

    /// The 24 that are rotations (no mirroring).
    pub fn rotations() -> impl Iterator<Item = Self> {
        const PERMUTATIONS: [([u8; 3], i8); 6] = [
            ([0, 1, 2], 1),
            ([0, 2, 1], -1),
            ([1, 0, 2], -1),
            ([1, 2, 0], 1),
            ([2, 0, 1], 1),
            ([2, 1, 0], -1),
        ];
        PERMUTATIONS.into_iter().flat_map(|(axis, parity)| {
            (0..8u8).filter_map(move |bits| {
                let sign = std::array::from_fn(|i| if bits >> i & 1 == 1 { -1 } else { 1 });
                (parity * sign[0] * sign[1] * sign[2] == 1).then_some(Self { axis, sign })
            })
        })
    }
}

/// How a dataset's normal priors are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NormalConvention {
    /// Encoded through the sRGB transfer curve.
    pub srgb: bool,
    /// In world space (the reconstruction's, up to `axes`) rather than the
    /// camera's.
    pub world: bool,
    /// From the stored frame to OpenCV camera axes (or the reconstruction's
    /// world axes, if `world`).
    pub axes: Axes,
}

impl NormalConvention {
    /// MoGe's: linear, OpenCV camera space.
    pub const OPENCV_CAMERA: Self = Self {
        srgb: false,
        world: false,
        axes: Axes::IDENTITY,
    };

    /// The camera-space (OpenCV) unit normal a stored pixel holds, or `None`
    /// for an empty one. `camera_from_world` turns world normals to the
    /// camera's.
    pub fn decode(&self, encoded: [f32; 3], camera_from_world: Quat) -> Option<Vec3> {
        let n = self.axes.apply(unpack(encoded, self.srgb));
        let n = if self.world { camera_from_world * n } else { n };
        let len = n.length();
        (len > 0.5).then(|| n / len)
    }
}

/// The vector a stored pixel holds (channels 0..1), before any frame change.
fn unpack(encoded: [f32; 3], srgb: bool) -> Vec3 {
    Vec3::from_array(encoded.map(|c| {
        let c = if srgb { srgb_to_linear(c) } else { c };
        c * 2.0 - 1.0
    }))
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// One pixel of a normal prior, with what's known about it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NormalSample {
    /// The stored channels, 0..1.
    pub encoded: [f32; 3],
    /// The pixel's unit ray in camera space.
    pub ray: Vec3,
    pub camera_from_world: Quat,
    /// The camera-space normal of the depth there, facing the camera, if
    /// known.
    pub reference: Option<Vec3>,
}

/// What [`detect`] found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DetectedConvention {
    pub convention: NormalConvention,
    /// With references: the mean cosine to them; else the share of normals
    /// facing their camera.
    pub score: f32,
    pub by_reference: bool,
}

/// Fewer references than this, and the frame is judged by visibility.
const MIN_REFERENCES: usize = 200;

/// Works out the convention of a dataset's normal priors from pixels of
/// several images. `None` if no convention fits convincingly (a mean cosine
/// to the references under 0.5, or under 80 % facing their cameras).
pub fn detect(samples: &[NormalSample]) -> Option<DetectedConvention> {
    if samples.is_empty() {
        return None;
    }
    // Normals stored linearly decode to unit length; sRGB-encoded ones don't.
    let length_error = |srgb: bool| -> f32 {
        samples
            .iter()
            .map(|s| (unpack(s.encoded, srgb).length() - 1.0).abs())
            .sum::<f32>()
    };
    let srgb = length_error(true) < length_error(false);

    let references = samples.iter().filter(|s| s.reference.is_some()).count();
    let by_reference = references >= MIN_REFERENCES;
    let score = |convention: &NormalConvention| -> f32 {
        let (mut sum, mut count) = (0.0, 0usize);
        for s in samples {
            let Some(n) = convention.decode(s.encoded, s.camera_from_world) else {
                continue;
            };
            if by_reference {
                if let Some(r) = s.reference {
                    sum += n.dot(r);
                    count += 1;
                }
            } else {
                sum += if n.dot(s.ray) < 0.0 { 1.0 } else { 0.0 };
                count += 1;
            }
        }
        if count == 0 { -1.0 } else { sum / count as f32 }
    };

    let (convention, best) = [false, true]
        .into_iter()
        .flat_map(|world| Axes::rotations().map(move |axes| NormalConvention { srgb, world, axes }))
        .map(|c| (c, score(&c)))
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    let enough = if by_reference { 0.5 } else { 0.8 };
    (best >= enough).then_some(DetectedConvention {
        convention,
        score: best,
        by_reference,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(n: Vec3, srgb: bool) -> [f32; 3] {
        n.to_array().map(|c| {
            let e = c * 0.5 + 0.5;
            if srgb {
                // Inverse of srgb_to_linear.
                if e <= 0.0031308 {
                    e * 12.92
                } else {
                    1.055 * e.powf(1.0 / 2.4) - 0.055
                }
            } else {
                e
            }
        })
    }

    /// Camera-space normals facing their cameras, of a varied scene seen by
    /// cameras turned every which way.
    fn scene(store: impl Fn(Vec3, Quat) -> Vec3, srgb: bool, reference: bool) -> Vec<NormalSample> {
        (0..2000)
            .map(|i| {
                let f = |k: f32| (i as f32 * k).fract() * 2.0 - 1.0;
                let ray = Vec3::new(0.5 * f(0.618), 0.4 * f(0.414), 1.0).normalize();
                // A normal within 70° of facing straight back along the ray.
                let n = (-ray + Vec3::new(f(0.271), f(0.732), f(0.123)) * 0.9).normalize();
                let n = if n.dot(ray) < 0.0 { n } else { -ray };
                let camera_from_world = Quat::from_euler(
                    glam::EulerRot::YXZ,
                    f(0.11) * 3.1,
                    f(0.53) * 1.5,
                    f(0.97) * 0.5,
                );
                NormalSample {
                    encoded: encode(store(n, camera_from_world), srgb),
                    ray,
                    camera_from_world,
                    reference: reference.then_some(n),
                }
            })
            .collect()
    }

    #[test]
    fn there_are_24_rotations() {
        let all: Vec<Axes> = Axes::rotations().collect();
        assert_eq!(all.len(), 24);
        assert!(all.contains(&Axes::IDENTITY));
    }

    #[test]
    fn opencv_camera_normals_are_recognized() {
        for reference in [false, true] {
            let found = detect(&scene(|n, _| n, false, reference)).unwrap();
            assert_eq!(
                found.convention,
                NormalConvention::OPENCV_CAMERA,
                "{found:?}"
            );
            assert_eq!(found.by_reference, reference);
        }
    }

    #[test]
    fn opengl_and_srgb_normals_are_recognized() {
        // OpenGL camera axes: y up, z towards the viewer.
        let gl = |n: Vec3, _| Vec3::new(n.x, -n.y, -n.z);
        let found = detect(&scene(gl, true, true)).unwrap();
        assert!(found.convention.srgb);
        assert!(!found.convention.world);
        let decoded = found
            .convention
            .decode(encode(Vec3::new(0.0, 0.6, -0.8), true), Quat::IDENTITY);
        assert!((decoded.unwrap() - Vec3::new(0.0, -0.6, 0.8)).length() < 1e-3);
    }

    #[test]
    fn world_space_normals_are_recognized() {
        let world = |n: Vec3, camera_from_world: Quat| camera_from_world.inverse() * n;
        let found = detect(&scene(world, false, true)).unwrap();
        assert!(found.convention.world, "{found:?}");
        assert_eq!(found.convention.axes, Axes::IDENTITY);
    }
}
