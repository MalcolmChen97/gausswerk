// Blend's preview (`blend.rs`): where a Blend stroke goes, each splat it
// reaches moves toward the opacity-weighted average of the SH coefficients
// of the splats around it in 3D. The Paint tool's edit works the same
// averages out on the CPU (`crates/plugins/paint/src/blend.rs`), and the two
// must agree: cells a quarter of the blend radius wide sum their splats'
// coefficients by opacity; each cell's sums are blurred over the cells
// within 2.5 cells, weighed (1 - d²/2.5²)²; a splat takes the blurred sums of
// the eight cells whose centers are nearest it, interpolated trilinearly.
//
// The cells are a hash table in `grid`, filled as the stroke's hits come
// in: a frame takes the splats hit since the last (`take`), adds the cells
// the splats it reaches read (`reach`), marks the cells whose blur the new
// sums change (`stale`), blurs them again (`blur`), and writes the colors
// of the splats whose cells changed into `hits` (`colors`), where the
// render shader reads them (`own_color` and `own_base` in splat.wgsl).
// `project.wgsl` is prepended to this file.

struct BlendParams {
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    eye: vec4<f32>,
    // x: cell width, world units.
    cell: vec4<f32>,
    // The cell keys count from (`cell_key`).
    origin: vec4<i32>,
    // x: splats in the buffers; y: u32 words per splat in `sh`; z: SH
    // coefficients per splat (the base color's, then the rest's); w: SH
    // degree to evaluate.
    splats: vec4<u32>,
    // x: slots in the table (a power of two); y: unused; z: this frame's
    // number, from 1 (`blurred_at`); w: 1 if only selected splats blend.
    table: vec4<u32>,
    // Where `hits`'s parts start, in words: x the weights, y the colors
    // seen, z the base colors; w: words of hit bits.
    hits_at: vec4<u32>,
};

@group(0) @binding(0) var<uniform> params: BlendParams;
@group(0) @binding(1) var<storage, read> layers: array<LayerGpu>;
@group(0) @binding(2) var<storage, read> centers: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> sh: array<u32>;
@group(0) @binding(4) var<storage, read> state: array<u32>;
// The selection's hits (`SelectionBuffers::hits`): bits, weights, then the
// colors this writes.
@group(0) @binding(5) var<storage, read_write> hits: array<u32>;
// The table, in parts (`HEADER` and the functions below give where):
// header, two key words per slot, two flag words per slot (`DIRTY` |
// `STALE`, and the frame its blur was last worked out in), the sums per
// slot (fixed point, `SCALE`), the blurred sums per slot (f32), then a bit
// per splat taken in as a source, and a bit per splat whose colors were
// written.
@group(0) @binding(6) var<storage, read_write> grid: array<atomic<u32>>;

// Header words: [0] slots in use, [1] 1 if a cell found no slot.
const HEADER: u32 = 16u;
const USED: u32 = 0u;
const FULL: u32 = 1u;
// A slot whose sums changed this frame.
const DIRTY: u32 = 1u;
// A slot whose blurred sums need working out again.
const STALE: u32 = 2u;
// Sums are i32 multiples of 1 / SCALE: atomics are integer only. A cell
// holds up to about a million splats' worth before they overflow.
const SCALE: f32 = 2048.0;
// Floats a cell sums per splat at most: opacity, then 16 coefficients × 3.
const MAX_WIDTH: u32 = 49u;
const MAX_PROBES: u32 = 64u;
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

fn slots() -> u32 {
    return params.table.x;
}

// Floats a cell sums: the opacity, then three per coefficient.
fn width() -> u32 {
    return 1u + 3u * params.splats.z;
}

fn keys_at(slot: u32) -> u32 {
    return HEADER + 2u * slot;
}

fn flags_at(slot: u32) -> u32 {
    return HEADER + 2u * slots() + 2u * slot;
}

