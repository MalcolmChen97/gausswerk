// Plugins' per-splat shaders: the helpers a filter's `fn keep(i: u32) -> bool`
// (gw_core::ShaderFilter), a `fn value(i: u32) -> f32` (gw_core::ShaderValues)
// or a `fn color(i: u32) -> vec4<f32>` (gw_core::ShaderColors) is written
// with. `filter.rs` assembles a shader as its own source, then
// `project.wgsl`, then this file, then the entry point that runs it over the
// splats (`filter_keep.wgsl`, `filter_value.wgsl` or `filter_color.wgsl`;
// WGSL lets module-scope declarations come in any order, and with the
// plugin's source first its error messages point at its own lines). A plugin
// may use the helpers and nothing else of these: `filter.rs` puts `gw_` before
// every other name they declare, and refuses a source with one. So the helpers
// are what has to stay as plugins know it, and the rest can change.
//
// The helpers, for splat `i`:
//   splat_count() -> u32              how many splats there are
//   param(k: u32) -> vec4<f32>        the filter's parameter k (ShaderFilter::params)
//   splat_layer_index(i) -> u32       its layer's index in the document
//   splat_transform(i) -> mat4x4<f32>  its layer's space to the world
//   splat_selected(i) -> bool
//   splat_local_position(i) -> vec3<f32>   its center in its layer's space
//   splat_position(i) -> vec3<f32>    its center in the world
//   splat_opacity(i) -> f32           as seen: after the sigmoid and the layer's opacity
//   splat_color(i) -> vec3<f32>       its base color (0–1), with the layer's color adjustment;
//                                     black for a splat other than the one asked about, if
//                                     the scene's colors take several buffers (`gw_sh_part`)
//   splat_covariance(i) -> mat3x3<f32>  its shape in the world (the 3D covariance)
// Filters and values ask only selectable splats (not hidden, locked, deleted
// or cropped away, in a shown layer); colors ask every drawn one.

struct GwFilterParams {
    // x: splat count, y: workgroups per row of the 2D dispatch, z: u32 words
    // per splat in `gw_sh`.
    counts: vec4<u32>,
    // Colors only: x = where `projected_out`'s records start, y = bit 0 an
    // sRGB target, bit 1 highlight selected splats.
    draw: vec4<u32>,
    // x: only splats of this layer are asked; 0xffffffff: any layer's.
    scope: vec4<u32>,
    values: array<vec4<f32>, 16>,
};

@group(0) @binding(0) var<uniform> gw_params: GwFilterParams;
// xyz: position (layer space), w: opacity after the sigmoid (and the 3D filter).
@group(0) @binding(1) var<storage, read> gw_centers: array<vec4<f32>>;
// Upper triangle of the local 3D covariance per splat.
@group(0) @binding(2) var<storage, read> gw_covs: array<f32>;
// f16 SH coefficients, as in `splat.wgsl`; coefficient 0 is 0.5 + C0 * dc.
// Only the splats of `gw_sh_part`, which a dispatch is over.
@group(0) @binding(3) var<storage, read> gw_sh: array<u32>;
@group(0) @binding(4) var<storage, read> gw_state: array<u32>;
@group(0) @binding(5) var<storage, read> gw_layers: array<LayerGpu>;
// Binding 6 is the output, declared by the entry point's file.
// The splats `gw_sh` holds: x = the first, y = the first after them.
@group(0) @binding(7) var<uniform> gw_sh_part: vec4<u32>;

// `project.wgsl`'s crop code reads crop volumes through this.
fn layer_entry(i: u32) -> LayerGpu {
    return gw_layers[min(i, arrayLength(&gw_layers) - 1u)];
}

// `project.wgsl`'s lattice code calls this; filters ignore previews.
fn lattice_point(i: u32) -> vec3<f32> {
    return vec3<f32>(0.0);
}

// No soft selection preview here (see `project.wgsl`): only the splat pass
// shows it.
fn soft_size() -> vec3<i32> {
    return vec3<i32>(0);
}

fn soft_level(c: vec3<i32>) -> f32 {
    return 1.0;
}

fn splat_count() -> u32 {
    return gw_params.counts.x;
}

fn param(k: u32) -> vec4<f32> {
    return gw_params.values[min(k, 15u)];
}

fn splat_layer_index(i: u32) -> u32 {
    return state_layer(gw_state[i]);
}

fn gw_layer(i: u32) -> LayerGpu {
    return gw_layers[min(splat_layer_index(i), arrayLength(&gw_layers) - 1u)];
}

fn splat_transform(i: u32) -> mat4x4<f32> {
    return gw_layer(i).model;
}

fn splat_selected(i: u32) -> bool {
    return (state_flags(gw_state[i]) & 1u) != 0u;
}

fn splat_local_position(i: u32) -> vec3<f32> {
    return gw_centers[i].xyz;
}

fn splat_position(i: u32) -> vec3<f32> {
    return (splat_transform(i) * vec4<f32>(gw_centers[i].xyz, 1.0)).xyz;
}

fn splat_opacity(i: u32) -> f32 {
    return gw_centers[i].w * gw_layer(i).params.x;
}

fn gw_sh_half(base: u32, h: u32) -> f32 {
    let pair = unpack2x16float(gw_sh[base + h / 2u]);
    return select(pair.x, pair.y, (h & 1u) == 1u);
}

fn splat_color(i: u32) -> vec3<f32> {
    if i < gw_sh_part.x || i >= gw_sh_part.y {
        return vec3<f32>(0.0);
    }
    let base = (i - gw_sh_part.x) * gw_params.counts.z;
    let dc = vec3<f32>(gw_sh_half(base, 0u), gw_sh_half(base, 1u), gw_sh_half(base, 2u));
    return clamp(gw_layer(i).color * dc, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn splat_covariance(i: u32) -> mat3x3<f32> {
    let k = i * 6u;
    let local = mat3x3<f32>(
        gw_covs[k + 0u], gw_covs[k + 1u], gw_covs[k + 2u],
        gw_covs[k + 1u], gw_covs[k + 3u], gw_covs[k + 4u],
        gw_covs[k + 2u], gw_covs[k + 4u], gw_covs[k + 5u],
    );
    let a = upper3(splat_transform(i));
    return a * local * transpose(a);
}

// Hidden, locked and deleted splats can't be selected.
const GW_UNSELECTABLE: u32 = 14u;

// The index of the splat this invocation works on.
fn gw_index(lid: u32, wg: vec3<u32>) -> u32 {
    return gw_sh_part.x + (wg.y * gw_params.counts.y + wg.x) * 256u + lid;
}

// The first index past those of this dispatch, whose last row of workgroups
// may go on past them.
fn gw_end() -> u32 {
    return min(gw_params.counts.x, gw_sh_part.y);
}

// Whether splat `i` is one plugins' shaders are asked about: selectable,
// shown (not cropped away, its layer visible), and in the scope's layer.
fn gw_asked(i: u32) -> bool {
    let scope = gw_params.scope.x;
    return (scope == 0xffffffffu || splat_layer_index(i) == scope)
        && (state_flags(gw_state[i]) & GW_UNSELECTABLE) == 0u
        && layer_shows(gw_layer(i), gw_centers[i].xyz);
}
