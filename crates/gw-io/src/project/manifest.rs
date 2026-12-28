//! `project.json`, the manifest: what the project holds besides its splat
//! and mesh files (layers, their transforms, crops and captures, views,
//! camera paths, measurements, the environment), as serde entries for the
//! core's types.

use glam::{Quat, Vec3};
use gw_core::camera_path::{CameraPath, KeyMotion, PathKey};
use gw_core::capture::{CaptureRef, LostCapture, Similarity};
use gw_core::crop::{Crop, CropShape, CropVolume};
use gw_core::measure::{MeasureKind, Measurement};
use gw_core::plugin_data::PluginData;
use gw_core::saved_view::{SavedView, ViewPose};
use gw_core::{ColorAdjust, ContactShadowSettings, Layer, Trs, UpAxis};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::IoError;
use crate::capture::CaptureError;

/// `project.json`. New fields need `#[serde(default)]` so older projects
/// still read.
#[derive(Serialize, Deserialize)]
pub(super) struct Manifest {
    pub(super) format: String,
    pub(super) version: u32,
    #[serde(default)]
    pub(super) generator: String,
    /// Format version 1's PLY holding every splat layer's splats (each with
    /// `gw_layer`); later versions give each layer its own file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) splats: Option<String>,
    pub(super) layers: Vec<LayerEntry>,
    #[serde(default)]
    pub(super) active_layer: usize,
    /// World units per meter, if the user set the scale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) units_per_meter: Option<f32>,
    /// Which axis is up, as in [`UP_AXES`]. Projects of 0.8 and before
    /// have it in the app's settings ([`Manifest::up_axis`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) up_axis: Option<String>,
    #[serde(default)]
    pub(super) environment: Option<EnvironmentEntry>,
    #[serde(default)]
    pub(super) settings: Value,
    /// Plugins' data about the scene (`Document::plugin_data`).
    #[serde(default, skip_serializing_if = "PluginData::is_empty")]
    pub(super) plugin_data: PluginData,
    /// The kept measurements (`Document::measurements`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) measurements: Vec<MeasurementEntry>,
    /// The saved views (`Document::views`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) views: Vec<ViewEntry>,
    /// The camera paths (`Document::paths`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) paths: Vec<PathEntry>,
}

/// The names the manifest has for the axes that can point up.
const UP_AXES: [(UpAxis, &str); 4] = [
    (UpAxis::PosY, "+y"),
    (UpAxis::NegY, "-y"),
    (UpAxis::PosZ, "+z"),
    (UpAxis::NegZ, "-z"),
];

/// `up` as the manifest names it.
pub(super) fn up_axis_name(up: UpAxis) -> Option<String> {
    let (_, name) = UP_AXES.iter().find(|(axis, _)| *axis == up)?;
    Some((*name).to_owned())
}

impl Manifest {
    /// Which axis is up: the scene's own, or the saved camera's in a project
    /// of 0.8 and before, an index into [`UpAxis::ALL`]. The default for
    /// one that says neither, or names an axis this version doesn't know.
    pub(super) fn up_axis(&self) -> UpAxis {
        let own = self.up_axis.as_deref();
        let own = own.map(|name| UP_AXES.iter().find(|(_, n)| *n == name).map(|(a, _)| *a));
        own.unwrap_or_else(|| {
            let index = self.settings["camera"]["up_axis"].as_u64()?;
            UpAxis::ALL.get(usize::try_from(index).ok()?).copied()
        })
        .unwrap_or_default()
    }

    /// The kept measurements this version can use.
    pub(super) fn measurements(&self) -> Vec<Measurement> {
        self.measurements
            .iter()
            .filter_map(MeasurementEntry::to_measurement)
            .collect()
    }

    /// The saved views that make a view.
    pub(super) fn views(&self) -> Vec<SavedView> {
        self.views.iter().filter_map(ViewEntry::to_view).collect()
    }

    /// The camera paths that make a path.
    pub(super) fn paths(&self) -> Vec<CameraPath> {
        self.paths.iter().filter_map(PathEntry::to_path).collect()
    }
}

/// A camera as in `ViewPose`, its field of view in degrees.
#[derive(Serialize, Deserialize)]
struct PoseEntry {
    eye: [f32; 3],
    target: [f32; 3],
    fov_y_degrees: f32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    orthographic: bool,
}