fn sums_at(slot: u32) -> u32 {
    return HEADER + 4u * slots() + width() * slot;
}

fn blurred_at(slot: u32) -> u32 {
    return HEADER + (4u + width()) * slots() + width() * slot;
}

fn seen_at(word: u32) -> u32 {
    return HEADER + (4u + 2u * width()) * slots() + word;
}

fn done_at(word: u32) -> u32 {
    return seen_at(params.hits_at.w) + word;
}

fn invocation(lid: u32, wg: vec3<u32>, groups: vec3<u32>) -> u32 {
    return (wg.y * groups.x + wg.x) * 256u + lid;
}

// Splat `i`'s center in the world.
fn world_center(i: u32) -> vec3<f32> {
    let layer = layer_entry(state_layer(state[i]));
    return (layer.model * vec4<f32>(centers[i].xyz, 1.0)).xyz;
}

fn cell_of(p: vec3<f32>) -> vec3<i32> {
    return vec3<i32>(floor(p / params.cell.x));
}

// The two key words of cell `c`, each with its top bit set (0 is an empty
// slot): x, y and z from `params.origin` in 21, 20 and 21 bits. (0, 0) if
// it's too far from the origin to have a key.
fn cell_key(c: vec3<i32>) -> vec2<u32> {
    let r = c - params.origin.xyz;
    if any(abs(r) >= vec3<i32>(1 << 20u, 1 << 19u, 1 << 20u)) {
        return vec2<u32>(0u);
    }
    let x = u32(r.x + (1 << 20u));
    let y = u32(r.y + (1 << 19u));
    let z = u32(r.z + (1 << 20u));
    let a = (y >> 10u) | (z << 10u);
    let b = x | ((y & 1023u) << 21u);
    return vec2<u32>(a | 0x80000000u, b | 0x80000000u);
}

fn key_cell(k: vec2<u32>) -> vec3<i32> {
    let a = k.x & 0x7fffffffu;
    let b = k.y & 0x7fffffffu;
    let x = i32(b & 0x1fffffu) - (1 << 20u);
    let y = i32((b >> 21u) | ((a & 1023u) << 10u)) - (1 << 19u);
    let z = i32(a >> 10u) - (1 << 20u);
    return vec3<i32>(x, y, z) + params.origin.xyz;
}

fn hash(k: vec2<u32>) -> u32 {
    var h = (k.x * 0x9e3779b9u) ^ (k.y + 0x7f4a7c15u);
    h ^= h >> 16u;
    h *= 0x85ebca6bu;
    h ^= h >> 13u;
    h *= 0xc2b2ae35u;
    h ^= h >> 16u;
    return h;
}

// Sets word `at` to `value` if it's empty (0). Returns what it holds
// then, and 1 if this call set it.
fn set_if_empty(at: u32, value: u32) -> vec2<u32> {
    loop {
        let r = atomicCompareExchangeWeak(&grid[at], 0u, value);
        if r.exchanged {
            return vec2<u32>(value, 1u);
        }
        // A weak exchange can fail with the word still empty: try again.
        if r.old_value != 0u {
            return vec2<u32>(r.old_value, 0u);
        }
    }
    return vec2<u32>(value, 0u);
}

// The slot of the cell with key `k`, taken if it has none yet (its blur is
// then stale); NONE if the table is full there. A slot's first word is
// claimed first, then its second: threads with the same first word and
// another second one go on to the next slot, so each key ends up in one.
fn claim(k: vec2<u32>) -> u32 {
    if k.x == 0u {
        return NONE;
    }
    let mask = slots() - 1u;
    var s = hash(k) & mask;
    for (var probe = 0u; probe < MAX_PROBES; probe++) {
        let at = keys_at(s);
        if set_if_empty(at, k.x).x == k.x {
            let b = set_if_empty(at + 1u, k.y);
            if b.x == k.y {
                if b.y == 1u {
                    atomicAdd(&grid[USED], 1u);
                    atomicOr(&grid[flags_at(s)], STALE);
                }
                return s;
            }
        }
        s = (s + 1u) & mask;
    }
    atomicStore(&grid[FULL], 1u);
    return NONE;
}

