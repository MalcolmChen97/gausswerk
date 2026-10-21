//! COLMAP sparse models: `cameras`, `images` and `points3D`, binary (`.bin`)
//! or text (`.txt`). The formats are described in COLMAP's documentation
//! ("Output Format").

use std::collections::HashMap;
use std::path::Path;

use glam::{DQuat, DVec2, DVec3, Vec3};
use gw_core::capture::{Distortion, Lens, LensModel, Pose, SparsePoints, View};

use crate::IoError;

/// A sparse model as read: lenses, registered images and points.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    pub lenses: Vec<Lens>,
    pub views: Vec<View>,
    pub points: SparsePoints,
}

/// The files of a model folder, binary or text.
pub struct ModelFiles {
    pub cameras: Vec<u8>,
    pub images: Vec<u8>,
    pub points: Vec<u8>,
    pub binary: bool,
}

/// Whether `dir` holds a COLMAP model (`cameras.bin` or `cameras.txt`).
pub fn is_model_dir(dir: &Path) -> bool {
    dir.join("cameras.bin").is_file() || dir.join("cameras.txt").is_file()
}

/// Reads the model in `dir`, preferring the binary files.
pub fn read_model_dir(dir: &Path) -> Result<Model, IoError> {
    let binary = dir.join("cameras.bin").is_file();
    let ext = if binary { "bin" } else { "txt" };
    let read = |name: &str| std::fs::read(dir.join(format!("{name}.{ext}")));
    read_model(&ModelFiles {
        cameras: read("cameras")?,
        images: read("images")?,
        points: read("points3D")?,
        binary,
    })
}

pub fn read_model(files: &ModelFiles) -> Result<Model, IoError> {
    let (cameras, images, points) = if files.binary {
        (
            cameras_bin(&files.cameras)?,
            images_bin(&files.images)?,
            points_bin(&files.points)?,
        )
    } else {
        (
            cameras_txt(text(&files.cameras)?)?,
            images_txt(text(&files.images)?)?,
            points_txt(text(&files.points)?)?,
        )
    };
    assemble(cameras, images, points)
}

fn text(bytes: &[u8]) -> Result<&str, IoError> {
    std::str::from_utf8(bytes).map_err(|_| IoError::Invalid("COLMAP text file isn't UTF-8".into()))
}

struct RawCamera {
    id: u32,
    model: u32,
    width: u64,
    height: u64,
    params: Vec<f64>,
}

struct RawImage {
    name: String,
    camera: u32,
    pose: Pose,
    /// Ids of the points seen (unmatched keypoints left out).
    observed: Vec<u64>,
}

struct RawPoint {
    id: u64,
    position: DVec3,
    color: [u8; 3],
    error: f64,
    track: u32,
}

/// COLMAP's camera models: id, name and parameter count.
const MODELS: [(&str, usize); 12] = [
    ("SIMPLE_PINHOLE", 3),
    ("PINHOLE", 4),
    ("SIMPLE_RADIAL", 4),
    ("RADIAL", 5),
    ("OPENCV", 8),
    ("OPENCV_FISHEYE", 8),
    ("FULL_OPENCV", 12),
    ("FOV", 5),
    ("SIMPLE_RADIAL_FISHEYE", 4),
    ("RADIAL_FISHEYE", 5),
    ("THIN_PRISM_FISHEYE", 12),
    ("RAD_TAN_THIN_PRISM_FISHEYE", 16),
];

fn model_name(model: u32) -> &'static str {
    MODELS.get(model as usize).map_or("unknown", |m| m.0)
}

/// The lens of a COLMAP camera, or why it can't be one.
fn lens(camera: &RawCamera) -> Result<Lens, String> {
    let p = &camera.params;
    let (w, h) = (camera.width as u32, camera.height as u32);
    let simple = |f: f64| DVec2::splat(f);
    let radial = |k1, k2| Distortion {
        radial: [k1, k2, 0.0],
        ..Default::default()
    };
    let (model, focal, center, distortion) = match camera.model {
        0 => (
            LensModel::SimplePinhole,
            simple(p[0]),
            DVec2::new(p[1], p[2]),
            Distortion::default(),
        ),
        1 => (
            LensModel::Pinhole,
            DVec2::new(p[0], p[1]),
            DVec2::new(p[2], p[3]),
            Distortion::default(),
        ),
        2 => (
            LensModel::SimpleRadial,
            simple(p[0]),
            DVec2::new(p[1], p[2]),
            radial(p[3], 0.0),
        ),
        3 => (
            LensModel::Radial,
            simple(p[0]),
            DVec2::new(p[1], p[2]),
            radial(p[3], p[4]),
        ),
        4 => (
            LensModel::OpenCv,
            DVec2::new(p[0], p[1]),
            DVec2::new(p[2], p[3]),
            Distortion {
                radial: [p[4], p[5], 0.0],
                tangential: [p[6], p[7]],
                ..Default::default()
            },
        ),
        6 => (
            LensModel::FullOpenCv,
            DVec2::new(p[0], p[1]),
            DVec2::new(p[2], p[3]),
            Distortion {
                radial: [p[4], p[5], p[8]],
                rational: [p[9], p[10], p[11]],
                tangential: [p[6], p[7]],
            },
        ),
        m => {
            return Err(format!(
                "camera model {} isn't supported yet",
                model_name(m)
            ));
        }
    };
    Ok(Lens::new(model, w, h, focal, center, distortion))
}

