// A training view's depths from splats (`splat_views.rs`): the nearest
// surface they show (`fs_surface` in `splat.wgsl`, a float target holding
// `NO_SURFACE` where there's none) as f32 bits, infinite where there's
// none, as `train.wgsl` reads them.

@group(0) @binding(0) var surface: texture_2d<f32>;

// Mirrors `NO_SURFACE` in `project.wgsl`: anything this far is none.
const NO_SURFACE: f32 = 3.0e38;
// The bits of +infinity.
const INFINITE: u32 = 0x7f800000u;

// A triangle over the whole viewport.
@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) at: vec4<f32>) -> @location(0) vec4<u32> {
    let depth = textureLoad(surface, vec2<u32>(at.xy), 0).r;
    let bits = select(bitcast<u32>(depth), INFINITE, depth >= NO_SURFACE);
    return vec4<u32>(bits, 0u, 0u, 0u);
}