// The slot of the cell with key `k`, or NONE if it has none.
fn find(k: vec2<u32>) -> u32 {
    if k.x == 0u {
        return NONE;
    }
    let mask = slots() - 1u;
    var s = hash(k) & mask;
    for (var probe = 0u; probe < MAX_PROBES; probe++) {
        let a = atomicLoad(&grid[keys_at(s)]);
        if a == 0u {
            return NONE;
        }
        if a == k.x && atomicLoad(&grid[keys_at(s) + 1u]) == k.y {
            return s;
        }
        s = (s + 1u) & mask;
    }
    return NONE;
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

// Adds summed values to a cell's sums.
fn add_sums(c: vec3<i32>, run: ptr<function, array<f32, 49>>) {
    let slot = claim(cell_key(c));
    if slot == NONE {
        return;
    }
    let at = sums_at(slot);
    for (var j = 0u; j < width(); j++) {
        atomicAdd(&grid[at + j], bitcast<u32>(i32(round((*run)[j] * SCALE))));
    }
    atomicOr(&grid[flags_at(slot)], DIRTY);
}

// The splats hit since the last frame join the sums. A thread takes a word
// of hits; splats come in Morton order, so runs of them share a cell, and
// each run is summed before it's added.
@compute @workgroup_size(256)
fn take(
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let w = invocation(lid, wg, groups);
    if w >= params.hits_at.w {
        return;
    }
    let hit = hits[w];
    let seen = atomicLoad(&grid[seen_at(w)]);
    var bits = hit & ~seen;
    if bits == 0u {
        return;
    }
    atomicStore(&grid[seen_at(w)], hit | seen);
    var run: array<f32, 49>;
    var cell = vec3<i32>(0);
    var open = false;
    let n = width();
    while bits != 0u {
        let i = w * 32u + firstTrailingBit(bits);
        bits &= bits - 1u;
        if i >= params.splats.x {
            break;
        }
        let c = cell_of(world_center(i));
        if open && any(c != cell) {
            add_sums(cell, &run);
            for (var j = 0u; j < n; j++) {
                run[j] = 0.0;
            }
        }
        cell = c;
        open = true;
        let alpha = centers[i].w;
        run[0] += alpha;
        for (var h = 0u; h + 1u < n; h++) {
            run[1u + h] += alpha * sh_half(i, h);
        }
    }
    if open {
        add_sums(cell, &run);
    }
}

// The lower of the eight cells a splat at `p` reads, and where it is
// between them (`Blurred::average` in the plugin).
fn corner_base(p: vec3<f32>) -> vec3<f32> {
    return floor(p / params.cell.x - 0.5);
}

fn corner(k: u32) -> vec3<i32> {
    return vec3<i32>(i32(k & 1u), i32((k >> 1u) & 1u), i32((k >> 2u) & 1u));
}

// The splats the brush reaches that have no colors yet get the cells they
// read.
@compute @workgroup_size(256)
fn reach(
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let w = invocation(lid, wg, groups);
    if w >= params.hits_at.w {
        return;
    }
    var bits = hits[w] & ~atomicLoad(&grid[done_at(w)]);
    while bits != 0u {
        let i = w * 32u + firstTrailingBit(bits);
        bits &= bits - 1u;
        if i >= params.splats.x || !is_target(i) {
            continue;
        }
        let base = vec3<i32>(corner_base(world_center(i)));
        for (var k = 0u; k < 8u; k++) {
            claim(cell_key(base + corner(k)));
        }
    }
}

// The blur's reach in cells, and its weight at squared distance `d2` (in
// cells²); 0 beyond it.
const BLUR: f32 = 2.5;

fn blur_weight(o: vec3<i32>) -> f32 {
    let d2 = f32(dot(o, o)) / (BLUR * BLUR);
    if d2 >= 1.0 {
        return 0.0;
    }
    return (1.0 - d2) * (1.0 - d2);
}

fn slot_cell(slot: u32) -> vec3<i32> {
    let at = keys_at(slot);
    return key_cell(vec2<u32>(atomicLoad(&grid[at]), atomicLoad(&grid[at + 1u])));
}

// A cell whose sums changed makes the blur of the cells around it stale.
@compute @workgroup_size(256)
fn stale(
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let s = invocation(lid, wg, groups);
    if s >= slots() || (atomicLoad(&grid[flags_at(s)]) & DIRTY) == 0u {
        return;
    }
    atomicAnd(&grid[flags_at(s)], ~DIRTY);
    let c = slot_cell(s);
    for (var z = -2; z <= 2; z++) {
        for (var y = -2; y <= 2; y++) {
            for (var x = -2; x <= 2; x++) {
                let o = vec3<i32>(x, y, z);
                if blur_weight(o) > 0.0 {
                    let near = find(cell_key(c + o));
                    if near != NONE {
                        atomicOr(&grid[flags_at(near)], STALE);
                    }
                }
            }
        }
    }
}

// Stale cells blur the sums around them again.
@compute @workgroup_size(256)
fn blur(
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let s = invocation(lid, wg, groups);
    if s >= slots() || (atomicLoad(&grid[flags_at(s)]) & STALE) == 0u {
        return;
    }
    atomicAnd(&grid[flags_at(s)], ~STALE);
    let c = slot_cell(s);
    let n = width();
    var sum: array<f32, 49>;
    for (var z = -2; z <= 2; z++) {
        for (var y = -2; y <= 2; y++) {
            for (var x = -2; x <= 2; x++) {
                let o = vec3<i32>(x, y, z);
                let wo = blur_weight(o);
                if wo == 0.0 {
                    continue;
                }
                let near = find(cell_key(c + o));
                if near == NONE {
                    continue;
                }
                let at = sums_at(near);
                for (var j = 0u; j < n; j++) {
                    sum[j] += wo * f32(bitcast<i32>(atomicLoad(&grid[at + j]))) / SCALE;
                }
            }
        }
    }
    let at = blurred_at(s);
    for (var j = 0u; j < n; j++) {
        atomicStore(&grid[at + j], bitcast<u32>(sum[j]));
    }
    atomicStore(&grid[flags_at(s) + 1u], params.table.z);
}

// The color averaged coefficients `avg` give toward `dir` (unit, in the
// splat's frame), as splat.wgsl's `eval_sh` evaluates a splat's.
fn avg_coeff(avg: ptr<function, array<f32, 49>>, k: u32) -> vec3<f32> {
    return vec3<f32>((*avg)[1u + 3u * k], (*avg)[2u + 3u * k], (*avg)[3u + 3u * k]);
}

fn eval_avg(avg: ptr<function, array<f32, 49>>, dir: vec3<f32>) -> vec3<f32> {
    var color = avg_coeff(avg, 0u);
    let coeffs = params.splats.z;
    let degree = params.splats.w;
    if degree < 1u || coeffs < 4u {
        return color;
    }
    let x = dir.x;
    let y = dir.y;
    let z = dir.z;
    let c1 = 0.4886025119029199;
    color += c1 * (-y * avg_coeff(avg, 1u) + z * avg_coeff(avg, 2u) - x * avg_coeff(avg, 3u));
    if degree < 2u || coeffs < 9u {
        return color;
    }
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    color += 1.0925484305920792 * x * y * avg_coeff(avg, 4u)
        - 1.0925484305920792 * y * z * avg_coeff(avg, 5u)
        + 0.31539156525252005 * (2.0 * zz - xx - yy) * avg_coeff(avg, 6u)
        - 1.0925484305920792 * x * z * avg_coeff(avg, 7u)
        + 0.5462742152960396 * (xx - yy) * avg_coeff(avg, 8u);
    if degree < 3u || coeffs < 16u {
        return color;
    }
    color += -0.5900435899266435 * y * (3.0 * xx - yy) * avg_coeff(avg, 9u)
        + 2.890611442640554 * x * y * z * avg_coeff(avg, 10u)
        - 0.4570457994644658 * y * (4.0 * zz - xx - yy) * avg_coeff(avg, 11u)
        + 0.3731763325901154 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy) * avg_coeff(avg, 12u)
        - 0.4570457994644658 * x * (4.0 * zz - xx - yy) * avg_coeff(avg, 13u)
        + 1.445305721320277 * z * (xx - yy) * avg_coeff(avg, 14u)
        - 0.5900435899266435 * x * (xx - 3.0 * yy) * avg_coeff(avg, 15u);
    return color;
}