fn assemble(
    cameras: Vec<RawCamera>,
    images: Vec<RawImage>,
    points: Vec<RawPoint>,
) -> Result<Model, IoError> {
    let mut model = Model::default();
    // Lenses only for the cameras images use, so an unused odd camera
    // doesn't stop the import.
    let cameras: HashMap<u32, RawCamera> = cameras.into_iter().map(|c| (c.id, c)).collect();
    let mut lens_index: HashMap<u32, usize> = HashMap::new();

    let mut point_index: HashMap<u64, u32> = HashMap::with_capacity(points.len());
    let n = points.len();
    let sp = &mut model.points;
    sp.positions.reserve(n);
    sp.colors.reserve(n);
    sp.errors.reserve(n);
    sp.tracks.reserve(n);
    for p in points {
        point_index.insert(p.id, sp.positions.len() as u32);
        sp.positions.push(p.position.as_vec3());
        sp.colors.push(p.color);
        sp.errors.push(p.error as f32);
        sp.tracks.push(p.track);
    }

    for image in images {
        let lens = match lens_index.get(&image.camera) {
            Some(&i) => i,
            None => {
                let camera = cameras.get(&image.camera).ok_or_else(|| {
                    IoError::Invalid(format!(
                        "image {} has no camera {}",
                        image.name, image.camera
                    ))
                })?;
                let lens = lens(camera).map_err(IoError::Unsupported)?;
                model.lenses.push(lens);
                lens_index.insert(image.camera, model.lenses.len() - 1);
                model.lenses.len() - 1
            }
        };
        let mut observed: Vec<u32> = image
            .observed
            .iter()
            .filter_map(|id| point_index.get(id).copied())
            .collect();
        observed.sort_unstable();
        observed.dedup();
        model.views.push(View {
            name: image.name,
            lens,
            pose: image.pose,
            observed,
            depth: None,
            normal: None,
            anchor: None,
        });
    }
    // COLMAP lists images by id, which isn't capture order; names usually are.
    model.views.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(model)
}

fn pose(q: [f64; 4], t: [f64; 3]) -> Pose {
    Pose {
        // COLMAP stores w, x, y, z.
        rotation: DQuat::from_xyzw(q[1], q[2], q[3], q[0]).normalize(),
        translation: DVec3::from_array(t),
    }
}

/// Reads little-endian values from a byte slice.
struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], IoError> {
        if self.bytes.len() < n {
            return Err(IoError::Truncated);
        }
        let (head, rest) = self.bytes.split_at(n);
        self.bytes = rest;
        Ok(head)
    }

    // `try_into` turns the slice into a fixed-size array; `take` guarantees
    // the length, so the `unwrap` can't fail.
    fn u8(&mut self) -> Result<u8, IoError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, IoError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> Result<u64, IoError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn f64(&mut self) -> Result<f64, IoError> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn f64s<const N: usize>(&mut self) -> Result<[f64; N], IoError> {
        let mut out = [0.0; N];
        for v in &mut out {
            *v = self.f64()?;
        }
        Ok(out)
    }

    /// A count of items at least `item_bytes` each, checked against what's
    /// left so a corrupt count can't make us allocate terabytes.
    fn count(&mut self, item_bytes: usize) -> Result<usize, IoError> {
        let n = self.u64()?;
        if n > (self.bytes.len() / item_bytes.max(1)) as u64 {
            return Err(IoError::Truncated);
        }
        Ok(n as usize)
    }
}

