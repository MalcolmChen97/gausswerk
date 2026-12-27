// Meshes' depth as a light sees them: the sun's shadow maps, and the sky
// maps of contact shadows, relighting and other passes (`light_maps.rs`).

// Mirrors `Draw` in `mesh.wgsl`; only the model matrix is used here.
struct Draw {
    model: mat4x4<f32>,
    normal: mat3x3<f32>,
    color: mat3x3<f32>,
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> light_view_proj: mat4x4<f32>;
@group(1) @binding(0) var<uniform> draw: Draw;

@vertex
fn vs_main(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> {
    return light_view_proj * draw.model * vec4<f32>(position, 1.0);
}
