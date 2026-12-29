//! Plugins' per-splat shaders on the GPU, assembled from the plugin's WGSL
//! and `filter.wgsl`: filters (the shader of a
//! [`gw_core::SelectionShape::Shader`] selection), which write the
//! selection's hit bitset like the attribute filter does, values
//! ([`gw_core::ShaderValues`]), which write an `f32` per splat, and colors
//! ([`gw_core::ShaderColors`]), which change the drawn splats' colors.
//!
//! A shader that doesn't compile mustn't take the app down (wgpu panics on
//! errors nobody catches), so each is validated with naga first, and its
//! pipeline is made inside an error scope. A filter then hits nothing and
//! colors change nothing, and the reason waits in
//! [`FilterPipelines::take_error`]; values get the reason instead of an
//! answer.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use gw_core::{ShaderColors, ShaderFilter, ShaderValues};

use crate::attributes::SplatLayout;
use crate::splat::sh_parts::{ShPart, ShParts};

/// Distinct filters kept compiled; more empties the cache (plugins are
/// meant to change `params`, not `source`).
const MAX_COMPILED: usize = 64;

/// Mirrors `GwFilterParams` in `filter.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FilterParams {
    counts: [u32; 4],
    draw: [u32; 4],
    /// x: only splats of this layer are asked; `u32::MAX`: any layer's.
    scope: [u32; 4],
    values: [[f32; 4]; ShaderFilter::MAX_PARAMS],
}

/// The splat buffers a shader reads, and what it writes: a filter the hit
/// bitset, values an `f32` per splat, colors the projected splats
/// (`projected_out` in `splat.wgsl`).
pub(crate) struct FilterInputs<'a> {
    pub centers: &'a wgpu::Buffer,
    pub covs: &'a wgpu::Buffer,
    pub sh: &'a ShParts,
    pub state: &'a wgpu::Buffer,
    pub layers: &'a wgpu::Buffer,
    pub output: &'a wgpu::Buffer,
}

/// How [`FilterPipelines::encode_colors`] finds and draws the splats.
pub(crate) struct ColorDraw {
    /// Where `projected_out`'s records start (`u.prepass.z` in `splat.wgsl`).
    pub records: u32,
    /// The render target is sRGB, so the projected colors are linear.
    pub srgb_target: bool,
    /// Highlight selected splats ([`crate::FrameParams::tint_selected`]).
    pub tint_selected: bool,
    /// In this color ([`crate::FrameParams::selection_color`]).
    pub selection_color: glam::Vec3,
}

/// What a plugin's shader works out per splat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    /// `fn keep(i: u32) -> bool`: a filter.
    Keep,
    /// `fn value(i: u32) -> f32`.
    Value,
    /// `fn color(i: u32) -> vec4<f32>`.
    Color,
}

impl Kind {
    fn function(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Value => "value",
            Self::Color => "color",
        }
    }

    fn signature(self) -> &'static str {
        match self {
            Self::Keep => "fn keep(i: u32) -> bool",
            Self::Value => "fn value(i: u32) -> f32",
            Self::Color => "fn color(i: u32) -> vec4<f32>",
        }
    }

    fn result(self) -> naga::TypeInner {
        match self {
            Self::Keep => naga::TypeInner::Scalar(naga::Scalar::BOOL),
            Self::Value => naga::TypeInner::Scalar(naga::Scalar::F32),
            Self::Color => naga::TypeInner::Vector {
                size: naga::VectorSize::Quad,
                scalar: naga::Scalar::F32,
            },
        }
    }

    /// The entry point's file, appended to the prelude.
    fn entry_source(self) -> &'static str {
        match self {
            Self::Keep => include_str!("filter_keep.wgsl"),
            Self::Value => include_str!("filter_value.wgsl"),
            Self::Color => include_str!("filter_color.wgsl"),
        }
    }

    fn entry_point(self) -> &'static str {
        match self {
            Self::Keep => "gw_cs_keep",
            Self::Value => "gw_cs_value",
            Self::Color => "gw_cs_color",
        }
    }
}

/// A compiled shader, or why it didn't compile.
type Compiled = Result<wgpu::ComputePipeline, String>;