impl From<&ViewPose> for PoseEntry {
    fn from(pose: &ViewPose) -> Self {
        Self {
            eye: pose.eye.to_array(),
            target: pose.target.to_array(),
            fov_y_degrees: pose.fov_y.to_degrees(),
            orthographic: pose.orthographic,
        }
    }
}

impl PoseEntry {
    fn to_pose(&self) -> ViewPose {
        ViewPose {
            eye: Vec3::from(self.eye),
            target: Vec3::from(self.target),
            fov_y: self.fov_y_degrees.to_radians(),
            orthographic: self.orthographic,
        }
    }
}

/// A saved view: its name and visibility, and its camera's fields beside
/// them.
#[derive(Serialize, Deserialize)]
pub(super) struct ViewEntry {
    name: String,
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    visible: bool,
    #[serde(flatten)]
    pose: PoseEntry,
}

impl From<&SavedView> for ViewEntry {
    fn from(v: &SavedView) -> Self {
        Self {
            name: v.name.clone(),
            visible: v.visible,
            pose: PoseEntry::from(&v.pose),
        }
    }
}

impl ViewEntry {
    /// `None` for one that doesn't make a view.
    fn to_view(&self) -> Option<SavedView> {
        let view = SavedView {
            name: self.name.clone(),
            visible: self.visible,
            pose: self.pose.to_pose(),
        };
        view.is_valid().then_some(view)
    }
}

/// A camera path, with its keys' cameras' fields beside their times.
#[derive(Serialize, Deserialize)]
pub(super) struct PathEntry {
    name: String,
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    visible: bool,
    /// Seconds.
    duration: f32,
    keys: Vec<KeyEntry>,
}

#[derive(Serialize, Deserialize)]
struct KeyEntry {
    /// Seconds from the path's start.
    time: f32,
    #[serde(flatten)]
    pose: PoseEntry,
    /// `stop` or `linear`; none for smooth. A name, so one a later
    /// version adds reads as smooth rather than failing the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    motion: Option<String>,
}

impl KeyEntry {
    fn motion_name(motion: KeyMotion) -> Option<String> {
        match motion {
            KeyMotion::Smooth => None,
            KeyMotion::Stop => Some("stop".into()),
            KeyMotion::Linear => Some("linear".into()),
        }
    }

    fn motion(&self) -> KeyMotion {
        match self.motion.as_deref() {
            Some("stop") => KeyMotion::Stop,
            Some("linear") => KeyMotion::Linear,
            _ => KeyMotion::Smooth,
        }
    }
}

impl From<&CameraPath> for PathEntry {
    fn from(p: &CameraPath) -> Self {
        Self {
            name: p.name.clone(),
            visible: p.visible,
            duration: p.duration,
            keys: p
                .keys
                .iter()
                .map(|k| KeyEntry {
                    time: k.time,
                    pose: PoseEntry::from(&k.pose),
                    motion: KeyEntry::motion_name(k.motion),
                })
                .collect(),
        }
    }
}

impl PathEntry {
    /// `None` for one that doesn't make a path.
    fn to_path(&self) -> Option<CameraPath> {
        let keys = self.keys.iter().map(|k| PathKey {
            motion: k.motion(),
            ..PathKey::new(k.time, k.pose.to_pose())
        });
        let path = CameraPath {
            name: self.name.clone(),
            visible: self.visible,
            duration: self.duration,
            keys: keys.collect(),
        };
        path.is_valid().then_some(path)
    }
}

/// A kept measurement. Its kind is a name, so one a later version adds is
/// left out rather than failing the project.
#[derive(Serialize, Deserialize)]
pub(super) struct MeasurementEntry {
    name: String,
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    visible: bool,
    /// `distance` (a chain of `points`) or `plane` (the plane's point,
    /// then the targets, with `normal`).
    kind: String,
    points: Vec<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    normal: Option<[f32; 3]>,
}

impl From<&Measurement> for MeasurementEntry {
    fn from(m: &Measurement) -> Self {
        let (kind, normal) = match &m.kind {
            MeasureKind::Distance { .. } => ("distance", None),
            MeasureKind::FromPlane { normal, .. } => ("plane", Some(normal.to_array())),
        };
        Self {
            name: m.name.clone(),
            visible: m.visible,
            kind: kind.into(),
            points: m.points().iter().map(|p| p.to_array()).collect(),
            normal,
        }
    }
}

