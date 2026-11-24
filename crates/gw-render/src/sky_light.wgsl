// Sky occlusion of relit splats (`splat/sky_light.rs`; `scene::sky_light`
// runs it). `project.wgsl` is prepended.
//
// The sky is sampled in a run of directions over the upper hemisphere; each
// direction's depth map holds every casting splat and mesh over the scene.
// `accumulate` adds a batch of directions to each splat's sums: how many
// directions are open past everything (its sky view factor) and their sum
// (pointing to where the open sky is: its bent normal). After the last
// batch it packs both into one word per splat, which the splat shader reads
// (`sky_open` in `splat.wgsl`).
//
// `list` (when the splats change) lists the shown splats of casting or relit
// layers: only those are drawn into relighting's maps (the sun's too) and
// worked out here, so hidden splats cost nothing. `args` turns their count
// into indirect draw and dispatch arguments.

struct SkyLightParams {
    // World to each direction's depth map (orthographic, depth 0–1).
    matrices: array<mat4x4<f32>, 4>,
    // xyz: unit direction towards the sky; w: depth-map units per world unit.
    dirs: array<vec4<f32>, 4>,
    // Each direction's texel size in world units.
    texels: vec4<f32>,
    // x: directions in this batch, y: bit 0 = first batch (start from
    // zero), bit 1 = last batch (write the result).
    counts: vec4<u32>,
    // x: directions in the whole run.
    run: vec4<u32>,
    // xyz: the scene's up axis (where splats with no open sky point).
    up: vec4<f32>,
    place: Placement,
    lattice: array<vec4<f32>, 256>,
};

@group(0) @binding(0) var<uniform> params: SkyLightParams;
@group(0) @binding(1) var<storage, read> centers: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> covs: array<f32>;
@group(0) @binding(3) var<storage, read> state: array<u32>;
@group(0) @binding(4) var<storage, read> layers: array<LayerGpu>;
// Per splat, two words of 16-bit fixed-point sums (× SUM_SCALE): Σ open·x,
// Σ open·y; Σ open·z, Σ open.
@group(0) @binding(5) var<storage, read_write> sums: array<u32>;
// Per splat: the open share × 255 (bits 0–7), the bent normal's octahedral
// coordinates × 255 (8–15, 16–23), and 255 if worked out (24–31). Cleared
// before the last batch, which writes the listed splats'.
@group(0) @binding(6) var<storage, read_write> result: array<u32>;
// This batch's depth maps of the splats and meshes.
@group(0) @binding(7) var maps: texture_depth_2d_array;
@group(0) @binding(8) var map_sampler: sampler_comparison;
// The listed splats (in no particular order) and how many there are.
@group(0) @binding(9) var<storage, read_write> listed: array<u32>;
@group(0) @binding(10) var<storage, read_write> listed_count: atomic<u32>;

// x: splat count, y: workgroups along x for a dispatch over all splats.
struct ListParams {
    counts: vec4<u32>,
};

@group(0) @binding(11) var<uniform> list_params: ListParams;
// Indirect arguments: a draw (a triangle per listed splat, `vs_main`),
// then a dispatch over the listed splats.
@group(0) @binding(12) var<storage, read_write> indirect: array<u32>;

const SELECTED: u32 = 1u;
const HIDDEN: u32 = 2u;
const DELETED: u32 = 8u;

// Lists splat `i` if it's shown and its layer casts or is relit.
@compute @workgroup_size(256)
fn list(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x + gid.y * list_params.counts.y * 256u;
    if i >= list_params.counts.x {
        return;
    }
    let word = state[i];
    let layer = layers[min(state_layer(word), arrayLength(&layers) - 1u)];
    if (state_flags(word) & (HIDDEN | DELETED)) != 0u || !layer_shows(layer, centers[i].xyz) {
        return;
    }
    if (layer_contact(layer) & CONTACT_CASTS) != 0u || layer_relit(layer) {
        listed[atomicAdd(&listed_count, 1u)] = i;
    }
}

// The indirect arguments for the listed splats.
@compute @workgroup_size(1)
fn args() {
    let n = atomicLoad(&listed_count);
    indirect[0] = 3u * n;
    indirect[1] = 1u;
    indirect[2] = 0u;
    indirect[3] = 0u;
    let groups = (n + 255u) / 256u;
    let x = min(groups, 65535u);
    indirect[4] = x;
    indirect[5] = select(1u, (groups + x - 1u) / max(x, 1u), x > 0u);
    indirect[6] = 1u;
}
// Sums reach the run's direction count (64) at most: 16 bits hold 128.
const SUM_SCALE: f32 = 256.0;

// `project.wgsl`'s crop code reads crop volumes through this.
fn layer_entry(i: u32) -> LayerGpu {
    return layers[min(i, arrayLength(&layers) - 1u)];
}

