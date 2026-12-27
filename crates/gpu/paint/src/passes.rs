//! Making the previews' compute passes: group 0 is the renderer's
//! (`PreviewStage::inputs`), group 1 the preview's own.

/// A preview's group 1: its parameters, and a buffer of its own.
pub(crate) fn own_layout(device: &wgpu::Device, label: &str) -> wgpu::BindGroupLayout {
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
    let storage = wgpu::BufferBindingType::Storage { read_only: false };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &[
            entry(0, wgpu::BufferBindingType::Uniform),
            entry(1, storage),
        ],
    })
}

/// The passes of `source` at `entries`, on the renderer's group 0 (`stage`)
/// and `own`.
pub(crate) fn pipelines<const N: usize>(
    device: &wgpu::Device,
    label: &str,
    source: String,
    [stage, own]: [&wgpu::BindGroupLayout; 2],
    entries: [&str; N],
) -> [wgpu::ComputePipeline; N] {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(stage), Some(own)],
        immediate_size: 0,
    });
    entries.map(|entry_point| {
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(entry_point),
            layout: Some(&layout),
            module: &module,
            entry_point: Some(entry_point),
            compilation_options: Default::default(),
            cache: None,
        })
    })
}
