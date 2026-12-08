// After the mesh pass: resolving the multisampled depth to linear view depth
// (which the splat shader tests against), and compositing the tone-mapped
// meshes and background into the viewport, under the splats.
// `tonemap.wgsl` is prepended to this file.

struct Post {
    // Clip to view space of the (reversed-depth) mesh projection.
    inv_proj: mat4x4<f32>,
    // rgb: the solid background color at the view's bottom, sRGB-encoded.
    background: vec4<f32>,
    // rgb: the same at the view's top.
    background_top: vec4<f32>,
    // x: exposure multiplier, y: tone mapping (0 neutral, 1 ACES, 2 none),
    // z: 1 if the target is sRGB (expects linear output), w: 1 if there's no
    // background (`Background::None`), so what's empty stays see-through.
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> post: Post;
@group(0) @binding(1) var depth_ms: texture_depth_multisampled_2d;
@group(0) @binding(2) var color: texture_2d<f32>;

struct Fullscreen {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> Fullscreen {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    var out: Fullscreen;
    out.position = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    return out;
}

// No mesh at a pixel: anything is in front.
const FAR: f32 = 3.0e38;

// View depth (distance along the view direction) of the farthest sample at
// each pixel: splats may show through a mesh's partly covered edge pixels.
@fragment
fn fs_resolve_depth(in: Fullscreen) -> @location(0) vec4<f32> {
    let p = vec2<i32>(in.position.xy);
    var depth = 1.0;
    for (var s = 0; s < i32(textureNumSamples(depth_ms)); s++) {
        depth = min(depth, textureLoad(depth_ms, p, s));
    }
    if depth <= 0.0 {
        return vec4<f32>(FAR);
    }
    let size = vec2<f32>(textureDimensions(depth_ms));
    let ndc = vec2<f32>((in.position.x / size.x) * 2.0 - 1.0, 1.0 - (in.position.y / size.y) * 2.0);
    let view = post.inv_proj * vec4<f32>(ndc, depth, 1.0);
    return vec4<f32>(-view.z / view.w);
}

@fragment
fn fs_composite(in: Fullscreen) -> @location(0) vec4<f32> {
    let size = textureDimensions(color);
    let texel = min(vec2<u32>(in.uv * vec2<f32>(size)), size - 1u);
    let c = textureLoad(color, texel, 0);
    // Colors are premultiplied by coverage; the solid background fills the rest.
    let coverage = clamp(c.a, 0.0, 1.0);
    let hdr = c.rgb / max(c.a, 1e-4);
    let shown = display_color(hdr, post.params.x, u32(post.params.y));
    if post.params.w != 0.0 {
        // No background: premultiplied by coverage, blended under the rest.
        var bare = shown;
        if post.params.z != 0.0 {
            bare = srgb_to_linear(bare);
        }
        return vec4<f32>(bare * coverage, coverage);
    }
    let background = mix(post.background_top.rgb, post.background.rgb, in.uv.y);
    var out = mix(background, shown, coverage);
    if post.params.z != 0.0 {
        out = srgb_to_linear(out);
    }
    return vec4<f32>(out, 1.0);
}

// See-through meshes (`SceneRenderer::paint_glass`), drawn on their own
// (premultiplied, over a transparent clear) to go between the splats behind
// them and those in front: blended over the viewport.
@fragment
fn fs_composite_glass(in: Fullscreen) -> @location(0) vec4<f32> {
    let size = textureDimensions(color);
    let texel = min(vec2<u32>(in.uv * vec2<f32>(size)), size - 1u);
    let c = textureLoad(color, texel, 0);
    let alpha = clamp(c.a, 0.0, 1.0);
    if alpha <= 0.0 {
        discard;
    }
    var out = display_color(c.rgb / c.a, post.params.x, u32(post.params.y));
    if post.params.z != 0.0 {
        out = srgb_to_linear(out);
    }
    return vec4<f32>(out * alpha, alpha);
}