/// A plugin's shader, either kind.
#[derive(Clone, Copy)]
struct Shader<'a> {
    kind: Kind,
    source: &'a Arc<str>,
    params: &'a [[f32; 4]],
    /// [`FilterParams::draw`].
    draw: [u32; 4],
    /// The layer whose splats are asked; `None`: every layer's.
    layer: Option<u16>,
}

/// Compiled plugin shaders of every kind, shared by all clouds.
pub(crate) struct FilterPipelines {
    /// One layout for every shader: an automatic one would leave out the
    /// bindings a shader doesn't use, and so differ from shader to shader.
    bind_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    /// One per kind: a filter, values and colors may all run in one frame
    /// (a buffer written twice before a submission holds the last write for
    /// both).
    params: wgpu::Buffer,
    value_params: wgpu::Buffer,
    color_params: wgpu::Buffer,
    /// By kind and source; `Err` (why) for those that don't compile, so
    /// they aren't tried again every time. A `Mutex` because the renderer
    /// is shared (`&self`) while shaders are compiled on first use.
    compiled: Mutex<HashMap<(Kind, Arc<str>), Compiled>>,
    /// Why the last filter (or colors) run didn't compile.
    error: Mutex<Option<String>>,
}

impl FilterPipelines {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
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
        let uniform = |binding| entry(binding, wgpu::BufferBindingType::Uniform);
        let storage =
            |binding, read_only| entry(binding, wgpu::BufferBindingType::Storage { read_only });
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("splat filter"),
            entries: &[
                uniform(0),
                storage(1, true),
                storage(2, true),
                storage(3, true),
                storage(4, true),
                storage(5, true),
                storage(6, false),
                uniform(7),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("splat filter"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        let params = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size_of::<FilterParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Self {
            bind_layout,
            pipeline_layout,
            params: params("splat filter params"),
            value_params: params("splat value params"),
            color_params: params("splat color params"),
            compiled: Mutex::default(),
            error: Mutex::default(),
        }
    }

    /// Why the last filter that ran didn't compile, once; or colors, the
    /// first time they ran.
    pub(crate) fn take_error(&self) -> Option<String> {
        lock(&self.error).take()
    }

    /// Records `filter` over the splats of `layer` (every layer's for
    /// `None`), adding those it keeps to the hit bitset `inputs.output`
    /// (cleared first by the selection if it begins a stroke). One that
    /// doesn't compile records nothing.
    pub(crate) fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        (filter, layer, finish): (&ShaderFilter, Option<u16>, bool),
        inputs: FilterInputs<'_>,
        splats: SplatLayout,
    ) {
        let shader = Shader {
            kind: Kind::Keep,
            source: &filter.source,
            params: &filter.params,
            draw: [0; 4],
            layer,
        };
        // A preview runs it every frame: a broken one is reported once, and
        // again when its stroke finishes.
        let key = (Kind::Keep, Arc::clone(&filter.source));
        let known = lock(&self.compiled).contains_key(&key);
        if let Err(e) = self.run(device, queue, encoder, shader, inputs, splats)
            && (finish || !known)
        {
            *lock(&self.error) = Some(e);
        }
    }

    /// Records working out `values` for every splat into `inputs.output`
    /// (an `f32` each). If it doesn't compile, records nothing and says why.
    pub(crate) fn encode_values(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        values: &ShaderValues,
        inputs: FilterInputs<'_>,
        splats: SplatLayout,
    ) -> Result<(), String> {
        let shader = Shader {
            kind: Kind::Value,
            source: &values.source,
            params: &values.params,
            draw: [0; 4],
            layer: None,
        };
        self.run(device, queue, encoder, shader, inputs, splats)
    }

