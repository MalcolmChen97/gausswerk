//! The splats' part of the sun's shadow map for relighting (`scene::sun`
//! runs it): drawing the splats into the map, and binding the finished map
//! (splats and meshes) for `cs_project`, which looks each relit splat up in
//! it (`sun_visibility` in `splat.wgsl`).

use glam::Mat4;

use super::{FrameParams, GpuSplats, SplatRenderer, Uniforms, make_bind_group};
use crate::placement::Placement;
use crate::relight::{RelightGpu, SunShadowParams};

/// Width and height of the sun's shadow map.
pub(crate) const SUN_MAP_SIZE: u32 = 4096;

/// The sun's shadow map as `cs_project` binds it.
pub(super) struct SplatSun {
    pub params: SunShadowParams,
    pub project_group: wgpu::BindGroup,
}

/// An orthographic view looking along the sun's light.
pub(crate) struct SunView {
    pub view: Mat4,
    pub proj: Mat4,
    /// Depth 1 is this far from the eye.
    pub far: f32,
}

/// Group 2 of the splat render pipelines: the sun's shadow map and its
/// comparison sampler.
pub(super) fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("splat sun layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                count: None,
            },
        ],
    })
}

/// Filters the comparisons (2 × 2 texels each).
pub(super) fn sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("splat sun"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        compare: Some(wgpu::CompareFunction::LessEqual),
        ..Default::default()
    })
}

/// Group 2 without a shadow map (`Relight::shadow` says not to use it):
/// for the render pipelines and for `cs_project`, whose layout is its own.
pub(super) fn stand_ins(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    project: &wgpu::ComputePipeline,
    sampler: &wgpu::Sampler,
) -> (wgpu::BindGroup, wgpu::BindGroup) {
    let view = device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("no sun shadow"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: super::sky::OCCLUDER_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default());
    (
        sun_group(device, layout, &view, sampler),
        sun_group(device, &project.get_bind_group_layout(2), &view, sampler),
    )
}

fn sun_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("splat sun"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

impl SplatRenderer {
    /// Relit splats look themselves up in `map` (a [`SUN_MAP_SIZE`]² depth
    /// map, as `params` says) from now on; `None`: no sun shadows.
    pub(crate) fn set_sun_shadow(
        &self,
        device: &wgpu::Device,
        splats: &mut GpuSplats,
        map: Option<(&wgpu::TextureView, SunShadowParams)>,
    ) {
        let Some((view, params)) = map else {
            splats.sun = None;
            return;
        };
        // The map's version is in the uniforms, so a new one shades the
        // splats again.
        if splats.sun.as_ref().is_some_and(|s| s.params == params) {
            return;
        }
        let project = self.project_pipeline.get_bind_group_layout(2);
        splats.sun = Some(SplatSun {
            params,
            project_group: sun_group(device, &project, view, &self.sun_sampler),
        });
    }

    /// Records the splats of casting layers, placed as `frame` places them,
    /// into `target` (cleared first; [`SUN_MAP_SIZE`]², `OCCLUDER_FORMAT`),
    /// seen along the sun as `view`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_sun_occluders(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        splats: &mut GpuSplats,
        frame: &FrameParams,
        view: &SunView,
        target: &wgpu::TextureView,
    ) {
        // Normally written by `prepare` later this frame, which may not run.
        super::write_layers(queue, splats, frame);
        let (count, sh_words) = (splats.count, splats.sh_words);
        let GpuSplats {
            sun_occluder,
            centers,
            covs,
            sort,
            sh,
            state,
            selection,
            layers,
            sky_shade,
            ..
        } = splats;
        // Its own uniforms: `prepare` writes the main ones later, and every
        // pass of a submission sees the last write.
        let (uniforms_buffer, bind_group) = sun_occluder.get_or_insert_with(|| {
            let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("splat sun occluder uniforms"),
                size: size_of::<Uniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            // `order` is unused: the sun pass draws every splat.
            let bind_group = make_bind_group(
                device,
                "splat sun occluder",
                &self.bind_group_layout,
                &[
                    &uniforms,
                    centers,
                    covs,
                    &sort.values,
                    sh,
                    state,
                    &selection.hits,
                    layers,
                    sky_shade,
                ],
            );
            (uniforms, bind_group)
        });
        let (place, lattice) =
            Placement::new(frame.selection_transform, frame.selection_lattice.as_ref());
        let uniforms = Uniforms {
            view: view.view.to_cols_array_2d(),
            proj: view.proj.to_cols_array_2d(),
            eye: view.view.inverse().w_axis.to_array(),
            viewport: [SUN_MAP_SIZE as f32; 2],
            occlusion: [0.0; 2],
            // Linear output (none is written), SH degree 0 (only alpha matters).
            flags: [0, 0, sh_words, frame.mip_filter as u32],
            selection: [0, 0, 0, 1],
            range: [0.0; 4],
            paint: [0.0; 4],
            paint_opacity: [0.0; 4],
            // All casting layers; the seed only has to differ from the sky's.
            sky: [0.0, 1.0 / view.far, 3.0, 1000.0],
            prepass: [0; 4],
            relight: RelightGpu::new(None, None),
            place,
            lattice,
        };
        queue.write_buffer(uniforms_buffer, 0, bytemuck::bytes_of(&uniforms));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("splat sun occluders"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: target,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if count > 0 {
            pass.set_pipeline(&self.occluder_pipeline);
            pass.set_bind_group(0, &*bind_group, &[]);
            pass.set_bind_group(1, &self.no_occluder, &[]);
            pass.set_bind_group(2, &self.no_sun, &[]);
            pass.draw(0..4, 0..count);
        }
    }
}