fn cameras_bin(bytes: &[u8]) -> Result<Vec<RawCamera>, IoError> {
    let mut r = Reader { bytes };
    let n = r.count(24)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let id = r.u32()?;
        let model = r.u32()?;
        let width = r.u64()?;
        let height = r.u64()?;
        let count = MODELS
            .get(model as usize)
            .ok_or_else(|| IoError::Invalid(format!("unknown camera model {model}")))?
            .1;
        let params = (0..count).map(|_| r.f64()).collect::<Result<_, _>>()?;
        out.push(RawCamera {
            id,
            model,
            width,
            height,
            params,
        });
    }
    Ok(out)
}

fn images_bin(bytes: &[u8]) -> Result<Vec<RawImage>, IoError> {
    let mut r = Reader { bytes };
    let n = r.count(64)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let _id = r.u32()?;
        let q = r.f64s::<4>()?;
        let t = r.f64s::<3>()?;
        let camera = r.u32()?;
        let end = r
            .bytes
            .iter()
            .position(|&b| b == 0)
            .ok_or(IoError::Truncated)?;
        let name = String::from_utf8_lossy(r.take(end)?).into_owned();
        r.take(1)?;
        let keypoints = r.count(24)?;
        let mut observed = Vec::new();
        for _ in 0..keypoints {
            r.take(16)?; // x, y
            let id = r.u64()?;
            // −1 (as unsigned: u64::MAX) marks a keypoint without a point.
            if id != u64::MAX {
                observed.push(id);
            }
        }
        out.push(RawImage {
            name,
            camera,
            pose: pose(q, t),
            observed,
        });
    }
    Ok(out)
}

fn points_bin(bytes: &[u8]) -> Result<Vec<RawPoint>, IoError> {
    let mut r = Reader { bytes };
    let n = r.count(43)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let id = r.u64()?;
        let position = DVec3::from_array(r.f64s::<3>()?);
        let color = [r.u8()?, r.u8()?, r.u8()?];
        let error = r.f64()?;
        let track = r.count(8)?;
        r.take(track * 8)?; // (image id, keypoint index) pairs
        out.push(RawPoint {
            id,
            position,
            color,
            error,
            track: track as u32,
        });
    }
    Ok(out)
}

/// The data lines of a COLMAP text file (comments and blank lines dropped).
fn data_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
}

fn parse<T: std::str::FromStr>(token: Option<&str>, what: &str) -> Result<T, IoError> {
    token
        .and_then(|t| t.parse().ok())
        .ok_or_else(|| IoError::Invalid(format!("COLMAP text: bad {what}")))
}

fn cameras_txt(text: &str) -> Result<Vec<RawCamera>, IoError> {
    data_lines(text)
        .map(|line| {
            let mut t = line.split_whitespace();
            let id = parse(t.next(), "camera id")?;
            let name = t.next().unwrap_or_default();
            let model = MODELS
                .iter()
                .position(|m| m.0 == name)
                .ok_or_else(|| IoError::Invalid(format!("unknown camera model {name}")))?
                as u32;
            let width = parse(t.next(), "width")?;
            let height = parse(t.next(), "height")?;
            let params: Vec<f64> = t
                .map(|v| parse(Some(v), "camera parameter"))
                .collect::<Result<_, _>>()?;
            if params.len() != MODELS[model as usize].1 {
                return Err(IoError::Invalid(format!(
                    "{name} camera with {} parameters",
                    params.len()
                )));
            }
            Ok(RawCamera {
                id,
                model,
                width,
                height,
                params,
            })
        })
        .collect()
}

fn images_txt(text: &str) -> Result<Vec<RawImage>, IoError> {
    // Two lines per image; the second (keypoints) may be empty, so blank
    // lines only count when an image's first line was just read.
    let mut lines = text.lines().map(str::trim);
    let mut out = Vec::new();
    while let Some(line) = lines.next() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let t: Vec<&str> = line.split_whitespace().collect();
        if t.len() < 10 {
            return Err(IoError::Invalid("COLMAP text: short image line".into()));
        }
        let f = |i: usize| parse::<f64>(Some(t[i]), "image pose");
        let q = [f(1)?, f(2)?, f(3)?, f(4)?];
        let tr = [f(5)?, f(6)?, f(7)?];
        let camera = parse(Some(t[8]), "image camera")?;
        let name = t[9..].join(" ");
        let keypoints: Vec<&str> = lines
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .collect();
        let observed = keypoints
            .as_chunks::<3>()
            .0
            .iter()
            .filter_map(|k| k[2].parse::<i64>().ok())
            .filter(|&id| id >= 0)
            .map(|id| id as u64)
            .collect();
        out.push(RawImage {
            name,
            camera,
            pose: pose(q, tr),
            observed,
        });
    }
    Ok(out)
}

