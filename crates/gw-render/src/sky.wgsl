// Contact shadows (sky occlusion) on splats. `project.wgsl` is prepended.
//
// `cull` (once per run) lists the splats any direction's map can see:
// only those are drawn into the maps and shaded. `args` turns their count
// into indirect draw and dispatch arguments. `main` adds one batch of sky
// directions to each listed splat's running sums and, after the last batch,
// turns them into the darkening the splat shader applies.
//
// Captured splats have their occlusion by other captured splats baked in,
// so only what meshes (and added splat layers, drawn into the mesh maps) add
// counts: per direction, `seen` is whether the sky is open past the captured
// splats, and the darkening is 1 − Σ w·seen·open past meshes / Σ w·seen.
// Directions the captured splats block drop out of both sums; a splat no
// mesh shades keeps exactly its color. Added splats are shaded like meshes:
// by everything, every direction counting.

struct SkyParams {
    // World to each direction's depth map (orthographic, depth 0–1).
    matrices: array<mat4x4<f32>, 4>,
    // xyz: unit direction towards the sky; w: depth-map units per world unit.
    dirs: array<vec4<f32>, 4>,
    // x: directions in this batch, y: bit 0 = first batch (start from zero),
    // bit 1 = last batch (write the result), z: splat count, w: workgroups
    // along x for a dispatch over all splats (`cull`).
    counts: vec4<u32>,
    // Each direction's depth-map texel size in world units.
    texels: vec4<f32>,
    place: Placement,
    lattice: array<vec4<f32>, 256>,
};

@group(0) @binding(0) var<uniform> sky: SkyParams;
@group(0) @binding(1) var<storage, read> centers: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> covs: array<f32>;
@group(0) @binding(3) var<storage, read> state: array<u32>;
@group(0) @binding(4) var<storage, read> layers: array<LayerGpu>;
// Per listed splat: Σ w·seen·open (low 16 bits) and Σ w·seen (high), × SUM_SCALE.
@group(0) @binding(5) var<storage, read_write> sums: array<u32>;
// Per splat, four to a word: the darkening × 255. Cleared before the last
// batch, which ORs in the listed splats' bytes.
@group(0) @binding(6) var<storage, read_write> shade: array<atomic<u32>>;
// This batch's depth maps of the meshes alone and of the splats alone.
@group(0) @binding(7) var mesh_maps: texture_depth_2d_array;
@group(0) @binding(8) var splat_maps: texture_depth_2d_array;
@group(0) @binding(9) var map_sampler: sampler_comparison;
// The listed splats (in no particular order) and how many there are.
@group(0) @binding(10) var<storage, read_write> candidates: array<u32>;
@group(0) @binding(11) var<storage, read_write> candidate_count: atomic<u32>;

// All of a run's maps, for `cull`.
struct CullParams {
    matrices: array<mat4x4<f32>, 64>,
    // The world box around everything the maps see.
    lo: vec4<f32>,
    hi: vec4<f32>,
};

@group(0) @binding(12) var<uniform> cull_params: CullParams;
// Indirect arguments: a draw (4 vertices, an instance per listed splat),
// then a dispatch over the listed splats.
@group(0) @binding(13) var<storage, read_write> indirect: array<u32>;

const HIDDEN: u32 = 2u;
const DELETED: u32 = 8u;
const SELECTED: u32 = 1u;
// Each direction adds a weight of at most 1, and there are at most 64.
const SUM_SCALE: f32 = 1000.0;

fn lattice_point(i: u32) -> vec3<f32> {
    return sky.lattice[i].xyz;
}

