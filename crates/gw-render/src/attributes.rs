//! Selecting splats by their attributes on the GPU (`attributes.wgsl`): the
//! filter of a [`gw_core::SelectionShape::Attributes`] selection, which
//! writes the selection's hit bitset, and histograms of every attribute,
//! read back like a selection.

use gw_core::attributes::{
    Attribute, AttributeFilter, BINS, Histogram, HistogramRequest, Histograms, MAX_RULES,
    References, oklab, widen,
};
use gw_gpu::readback::Readback;

use crate::splat::sh_parts::{ShPart, ShParts, ShSplit};

/// The WGSL of the attribute passes.
pub(crate) const SOURCE: &str = concat!(
    include_str!("project.wgsl"),
    include_str!("attributes.wgsl")
);

/// Per attribute: below the domain, the bins, above it.
const SLOTS: usize = BINS + 2;
const ATTRIBUTES: usize = Attribute::COUNT;
/// The histogram buffer: the values' ranges (two words per attribute), then
/// the counts of all splats and of the selected ones.
const HISTOGRAM_WORDS: usize = 2 * ATTRIBUTES + 2 * ATTRIBUTES * SLOTS;

/// Mirrors `AttributeParams` in `attributes.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct AttributeParams {
    up: [f32; 4],
    center: [f32; 4],
    lab: [f32; 4],
    counts: [u32; 4],
    rule_count: [u32; 4],
    scope: [u32; 4],
    rules: [[f32; 4]; MAX_RULES],
    domains: [[f32; 4]; 16],
}

/// What the shaders need to know about the uploaded splats.
#[derive(Clone, Copy)]
pub(crate) struct SplatLayout {
    pub count: u32,
    /// Workgroups of a dispatch over the splats (`dispatch_size`).
    pub groups: (u32, u32),
    /// How the SH is divided, whose parts a pass is dispatched with.
    pub sh_split: ShSplit,
    /// u32 words per splat in the SH.
    pub sh_words: u32,
    pub sh_degree: u32,
}

impl SplatLayout {
    /// Records a dispatch over the splats into `pass` with each of `groups`,
    /// which bind the SH's parts in their order.
    pub(crate) fn dispatch(self, pass: &mut wgpu::ComputePass<'_>, groups: &[wgpu::BindGroup]) {
        for (group, (x, y)) in groups.iter().zip(self.sh_split.dispatches(self.count)) {
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(x, y, 1);
        }
    }
}

impl AttributeParams {
    /// Over the splats of `layer`, or of any layer for `None`.
    fn new(references: &References, splats: SplatLayout, layer: Option<u16>) -> Self {
        let coeffs = (splats.sh_degree + 1) * (splats.sh_degree + 1);
        Self {
            up: references.up.extend(0.0).to_array(),
            center: references.center.extend(0.0).to_array(),
            lab: oklab(references.color)
                .extend(references.lightness)
                .to_array(),
            counts: [splats.count, splats.groups.0, splats.sh_words, coeffs],
            rule_count: [0; 4],
            scope: [layer.map_or(u32::MAX, u32::from), 0, 0, 0],
            rules: [[0.0; 4]; MAX_RULES],
            domains: [[0.0; 4]; 16],
        }
    }
}

/// The attribute shaders, shared by all clouds.
pub(crate) struct AttributePipelines {
    filter: wgpu::ComputePipeline,
    bounds: wgpu::ComputePipeline,
    histogram: wgpu::ComputePipeline,
}

impl AttributePipelines {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("attributes.wgsl"),
            source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
        });
        // `layout: None`: each gets the layout of just the bindings it uses.
        let compute = |label, entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Self {
            filter: compute("attribute filter", "cs_filter"),
            bounds: compute("attribute bounds", "cs_bounds"),
            histogram: compute("attribute histogram", "cs_histogram"),
        }
    }
}

/// The splat buffers the attribute shaders read, and the hit bitset the
/// filter writes.
pub(crate) struct AttributeInputs<'a> {
    pub centers: &'a wgpu::Buffer,
    pub covs: &'a wgpu::Buffer,
    pub sh: &'a ShParts,
    pub state: &'a wgpu::Buffer,
    pub layers: &'a wgpu::Buffer,
    pub hits: &'a wgpu::Buffer,
}

/// Per-cloud buffers of the attribute shaders.
pub(crate) struct AttributeBuffers {
    /// Separate parameters for the filter and the histograms, which may
    /// both run in one frame (a buffer written twice before a submission
    /// holds the last write for both).
    filter_params: wgpu::Buffer,
    histogram_params: wgpu::Buffer,
    histogram: wgpu::Buffer,
    /// One per part of the SH, as the next two.
    filter_bind_groups: Vec<wgpu::BindGroup>,
    bounds_bind_groups: Vec<wgpu::BindGroup>,
    histogram_bind_groups: Vec<wgpu::BindGroup>,
    readback: Readback,
    /// The request whose answer is being read back, or (with no splats to
    /// count) answered at the next poll.
    asked: Option<HistogramRequest>,
    empty: bool,
}

