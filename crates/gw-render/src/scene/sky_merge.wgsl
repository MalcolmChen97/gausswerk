// Merges a depth map of the meshes and one of the splats into the one the
// mesh shader samples (the nearer of the two): contact shadows' for each sky
// direction, and other passes' sun and sky maps (`light_maps.rs`).

@group(0) @binding(0) var mesh_depth: texture_depth_2d;
@group(0) @binding(1) var splat_depth: texture_depth_2d;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @builtin(frag_depth) f32 {
    let p = vec2<i32>(position.xy);
    return min(textureLoad(mesh_depth, p, 0), textureLoad(splat_depth, p, 0));
}
