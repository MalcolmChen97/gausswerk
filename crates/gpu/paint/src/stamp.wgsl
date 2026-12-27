// Stamp's preview (`stamp.rs`): where a Stamp stroke goes, each splat it
// reaches moves toward the SH coefficients of another splat, its source:
// the splat seen `params.offset.xy` pixels away on screen. The Paint tool's
// edit copies from the same sources: the cells this reads come back to it
// (`gw_core::paint::StampCells`, whose `source_at` the `source_at` here
// mirrors). A cell is a viewport pixel, holding the splat the selection's
// surface image shows there (`fs_surface_ids` in `splat.wgsl`: of the
// fragments at least `SURFACE_ALPHA` opaque, the nearest), copied in before
// these passes run; `keep` empties those showing a splat of another layer
// than the stroke's. Then a frame writes the colors of the splats hit since
// the last into `hits` (`colors`), as Blend's does.
//
// The splats' centers don't say what's seen: a large splat in front covers
// many pixels but has its center in one, and the pixels around that one
// would hold the centers of the splats behind it.
//
// `grid` holds, per cell, its splat (`NONE - index`, so 0 is none), a row
// of `params.screen.w` cells at a time (a texture copy's rows are whole
// multiples of 256 bytes: the cells past the viewport's width are empty),
// then a bit per splat whose colors were The renderer's
// `preview.wgsl` and `coefficients.wgsl` are prepended to this file.

struct StampParams {
    // xy: the offset from a splat to its source, in pixels.
    offset: vec4<f32>,
    // x and y: the cells across and down; z: the layer whose splats are
    // sources (NONE: any); w: the cells a row holds.
    screen: vec4<u32>,
};

@group(1) @binding(0) var<uniform> params: StampParams;
@group(1) @binding(1) var<storage, read_write> grid: array<atomic<u32>>;

// `StampCells::REACH`.
const REACH: i32 = 2;

fn cell_count() -> u32 {
    return params.screen.w * params.screen.y;
}

fn stamped_at(word: u32) -> u32 {
    return cell_count() + word;
}

// Where world point `p` is seen, in viewport pixels (as the Paint tool's
// `to_px`), and its clip-space w (not above 0 behind the camera).
fn to_px(p: vec3<f32>) -> vec3<f32> {
    let clip = stage.proj * stage.view * vec4<f32>(p, 1.0);
    let ndc = clip.xy / clip.w;
    return vec3<f32>(vec2<f32>(ndc.x + 1.0, 1.0 - ndc.y) * 0.5 * stage.viewport.xy, clip.w);
}

// The cell at viewport pixel `px`, or (-1, -1) off the viewport.
fn cell_at(px: vec2<f32>) -> vec2<i32> {
    let c = floor(px);
    let size = vec2<f32>(params.screen.xy);
    if any(c < vec2<f32>(0.0)) || any(c >= size) {
        return vec2<i32>(-1);
    }
    return vec2<i32>(c);
}

fn cell_index(c: vec2<i32>) -> u32 {
    return u32(c.y) * params.screen.w + u32(c.x);
}

// Empties the cells that show a splat of another layer than the stroke's
// (`params.screen.z`; NONE: any layer).
@compute @workgroup_size(256)
fn keep(
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let cell = invocation(lid, wg, groups);
    if cell >= cell_count() || params.screen.z == NONE {
        return;
    }
    let v = atomicLoad(&grid[cell]);
    if v != 0u && (NONE - v >= stage.splats.x || state_layer(state[NONE - v]) != params.screen.z) {
        atomicStore(&grid[cell], 0u);
    }
}

// The splat in cell (x, y), or NONE.
fn owner(x: i32, y: i32) -> u32 {
    let v = atomicLoad(&grid[cell_index(vec2<i32>(x, y))]);
    return select(NONE - v, NONE, v == 0u);
}

// The source of a splat seen at `px` less the offset (`StampCells::source_at`).
fn source_at(px: vec2<f32>) -> u32 {
    let c = cell_at(px);
    if c.x < 0 {
        return NONE;
    }
    let own = owner(c.x, c.y);
    if own != NONE {
        return own;
    }
    let size = vec2<i32>(params.screen.xy);
    for (var r = 1; r <= REACH; r++) {
        var best = NONE;
        var best_d2 = 0.0;
        for (var y = max(c.y - r, 0); y <= min(c.y + r, size.y - 1); y++) {
            for (var x = max(c.x - r, 0); x <= min(c.x + r, size.x - 1); x++) {
                if max(abs(x - c.x), abs(y - c.y)) != r {
                    continue;
                }
                let splat = owner(x, y);
                if splat == NONE {
                    continue;
                }
                let d = vec2<f32>(f32(x), f32(y)) + 0.5 - px;
                let d2 = dot(d, d);
                if best == NONE || d2 < best_d2 {
                    best = splat;
                    best_d2 = d2;
                }
            }
        }
        if best != NONE {
            return best;
        }
    }
    return NONE;
}

// The splats the brush reaches that have no colors yet get their sources'.
@compute @workgroup_size(256)
fn colors(
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let w = invocation(lid, wg, groups);
    if w >= stage.hits_at.w {
        return;
    }
    let done = atomicLoad(&grid[stamped_at(w)]);
    var bits = hits[w] & ~done;
    var now_done = done;
    let n = width();
    while bits != 0u {
        let bit = firstTrailingBit(bits);
        let i = w * 32u + bit;
        bits &= bits - 1u;
        if i >= stage.splats.x || !is_target(i) {
            continue;
        }
        let p = world_center(i);
        let px = to_px(p);
        var seen = 0u;
        var base = 0u;
        let s = select(NONE, source_at(px.xy + params.offset.xy), px.z > 0.0);
        if s != NONE && !in_part(s) {
            // The dispatch with its source's part bound takes it.
            continue;
        }
        if s != NONE {
            var c: array<f32, 49>;
            for (var h = 0u; h + 1u < n; h++) {
                c[1u + h] = sh_half(s, h);
            }
            // SH coefficients are in the layer's frame (the source's too:
            // a stroke hits one layer).
            let layer = layer_entry(state_layer(state[i]));
            let world_dir = view_dir(stage.view, stage.proj, stage.eye.xyz, p);
            let dir = normalize(upper3(layer.model_inv) * world_dir);
            seen = pack_color(eval_coeffs(&c, dir));
            base = pack_color(coeff(&c, 0u));
        }
        hits[stage.hits_at.y + i] = seen;
        hits[stage.hits_at.z + i] = base;
        now_done |= 1u << bit;
    }
    if now_done != done {
        atomicStore(&grid[stamped_at(w)], now_done);
    }
}