// The axis a splat is thinnest along (xyz: its normal if it's flat) and how
// flat it is (w: 0 for a ball or a needle, 1 for a disc). The smallest
// eigenvalue of a symmetric 3×3 matrix in closed form (Smith 1961); its
// eigenvector is perpendicular to the rows of (C − λI).
fn thinnest_axis(cov: mat3x3<f32>) -> vec4<f32> {
    let trace = cov[0][0] + cov[1][1] + cov[2][2];
    if trace <= 0.0 {
        return vec4<f32>(0.0, 0.0, 1.0, 0.0);
    }
    // Scaled to trace 1, so tiny splats don't underflow.
    let c = cov * (1.0 / trace);
    let q = 1.0 / 3.0;
    let off = c[0][1] * c[0][1] + c[0][2] * c[0][2] + c[1][2] * c[1][2];
    let d = vec3<f32>(c[0][0] - q, c[1][1] - q, c[2][2] - q);
    let p = sqrt((dot(d, d) + 2.0 * off) / 6.0);
    if p < 1e-4 {
        return vec4<f32>(0.0, 0.0, 1.0, 0.0);
    }
    let identity = mat3x3<f32>(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 0.0, 1.0));
    let b = (c - q * identity) * (1.0 / p);
    let phi = acos(clamp(determinant(b) * 0.5, -1.0, 1.0)) / 3.0;
    let largest = q + 2.0 * p * cos(phi);
    let smallest = q + 2.0 * p * cos(phi + 2.0943951);
    let middle = 1.0 - largest - smallest;
    let m = c - smallest * identity;
    var n = cross(m[0], m[1]);
    let n2 = cross(m[0], m[2]);
    let n3 = cross(m[1], m[2]);
    if dot(n2, n2) > dot(n, n) {
        n = n2;
    }
    if dot(n3, n3) > dot(n, n) {
        n = n3;
    }
    if dot(n, n) < 1e-12 {
        return vec4<f32>(0.0, 0.0, 1.0, 0.0);
    }
    let flatness = 1.0 - sqrt(max(smallest, 0.0) / max(middle, 1e-12));
    return vec4<f32>(normalize(n), clamp(flatness, 0.0, 1.0));
}

// Splat `i` placed in the world (as drawn) and its layer's contact shadow
// flags, if it's drawn at all.
fn placed_splat(i: u32, placed: ptr<function, Placed>, contact: ptr<function, u32>) -> bool {
    let word = state[i];
    let flags = state_flags(word);
    let layer = layers[min(state_layer(word), arrayLength(&layers) - 1u)];
    if (flags & (HIDDEN | DELETED)) != 0u || layer.params.y == 0.0 {
        return false;
    }
    *contact = layer_contact(layer);
    let b = i * 6u;
    let cov3d = mat3x3<f32>(
        covs[b + 0u], covs[b + 1u], covs[b + 2u],
        covs[b + 1u], covs[b + 3u], covs[b + 4u],
        covs[b + 2u], covs[b + 4u], covs[b + 5u],
    );
    *placed = place_splat(sky.place, layer, (flags & SELECTED) != 0u, centers[i].xyz, cov3d);
    return true;
}

// Lists splat `i` if any of the run's maps sees some of it.
@compute @workgroup_size(256)
fn cull(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x + gid.y * sky.counts.w * 256u;
    if i >= sky.counts.z {
        return;
    }
    var placed: Placed;
    var contact = 0u;
    if !placed_splat(i, &placed, &contact) || (contact & (CONTACT_CASTS | CONTACT_RECEIVES)) == 0u {
        return;
    }
    let c = placed.center;
    // At least three sigmas along its longest axis.
    let r = 3.0 * sqrt(max(placed.cov[0][0] + placed.cov[1][1] + placed.cov[2][2], 0.0));
    if any(c < cull_params.lo.xyz - r) || any(c > cull_params.hi.xyz + r) {
        return;
    }
    for (var k = 0u; k < 64u; k++) {
        let m = cull_params.matrices[k];
        let p = m * vec4<f32>(c, 1.0);
        // The radius in map units, along each of the map's axes.
        let margin = r * vec3<f32>(
            length(vec3<f32>(m[0][0], m[1][0], m[2][0])),
            length(vec3<f32>(m[0][1], m[1][1], m[2][1])),
            length(vec3<f32>(m[0][2], m[1][2], m[2][2])),
        );
        if all(abs(p.xy) <= vec2<f32>(1.0) + margin.xy) && p.z >= -margin.z && p.z <= 1.0 + margin.z {
            candidates[atomicAdd(&candidate_count, 1u)] = i;
            return;
        }
    }
}

