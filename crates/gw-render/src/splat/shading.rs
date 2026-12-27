//! What a pass of another crate shades splats with, so that they get the
//! colors the viewport shows them in: the shaders its own starts with, and
//! the bind groups they read.

use gw_gpu::compute::{buffer_entries, dispatch_size};
use wgpu::util::DeviceExt as _;

use super::sh_parts::ShPart;
use super::{FrameParams, GpuSplats, MAX_LAYERS, SplatRenderer, soft, sun};
use crate::placement::{LayerGpu, Placement, layer_table};

/// The WGSL of the splat passes (`project.wgsl`, `tonemap.wgsl` and
/// `splat.wgsl`), which has `shade_as`.
pub const SOURCE: &str = super::SOURCE;

/// The bind groups of a compute pass whose entry point shades splats with
/// `shade_as`. Group 1 is the pass's own.
pub struct ShadingGroups {
    /// Group 0: the splats, and how they're shown, with each part of their SH
    /// ([`Self::splats_from`]).
    splats: Vec<(wgpu::BindGroup, u32)>,
    /// Group 2: the sun's shadows and the sky's occlusion.
    pub relight: wgpu::BindGroup,
    /// Group 3: soft selection, which is off.
    pub soft: wgpu::BindGroup,
}

impl ShadingGroups {
    /// Group 0 for shading splats from `first` on, up to the splat returned
    /// with it: a big scene's SH takes several buffers, and each group binds
    /// one.
    pub fn splats_from(&self, first: u32) -> (&wgpu::BindGroup, u32) {
        let (group, end) = self
            .splats
            .iter()
            .find(|&&(_, end)| first < end)
            .expect("the splat is one of those uploaded");
        (group, *end)
    }
}

impl SplatRenderer {
    /// The groups for `pipeline` (whose layout is worked out from its
    /// shader) to shade `splats` as `frame` shows them, but for what it
    /// previews, with the sun shadow and sky occlusion they have now. The
    /// uniforms and layer table are the groups' own, so the frames drawn
    /// meanwhile don't change what a pass over many of them sees.
    pub fn shading_groups(
        &self,
        device: &wgpu::Device,
        pipeline: &wgpu::ComputePipeline,
        splats: &GpuSplats,
        frame: &FrameParams,
    ) -> ShadingGroups {
        let (place, lattice) = Placement::new(None, None, None);
        let groups = dispatch_size(splats.count.div_ceil(256));
        let uniforms = self.frame_uniforms(splats, frame, place, lattice, groups);
        let uniforms = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("splat shading uniforms"),
            contents: bytemuck::bytes_of(&uniforms),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        // The shader binds the whole table, used entries or not.
        let mut table = layer_table(&frame.layers, MAX_LAYERS);
        table.resize(MAX_LAYERS, bytemuck::Zeroable::zeroed());
        let layer_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("splat shading layers"),
            contents: bytemuck::cast_slice::<LayerGpu, u8>(&table),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let layout = pipeline.get_bind_group_layout(0);
        let with_part = |part: &ShPart| {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("splat shading"),
                layout: &layout,
                // Those `shade_as` reads.
                entries: &buffer_entries(&[
                    (0, &uniforms),
                    (1, &splats.centers),
                    (2, &splats.covs),
                    (4, &part.sh),
                    (5, &splats.state),
                    (7, &layer_buffer),
                    (8, &splats.contact_shade),
                    (17, &part.span),
                ]),
            });
            (group, part.end())
        };
        let sky = splats.sky_light.as_ref().and_then(|s| s.shown());
        let relight = sun::relight_group(
            device,
            &pipeline.get_bind_group_layout(2),
            splats.sun.as_ref().map_or(&self.stand_ins.sun, |s| &s.view),
            &self.sun_sampler,
            sky.unwrap_or(&self.stand_ins.sky),
        );
        let (_, soft) = soft::stand_ins(device, &soft::layout(device), pipeline);
        ShadingGroups {
            splats: splats.sh.parts().iter().map(with_part).collect(),
            relight,
            soft,
        }
    }
}
