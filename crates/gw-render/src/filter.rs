//! Plugins' splat filters on the GPU: the shader of a
//! [`gw_core::SelectionShape::Shader`] selection, assembled from the
//! filter's WGSL and `filter.wgsl`, which writes the selection's hit bitset
//! like the attribute filter does.
//!
//! A filter that doesn't compile mustn't take the app down (wgpu panics on
//! errors nobody catches), so each is validated with naga first, and its
//! pipeline is made inside an error scope. It then hits nothing, and the
//! reason waits in [`FilterPipelines::take_error`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use gw_core::ShaderFilter;

use crate::attributes::SplatLayout;

/// Distinct filters kept compiled; more empties the cache (plugins are
/// meant to change `params`, not `source`).
const MAX_COMPILED: usize = 64;

/// Mirrors `GwFilterParams` in `filter.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FilterParams {
    counts: [u32; 4],
    values: [[f32; 4]; ShaderFilter::MAX_PARAMS],
}

/// The splat buffers a filter reads, and the hit bitset it writes.
pub(crate) struct FilterInputs<'a> {
    pub centers: &'a wgpu::Buffer,
    pub covs: &'a wgpu::Buffer,
    pub sh: &'a wgpu::Buffer,
    pub state: &'a wgpu::Buffer,
    pub layers: &'a wgpu::Buffer,
    pub hits: &'a wgpu::Buffer,
}

/// Compiled filters, shared by all clouds.
pub(crate) struct FilterPipelines {
    /// One layout for every filter: an automatic one would leave out the
    /// bindings a filter doesn't use, and so differ from filter to filter.
    bind_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    params: wgpu::Buffer,
    /// By source; `Err` (why) for those that don't compile, so they aren't
    /// tried again every time. A `Mutex` because the renderer is shared
    /// (`&self`) while filters are compiled on first use.
    compiled: Mutex<HashMap<Arc<str>, Result<wgpu::ComputePipeline, String>>>,
    /// Why the last filter run didn't compile.
    error: Mutex<Option<String>>,
}

impl FilterPipelines {
    pub fn new(device: &wgpu::Device) -> Self {
        let storage = |binding, read_only| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("splat filter"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                storage(1, true),
                storage(2, true),
                storage(3, true),
                storage(4, true),
                storage(5, true),
                storage(6, false),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("splat filter"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("splat filter params"),
            size: size_of::<FilterParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            bind_layout,
            pipeline_layout,
            params,
            compiled: Mutex::default(),
            error: Mutex::default(),
        }
    }

    /// Why the last filter that ran didn't compile, once.
    pub fn take_error(&self) -> Option<String> {
        lock(&self.error).take()
    }

    /// Records `filter` over the splats, adding those it keeps to the hit
    /// bitset (cleared first by the selection if it begins a stroke). One
    /// that doesn't compile records nothing.
    pub fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        filter: &ShaderFilter,
        inputs: FilterInputs<'_>,
        splats: SplatLayout,
    ) {
        let mut compiled = lock(&self.compiled);
        if compiled.len() >= MAX_COMPILED && !compiled.contains_key(&filter.source) {
            compiled.clear();
        }
        let pipeline = compiled
            .entry(Arc::clone(&filter.source))
            .or_insert_with(|| compile(device, &self.pipeline_layout, &filter.source));
        let pipeline = match pipeline {
            Ok(pipeline) => pipeline,
            Err(e) => {
                *lock(&self.error) = Some(e.clone());
                return;
            }
        };
        let mut params = FilterParams {
            counts: [splats.count, splats.groups.0, splats.sh_words, 0],
            values: [[0.0; 4]; ShaderFilter::MAX_PARAMS],
        };
        for (dst, value) in params.values.iter_mut().zip(&filter.params) {
            *dst = *value;
        }
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        // A `fn` rather than a closure: its signature ties the entry's
        // lifetime to the buffer's, which a closure's can't spell out.
        fn entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            }
        }
        // Made per run: filters run once per selection.
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat filter"),
            layout: &self.bind_layout,
            entries: &[
                entry(0, &self.params),
                entry(1, inputs.centers),
                entry(2, inputs.covs),
                entry(3, inputs.sh),
                entry(4, inputs.state),
                entry(5, inputs.layers),
                entry(6, inputs.hits),
            ],
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("splat filter"),
            timestamp_writes: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(splats.groups.0, splats.groups.1, 1);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The whole shader of a filter: its source first, so naga's line numbers
/// are the filter's own.
fn assemble(source: &str) -> String {
    format!(
        "{source}\n{}\n{}",
        include_str!("project.wgsl"),
        include_str!("filter.wgsl")
    )
}

/// Checks a filter's shader with naga: it parses, validates and defines
/// `fn keep(i: u32) -> bool`. The error says what's wrong, with the line.
pub fn check(source: &str) -> Result<(), String> {
    // Without one, naga would complain about the prelude calling it.
    if !source.contains("fn keep") {
        return Err("The filter needs a `fn keep(i: u32) -> bool`.".into());
    }
    let full = assemble(source);
    let module = naga::front::wgsl::parse_str(&full).map_err(|e| e.emit_to_string(&full))?;
    let keep = module
        .functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("keep"));
    let Some((_, keep)) = keep else {
        return Err("The filter needs a `fn keep(i: u32) -> bool`.".into());
    };
    let takes_u32 = keep.arguments.len() == 1
        && matches!(
            module.types[keep.arguments[0].ty].inner,
            naga::TypeInner::Scalar(naga::Scalar::U32)
        );
    let gives_bool = keep.result.as_ref().is_some_and(|r| {
        matches!(
            module.types[r.ty].inner,
            naga::TypeInner::Scalar(naga::Scalar::BOOL)
        )
    });
    if !takes_u32 || !gives_bool {
        return Err("`keep` must be `fn keep(i: u32) -> bool`.".into());
    }
    // The prelude reads the SH as packed halves (`unpack2x16float`, core
    // WGSL, which naga counts as a capability).
    let capabilities =
        naga::valid::Capabilities::default() | naga::valid::Capabilities::SHADER_FLOAT16_IN_FLOAT32;
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), capabilities)
        .validate(&module)
        .map_err(|e| e.emit_to_string(&full))?;
    Ok(())
}

