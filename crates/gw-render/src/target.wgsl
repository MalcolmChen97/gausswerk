// Draws the viewport's float target (`target.rs`) onto the window's surface.
// Its colors are premultiplied by coverage (cleared transparent, the
// splats and the rest blended under that), so what's under the viewport
// shows where it's empty.

// 1 when the surface stores sRGB: it expects linear colors.
override SRGB_TARGET: bool = false;

@group(0) @binding(0) var color: texture_2d<f32>;

struct Fullscreen {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// A triangle covering the viewport (vertices 0–2), with texture coordinates
// (0–1, y down).
@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> Fullscreen {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    var out: Fullscreen;
    out.position = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

// What's left showing through a pixel, at most, for `fs_mark` to mark it
// opaque: less than an 8-bit step of the surface.
const SEE_THROUGH: f32 = 1.0 / 255.0;

// `ViewportTarget::mark`: keeps (at depth 0, `vs_main`'s) the pixels the
// target's contents leave less than SEE_THROUGH of the rest showing through.
@fragment
fn fs_mark(in: Fullscreen) {
    if textureLoad(color, vec2<u32>(in.position.xy), 0).a < 1.0 - SEE_THROUGH {
        discard;
    }
}

// `ViewportTarget::paint_layer`: the layer as it is.
@fragment
fn fs_layer(in: Fullscreen) -> @location(0) vec4<f32> {
    return textureLoad(color, vec2<u32>(in.position.xy), 0);
}

@fragment
fn fs_main(in: Fullscreen) -> @location(0) vec4<f32> {
    let size = textureDimensions(color);
    let texel = min(vec2<u32>(in.uv * vec2<f32>(size)), size - 1u);
    let c = textureLoad(color, texel, 0);
    let alpha = clamp(c.a, 0.0, 1.0);
    if alpha <= 0.0 {
        discard;
    }
    // Clamped like an 8-bit target would: exposure can push splats past 1.
    let rgb = clamp(c.rgb / alpha, vec3<f32>(0.0), vec3<f32>(1.0));
    if SRGB_TARGET {
        // The colors were blended sRGB-encoded, as 3DGS trains them.
        return vec4<f32>(srgb_to_linear(rgb) * alpha, alpha);
    }
    return vec4<f32>(rgb * alpha, alpha);
}
