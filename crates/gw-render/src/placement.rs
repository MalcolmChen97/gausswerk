//! Where the shaders put each splat: its layer's transform, color and crop
//! ([`LayerParams`], and the table of them the GPU reads), and the transform
//! or lattice previewed on the selection ([`Placement`]).

use glam::{Mat3, Mat4};
use gw_core::crop::{Crop, CropShape, CropVolume};
use gw_core::lattice::{Interpolation, Lattice};
use gw_core::soft::SoftField;
use gw_core::{ContactShadowSettings, Layer};

/// How one layer is drawn this frame.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerParams {
    /// Local-to-world transform.
    pub model: Mat4,
    /// Color adjustment applied to linear RGB (`gw_core::ColorAdjust::matrix`).
    pub color: Mat3,
    /// Opacity multiplier.
    pub opacity: f32,
    pub visible: bool,
    pub contact_shadows: ContactShadowSettings,
    /// Follows the scene's lights when splats are relit.
    pub relit: bool,
    /// The scene's light is in its colors already: shown without exposure
    /// or contact shadows (`gw_core::Layer::light_baked`).
    pub light_baked: bool,
    /// Splats outside it aren't drawn (`gw_core::crop`); `None` (or one
    /// turned off) cuts nothing.
    pub crop: Option<Crop>,
}

impl Default for LayerParams {
    fn default() -> Self {
        Self {
            model: Mat4::IDENTITY,
            color: Mat3::IDENTITY,
            opacity: 1.0,
            visible: true,
            contact_shadows: ContactShadowSettings::default(),
            relit: true,
            light_baked: false,
            crop: None,
        }
    }
}

impl LayerParams {
    /// How the document's `layer` is drawn.
    pub fn from_layer(layer: &Layer) -> Self {
        Self {
            model: layer.transform.matrix(),
            color: layer.adjust.matrix(),
            opacity: layer.adjust.opacity,
            visible: layer.is_shown(),
            contact_shadows: layer.contact_shadows,
            relit: layer.relit,
            light_baked: layer.light_baked,
            crop: layer.crop.clone(),
        }
    }
}

/// Mirrors `LayerGpu` in `project.wgsl`. 256 bytes: the splat pass binds
/// 256 of them as a uniform, at most 64 KiB (WebGPU's guaranteed maximum).
///
/// The table holds an entry per layer, then an entry per crop volume
/// ([`layer_table`]): a volume's entry uses only `params.w` and `crop`.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct LayerGpu {
    model: [[f32; 4]; 4],
    model_inv: [[f32; 4]; 4],
    /// A WGSL `mat3x3` pads each column to 16 bytes.
    color: [[f32; 4]; 3],
    /// Opacity, visible, flags; a crop volume's entry: its shape in `w`.
    params: [f32; 4],
    /// A crop volume's entry: layer space to its unit volume, as the rows of
    /// an affine transform (`crop_x/y/z` in WGSL).
    crop: [[f32; 4]; 3],
    /// A layer's entry: where its crop volumes' entries start, and how many
    /// there are (0: not cropped).
    crops: [f32; 4],
}

/// `LayerGpu::params.z` bit: the layer is relit (next to the contact
/// shadow bits, see [`contact_flags`]).
const RELIT: u32 = 8;
/// `LayerGpu::params.z` bit: the layer's light is baked in.
const LIGHT_BAKED: u32 = 16;

impl From<&LayerParams> for LayerGpu {
    fn from(l: &LayerParams) -> Self {
        let flags = contact_flags(l.contact_shadows)
            | if l.relit { RELIT } else { 0 }
            | if l.light_baked { LIGHT_BAKED } else { 0 };
        Self {
            model: l.model.to_cols_array_2d(),
            model_inv: l.model.inverse().to_cols_array_2d(),
            color: [l.color.x_axis, l.color.y_axis, l.color.z_axis]
                .map(|c| c.extend(0.0).to_array()),
            params: [l.opacity, l.visible as u32 as f32, flags as f32, 0.0],
            crop: [[0.0; 4]; 3],
            crops: [0.0; 4],
        }
    }
}

