//! Where a feature changes how splats are drawn while the user works, before
//! the document changes: the splats a stroke hit so far are drawn recolored
//! ([`Recolor`]), all alike or each toward colors of its own, which the
//! feature's passes work out on the GPU ([`SplatPreview`]).
//!
//! The colors go in the buffer the hits are in, which the shader that draws
//! splats binds anyway: it has no room for another one (WebGPU guarantees 8
//! storage buffers a stage). They're changed ahead of the light, exposure and
//! tints, so a relit splat is lit in the color it's given.
//!
//! What moves splats isn't here: selecting, picking and shadows have to
//! agree on where a splat is, so the renderer places them itself, as the
//! document's edits do (`crate::placement`).

use glam::Vec3;
use gw_gpu::compute::buffer_entries;

use super::sh_parts::ShPart;
use super::{FrameParams, GpuSplats, SplatRenderer};
use crate::selection::{SelectFrame, SurfaceKey};

/// The WGSL a preview's passes start with: the splats and the stroke's hits
/// in group 0 ([`PreviewStage::inputs`]), and functions reading them.
pub const SOURCE: &str = concat!(
    include_str!("../project.wgsl"),
    include_str!("preview.wgsl")
);

/// How the splats a stroke hit so far are drawn while it goes on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Recolor {
    /// How far they go from their look to this one, 0 to 1.
    pub strength: f32,
    /// Each goes only as far as its weight in the stroke
    /// ([`crate::SelectionRequest::falloff`]).
    pub weighted: bool,
    /// Only the selected ones among them change.
    pub only_selected: bool,
    /// What color they go toward; `None` leaves it.
    pub color: Option<ColorGoal>,
    /// The opacity they go toward, as seen; `None` leaves it.
    pub opacity: Option<f32>,
}

/// What color a [`Recolor`] goes toward (colors as displayed, 0 to 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColorGoal {
    /// This color. A splat all the way there loses `flatten` (0 to 1) of its
    /// view-dependent color.
    Color { color: Vec3, flatten: f32 },
    /// This color's hue and saturation, at each splat's own brightness.
    Tint { color: Vec3, flatten: f32 },
    /// Each splat's own, written by a [`SplatPreview`]'s passes. One they
    /// gave none is drawn as it is.
    PerSplat,
}

/// A `Recolor` as `splat.wgsl`'s uniforms hold it.
#[derive(Clone, Copy, Default)]
pub(super) struct RecolorGpu {
    pub on: bool,
    pub only_selected: bool,
    /// `Uniforms::recolor`.
    pub color: [f32; 4],
    /// `Uniforms::recolor_goal`.
    pub goal: [f32; 4],
}

impl From<&Recolor> for RecolorGpu {
    fn from(r: &Recolor) -> Self {
        let (kind, color, flatten) = match r.color {
            None => (0.0, Vec3::ZERO, 0.0),
            Some(ColorGoal::Color { color, flatten }) => (1.0, color, flatten),
            Some(ColorGoal::Tint { color, flatten }) => (2.0, color, flatten),
            Some(ColorGoal::PerSplat) => (3.0, Vec3::ZERO, 0.0),
        };
        Self {
            on: true,
            only_selected: r.only_selected,
            color: color.extend(r.strength).to_array(),
            goal: [
                // Below 0: leave the opacity.
                r.opacity.unwrap_or(-1.0),
                kind,
                r.weighted as u32 as f32,
                flatten,
            ],
        }
    }
}

/// A feature's passes that change how splats are drawn, given to
/// [`SplatRenderer::prepare_previewed`].
pub trait SplatPreview {
    /// Records this frame's passes, once its selection step
    /// ([`FrameParams::selection`]) has marked its hits and before the splats
    /// are shaded. Returns whether they changed what's drawn, so that the
    /// splats are shaded again. Called every frame there are splats, with
    /// or without a stroke.
    fn encode(&mut self, stage: &mut PreviewStage<'_>) -> bool;
}

/// What a [`SplatPreview`]'s passes work with in a frame.
pub struct PreviewStage<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub encoder: &'a mut wgpu::CommandEncoder,
    pub frame: &'a FrameParams,
    pub(super) renderer: &'a SplatRenderer,
    pub(super) splats: &'a mut GpuSplats,
    pub(super) select_frame: &'a SelectFrame<'a>,
    /// Makes the key of the surface image, only when it's asked for: it
    /// copies the layer table.
    pub(super) surface_key: &'a dyn Fn() -> SurfaceKey,
}

