// The background behind the meshes: the environment map, or transparent
// black where the composite pass puts a solid color. `frame.wgsl` is
// prepended to this file.

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> Fullscreen {
    // Depth 0 is the far plane (depth is reversed).
    return fullscreen_vertex(vi, 0.0);
}

@fragment
fn fs_main(in: Fullscreen) -> @location(0) vec4<f32> {
    if frame.env.w == 0.0 {
        return vec4<f32>(0.0);
    }
    // The world direction through this pixel. (In an orthographic view
    // every pixel looks the same way.)
    let ndc = vec2<f32>(in.uv.x * 2.0 - 1.0, 1.0 - in.uv.y * 2.0);
    let near = frame.inv_view_proj * vec4<f32>(ndc, 1.0, 1.0);
    let far = frame.inv_view_proj * vec4<f32>(ndc, 0.5, 1.0);
    var dir = normalize(far.xyz / far.w - near.xyz / near.w);
    if frame.eye.w != 0.0 {
        dir = frame.forward.xyz;
    }
    let blur = frame.env.z;
    var radiance: vec3<f32>;
    if blur > 0.0 {
        radiance = env_specular_radiance(dir, blur);
    } else {
        radiance = textureSampleLevel(env_source, env_sampler, equirect_uv(env_dir(dir)), 0.0).rgb;
    }
    return vec4<f32>(radiance * frame.env.x, 1.0);
}
