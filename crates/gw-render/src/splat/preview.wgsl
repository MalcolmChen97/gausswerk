// What a feature's preview passes share (`preview.rs`): the splats, the
// stroke's hits, and where to write the colors those are drawn moving toward
// (`own_color` and `own_base` in splat.wgsl). `project.wgsl` is prepended to
// this file, and the feature's own passes come after it, with bindings of
// their own in group 1.

struct Stage {
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    eye: vec4<f32>,
    // xy: the viewport's size in pixels.
    viewport: vec4<f32>,
    // x: splats in the buffers; y: u32 words per splat in `sh`; z: SH
    // coefficients per splat (the base color's, then the rest's); w: SH
    // degree to evaluate.
    splats: vec4<u32>,
    // Where `hits`'s parts start, in words: x the weights, y the colors
    // seen, z the base colors; w: words of hit bits.
    hits_at: vec4<u32>,
    // x: 1 if only selected splats change.
    flags: vec4<u32>,
};

@group(0) @binding(0) var<uniform> stage: Stage;
@group(0) @binding(1) var<storage, read> layers: array<LayerGpu>;
@group(0) @binding(2) var<storage, read> centers: array<vec4<f32>>;
// Only the splats of `sh_part` (`in_part`).
@group(0) @binding(3) var<storage, read> sh: array<u32>;
@group(0) @binding(4) var<storage, read> state: array<u32>;
// The selection's hits (`SelectionBuffers::hits`): bits, weights, then the
// colors a preview writes: what splat `i` looks like from here at word
// `stage.hits_at.y + i`, its base color at `stage.hits_at.z + i`, both from
// `pack_color` (0: drawn as it is).
@group(0) @binding(5) var<storage, read_write> hits: array<u32>;
// The splats `sh` holds: x = the first, y = the first after them. Both are
// multiples of 32 (or past every splat), so a word of hits is in one part.
@group(0) @binding(6) var<uniform> sh_part: vec4<u32>;

const NONE: u32 = 0xffffffffu;

// `project.wgsl`'s crop code reads crop volumes through this.
fn layer_entry(i: u32) -> LayerGpu {
    return layers[min(i, arrayLength(&layers) - 1u)];
}

// `project.wgsl` places splats through these. A preview's passes take the
// splats where the document has them: no selection moves during a stroke.
fn lattice_point(i: u32) -> vec3<f32> {
    return vec3<f32>(0.0);
}

fn soft_size() -> vec3<i32> {
    return vec3<i32>(0);
}

fn soft_level(c: vec3<i32>) -> f32 {
    return 1.0;
}

fn invocation(lid: u32, wg: vec3<u32>, groups: vec3<u32>) -> u32 {
    return (wg.y * groups.x + wg.x) * 256u + lid;
}

// Splat `i`'s center in the world.
fn world_center(i: u32) -> vec3<f32> {
    let layer = layer_entry(state_layer(state[i]));
    return (layer.model * vec4<f32>(centers[i].xyz, 1.0)).xyz;
}

// Whether `sh` has splat `i`. A pass that reads the SH is dispatched once
// with each part (`StageInputs::parts`), and has to leave the splats it needs
// them of alone if they're in another one.
fn in_part(i: u32) -> bool {
    return i >= sh_part.x && i < sh_part.y;
}

// Half `h` of splat `i`'s SH; it must be `in_part`.
fn sh_half(i: u32, h: u32) -> f32 {
    let pair = unpack2x16float(sh[(i - sh_part.x) * stage.splats.y + h / 2u]);
    return select(pair.x, pair.y, (h & 1u) == 1u);
}

// Splat `i`'s brush weight (`select.wgsl`'s `mark_hit`).
fn weight(i: u32) -> u32 {
    return (hits[stage.hits_at.x + i / 4u] >> ((i % 4u) * 8u)) & 255u;
}

// Whether the stroke changes hit splat `i`: the brush reaches it (and it's
// selected, if only selected splats change).
fn is_target(i: u32) -> bool {
    if weight(i) == 0u {
        return false;
    }
    return stage.flags.x == 0u || (state_flags(state[i]) & 1u) != 0u;
}

// A color as splat.wgsl's `own_color` reads it: 10 bits a channel over
// -0.5..1.5, and bit 30 set.
fn pack_color(c: vec3<f32>) -> u32 {
    let q = vec3<u32>(round(clamp((c + 0.5) * 0.5, vec3<f32>(0.0), vec3<f32>(1.0)) * 1023.0));
    return q.x | (q.y << 10u) | (q.z << 20u) | (1u << 30u);
}