impl MeasurementEntry {
    /// `None` for a kind this version doesn't know or an unusable one.
    fn to_measurement(&self) -> Option<Measurement> {
        let points: Vec<Vec3> = self.points.iter().map(|&p| Vec3::from(p)).collect();
        let kind = match self.kind.as_str() {
            "distance" => MeasureKind::Distance { points },
            "plane" => {
                let (&point, targets) = points.split_first()?;
                MeasureKind::FromPlane {
                    point,
                    normal: Vec3::from(self.normal?).try_normalize()?,
                    targets: targets.to_vec(),
                }
            }
            _ => return None,
        };
        let m = Measurement {
            name: self.name.clone(),
            visible: self.visible,
            kind,
        };
        m.is_valid().then_some(m)
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct EnvironmentEntry {
    pub(super) file: String,
    /// The name of the file it was loaded from.
    pub(super) name: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct LayerEntry {
    pub(super) name: String,
    #[serde(flatten)]
    pub(super) content: ContentEntry,
    #[serde(default = "yes")]
    pub(super) visible: bool,
    #[serde(default)]
    pub(super) transform: TrsEntry,
    #[serde(default)]
    pub(super) adjust: AdjustEntry,
    #[serde(default)]
    pub(super) contact_shadows: ContactShadowsEntry,
    #[serde(default = "yes")]
    pub(super) relit: bool,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub(super) captured_light: f32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) light_baked: bool,
    /// The folder of the capture attached to the layer, re-read on opening
    /// (natively; the data isn't saved in the project).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) capture: Option<String>,
    /// Where the capture sits in the layer (`Capture::frame`), if moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) capture_frame: Option<FrameEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) crop: Option<CropEntry>,
    /// Plugins' data about the layer (`Layer::plugin_data`).
    #[serde(default, skip_serializing_if = "PluginData::is_empty")]
    pub(super) plugin_data: PluginData,
}

fn yes() -> bool {
    true
}

fn one() -> f32 {
    1.0
}

/// For `skip_serializing_if`, which hands over a reference.
#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde's signature")]
fn is_one(v: &f32) -> bool {
    *v == 1.0
}

/// For `skip_serializing_if`, which hands over a reference.
#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde's signature")]
fn is_yes(b: &bool) -> bool {
    *b
}

/// Re-reads the capture of the layer called `layer` from its folder and
/// moves it into its saved frame. One that can't be read (moved, or on the
/// web, which can't open a folder by its path) is lost rather than failing the
/// project; that, and priors that don't read, goes in `left_out`. So is one on
/// another computer (see [`crate::is_network_path`]), until the user picks its
/// folder.
pub(super) fn read_capture(
    layer: &str,
    saved: LostCapture,
    left_out: &mut Vec<String>,
) -> Result<CaptureRef, LostCapture> {
    // Not a warning at every opening: nothing there can be done about it.
    if cfg!(target_arch = "wasm32") {
        return Err(saved);
    }
    if crate::is_network_path(&saved.root) {
        left_out.push(format!(
            "{layer}'s capture is on another computer, which a project doesn't connect to by \
             itself: Find folder… in its Capture section opens it ({})",
            saved.root
        ));
        return Err(saved);
    }
    let root = std::path::Path::new(&saved.root);
    if !root.is_dir() {
        left_out.push(format!(
            "the folder of {layer}'s capture isn't there ({})",
            saved.root
        ));
        return Err(saved);
    }
    let progress = gw_core::progress::Progress::default();
    let (capture, unread) = match crate::capture::read_capture(root, progress.span(0.0, 1.0)) {
        Ok(read) => read,
        Err(e) => {
            let why = match e {
                CaptureError::Io(IoError::Invalid(why)) => why,
                e => e.to_string(),
            };
            left_out.push(format!(
                "{layer}'s capture didn't read: {why} ({})",
                saved.root
            ));
            return Err(saved);
        }
    };
    if !unread.is_empty() {
        log::warn!("{layer}'s capture: {}", unread.details());
        let headline = unread.headline();
        left_out.push(format!(
            "{layer}'s capture: {}",
            headline.trim_end_matches('.')
        ));
    }
    Ok(CaptureRef::new(if saved.frame == Similarity::IDENTITY {
        capture
    } else {
        capture.moved(&saved.frame)
    }))
}

impl LayerEntry {
    pub(super) fn new(layer: &Layer, content: ContentEntry) -> Self {
        let ColorAdjust {
            hue_deg,
            saturation,
            brightness,
            opacity,
        } = layer.adjust;
        // A lost capture is saved as it was, for wherever its folder is.
        let capture = match (&layer.capture, &layer.lost_capture) {
            (Some(capture), _) => Some((&capture.root, capture.frame)),
            (None, Some(lost)) => Some((&lost.root, lost.frame)),
            (None, None) => None,
        };
        Self {
            name: layer.name.clone(),
            content,
            visible: layer.visible,
            transform: layer.transform.into(),
            adjust: AdjustEntry {
                hue_deg,
                saturation,
                brightness,
                opacity,
            },
            contact_shadows: ContactShadowsEntry::from(layer.contact_shadows),
            relit: layer.relit,
            captured_light: layer.captured_light,
            light_baked: layer.light_baked,
            capture: capture.map(|(root, _)| root.clone()),
            capture_frame: capture
                .filter(|(_, frame)| *frame != Similarity::IDENTITY)
                .map(|(_, frame)| FrameEntry::from(frame)),
            crop: layer.crop.as_ref().and_then(CropEntry::new),
            plugin_data: layer.plugin_data.clone(),
        }
    }
}

/// What a layer holds: `"kind": "splats"` with the PLY of its splats (none
/// if it has none, or in format version 1, where they're in the shared file)
/// or `"kind": "mesh"` with the scene's file and its faces' flags (none if no
/// face has one). Versions without face flags read projects with them,
/// leaving them out.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(super) enum ContentEntry {
    Splats {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
    },
    Mesh {
        file: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        faces: Option<String>,
    },
}

/// [`ContactShadowSettings`]; projects from before them get the defaults.
#[derive(Serialize, Deserialize)]
#[serde(default)]
pub(super) struct ContactShadowsEntry {
    casts: bool,
    receives: bool,
    captured: bool,
}

impl Default for ContactShadowsEntry {
    fn default() -> Self {
        Self::from(ContactShadowSettings::default())
    }
}

impl From<ContactShadowSettings> for ContactShadowsEntry {
    fn from(s: ContactShadowSettings) -> Self {
        Self {
            casts: s.casts,
            receives: s.receives,
            captured: s.captured,
        }
    }
}

impl ContactShadowsEntry {
    pub(super) fn to_settings(&self) -> ContactShadowSettings {
        ContactShadowSettings {
            casts: self.casts,
            receives: self.receives,
            captured: self.captured,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub(super) struct TrsEntry {
    translation: [f32; 3],
    /// A quaternion, `[x, y, z, w]`.
    rotation: [f32; 4],
    scale: [f32; 3],
}

impl Default for TrsEntry {
    fn default() -> Self {
        Self {
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        }
    }
}

impl From<Trs> for TrsEntry {
    fn from(t: Trs) -> Self {
        Self {
            translation: t.translation.into(),
            rotation: t.rotation.into(),
            scale: t.scale.into(),
        }
    }
}

/// A capture's frame (`Similarity`), in f64: it moves
/// millions of points.
#[derive(Serialize, Deserialize)]
pub(super) struct FrameEntry {
    scale: f64,
    /// A quaternion, `[x, y, z, w]`.
    rotation: [f64; 4],
    translation: [f64; 3],
}

impl From<Similarity> for FrameEntry {
    fn from(s: Similarity) -> Self {
        Self {
            scale: s.scale,
            rotation: s.rotation.into(),
            translation: s.translation.into(),
        }
    }
}

impl FrameEntry {
    pub(super) fn to_similarity(&self) -> Similarity {
        Similarity {
            scale: self.scale,
            rotation: glam::DQuat::from_array(self.rotation).normalize(),
            translation: glam::DVec3::from_array(self.translation),
        }
    }
}

/// A layer's crop (`gw_core::crop::Crop`). Its first volume is in the
/// entry itself, as when a crop had only one, the others in `more`.
#[derive(Serialize, Deserialize)]
pub(super) struct CropEntry {
    #[serde(flatten)]
    first: CropVolumeEntry,
    /// Written by versions whose crop was turned on and off as a whole:
    /// `false` turns every volume off.
    #[serde(default = "yes", skip_serializing)]
    enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    more: Vec<CropVolumeEntry>,
}

/// A crop volume (`gw_core::crop::CropVolume`).
#[derive(Serialize, Deserialize)]
struct CropVolumeEntry {
    /// `"box"` or `"sphere"`.
    shape: String,
    volume: TrsEntry,
    /// Cuts away what's inside.
    #[serde(default, rename = "invert")]
    cut: bool,
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    enabled: bool,
}

impl From<&CropVolume> for CropVolumeEntry {
    fn from(v: &CropVolume) -> Self {
        Self {
            shape: v.shape.label().to_lowercase(),
            volume: v.volume.into(),
            cut: v.cut,
            enabled: v.enabled,
        }
    }
}

impl CropVolumeEntry {
    /// `None` for a shape this version doesn't know or an unusable volume.
    fn to_volume(&self) -> Option<CropVolume> {
        let shape = CropShape::ALL
            .into_iter()
            .find(|s| s.label().eq_ignore_ascii_case(&self.shape))?;
        let volume = self.volume.to_trs();
        volume.is_valid().then_some(CropVolume {
            shape,
            volume,
            cut: self.cut,
            enabled: self.enabled,
        })
    }
}

impl CropEntry {
    /// `None` for a crop without volumes.
    pub(super) fn new(c: &Crop) -> Option<Self> {
        let (first, more) = c.volumes.split_first()?;
        Some(Self {
            first: first.into(),
            enabled: true,
            more: more.iter().map(CropVolumeEntry::from).collect(),
        })
    }

    /// Leaves out volumes this version can't use; `None` if none are left
    /// (the layer then just isn't cropped).
    pub(super) fn to_crop(&self) -> Option<Crop> {
        let volumes: Vec<CropVolume> = std::iter::once(&self.first)
            .chain(&self.more)
            .filter_map(CropVolumeEntry::to_volume)
            .map(|v| CropVolume {
                enabled: v.enabled && self.enabled,
                ..v
            })
            .collect();
        (!volumes.is_empty()).then_some(Crop { volumes })
    }
}

impl TrsEntry {
    pub(super) fn to_trs(&self) -> Trs {
        Trs {
            translation: Vec3::from(self.translation),
            // Normalizing a unit quaternion can change its last bits.
            rotation: match Quat::from_array(self.rotation) {
                q if q.is_normalized() => q,
                q => q.normalize(),
            },
            scale: Vec3::from(self.scale),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub(super) struct AdjustEntry {
    hue_deg: f32,
    saturation: f32,
    brightness: f32,
    opacity: f32,
}

impl Default for AdjustEntry {
    fn default() -> Self {
        let ColorAdjust {
            hue_deg,
            saturation,
            brightness,
            opacity,
        } = ColorAdjust::IDENTITY;
        Self {
            hue_deg,
            saturation,
            brightness,
            opacity,
        }
    }
}

impl AdjustEntry {
    pub(super) fn to_adjust(&self) -> ColorAdjust {
        ColorAdjust {
            hue_deg: self.hue_deg,
            saturation: self.saturation,
            brightness: self.brightness,
            opacity: self.opacity,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Projects of 0.8 and before have the up axis in the saved camera.
    #[test]
    fn the_scenes_up_axis_wins_over_the_saved_cameras() {
        let up = |own: Value, camera: Value| {
            let json = serde_json::json!({
                "format": "", "version": 2, "layers": [],
                "up_axis": own, "settings": { "camera": { "up_axis": camera } },
            });
            serde_json::from_value::<Manifest>(json).unwrap().up_axis()
        };
        assert_eq!(up(Value::Null, 2.into()), UpAxis::PosZ);
        assert_eq!(up("+y".into(), 2.into()), UpAxis::PosY);
        for (own, camera) in [(Value::Null, Value::Null), (Value::Null, 9.into())] {
            assert_eq!(up(own, camera), UpAxis::default());
        }
        for up in UpAxis::ALL {
            assert!(up_axis_name(up).is_some(), "{up:?}");
        }
    }
}
