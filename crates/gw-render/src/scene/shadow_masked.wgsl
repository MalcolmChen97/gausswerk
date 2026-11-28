// The depth of alpha-masked meshes as a light sees them, cut out where their
// material's alpha is below its cutoff, as `fs_masked` in `mesh.wgsl` cuts
// them: leaves and fences cast their own shapes, not their quads'.
// `material.wgsl` (group 1) is prepended to this file.

// Mirrors `Draw` in `mesh.wgsl`; only the model matrix is used here.
struct Draw {
    model: mat4x4<f32>,
    normal: mat3x3<f32>,
    color: mat3x3<f32>,
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> light_view_proj: mat4x4<f32>;
@group(2) @binding(0) var<uniform> draw: Draw;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(2) uv0: vec2<f32>,
    @location(3) uv1: vec2<f32>,
    @location(4) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv0: vec2<f32>,
    @location(1) uv1: vec2<f32>,
    @location(2) color: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip = light_view_proj * draw.model * vec4<f32>(in.position, 1.0);
    out.uv0 = in.uv0;
    out.uv1 = in.uv1;
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) {
    let texel = textureSample(base_color_tex, base_color_sampler, texture_uv(0u, in.uv0, in.uv1));
    if material_base_color(in.color, texel).a < material.alpha.y {
        discard;
    }
}