fn points_txt(text: &str) -> Result<Vec<RawPoint>, IoError> {
    data_lines(text)
        .map(|line| {
            let t: Vec<&str> = line.split_whitespace().collect();
            if t.len() < 8 {
                return Err(IoError::Invalid("COLMAP text: short point line".into()));
            }
            let f = |i: usize| parse::<f64>(Some(t[i]), "point");
            let c = |i: usize| parse::<u8>(Some(t[i]), "point color");
            Ok(RawPoint {
                id: parse(Some(t[0]), "point id")?,
                position: DVec3::new(f(1)?, f(2)?, f(3)?),
                color: [c(4)?, c(5)?, c(6)?],
                error: f(7)?,
                track: ((t.len() - 8) / 2) as u32,
            })
        })
        .collect()
}

/// Writes a model as COLMAP text files (for tests and small exports).
pub fn write_model_txt(model: &Model) -> ModelFiles {
    use std::fmt::Write;
    let mut cameras = String::from("# CAMERA_ID MODEL WIDTH HEIGHT PARAMS[]\n");
    for (i, l) in model.lenses.iter().enumerate() {
        let d = &l.distortion;
        let params: Vec<f64> = match l.model {
            LensModel::SimplePinhole => vec![l.focal.x, l.center.x, l.center.y],
            LensModel::Pinhole => vec![l.focal.x, l.focal.y, l.center.x, l.center.y],
            LensModel::SimpleRadial => vec![l.focal.x, l.center.x, l.center.y, d.radial[0]],
            LensModel::Radial => vec![l.focal.x, l.center.x, l.center.y, d.radial[0], d.radial[1]],
            LensModel::OpenCv => vec![
                l.focal.x,
                l.focal.y,
                l.center.x,
                l.center.y,
                d.radial[0],
                d.radial[1],
                d.tangential[0],
                d.tangential[1],
            ],
            LensModel::FullOpenCv => vec![
                l.focal.x,
                l.focal.y,
                l.center.x,
                l.center.y,
                d.radial[0],
                d.radial[1],
                d.tangential[0],
                d.tangential[1],
                d.radial[2],
                d.rational[0],
                d.rational[1],
                d.rational[2],
            ],
        };
        let params: Vec<String> = params.iter().map(|p| format!("{p:?}")).collect();
        let _ = writeln!(
            cameras,
            "{} {} {} {} {}",
            i + 1,
            l.model.name(),
            l.width,
            l.height,
            params.join(" ")
        );
    }
    let mut images = String::from(
        "# IMAGE_ID QW QX QY QZ TX TY TZ CAMERA_ID NAME\n# POINTS2D[] as (X, Y, POINT3D_ID)\n",
    );
    for (i, v) in model.views.iter().enumerate() {
        let (q, t) = (v.pose.rotation, v.pose.translation);
        let _ = writeln!(
            images,
            "{} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {} {}",
            i + 1,
            q.w,
            q.x,
            q.y,
            q.z,
            t.x,
            t.y,
            t.z,
            v.lens + 1,
            v.name
        );
        let keypoints: Vec<String> = v.observed.iter().map(|p| format!("0 0 {p}")).collect();
        let _ = writeln!(images, "{}", keypoints.join(" "));
    }
    let mut points = String::from("# POINT3D_ID X Y Z R G B ERROR TRACK[]\n");
    let sp = &model.points;
    for i in 0..sp.len() {
        let p: Vec3 = sp.positions[i];
        let [r, g, b] = sp.colors[i];
        let track: Vec<String> = (0..sp.tracks[i]).map(|k| format!("{} 0", k + 1)).collect();
        let _ = writeln!(
            points,
            "{i} {:?} {:?} {:?} {r} {g} {b} {:?} {}",
            p.x,
            p.y,
            p.z,
            sp.errors[i],
            track.join(" ")
        );
    }
    ModelFiles {
        cameras: cameras.into_bytes(),
        images: images.into_bytes(),
        points: points.into_bytes(),
        binary: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> Model {
        Model {
            lenses: vec![
                Lens::pinhole(640, 480, DVec2::new(500.0, 501.0), DVec2::new(320.0, 240.0)),
                Lens::new(
                    LensModel::OpenCv,
                    800,
                    600,
                    DVec2::new(610.0, 611.0),
                    DVec2::new(401.0, 299.0),
                    Distortion {
                        radial: [-0.1, 0.02, 0.0],
                        tangential: [0.001, -0.002],
                        ..Default::default()
                    },
                ),
            ],
            views: vec![
                View {
                    name: "a.jpg".into(),
                    lens: 0,
                    pose: Pose {
                        rotation: DQuat::from_rotation_y(0.3),
                        translation: DVec3::new(0.0, 1.0, 2.0),
                    },
                    observed: vec![0, 2],
                    depth: None,
                    normal: None,
                    anchor: None,
                },
                View {
                    name: "dir/b c.jpg".into(),
                    lens: 1,
                    pose: Pose {
                        rotation: DQuat::from_rotation_x(-0.2),
                        translation: DVec3::new(1.0, 0.0, -1.0),
                    },
                    observed: vec![],
                    depth: None,
                    normal: None,
                    anchor: None,
                },
            ],
            points: SparsePoints {
                positions: vec![Vec3::ZERO, Vec3::X, Vec3::new(0.5, -2.0, 3.0)],
                colors: vec![[1, 2, 3], [4, 5, 6], [7, 8, 9]],
                errors: vec![0.5, 1.0, 1.5],
                tracks: vec![2, 3, 4],
            },
        }
    }

    #[test]
    fn text_models_round_trip() {
        let original = model();
        let read = read_model(&write_model_txt(&original)).unwrap();
        assert_eq!(read.views.len(), 2);
        assert_eq!(read.views[1].name, "dir/b c.jpg");
        assert_eq!(read.views[0].observed, vec![0, 2]);
        assert_eq!(read.lenses, original.lenses);
        assert_eq!(read.points, original.points);
        for (a, b) in read.views.iter().zip(&original.views) {
            assert!(a.pose.rotation.abs_diff_eq(b.pose.rotation, 1e-12));
            assert_eq!(a.pose.translation, b.pose.translation);
        }
    }

    #[test]
    fn binary_cameras_and_images_parse() {
        let mut cameras = Vec::new();
        cameras.extend(1u64.to_le_bytes());
        cameras.extend(7u32.to_le_bytes());
        cameras.extend(1u32.to_le_bytes()); // PINHOLE
        cameras.extend(640u64.to_le_bytes());
        cameras.extend(480u64.to_le_bytes());
        for p in [500.0f64, 500.0, 320.0, 240.0] {
            cameras.extend(p.to_le_bytes());
        }
        let mut images = Vec::new();
        images.extend(1u64.to_le_bytes());
        images.extend(3u32.to_le_bytes());
        for v in [1.0f64, 0.0, 0.0, 0.0, 0.5, 0.0, 2.0] {
            images.extend(v.to_le_bytes());
        }
        images.extend(7u32.to_le_bytes());
        images.extend(b"img.png\0");
        images.extend(2u64.to_le_bytes());
        for (id, x) in [(42u64, 1.0f64), (u64::MAX, 2.0)] {
            images.extend(x.to_le_bytes());
            images.extend(x.to_le_bytes());
            images.extend(id.to_le_bytes());
        }
        let mut points = Vec::new();
        points.extend(1u64.to_le_bytes());
        points.extend(42u64.to_le_bytes());
        for v in [1.0f64, 2.0, 3.0] {
            points.extend(v.to_le_bytes());
        }
        points.extend([10u8, 20, 30]);
        points.extend(0.7f64.to_le_bytes());
        points.extend(1u64.to_le_bytes());
        points.extend([0u8; 8]);
        let m = read_model(&ModelFiles {
            cameras,
            images,
            points,
            binary: true,
        })
        .unwrap();
        assert_eq!(m.lenses[0].focal, DVec2::splat(500.0));
        assert_eq!(m.views[0].name, "img.png");
        assert_eq!(m.views[0].observed, vec![0]);
        assert_eq!(m.views[0].pose.center(), DVec3::new(-0.5, 0.0, -2.0));
        assert_eq!(m.points.positions[0], Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(m.points.tracks[0], 1);
    }

    #[test]
    fn unused_unsupported_cameras_dont_matter() {
        let mut files = write_model_txt(&model());
        let mut cameras = String::from_utf8(files.cameras).unwrap();
        cameras.push_str("9 OPENCV_FISHEYE 100 100 50 50 50 50 0 0 0 0\n");
        files.cameras = cameras.into_bytes();
        assert!(read_model(&files).is_ok());
        let mut images = String::from_utf8(files.images.clone()).unwrap();
        images.push_str("3 1 0 0 0 0 0 0 9 fish.jpg\n\n");
        files.images = images.into_bytes();
        let Err(IoError::Unsupported(msg)) = read_model(&files) else {
            panic!("a fisheye image must be refused");
        };
        assert!(msg.contains("OPENCV_FISHEYE"), "{msg}");
    }
}