    /// Records mixing `colors` into the drawn splats' colors in
    /// `inputs.output` (`projected_out`, its records from `draw.records`).
    /// If it doesn't compile, records nothing, and says why the first time.
    #[expect(
        clippy::too_many_arguments,
        reason = "the GPU handles, then the inputs already in structs of their own"
    )]
    pub(crate) fn encode_colors(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        colors: &ShaderColors,
        inputs: FilterInputs<'_>,
        splats: SplatLayout,
        draw: ColorDraw,
    ) {
        let shader = Shader {
            kind: Kind::Color,
            source: &colors.source,
            params: &colors.params,
            draw: [
                draw.records,
                draw.srgb_target as u32 | (draw.tint_selected as u32) << 1,
                pack_color(draw.selection_color),
                0,
            ],
            layer: None,
        };
        // Colors run whenever the splats are shaded again (each camera
        // move): a broken shader is reported once, not every frame.
        let key = (Kind::Color, Arc::clone(&colors.source));
        let known = lock(&self.compiled).contains_key(&key);
        if let Err(e) = self.run(device, queue, encoder, shader, inputs, splats)
            && !known
        {
            *lock(&self.error) = Some(e);
        }
    }

    fn run(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        shader: Shader<'_>,
        inputs: FilterInputs<'_>,
        splats: SplatLayout,
    ) -> Result<(), String> {
        let mut compiled = lock(&self.compiled);
        let key = (shader.kind, Arc::clone(shader.source));
        if compiled.len() >= MAX_COMPILED && !compiled.contains_key(&key) {
            compiled.clear();
        }
        let pipeline = compiled
            .entry(key)
            .or_insert_with(|| compile(device, &self.pipeline_layout, shader.kind, shader.source));
        let pipeline = pipeline.as_ref().map_err(String::clone)?;
        let mut params = FilterParams {
            counts: [splats.count, splats.groups.0, splats.sh_words, 0],
            draw: shader.draw,
            scope: [shader.layer.map_or(u32::MAX, u32::from), 0, 0, 0],
            values: [[0.0; 4]; ShaderFilter::MAX_PARAMS],
        };
        for (dst, value) in params.values.iter_mut().zip(shader.params) {
            *dst = *value;
        }
        let params_buffer = match shader.kind {
            Kind::Keep => &self.params,
            Kind::Value => &self.value_params,
            Kind::Color => &self.color_params,
        };
        queue.write_buffer(params_buffer, 0, bytemuck::bytes_of(&params));
        use gw_gpu::compute::buffer_entry as entry;
        // Made per run: these run once per selection or request.
        let with_part = |part: &ShPart| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("splat filter"),
                layout: &self.bind_layout,
                entries: &[
                    entry(0, params_buffer),
                    entry(1, inputs.centers),
                    entry(2, inputs.covs),
                    entry(3, &part.sh),
                    entry(4, inputs.state),
                    entry(5, inputs.layers),
                    entry(6, inputs.output),
                    entry(7, &part.span),
                ],
            })
        };
        let bind_groups: Vec<_> = inputs.sh.parts().iter().map(with_part).collect();
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("splat filter"),
            timestamp_writes: None,
        });
        pass.set_pipeline(pipeline);
        splats.dispatch(&mut pass, &bind_groups);
        Ok(())
    }
}

/// An sRGB color (0–1) as WGSL's `unpack4x8unorm` reads it, alpha 0.
fn pack_color(c: glam::Vec3) -> u32 {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    u32::from_le_bytes([byte(c.x), byte(c.y), byte(c.z), 0])
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The helpers a plugin's shader is written with (`filter.wgsl` describes
/// them): the only names of the app's it may use.
const HELPERS: [&str; 10] = [
    "param",
    "splat_color",
    "splat_count",
    "splat_covariance",
    "splat_layer_index",
    "splat_local_position",
    "splat_opacity",
    "splat_position",
    "splat_selected",
    "splat_transform",
];

/// The whole shader of a filter: its source first, so naga's line numbers
/// are the filter's own.
pub(crate) fn assemble(kind: Kind, source: &str) -> String {
    let app = [
        include_str!("project.wgsl"),
        include_str!("filter.wgsl"),
        kind.entry_source(),
    ];
    format!("{source}\n{}", with_internal_names(&app.join("\n")))
}

/// The plugin's source and the helpers, without an entry point calling it.
fn with_prelude(source: &str) -> String {
    let app = [include_str!("project.wgsl"), include_str!("filter.wgsl")];
    format!("{source}\n{}", with_internal_names(&app.join("\n")))
}

/// The app's part of a shader, with `gw_` before each name it declares but
/// the [`HELPERS`]. A plugin's source is in the same module: a function added
/// to `project.wgsl` would otherwise break the plugins that have one of its
/// name.
fn with_internal_names(app: &str) -> String {
    let words = words(app);
    let declared: HashSet<&str> = words
        .windows(2)
        .filter(|pair| pair[1].depth == 0 && DECLARES.contains(&pair[0].text))
        .map(|pair| pair[1].text)
        .filter(|name| !name.starts_with("gw_") && !HELPERS.contains(name))
        .collect();
    let mut out = String::with_capacity(app.len() * 11 / 10);
    let mut copied = 0;
    for word in &words {
        if word.before != Some('.') && declared.contains(word.text) {
            out += &app[copied..word.start];
            out += "gw_";
            copied = word.start;
        }
    }
    out + &app[copied..]
}

/// The keywords a module-scope name follows. A `var`'s follows its address
/// space: the app's are written with their `gw_`.
const DECLARES: [&str; 5] = ["fn", "struct", "const", "override", "alias"];

/// A name, keyword or number of a WGSL source.
struct Word<'a> {
    text: &'a str,
    /// Where it starts, in bytes.
    start: usize,
    line: usize,
    /// How many braces it's inside.
    depth: usize,
    /// The character before it that isn't a space: `.` before a member.
    before: Option<char>,
}