impl From<&CropVolume> for LayerGpu {
    fn from(v: &CropVolume) -> Self {
        let shape = match v.shape {
            CropShape::Box => 1.0,
            CropShape::Sphere => 2.0,
        };
        // Rows of the layer-to-unit matrix.
        let m = v.volume.matrix().inverse().transpose();
        Self {
            params: [0.0, 0.0, 0.0, if v.cut { -shape } else { shape }],
            crop: [m.x_axis, m.y_axis, m.z_axis].map(|r| r.to_array()),
            ..bytemuck::Zeroable::zeroed()
        }
    }
}

/// The layer table for `layers`, at most `max` entries: one per layer (at
/// most `max`), then their crop volumes that are on, as many as fit.
/// A layer whose volumes don't all fit isn't cropped on the GPU.
pub(crate) fn layer_table(layers: &[LayerParams], max: usize) -> Vec<LayerGpu> {
    let layers = &layers[..layers.len().min(max)];
    let mut table: Vec<LayerGpu> = layers.iter().map(LayerGpu::from).collect();
    for (i, l) in layers.iter().enumerate() {
        let volumes: Vec<CropVolume> = l
            .crop
            .iter()
            .flat_map(|c| c.volumes_on().copied())
            .collect();
        if volumes.is_empty() || table.len() + volumes.len() > max {
            continue;
        }
        table[i].crops = [table.len() as f32, volumes.len() as f32, 0.0, 0.0];
        table.extend(volumes.iter().map(LayerGpu::from));
    }
    table
}

/// Room for the most control points a lattice can have (6³ = 216).
pub(crate) const MAX_LATTICE_POINTS: usize = 256;

/// Mirrors `Placement` in `project.wgsl`: a transform or lattice previewed
/// on the selected splats.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Placement {
    preview: [[f32; 4]; 4],
    preview_inv: [[f32; 4]; 4],
    flags: [u32; 4],
    lattice_origin: [f32; 4],
    lattice_inv_size: [f32; 4],
    lattice_dims: [u32; 4],
    /// World to the box's axes; a WGSL `mat3x3` pads each column to 16 bytes.
    lattice_rot_inv: [[f32; 4]; 3],
    /// Soft selection's field: its minimum corner, and 1 / its cell width.
    soft_origin: [f32; 4],
}

/// A lattice's control points, kept out of [`Placement`] because shaders
/// pass that by value. Each shader reads them through its own
/// `lattice_point` function.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct LatticePoints([[f32; 4]; MAX_LATTICE_POINTS]);

impl Placement {
    /// `selection_transform` is a world-space transform previewed on the
    /// selected splats, on top of their layers' transforms; `lattice` bends
    /// them (also in world space) after that. With `soft`, the transform
    /// moves the splats near the selection too (the shader that draws
    /// splats binds its values).
    pub fn new(
        selection_transform: Option<Mat4>,
        lattice: Option<&Lattice>,
        soft: Option<&SoftField>,
    ) -> (Self, LatticePoints) {
        let preview = selection_transform.unwrap_or(Mat4::IDENTITY);
        let soft = soft.filter(|_| selection_transform.is_some());
        let mut place = Self {
            preview: preview.to_cols_array_2d(),
            preview_inv: preview.inverse().to_cols_array_2d(),
            flags: [
                selection_transform.is_some() as u32,
                0,
                soft.is_some() as u32,
                0,
            ],
            lattice_origin: [0.0; 4],
            lattice_inv_size: [0.0; 4],
            lattice_dims: [0; 4],
            lattice_rot_inv: [[0.0; 4]; 3],
            soft_origin: soft.map_or([0.0; 4], |f| f.origin.extend(f.cell.recip()).to_array()),
        };
        let mut points = LatticePoints([[0.0; 4]; MAX_LATTICE_POINTS]);
        if let Some(l) = lattice
            && l.points.len() <= MAX_LATTICE_POINTS
        {
            let [nx, ny, nz] = l.resolution().map(|n| n as u32);
            place.flags[1] = 1;
            place.lattice_origin = l.origin.extend(0.0).to_array();
            place.lattice_inv_size = l.size.recip().extend(0.0).to_array();
            let smooth = l.interpolation == Interpolation::Smooth;
            place.lattice_dims = [nx, ny, nz, smooth as u32];
            let inv = Mat3::from_quat(l.rotation.inverse());
            place.lattice_rot_inv =
                [inv.x_axis, inv.y_axis, inv.z_axis].map(|c| c.extend(0.0).to_array());
            for (dst, p) in points.0.iter_mut().zip(&l.points) {
                *dst = p.extend(0.0).to_array();
            }
        }
        (place, points)
    }
}