// The indirect arguments for the listed splats.
@compute @workgroup_size(1)
fn args() {
    let n = atomicLoad(&candidate_count);
    indirect[0] = 4u;
    indirect[1] = n;
    indirect[2] = 0u;
    indirect[3] = 0u;
    let groups = (n + 255u) / 256u;
    let x = min(groups, 65535u);
    indirect[4] = x;
    indirect[5] = select(1u, (groups + x - 1u) / max(x, 1u), x > 0u);
    indirect[6] = 1u;
}

// Listed splat `slot`'s darkening (0–255), after adding this batch to its sums.
fn update(slot: u32, i: u32) -> u32 {
    let first = (sky.counts.y & 1u) != 0u;
    var sum = select(sums[slot], 0u, first);
    var placed: Placed;
    var contact = 0u;
    if placed_splat(i, &placed, &contact) && (contact & CONTACT_RECEIVES) != 0u {
        // Added splats (not captured) are drawn into the mesh maps, as
        // meshes: they're in the way of themselves there.
        let captured = (contact & CONTACT_CAPTURED) != 0u;
        let axis = thinnest_axis(placed.cov);
        var open = f32(sum & 0xffffu) / SUM_SCALE;
        var seen = f32(sum >> 16u) / SUM_SCALE;
        for (var j = 0u; j < sky.counts.x; j++) {
            let dir = sky.dirs[j];
            let texel = sky.texels[j];
            let p = sky.matrices[j] * vec4<f32>(placed.center, 1.0);
            let uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
            if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || p.z < 0.0 || p.z > 1.0 {
                continue;
            }
            // The splat's own extent towards the sky, so neither it nor its
            // neighbours on the same surface count as in the way.
            let extent = sqrt(max(dot(dir.xyz, placed.cov * dir.xyz), 0.0));
            let splat_bias = (2.0 * extent + 2.0 * texel) * dir.w;
            let mesh_bias = select(splat_bias, (0.5 * extent + 1.5 * texel) * dir.w, captured);
            let past_splats = textureSampleCompareLevel(splat_maps, map_sampler, uv, j, p.z - splat_bias);
            let past_meshes = textureSampleCompareLevel(mesh_maps, map_sampler, uv, j, p.z - mesh_bias);
            // Lambert's cosine for flat splats; round ones face every way.
            let w = mix(1.0, abs(dot(axis.xyz, dir.xyz)), axis.w);
            open += w * past_splats * past_meshes;
            // Captured splats: the directions captured splats block are
            // in their colors already, so they don't count. Added ones
            // lose those too.
            seen += select(w, w * past_splats, captured);
        }
        sum = u32(round(open * SUM_SCALE)) | (u32(round(seen * SUM_SCALE)) << 16u);
    }
    sums[slot] = sum;
    let open = f32(sum & 0xffffu);
    let seen = f32(sum >> 16u);
    if seen < 0.05 * SUM_SCALE {
        return 0u;
    }
    return u32(round(clamp(1.0 - open / seen, 0.0, 1.0) * 255.0));
}

// One listed splat per invocation (dispatched indirectly).
@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(num_workgroups) groups: vec3<u32>) {
    let slot = gid.x + gid.y * groups.x * 256u;
    if slot >= atomicLoad(&candidate_count) {
        return;
    }
    let i = candidates[slot];
    let dark = update(slot, i);
    if (sky.counts.y & 2u) != 0u && dark != 0u {
        atomicOr(&shade[i / 4u], dark << (8u * (i % 4u)));
    }
}
