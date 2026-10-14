// After the mesh pass: resolving the multisampled depth to linear view depth
// (which the splat shader tests against), and compositing the tone-mapped
// meshes and background into the viewport, under the splats.

struct Post {
    // Clip to view space of the (reversed-depth) mesh projection.
    inv_proj: mat4x4<f32>,
    // rgb: the solid background color, sRGB-encoded.
    background: vec4<f32>,
    // x: exposure multiplier, y: tone mapping (0 neutral, 1 ACES, 2 none),
    // z: 1 if the target is sRGB (expects linear output).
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

// Khronos PBR Neutral: keeps base colors faithful, compresses highlights.
fn tone_neutral(c_in: vec3<f32>) -> vec3<f32> {
    let start = 0.8 - 0.04;
    let desaturation = 0.15;
    let x = min(c_in.r, min(c_in.g, c_in.b));
    let offset = select(0.04, x - 6.25 * x * x, x < 0.08);
    var c = c_in - offset;
    let peak = max(c.r, max(c.g, c.b));
    if peak < start {
        return c;
    }
    let d = 1.0 - start;
    let new_peak = 1.0 - d * d / (peak + d - start);
    c *= new_peak / peak;
    let g = 1.0 - 1.0 / (desaturation * (peak - new_peak) + 1.0);
    return mix(c, vec3<f32>(new_peak), g);
}

// ACES filmic curve (Narkowicz's fit).
fn tone_aces(x: vec3<f32>) -> vec3<f32> {
    return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_composite(in: Fullscreen) -> @location(0) vec4<f32> {
    let size = textureDimensions(color);
    let texel = min(vec2<u32>(in.uv * vec2<f32>(size)), size - 1u);
    let c = textureLoad(color, texel, 0);
    // Colors are premultiplied by coverage; the solid background fills the rest.
    let coverage = clamp(c.a, 0.0, 1.0);
    var hdr = c.rgb / max(c.a, 1e-4) * post.params.x;
    var mapped: vec3<f32>;
    switch u32(post.params.y) {
        case 0u: { mapped = tone_neutral(hdr); }
        case 1u: { mapped = tone_aces(hdr); }
        default: { mapped = clamp(hdr, vec3<f32>(0.0), vec3<f32>(1.0)); }
    }
    var out = mix(post.background.rgb, linear_to_srgb(clamp(mapped, vec3<f32>(0.0), vec3<f32>(1.0))), coverage);
    if post.params.z != 0.0 {
        out = srgb_to_linear(out);
    }
    return vec4<f32>(out, 1.0);
}