/// The words of `source`, leaving out its comments.
fn words(source: &str) -> Vec<Word<'_>> {
    let mut words = Vec::new();
    let (mut at, mut line, mut depth, mut before) = (0, 1, 0usize, None);
    while let Some(c) = source[at..].chars().next() {
        let rest = &source[at..];
        // WGSL's block comments nest.
        let length = if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else if rest.starts_with("/*") {
            block_comment(rest)
        } else if c.is_alphanumeric() || c == '_' {
            let end = rest.find(|c: char| !c.is_alphanumeric() && c != '_');
            let text = &rest[..end.unwrap_or(rest.len())];
            words.push(Word {
                text,
                start: at,
                line,
                depth,
                before,
            });
            before = Some(c);
            text.len()
        } else {
            match c {
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                _ => {}
            }
            if !c.is_whitespace() {
                before = Some(c);
            }
            c.len_utf8()
        };
        line += rest[..length].matches('\n').count();
        at += length;
    }
    words
}

/// How long the block comment `source` starts with is, the comments inside
/// it included.
fn block_comment(source: &str) -> usize {
    let (mut at, mut open) = (0, 0usize);
    while at < source.len() {
        let rest = &source[at..];
        if rest.starts_with("/*") {
            open += 1;
            at += 2;
        } else if rest.starts_with("*/") {
            open -= 1;
            at += 2;
            if open == 0 {
                return at;
            }
        } else {
            at += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    source.len()
}

/// Refuses a plugin's source that uses more of the app's than the
/// [`HELPERS`]: the renderer's own names and buffers, which change with it, or
/// a name that a later helper may have.
fn check_names(source: &str) -> Result<(), String> {
    for word in words(source) {
        let (name, line) = (word.text, word.line);
        if word.before == Some('@') && ["group", "binding"].contains(&name) {
            return Err(format!(
                "Line {line}: a plugin's shader can't bind buffers (`@{name}`)."
            ));
        }
        if word.before == Some('.') || HELPERS.contains(&name) {
            continue;
        }
        if name.starts_with("gw_") || name.starts_with("splat_") {
            return Err(format!(
                "Line {line}: `{name}` isn't one of the helpers, and names starting with \
                 `gw_` or `splat_` are the app's."
            ));
        }
    }
    Ok(())
}

/// Checks a filter's shader with naga: it parses, validates and defines
/// `fn keep(i: u32) -> bool`. The error says what's wrong, with the line.
#[cfg(test)]
pub(crate) fn check(source: &str) -> Result<(), String> {
    check_kind(Kind::Keep, source)
}

/// Checks a values shader with naga, as `check` does a filter's, for
/// `fn value(i: u32) -> f32`.
pub(crate) fn check_values(source: &str) -> Result<(), String> {
    check_kind(Kind::Value, source)
}

/// Checks a colors shader with naga, like [`check`], for
/// `fn color(i: u32) -> vec4<f32>`.
#[cfg(test)]
pub(crate) fn check_colors(source: &str) -> Result<(), String> {
    check_kind(Kind::Color, source)
}

fn check_kind(kind: Kind, source: &str) -> Result<(), String> {
    let name = kind.function();
    let missing = || format!("The shader needs a `{}`.", kind.signature());
    // Without one, naga would complain about the entry point calling it.
    if !source.contains(&format!("fn {name}")) {
        return Err(missing());
    }
    check_names(source)?;
    let parse = |wgsl: &str| naga::front::wgsl::parse_str(wgsl).map_err(|e| e.emit_to_string(wgsl));
    // The signature first, without the entry point: with it, a wrong one
    // fails where the entry point calls it, which says less.
    let module = parse(&with_prelude(source))?;
    let function = module
        .functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some(name));
    let Some((_, function)) = function else {
        return Err(missing());
    };
    let takes_u32 = function.arguments.len() == 1
        && matches!(
            module.types[function.arguments[0].ty].inner,
            naga::TypeInner::Scalar(naga::Scalar::U32)
        );
    let gives = function
        .result
        .as_ref()
        .is_some_and(|r| module.types[r.ty].inner == kind.result());
    if !takes_u32 || !gives {
        return Err(format!("`{name}` must be `{}`.", kind.signature()));
    }
    let full = assemble(kind, source);
    let module = parse(&full)?;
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
    kind: Kind,
    source: &str,
) -> Result<wgpu::ComputePipeline, String> {
    check_kind(kind, source)?;
    // What naga accepts the device may still refuse (limits, say): caught
    // here rather than by wgpu's panicking default handler.
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("splat filter"),
        source: wgpu::ShaderSource::Wgsl(assemble(kind, source).into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("splat filter"),
        layout: Some(layout),
        module: &module,
        entry_point: Some(kind.entry_point()),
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
pub(crate) fn ready<F: Future>(future: F) -> Option<F::Output> {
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
    use gw_core::{SelectionShape, ShaderFilter, ShaderValues};
    use gw_gpu::testing::device;

    use crate::attributes::tests::{
        differing, hits_in, hits_of, random_doc, selectable_in, values_of,
    };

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
        let mut expected = vec![0u32; doc.splats().len().div_ceil(32)];
        for i in 0..doc.splats().len() {
            let layer = usize::from(doc.layer_of()[i]);
            let model: Mat4 = doc.layers()[layer].transform.matrix();
            let x = model
                .transform_point3(Vec3::from(doc.splats().positions[i]))
                .x;
            let wanted = layer == 1 || doc.states()[i].is_selected();
            if doc.is_selectable(i) && x > 2.0 && wanted {
                expected[i / 32] |= 1 << (i % 32);
            }
        }
        assert!(count(&expected) > 100);
        // Rounding may put a splat right at the threshold on either side.
        assert!(differing(&hits, &expected) <= 2);
    }

    #[test]
    fn filters_ask_only_the_layer_of_the_selection() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let doc = random_doc(2000);
        let every = shader("fn keep(i: u32) -> bool { return true; }", vec![]);
        let (hits, _) = hits_in(&device, &queue, &doc, every, Some(0));
        let expected = selectable_in(&doc, 0);
        assert!(count(&expected) > 100);
        assert_eq!(differing(&hits, &expected), 0);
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

    #[test]
    fn a_shader_may_have_any_name_but_the_app_s() {
        // The renderer's names, in every way a shader can have one.
        let own = "struct LayerGpu { upper3: f32 }
            const MIN_OPACITY = 0.5;
            fn state_flags(place_splat: f32) -> LayerGpu { return LayerGpu(place_splat); }
            fn keep(i: u32) -> bool {
                let layer_shows = state_flags(splat_transform(i)[3].x);
                return layer_shows.upper3 > MIN_OPACITY;
            }";
        assert_eq!(super::check(own), Ok(()));
    }

    #[test]
    fn a_shader_reaches_only_the_helpers() {
        let refused = |body: &str| {
            let source = format!("// gw_layers\nfn keep(i: u32) -> bool {{\n{body}\n}}");
            super::check(&source).unwrap_err()
        };
        let error = refused("return gw_centers[i].w > 0.5;");
        assert!(error.starts_with("Line 3: `gw_centers`"), "{error}");
        let error = refused("/* gw_ /* */ gw_ */ let splat_size = 1.0; return true;");
        assert!(error.starts_with("Line 3: `splat_size`"), "{error}");
        // The renderer's own functions, by the names they have elsewhere.
        let error = refused("return layer_relit(i);");
        assert!(error.contains("layer_relit"), "{error}");
        let bound = "@group(0) @binding(2) var<storage, read> covs: array<f32>;
            fn keep(i: u32) -> bool { return covs[i] > 0.0; }";
        let error = super::check(bound).unwrap_err();
        assert!(error.contains("can't bind buffers"), "{error}");
    }

    /// What the app adds to a plugin's shader declares the helpers and names
    /// starting with `gw_`, whatever is added to the files it's made of.
    #[test]
    fn the_app_s_names_are_the_helpers_or_internal() {
        for kind in [super::Kind::Keep, super::Kind::Value, super::Kind::Color] {
            let name = kind.function();
            let plugin = format!("{} {{ return {name}(i); }}", kind.signature());
            let source = super::assemble(kind, &plugin);
            let words = super::words(&source);
            let mut helpers = std::collections::BTreeSet::new();
            for pair in words.windows(2).filter(|pair| pair[1].depth == 0) {
                // What a `var` is named follows its address space and access.
                let var = ["uniform", "read", "read_write"].contains(&pair[0].text);
                let declared = pair[1].text;
                if !(var && pair[1].before == Some('>')) && !super::DECLARES.contains(&pair[0].text)
                {
                    continue;
                }
                if super::HELPERS.contains(&declared) {
                    helpers.insert(declared);
                } else if declared != name {
                    assert!(declared.starts_with("gw_"), "{declared}");
                }
            }
            assert!(helpers.iter().eq(super::HELPERS.iter()), "{helpers:?}");
        }
    }

    #[test]
    fn colors_must_be_a_vec4_per_splat() {
        let good = "fn color(i: u32) -> vec4<f32> { return vec4<f32>(splat_color(i), 1.0); }";
        assert_eq!(super::check_colors(good), Ok(()));
        let wrong = super::check_colors("fn color(i: u32) -> vec3<f32> { return vec3<f32>(1.0); }")
            .unwrap_err();
        assert!(wrong.contains("fn color(i: u32) -> vec4<f32>"), "{wrong}");
        let missing = super::check_colors("fn value(i: u32) -> f32 { return 1.0; }").unwrap_err();
        assert!(missing.contains("fn color"), "{missing}");
    }

    fn values(source: &str, params: Vec<[f32; 4]>) -> ShaderValues {
        ShaderValues {
            source: source.into(),
            params,
        }
    }

    #[test]
    fn values_are_worked_out_per_splat_and_nan_for_unselectable_ones() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let doc = random_doc(4000);
        let source = "fn value(i: u32) -> f32 {
            return splat_position(i).x * param(0u).x + f32(splat_layer_index(i));
        }";
        let got = values_of(&device, &queue, &doc, &values(source, vec![[2.0; 4]])).unwrap();
        assert_eq!(got.len(), doc.splats().len());
        let mut asked = 0;
        for (i, &value) in got.iter().enumerate() {
            if !doc.is_selectable(i) {
                assert!(value.is_nan(), "{i}: {value}");
                continue;
            }
            asked += 1;
            let layer = usize::from(doc.layer_of()[i]);
            let model: Mat4 = doc.layers()[layer].transform.matrix();
            let x = model
                .transform_point3(Vec3::from(doc.splats().positions[i]))
                .x;
            let expected = x * 2.0 + layer as f32;
            assert!(
                (value - expected).abs() < 1e-3,
                "{i}: {value} vs {expected}"
            );
        }
        assert!(asked > 3000, "{asked}");
    }

    #[test]
    fn values_that_do_not_compile_say_why() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let doc = random_doc(500);
        let error = values_of(
            &device,
            &queue,
            &doc,
            &values("fn value(i: u32) -> f32 { return nope; }", vec![]),
        )
        .unwrap_err();
        assert!(error.contains("nope"), "{error}");
        // A filter's `keep` isn't a `value`.
        let keep = "fn keep(i: u32) -> bool { return true; }";
        let error = values_of(&device, &queue, &doc, &values(keep, vec![])).unwrap_err();
        assert!(error.contains("fn value(i: u32) -> f32"), "{error}");
        let wrong = super::check_values("fn value(i: u32) -> u32 { return 1u; }").unwrap_err();
        assert!(wrong.contains("fn value(i: u32) -> f32"), "{wrong}");
        // Values don't leave an error for filters to report.
        let renderer = crate::SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        assert!(renderer.take_filter_error().is_none());
    }
}