fn lattice_point(i: u32) -> vec3<f32> {
    return params.lattice[i].xyz;
}

// No soft selection preview here (see `project.wgsl`): only the splat pass
// shows it.
fn soft_size() -> vec3<i32> {
    return vec3<i32>(0);
}

fn soft_level(c: vec3<i32>) -> f32 {
    return 1.0;
}

fn pack2(a: f32, b: f32) -> u32 {
    let lo = u32(i32(round(a * SUM_SCALE))) & 0xffffu;
    let hi = u32(i32(round(b * SUM_SCALE))) & 0xffffu;
    return lo | (hi << 16u);
}

// Signed 16-bit halves, sign-extended by arithmetic shifts.
fn unpack2(w: u32) -> vec2<f32> {
    let lo = bitcast<i32>(w << 16u) >> 16u;
    let hi = bitcast<i32>(w) >> 16u;
    return vec2<f32>(f32(lo), f32(hi)) / SUM_SCALE;
}

// A unit vector's octahedral coordinates (−1..1 each).
fn oct_encode(n: vec3<f32>) -> vec2<f32> {
    let m = n / (abs(n.x) + abs(n.y) + abs(n.z));
    if m.z >= 0.0 {
        return m.xy;
    }
    let sign = select(vec2<f32>(-1.0), vec2<f32>(1.0), m.xy >= vec2<f32>(0.0));
    return (1.0 - abs(m.yx)) * sign;
}

// One listed splat per invocation (dispatched indirectly).
@compute @workgroup_size(256)
fn accumulate(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(num_workgroups) groups: vec3<u32>) {
    let slot = gid.x + gid.y * groups.x * 256u;
    if slot >= atomicLoad(&listed_count) {
        return;
    }
    let i = listed[slot];
    var xy = vec2<f32>(0.0);
    var zn = vec2<f32>(0.0);
    if (params.counts.y & 1u) == 0u {
        xy = unpack2(sums[2u * i]);
        zn = unpack2(sums[2u * i + 1u]);
    }
    let word = state[i];
    let flags = state_flags(word);
    let layer = layers[min(state_layer(word), arrayLength(&layers) - 1u)];
    let relit = (flags & (HIDDEN | DELETED)) == 0u && layer_shows(layer, centers[i].xyz)
        && layer_relit(layer);
    if relit {
        let b = i * 6u;
        let cov3d = mat3x3<f32>(
            covs[b + 0u], covs[b + 1u], covs[b + 2u],
            covs[b + 1u], covs[b + 3u], covs[b + 4u],
            covs[b + 2u], covs[b + 4u], covs[b + 5u],
        );
        let placed = place_splat(params.place, layer, flags, centers[i].xyz, cov3d);
        let axis = thinnest_axis(placed.cov);
        for (var j = 0u; j < params.counts.x; j++) {
            let dir = params.dirs[j];
            let p = params.matrices[j] * vec4<f32>(placed.center, 1.0);
            let uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
            // Outside the maps nothing is known to be in the way.
            var open = 1.0;
            if all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0)) && p.z >= 0.0 && p.z <= 1.0 {
                // Past the splat's own extent towards the sky, and (for flat
                // splats seen at a slant, whose surface's depth changes
                // across a texel) the slope of their surface.
                let extent = sqrt(max(dot(dir.xyz, placed.cov * dir.xyz), 0.0));
                let c = abs(dot(axis.xyz, dir.xyz));
                let slope = axis.w * sqrt(max(1.0 - c * c, 0.0)) / max(c, 0.2);
                let bias = (2.0 * extent + (2.0 + 2.0 * slope) * params.texels[j]) * dir.w;
                open = textureSampleCompareLevel(maps, map_sampler, uv, j, p.z - bias);
            }
            xy += open * dir.xy;
            zn += vec2<f32>(open * dir.z, open);
        }
    }
    sums[2u * i] = pack2(xy.x, xy.y);
    sums[2u * i + 1u] = pack2(zn.x, zn.y);
    if (params.counts.y & 2u) != 0u {
        var out = 0u;
        if relit {
            let share = clamp(zn.y / f32(params.run.x), 0.0, 1.0);
            let sum = vec3<f32>(xy, zn.x);
            var bent = params.up.xyz;
            if dot(sum, sum) > 1e-6 {
                bent = normalize(sum);
            }
            let o = clamp(oct_encode(bent) * 0.5 + 0.5, vec2<f32>(0.0), vec2<f32>(1.0));
            out = u32(round(share * 255.0))
                | (u32(round(o.x * 255.0)) << 8u)
                | (u32(round(o.y * 255.0)) << 16u)
                | (255u << 24u);
        }
        result[i] = out;
    }
}