fn compile(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    source: &str,
) -> Result<wgpu::ComputePipeline, String> {
    check(source)?;
    // What naga accepts the device may still refuse (limits, say): caught
    // here rather than by wgpu's panicking default handler.
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("splat filter"),
        source: wgpu::ShaderSource::Wgsl(assemble(source).into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("splat filter"),
        layout: Some(layout),
        module: &module,
        entry_point: Some("gw_cs_keep"),
        compilation_options: Default::default(),
        cache: None,
    });
    // Natively the answer is there at once; on the web it comes later, by
    // which time naga's check has passed it.
    match ready(scope.pop()) {
        Some(Some(error)) => Err(error.to_string()),
        _ => Ok(pipeline),
    }
}

/// `future`'s output if it's ready without waiting.
fn ready<F: Future>(future: F) -> Option<F::Output> {
    let mut future = std::pin::pin!(future);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    match future.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(output) => Some(output),
        std::task::Poll::Pending => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use glam::{Mat4, Vec3};
    use gw_core::attributes::{Attribute, AttributeFilter, OPEN, References, Rule};
    use gw_core::{SelectionShape, ShaderFilter};

    use crate::attributes::tests::{differing, hits_of, random_doc};
    use crate::radix_sort::tests::device;

    fn shader(source: &str, params: Vec<[f32; 4]>) -> SelectionShape {
        SelectionShape::Shader(Arc::new(ShaderFilter {
            source: source.into(),
            params,
        }))
    }

    fn count(hits: &[u32]) -> u32 {
        hits.iter().map(|w| w.count_ones()).sum()
    }

    #[test]
    fn filters_see_what_the_attribute_filter_sees() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let doc = random_doc(4000);
        // The same rule both ways: the prelude's opacity and color are the
        // attribute filter's.
        let rules = vec![
            Rule::new(Attribute::Opacity, 0.5, OPEN),
            Rule::new(Attribute::Red, 0.3, 0.8),
        ];
        let filter = AttributeFilter {
            rules,
            references: References::default(),
        };
        let (expected, _) = hits_of(
            &device,
            &queue,
            &doc,
            SelectionShape::Attributes(filter.into()),
        );
        let source = "fn keep(i: u32) -> bool {
            let c = splat_color(i);
            return splat_opacity(i) >= param(0u).x && c.r >= param(0u).y && c.r <= param(0u).z;
        }";
        let (hits, renderer) = hits_of(
            &device,
            &queue,
            &doc,
            shader(source, vec![[0.5, 0.3, 0.8, 0.0]]),
        );
        assert!(renderer.take_filter_error().is_none());
        assert!(count(&hits) > 100, "{}", count(&hits));
        assert_eq!(differing(&hits, &expected), 0);
    }

    #[test]
    fn filters_place_splats_in_the_world_and_skip_unselectable_ones() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let doc = random_doc(4000);
        let source = "fn keep(i: u32) -> bool {
            return splat_position(i).x > param(0u).x && (splat_layer_index(i) == 1u || splat_selected(i));
        }";
        let (hits, _) = hits_of(&device, &queue, &doc, shader(source, vec![[2.0; 4]]));
        let mut expected = vec![0u32; doc.splats.len().div_ceil(32)];
        for i in 0..doc.splats.len() {
            let layer = usize::from(doc.layer_of[i]);
            let model: Mat4 = doc.layers[layer].transform.matrix();
            let x = model
                .transform_point3(Vec3::from(doc.splats.positions[i]))
                .x;
            let wanted = layer == 1 || doc.state[i].is_selected();
            if doc.is_selectable(i) && x > 2.0 && wanted {
                expected[i / 32] |= 1 << (i % 32);
            }
        }
        assert!(count(&expected) > 100);
        // Rounding may put a splat right at the threshold on either side.
        assert!(differing(&hits, &expected) <= 2);
    }

    #[test]
    fn a_filter_that_does_not_compile_hits_nothing_and_says_why() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let doc = random_doc(500);
        let (hits, renderer) = hits_of(
            &device,
            &queue,
            &doc,
            shader("fn keep(i: u32) -> bool { return nope; }", vec![]),
        );
        assert_eq!(count(&hits), 0);
        let error = renderer.take_filter_error().expect("an error");
        assert!(error.contains("nope"), "{error}");
        // Reported once.
        assert!(renderer.take_filter_error().is_none());
        // Without `keep`, or with another signature.
        let missing = super::check("fn other() {}").unwrap_err();
        assert!(missing.contains("fn keep"), "{missing}");
        let wrong = super::check("fn keep(i: f32) -> bool { return true; }").unwrap_err();
        assert!(wrong.contains("fn keep(i: u32) -> bool"), "{wrong}");
    }
}
