// What the paint previews' passes share (Blend's, blend.wgsl, and Stamp's,
// stamp.wgsl): their parameters and buffers, and reading and evaluating
// splats' SH coefficients. Each writes the colors of the splats a stroke
// changes into `hits`, where the render shader reads them (`own_color` and
// `own_base` in splat.wgsl). `project.wgsl` is prepended to this file.

struct PreviewParams {
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    eye: vec4<f32>,
    // Blend: x the cell width, world units.
    cell: vec4<f32>,
    // Blend: the cell keys count from (`cell_key`).
    origin: vec4<i32>,
    // x: splats in the buffers; y: u32 words per splat in `sh`; z: SH
    // coefficients per splat (the base color's, then the rest's); w: SH
    // degree to evaluate.
    splats: vec4<u32>,
    // Blend: x the slots in the table (a power of two), y unused, z this
    // frame's number, from 1 (`blurred_at`). w: 1 if only selected splats
    // change.
    table: vec4<u32>,
    // Where `hits`'s parts start, in words: x the weights, y the colors
    // seen, z the base colors; w: words of hit bits.
    hits_at: vec4<u32>,
    // Stamp: xy the offset from a splat to its source, zw the viewport's
    // size, in pixels.
    stamp: vec4<f32>,
    // Stamp: x and y the cells across and down, z the layer whose splats
    // are sources (NONE: any); w unused.
    screen: vec4<u32>,
};

@group(0) @binding(0) var<uniform> params: PreviewParams;
@group(0) @binding(1) var<storage, read> layers: array<LayerGpu>;
@group(0) @binding(2) var<storage, read> centers: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> sh: array<u32>;
@group(0) @binding(4) var<storage, read> state: array<u32>;
// The selection's hits (`SelectionBuffers::hits`): bits, weights, then the
// colors this writes.
@group(0) @binding(5) var<storage, read_write> hits: array<u32>;
// The preview's own buffer (each pass's file says what it holds).
@group(0) @binding(6) var<storage, read_write> grid: array<atomic<u32>>;

const NONE: u32 = 0xffffffffu;

// `project.wgsl`'s crop code reads crop volumes through this.
fn layer_entry(i: u32) -> LayerGpu {
    return layers[min(i, arrayLength(&layers) - 1u)];
}

// No moving selection or soft selection while a stroke blends.
fn lattice_point(i: u32) -> vec3<f32> {
    return vec3<f32>(0.0);
}

fn soft_size() -> vec3<i32> {
    return vec3<i32>(0);
}

fn soft_level(c: vec3<i32>) -> f32 {
    return 1.0;
}

// Floats a cell sums: the opacity, then three per coefficient.
fn width() -> u32 {
    return 1u + 3u * params.splats.z;
}

fn invocation(lid: u32, wg: vec3<u32>, groups: vec3<u32>) -> u32 {
    return (wg.y * groups.x + wg.x) * 256u + lid;
}

// Splat `i`'s center in the world.
fn world_center(i: u32) -> vec3<f32> {
    let layer = layer_entry(state_layer(state[i]));
    return (layer.model * vec4<f32>(centers[i].xyz, 1.0)).xyz;
}

fn sh_half(i: u32, h: u32) -> f32 {
    let pair = unpack2x16float(sh[i * params.splats.y + h / 2u]);
    return select(pair.x, pair.y, (h & 1u) == 1u);
}

// Splat `i`'s brush weight (`select.wgsl`'s `mark_hit`).
fn weight(i: u32) -> u32 {
    return (hits[params.hits_at.x + i / 4u] >> ((i % 4u) * 8u)) & 255u;
}

// Whether the stroke changes hit splat `i`: the brush reaches it (and it's
// selected, if only selected splats blend).
fn is_target(i: u32) -> bool {
    if weight(i) == 0u {
        return false;
    }
    return params.table.w == 0u || (state_flags(state[i]) & 1u) != 0u;
}

// SH coefficient `k` of coefficients `c`, laid out as a Blend cell's sums:
// the opacity first, then three floats per coefficient.
fn coeff(c: ptr<function, array<f32, 49>>, k: u32) -> vec3<f32> {
    return vec3<f32>((*c)[1u + 3u * k], (*c)[2u + 3u * k], (*c)[3u + 3u * k]);
}

fn eval_coeffs(c: ptr<function, array<f32, 49>>, dir: vec3<f32>) -> vec3<f32> {
    var color = coeff(c, 0u);
    let coeffs = params.splats.z;
    let degree = params.splats.w;
    if degree < 1u || coeffs < 4u {
        return color;
    }
    let x = dir.x;
    let y = dir.y;
    let z = dir.z;
    let c1 = 0.4886025119029199;
    color += c1 * (-y * coeff(c, 1u) + z * coeff(c, 2u) - x * coeff(c, 3u));
    if degree < 2u || coeffs < 9u {
        return color;
    }
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    color += 1.0925484305920792 * x * y * coeff(c, 4u)
        - 1.0925484305920792 * y * z * coeff(c, 5u)
        + 0.31539156525252005 * (2.0 * zz - xx - yy) * coeff(c, 6u)
        - 1.0925484305920792 * x * z * coeff(c, 7u)
        + 0.5462742152960396 * (xx - yy) * coeff(c, 8u);
    if degree < 3u || coeffs < 16u {
        return color;
    }
    color += -0.5900435899266435 * y * (3.0 * xx - yy) * coeff(c, 9u)
        + 2.890611442640554 * x * y * z * coeff(c, 10u)
        - 0.4570457994644658 * y * (4.0 * zz - xx - yy) * coeff(c, 11u)
        + 0.3731763325901154 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy) * coeff(c, 12u)
        - 0.4570457994644658 * x * (4.0 * zz - xx - yy) * coeff(c, 13u)
        + 1.445305721320277 * z * (xx - yy) * coeff(c, 14u)
        - 0.5900435899266435 * x * (xx - 3.0 * yy) * coeff(c, 15u);
    return color;
}

// A color as splat.wgsl's `own_color` reads it: 10 bits a channel over
// -0.5..1.5, and bit 30 set (`pack_paint_color` in selection.rs).
fn pack_color(c: vec3<f32>) -> u32 {
    let q = vec3<u32>(round(clamp((c + 0.5) * 0.5, vec3<f32>(0.0), vec3<f32>(1.0)) * 1023.0));
    return q.x | (q.y << 10u) | (q.z << 20u) | (1u << 30u);
}