impl PreviewStage<'_> {
    /// The splats' [`GpuSplats::id`]: what a preview keeps between frames
    /// is of no use for another one's.
    pub fn id(&self) -> u64 {
        self.splats.id()
    }

    /// Words of hit bits (`stage.hits_at.w` in the shaders).
    pub fn hit_words(&self) -> u32 {
        self.splats.capacity.div_ceil(32).max(1)
    }

    /// The SH degree the splats' buffers hold.
    pub fn sh_degree(&self) -> u32 {
        self.splats.sh_degree
    }

    /// Group 0 of the passes, whose shaders start with [`SOURCE`] and whose
    /// layouts with [`SplatRenderer::preview_layout`], written for this frame.
    pub fn inputs(&mut self) -> StageInputs {
        let params = StageParams::new(self.splats, self.frame);
        let device = self.device;
        let layout = &self.renderer.preview_layout;
        let inputs = match self.splats.preview.take() {
            Some(inputs) => inputs,
            None => PreviewInputs::new(device, layout, self.splats),
        };
        self.queue
            .write_buffer(&inputs.params, 0, bytemuck::bytes_of(&params));
        let groups = inputs.groups.clone();
        self.splats.preview = Some(inputs);
        groups
    }

    /// The splat seen at each pixel, a viewport-sized `R32Uint` texture to
    /// copy from: of the splats' fragments there at least
    /// `SURFACE_ALPHA` opaque, the nearest one's, as `u32::MAX - index`
    /// (0: none). Drawn now, unless it's there from an earlier frame like
    /// this one.
    pub fn seen(&mut self) -> wgpu::Texture {
        let (renderer, frame) = (self.renderer, self.select_frame);
        let key = (self.surface_key)();
        renderer.draw_surface(self.device, self.encoder, self.splats, frame, key);
        let targets = self
            .splats
            .selection
            .targets(self.device, &renderer.select, frame.size());
        targets.ids.clone()
    }

    /// The size of [`Self::seen`]: the viewport in whole pixels, at least
    /// 1 × 1.
    pub fn size(&self) -> [u32; 2] {
        self.select_frame.size()
    }
}

/// Group 0 of a preview's passes, with each part of the splats' SH bound: a
/// big scene's SH takes more than one buffer can hold.
#[derive(Clone)]
pub struct StageInputs(Vec<wgpu::BindGroup>);

impl StageInputs {
    /// For a pass that doesn't read the SH (`sh_half`).
    pub fn any(&self) -> &wgpu::BindGroup {
        &self.0[0]
    }

    /// For one that does: it's dispatched over everything with each of
    /// these, and does the splats whose SH is bound (`in_part`). There's one
    /// unless the scene is big.
    pub fn parts(&self) -> &[wgpu::BindGroup] {
        &self.0
    }
}

/// Mirrors `Stage` in `preview.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct StageParams {
    view: [[f32; 4]; 4],
    proj: [[f32; 4]; 4],
    eye: [f32; 4],
    viewport: [f32; 4],
    splats: [u32; 4],
    hits_at: [u32; 4],
    flags: [u32; 4],
}

impl StageParams {
    fn new(splats: &GpuSplats, frame: &FrameParams) -> Self {
        let [w, h] = frame.viewport_px;
        let hits = &splats.selection;
        Self {
            view: frame.view.to_cols_array_2d(),
            proj: frame.proj.to_cols_array_2d(),
            eye: frame.view.inverse().w_axis.to_array(),
            viewport: [w, h, 0.0, 0.0],
            splats: [
                splats.count,
                splats.sh_words,
                (splats.sh_degree + 1).pow(2),
                frame.max_sh_degree.min(splats.sh_degree),
            ],
            hits_at: [
                hits.weights_at,
                hits.colors_at,
                hits.bases_at,
                splats.capacity.div_ceil(32).max(1),
            ],
            flags: [
                frame.recolor.is_some_and(|r| r.only_selected) as u32,
                0,
                0,
                0,
            ],
        }
    }
}

/// A cloud's group 0 for previews' passes, made on first use.
pub(super) struct PreviewInputs {
    params: wgpu::Buffer,
    groups: StageInputs,
}

impl PreviewInputs {
    fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, splats: &GpuSplats) -> Self {
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("splat preview stage"),
            size: size_of::<StageParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let with_part = |part: &ShPart| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("splat preview stage"),
                layout,
                entries: &buffer_entries(&[
                    (0, &params),
                    (1, &splats.layers),
                    (2, &splats.centers),
                    (3, &part.sh),
                    (4, &splats.state),
                    (5, &splats.selection.hits),
                    (6, &part.span),
                ]),
            })
        };
        let groups = StageInputs(splats.sh.parts().iter().map(with_part).collect());
        Self { params, groups }
    }
}

/// The layout of [`PreviewStage::inputs`].
pub(super) fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let storage = |read_only| wgpu::BufferBindingType::Storage { read_only };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("splat preview stage"),
        entries: &[
            entry(0, wgpu::BufferBindingType::Uniform),
            entry(1, storage(true)),
            entry(2, storage(true)),
            entry(3, storage(true)),
            entry(4, storage(true)),
            entry(5, storage(false)),
            entry(6, wgpu::BufferBindingType::Uniform),
        ],
    })
}