/// `LayerGpu::params.z` bits: contact shadow settings (`project.wgsl`).
pub(crate) fn contact_flags(s: ContactShadowSettings) -> u32 {
    s.casts as u32 | (s.receives as u32) << 1 | (s.captured as u32) << 2
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    #[test]
    fn crop_volumes_follow_the_layers_in_the_table() {
        let mut crop = Crop::around(CropShape::Box, Vec3::ZERO, Vec3::ONE);
        crop.volumes.push(CropVolume {
            cut: true,
            ..CropVolume::around(CropShape::Sphere, Vec3::ZERO, Vec3::ONE)
        });
        let cropped = LayerParams {
            crop: Some(crop.clone()),
            ..Default::default()
        };
        let mut off = crop.clone();
        for v in &mut off.volumes {
            v.enabled = false;
        }
        let off = LayerParams {
            crop: Some(off),
            ..Default::default()
        };
        let mut half = crop.clone();
        half.volumes[0].enabled = false;
        let half = LayerParams {
            crop: Some(half),
            ..Default::default()
        };
        let layers = [LayerParams::default(), off, cropped.clone(), half];
        let table = layer_table(&layers, 256);
        assert_eq!(table.len(), 7);
        assert_eq!(table[0].crops, [0.0; 4]);
        assert_eq!(table[1].crops, [0.0; 4]);
        assert_eq!(table[2].crops, [4.0, 2.0, 0.0, 0.0]);
        assert_eq!((table[4].params[3], table[5].params[3]), (1.0, -2.0));
        // Only the volume that's on.
        assert_eq!(table[3].crops, [6.0, 1.0, 0.0, 0.0]);
        assert_eq!(table[6].params[3], -2.0);
        // No room for the volumes: the layer isn't cropped.
        let table = layer_table(&[LayerParams::default(), cropped], 3);
        assert_eq!(table.len(), 2);
        assert_eq!(table[1].crops, [0.0; 4]);
    }

    /// GPU tests skip without an adapter; this checks every shader that
    /// reads the layer table on any machine.
    #[test]
    fn shaders_reading_the_layer_table_validate() {
        let project = include_str!("project.wgsl");
        let sources = [
            (
                "splat",
                include_str!("scene/tonemap.wgsl").to_owned() + include_str!("splat.wgsl"),
            ),
            ("attributes", include_str!("attributes.wgsl").into()),
            ("pick", include_str!("pick.wgsl").into()),
            ("select", include_str!("select.wgsl").into()),
            ("sky", include_str!("sky.wgsl").into()),
            ("sky_light", include_str!("sky_light.wgsl").into()),
        ];
        let capabilities = naga::valid::Capabilities::default()
            | naga::valid::Capabilities::SHADER_FLOAT16_IN_FLOAT32;
        for (name, source) in sources {
            let full = format!("{project}\n{source}");
            let module = naga::front::wgsl::parse_str(&full)
                .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(&full)));
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(), capabilities)
                .validate(&module)
                .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(&full)));
        }
        // Filters go through the check plugins' shaders get.
        crate::filter::check("fn keep(i: u32) -> bool { return splat_selected(i); }").unwrap();
    }
}