// A color as splat.wgsl's `own_color` reads it: 10 bits a channel over
// -0.5..1.5, and bit 30 set (`pack_paint_color` in selection.rs).
fn pack_color(c: vec3<f32>) -> u32 {
    let q = vec3<u32>(round(clamp((c + 0.5) * 0.5, vec3<f32>(0.0), vec3<f32>(1.0)) * 1023.0));
    return q.x | (q.y << 10u) | (q.z << 20u) | (1u << 30u);
}

// The splats the brush reaches get the colors of their averages: new ones,
// and those whose cells were blurred again this frame.
@compute @workgroup_size(256)
fn colors(
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let w = invocation(lid, wg, groups);
    if w >= params.hits_at.w {
        return;
    }
    let done = atomicLoad(&grid[done_at(w)]);
    var bits = hits[w];
    var now_done = done;
    let n = width();
    while bits != 0u {
        let bit = firstTrailingBit(bits);
        let i = w * 32u + bit;
        bits &= bits - 1u;
        if i >= params.splats.x || !is_target(i) {
            continue;
        }
        let p = world_center(i);
        let q = p / params.cell.x - 0.5;
        let base = floor(q);
        let f = q - base;
        let b = vec3<i32>(base);
        var corners: array<u32, 8>;
        var fresh = (done & (1u << bit)) == 0u;
        for (var k = 0u; k < 8u; k++) {
            let slot = find(cell_key(b + corner(k)));
            corners[k] = slot;
            if slot != NONE && atomicLoad(&grid[flags_at(slot) + 1u]) == params.table.z {
                fresh = true;
            }
        }
        if !fresh {
            continue;
        }
        var sum: array<f32, 49>;
        for (var k = 0u; k < 8u; k++) {
            let slot = corners[k];
            if slot == NONE {
                continue;
            }
            let o = vec3<f32>(corner(k));
            let t = select(1.0 - f, f, o == vec3<f32>(1.0));
            let wk = t.x * t.y * t.z;
            let at = blurred_at(slot);
            for (var j = 0u; j < n; j++) {
                sum[j] += wk * bitcast<f32>(atomicLoad(&grid[at + j]));
            }
        }
        var seen = 0u;
        var base_color = 0u;
        if sum[0] > 1e-6 {
            var avg: array<f32, 49>;
            for (var j = 1u; j < n; j++) {
                avg[j] = sum[j] / sum[0];
            }
            // SH coefficients are in the splat's layer's frame.
            let layer = layer_entry(state_layer(state[i]));
            let world_dir = view_dir(params.view, params.proj, params.eye.xyz, p);
            let dir = normalize(upper3(layer.model_inv) * world_dir);
            seen = pack_color(eval_avg(&avg, dir));
            base_color = pack_color(avg_coeff(&avg, 0u));
        }
        hits[params.hits_at.y + i] = seen;
        hits[params.hits_at.z + i] = base_color;
        now_done |= 1u << bit;
    }
    if now_done != done {
        atomicStore(&grid[done_at(w)], now_done);
    }
}
