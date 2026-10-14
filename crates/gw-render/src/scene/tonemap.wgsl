// Tone mapping and sRGB transfer functions, shared by the composite pass
// (post.wgsl) and the mesh-to-splat bake. Prepended to both.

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


// How the viewport shows linear HDR radiance `hdr`: scaled by `exposure`,
// tone mapped (`mode` 0 PBR Neutral, 1 ACES, 2 clamp only), sRGB-encoded.
fn display_color(hdr: vec3<f32>, exposure: f32, mode: u32) -> vec3<f32> {
    let x = hdr * exposure;
    var mapped: vec3<f32>;
    switch mode {
        case 0u: { mapped = tone_neutral(x); }
        case 1u: { mapped = tone_aces(x); }
        default: { mapped = x; }
    }
    return linear_to_srgb(clamp(mapped, vec3<f32>(0.0), vec3<f32>(1.0)));
}