impl AttributeBuffers {
    pub(crate) fn new(
        device: &wgpu::Device,
        pipelines: &AttributePipelines,
        inputs: AttributeInputs<'_>,
    ) -> Self {
        let uniform = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size_of::<AttributeParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let filter_params = uniform("attribute filter params");
        let histogram_params = uniform("attribute histogram params");
        let bytes = (HISTOGRAM_WORDS * 4) as u64;
        let histogram = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("attribute histograms"),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = |label, pipeline: &wgpu::ComputePipeline, list: &[(u32, &wgpu::Buffer)]| {
            let layout = pipeline.get_bind_group_layout(0);
            let with_part = |part: &ShPart| {
                let part = [(3, &part.sh), (8, &part.span)];
                let entries = gw_gpu::compute::buffer_entries(&[list, &part].concat());
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(label),
                    layout: &layout,
                    entries: &entries,
                })
            };
            inputs.sh.parts().iter().map(with_part).collect::<Vec<_>>()
        };
        let splats = [
            (1, inputs.centers),
            (2, inputs.covs),
            (4, inputs.state),
            (5, inputs.layers),
        ];
        let filter = [&[(0, &filter_params)], &splats[..], &[(6, inputs.hits)]].concat();
        let counting = [&[(0, &histogram_params)], &splats[..], &[(7, &histogram)]].concat();
        Self {
            filter_bind_groups: bind("attribute filter", &pipelines.filter, &filter),
            bounds_bind_groups: bind("attribute bounds", &pipelines.bounds, &counting),
            histogram_bind_groups: bind("attribute histogram", &pipelines.histogram, &counting),
            readback: Readback::new(device, "attribute histogram readback", bytes),
            filter_params,
            histogram_params,
            histogram,
            asked: None,
            empty: false,
        }
    }

    /// Records the filter, which adds the splats of `layer` (any layer's for
    /// `None`) passing it to the hit bitset (cleared first by the selection
    /// if it begins a stroke).
    pub(crate) fn encode_filter(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &AttributePipelines,
        (filter, layer): (&AttributeFilter, Option<u16>),
        splats: SplatLayout,
    ) {
        let mut params = AttributeParams::new(&filter.references, splats, layer);
        let rules = filter.rules.iter().take(MAX_RULES);
        params.rule_count[0] = rules.len() as u32;
        for (dst, rule) in params.rules.iter_mut().zip(rules) {
            let flags = rule.invert as u32 | (rule.wrapped() as u32) << 1;
            *dst = [
                rule.min,
                rule.max,
                rule.attribute.index() as f32,
                flags as f32,
            ];
        }
        queue.write_buffer(&self.filter_params, 0, bytemuck::bytes_of(&params));
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("attribute filter"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&pipelines.filter);
        splats.dispatch(&mut pass, &self.filter_bind_groups);
    }

    pub(crate) fn busy(&self) -> bool {
        self.asked.is_some()
    }

    /// Records counting the histograms of `layer`'s splats (any layer's for
    /// `None`) and copying them for readback. Ignored while earlier ones
    /// are still being read back.
    pub(crate) fn encode_histograms(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &AttributePipelines,
        (request, layer): (&HistogramRequest, Option<u16>),
        splats: SplatLayout,
    ) {
        if self.busy() {
            return;
        }
        self.asked = Some(request.clone());
        if splats.count == 0 {
            self.empty = true;
            return;
        }
        let mut params = AttributeParams::new(&request.references, splats, layer);
        for (dst, domain) in params.domains.iter_mut().zip(&request.domains) {
            *dst = match domain {
                Some([lo, hi]) => [*lo, *hi, 0.0, 0.0],
                None => [0.0, 0.0, 1.0, 0.0],
            };
        }
        queue.write_buffer(&self.histogram_params, 0, bytemuck::bytes_of(&params));
        encoder.clear_buffer(&self.histogram, 0, None);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("attribute histograms"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipelines.bounds);
            splats.dispatch(&mut pass, &self.bounds_bind_groups);
            pass.set_pipeline(&pipelines.histogram);
            splats.dispatch(&mut pass, &self.histogram_bind_groups);
        }
        self.readback.copy(encoder, &self.histogram);
    }

    /// Starts mapping the staging buffer if last frame copied into it.
    pub(crate) fn start_readback(&mut self) {
        self.readback.start();
    }

    /// The histograms asked for last, once they have been read back.
    pub(crate) fn poll(&mut self, device: &wgpu::Device) -> Option<Histograms> {
        if std::mem::take(&mut self.empty) {
            let request = self.asked.take()?;
            return Some(decode(&[0; HISTOGRAM_WORDS], &request));
        }
        self.asked.as_ref()?;
        let bytes = self.readback.poll(device)?;
        let request = self.asked.take()?;
        let words: Vec<u32> = bytemuck::pod_collect_to_vec(&bytes);
        Some(decode(&words, &request))
    }
}

/// Inverse of `ordered` in `attributes.wgsl`.
fn unordered(u: u32) -> f32 {
    if u & 0x8000_0000 != 0 {
        f32::from_bits(u & 0x7fff_ffff)
    } else {
        f32::from_bits(!u)
    }
}

/// Turns the histogram buffer's words into [`Histograms`].
fn decode(words: &[u32], request: &HistogramRequest) -> Histograms {
    let all_at = 2 * ATTRIBUTES;
    let selected_at = all_at + ATTRIBUTES * SLOTS;
    let histograms = (0..ATTRIBUTES)
        .map(|a| {
            let (lo, hi) = (words[2 * a], words[2 * a + 1]);
            let range = (hi != 0).then(|| [unordered(!lo), unordered(hi)]);
            let domain = widen(request.domains[a].or(range).unwrap_or([0.0, 1.0]));
            let all = &words[all_at + a * SLOTS..][..SLOTS];
            let selected = &words[selected_at + a * SLOTS..][..SLOTS];
            Histogram {
                domain,
                range,
                all: all[1..=BINS].to_vec(),
                selected: selected[1..=BINS].to_vec(),
                outside: [all[0], all[SLOTS - 1]],
                outside_selected: [selected[0], selected[SLOTS - 1]],
            }
        })
        .collect();
    Histograms {
        tag: request.tag,
        histograms,
    }
}

#[cfg(test)]
pub(crate) mod tests;
