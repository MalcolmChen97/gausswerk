// Stamp's preview (`stamp.rs`): where a Stamp stroke goes, each splat it
// reaches moves toward the SH coefficients of another splat, its source,
// seen `params.stamp.xy` pixels away on screen. The Paint tool's edit
// copies from the same sources: the cells this fills come back to it
// (`gw_core::paint::StampCells`, whose `source_at` `source_at` here
// mirrors). The viewport is cut into cells `CELL` pixels wide, each
// holding the front-most of the centers in it of the stroke layer's splats
// that are shown and at least `SURFACE_ALPHA` opaque: `nearest` finds its
// depth, `owners` the splat at that depth (the lowest index on a tie).
// Then a frame writes the colors of the splats hit since the last into
// `hits` (`colors`), as Blend's does.
//
// `grid` holds, per cell, the front-most depth (its bits inverted, so
// nearer is more and 0 is none), then per cell its splat (`NONE - index`,
// so the lowest index is the most, and 0 is none), then a bit per splat
// whose colors were written. `project.wgsl` and `paint_preview.wgsl` are
// prepended to this file.

// `StampCells::CELL` and `StampCells::REACH`.
const CELL: f32 = 2.0;
const REACH: i32 = 6;
const HIDDEN: u32 = 2u;
const DELETED: u32 = 8u;

fn cell_count() -> u32 {
    return params.screen.x * params.screen.y;
}

fn owners_at(cell: u32) -> u32 {
    return cell_count() + cell;
}

fn stamped_at(word: u32) -> u32 {
    return 2u * cell_count() + word;
}

// Where world point `p` is seen, in viewport pixels (as the Paint tool's
// `to_px`), and its clip-space w (not above 0 behind the camera).
fn to_px(p: vec3<f32>) -> vec3<f32> {
    let clip = params.proj * params.view * vec4<f32>(p, 1.0);
    let ndc = clip.xy / clip.w;
    return vec3<f32>(vec2<f32>(ndc.x + 1.0, 1.0 - ndc.y) * 0.5 * params.stamp.zw, clip.w);
}

// The cell at viewport pixel `px`, or (-1, -1) off the viewport.
fn cell_at(px: vec2<f32>) -> vec2<i32> {
    let c = floor(px / CELL);
    let size = vec2<f32>(params.screen.xy);
    if any(c < vec2<f32>(0.0)) || any(c >= size) {
        return vec2<i32>(-1);
    }
    return vec2<i32>(c);
}

fn cell_index(c: vec2<i32>) -> u32 {
    return u32(c.y) * params.screen.x + u32(c.x);
}

// Splat `i`'s cell and its depth's key there, if it can be a source; x is
// NONE if not.
fn source_cell(i: u32) -> vec2<u32> {
    let none = vec2<u32>(NONE, 0u);
    let word = state[i];
    let l = state_layer(word);
    if (state_flags(word) & (HIDDEN | DELETED)) != 0u || (params.screen.z != NONE && l != params.screen.z) {
        return none;
    }
    let layer = layer_entry(l);
    let local = centers[i].xyz;
    if !layer_shows(layer, local) || centers[i].w * layer.params.x < SURFACE_ALPHA {
        return none;
    }
    let p = (layer.model * vec4<f32>(local, 1.0)).xyz;
    let depth = -(params.view * vec4<f32>(p, 1.0)).z;
    let px = to_px(p);
    let c = cell_at(px.xy);
    if px.z <= 0.0 || depth <= 0.0 || c.x < 0 {
        return none;
    }
    return vec2<u32>(cell_index(c), ~bitcast<u32>(depth));
}

// Each cell's front-most depth.
@compute @workgroup_size(256)
fn nearest(
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let i = invocation(lid, wg, groups);
    if i >= params.splats.x {
        return;
    }
    let s = source_cell(i);
    if s.x != NONE {
        atomicMax(&grid[s.x], s.y);
    }
}

// Each cell's splat: the one at its front-most depth.
@compute @workgroup_size(256)
fn owners(
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let i = invocation(lid, wg, groups);
    if i >= params.splats.x {
        return;
    }
    let s = source_cell(i);
    if s.x != NONE && atomicLoad(&grid[s.x]) == s.y {
        atomicMax(&grid[owners_at(s.x)], NONE - i);
    }
}

// The splat in cell (x, y), or NONE.
fn owner(x: i32, y: i32) -> u32 {
    let v = atomicLoad(&grid[owners_at(cell_index(vec2<i32>(x, y)))]);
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
                let d = (vec2<f32>(f32(x), f32(y)) + 0.5) * CELL - px;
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
    if w >= params.hits_at.w {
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
        if i >= params.splats.x || !is_target(i) {
            continue;
        }
        let p = world_center(i);
        let px = to_px(p);
        var seen = 0u;
        var base = 0u;
        let s = select(NONE, source_at(px.xy + params.stamp.xy), px.z > 0.0);
        if s != NONE {
            var c: array<f32, 49>;
            for (var h = 0u; h + 1u < n; h++) {
                c[1u + h] = sh_half(s, h);
            }
            // SH coefficients are in the layer's frame (the source's too:
            // a stroke hits one layer).
            let layer = layer_entry(state_layer(state[i]));
            let world_dir = view_dir(params.view, params.proj, params.eye.xyz, p);
            let dir = normalize(upper3(layer.model_inv) * world_dir);
            seen = pack_color(eval_coeffs(&c, dir));
            base = pack_color(coeff(&c, 0u));
        }
        hits[params.hits_at.y + i] = seen;
        hits[params.hits_at.z + i] = base;
        now_done |= 1u << bit;
    }
    if now_done != done {
        atomicStore(&grid[stamped_at(w)], now_done);
    }
}
