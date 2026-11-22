// Training splats against views: the kernels of one op (a training step,
// a measurement or a count), in the order `gpu.rs` records them. The tests
// check the gradients against finite differences (`gpu/tests.rs`).
//
//   advance       moves to the next op in `ops`, clears the pair count
//   clear_ranges  empties every tile's range
//   project_emit  projects each splat, and writes a (tile, depth) key and
//                 the splat for each tile it reaches
//   finish_emit   the pair count as the sort's length, and tile_ranges' dispatch
//   (radix sort of the keys: radix_sort.wgsl)
//   tile_ranges   where each tile's pairs start and end
//   forward       draws a tile front to back, and the loss's gradient per pixel
//   evaluate      draws a tile, and sums its squared error against the view
//   backward      back to front, each splat's gradient with respect to what
//                 the view sees of it
//   update        on through the projection to the splat's parameters, and Adam
//
// The op index lives on the GPU (`control.op`), so that one submission
// holds many ops with nothing written in between.

const COEFFICIENTS: u32 = 16u;
const PARAMS: u32 = 59u;
const POSITION: u32 = 0u;
const SCALE: u32 = 3u;
const ROTATION: u32 = 6u;
const OPACITY: u32 = 10u;
const SH: u32 = 11u;

const DILATION: f32 = 0.3;
const NEAR: f32 = 0.01;
const NDC_LIMIT: f32 = 1.3;

const TILE: u32 = 16u;
const TILE_PIXELS: u32 = 256u;
const MIN_ALPHA: f32 = 1.0 / 255.0;
const MAX_ALPHA: f32 = 0.99;
const MIN_TRANSMITTANCE: f32 = 1e-4;
const MAX_VIEWS: u32 = 128u;

/// Floats of a splat's screen-space gradient: mean (2), conic (3), color
/// (3), opacity.
const GRADS: u32 = 9u;

struct View {
    // World to OpenCV camera space (x right, y down, z forward).
    rotation: mat3x3<f32>,
    translation: vec3<f32>,
    // The depths keys are quantized between.
    near: f32,
    eye: vec3<f32>,
    far: f32,
    focal: vec2<f32>,
    center: vec2<f32>,
    size: vec2<u32>,
    tiles_x: u32,
    // A key is the tile shifted left this far, and the depth in the bits
    // below.
    tile_shift: u32,
};

struct Setup {
    splats: u32,
    // How many pairs the key buffers hold.
    capacity: u32,
    // Tiles of the largest view: a measurement's stride in `partials`.
    tiles: u32,
    _pad0: u32,
    beta1: f32,
    beta2: f32,
    epsilon: f32,
    _pad1: f32,
    // Adam's step size per parameter, four to an entry.
    rates: array<vec4<f32>, 15>,
    views: array<View, MAX_VIEWS>,
};

struct Op {
    view: u32,
    // A measurement's place in `partials`.
    slot: u32,
    // 1 to leave out the splats the view's mesh hides (`hidden`).
    cull: u32,
    _pad1: u32,
    position_rate: f32,
    correct1: f32,
    correct2: f32,
    _pad2: f32,
};

struct Control {
    op: atomic<u32>,
    // Pairs emitted this op, and the most any op has emitted.
    total: atomic<u32>,
    peak: atomic<u32>,
    _pad: u32,
};

@group(0) @binding(0) var<uniform> setup: Setup;
@group(0) @binding(1) var<storage, read> ops: array<Op>;
@group(0) @binding(2) var<storage, read_write> control: Control;
// PARAMS floats a splat (see train/mod.rs), parameter-major: parameter k
// of splat i at k * splats + i, so that neighbouring threads read
// neighbouring floats (`at`).
@group(0) @binding(3) var<storage, read_write> params: array<f32>;
// Three a splat: (mean, conic.xy), (conic.z, opacity, depth, radius), (color, 0).
@group(0) @binding(4) var<storage, read_write> projected: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read_write> keys: array<u32>;
@group(0) @binding(6) var<storage, read_write> values: array<u32>;
@group(0) @binding(7) var<storage, read_write> ranges: array<vec2<u32>>;
// Two a pixel, tile-major: the loss's gradient (RGB, coverage), and
// (transmittance, bits of the count of pairs drawn, 0, 0).
@group(0) @binding(8) var<storage, read_write> pixels: array<vec4<f32>>;
// GRADS a splat, as f32 bits: added to by CAS, as WebGPU has no float atomics.
@group(0) @binding(9) var<storage, read_write> grads: array<atomic<u32>>;
// Adam's moments, as `params` holds the parameters.
@group(0) @binding(10) var<storage, read_write> first_moments: array<f32>;
@group(0) @binding(16) var<storage, read_write> second_moments: array<f32>;
// Each splat's size, which scales its position's step.
@group(0) @binding(11) var<storage, read> sizes: array<f32>;
// The op's view (`TrainViews`, drawn just before it), in its top-left
// corner: premultiplied RGB and coverage.
@group(0) @binding(12) var targets: texture_2d<f32>;
// A measurement's squared error and value count, per tile.
@group(0) @binding(13) var<storage, read_write> partials: array<vec2<f32>>;
// The radix sort's length, and tile_ranges' indirect dispatch.
@group(0) @binding(14) var<storage, read_write> sort_len: array<u32>;
@group(0) @binding(15) var<storage, read_write> dispatch: array<u32>;
// How far each pixel's surface is along the op's view direction (f32
// bits, infinite where there's none), as `targets`.
@group(0) @binding(17) var depths: texture_2d<u32>;

fn current_op() -> Op {
    return ops[atomicLoad(&control.op)];
}

/// The index of a thread of a dispatch spread over x and y (x is limited
/// to 65 535 workgroups).
fn linear(wg: vec3<u32>, groups: vec3<u32>, lid: u32, size: u32) -> u32 {
    return (wg.y * groups.x + wg.x) * size + lid;
}

@compute @workgroup_size(1)
fn advance() {
    // Starts at u32 max: the first op is 0.
    atomicAdd(&control.op, 1u);
    atomicStore(&control.total, 0u);
}

@compute @workgroup_size(256)
fn clear_ranges(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x < arrayLength(&ranges) {
        ranges[id.x] = vec2<u32>(0u);
    }
}

// ---- Projection ----
//
// As the splat renderer projects splats (`splat.wgsl`): EWA splatting, the
// 3D covariance through the projection's Jacobian at the splat's center,
// plus 3DGS's low-pass of DILATION px².

/// Where parameter `k` of splat `i` is in `params` and the moments.
fn at(i: u32, k: u32) -> u32 {
    return k * setup.splats + i;
}

fn param(i: u32, k: u32) -> f32 {
    return params[at(i, k)];
}

fn param3(i: u32, k: u32) -> vec3<f32> {
    return vec3<f32>(params[at(i, k)], params[at(i, k + 1u)], params[at(i, k + 2u)]);
}

/// What the projection and its gradient both work out from a splat.
struct Seen {
    ok: bool,
    camera_point: vec3<f32>,
    rotation: mat3x3<f32>,
    unit: vec4<f32>,
    q_length: f32,
    scale: vec3<f32>,
    sigma: mat3x3<f32>,
    t0: vec3<f32>,
    t1: vec3<f32>,
    covariance: vec3<f32>,
    direction: vec3<f32>,
    distance: f32,
};

/// The rotation of unit quaternion `q`, stored (w, x, y, z).
fn rotation_matrix(q: vec4<f32>) -> mat3x3<f32> {
    let w = q.x;
    let x = q.y;
    let y = q.z;
    let z = q.w;
    return mat3x3<f32>(
        vec3<f32>(1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + w * z), 2.0 * (x * z - w * y)),
        vec3<f32>(2.0 * (x * y - w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + w * x)),
        vec3<f32>(2.0 * (x * z + w * y), 2.0 * (y * z - w * x), 1.0 - 2.0 * (x * x + y * y)),
    );
}

fn seen(i: u32, view: View) -> Seen {
    var s: Seen;
    s.ok = false;
    let position = param3(i, POSITION);
    let c = view.rotation * position + view.translation;
    // Written so that NaN fails.
    if !(c.z >= NEAR) {
        return s;
    }
    let iz = 1.0 / c.z;
    let pixel = view.focal * c.xy * iz + view.center;
    let ndc = pixel / (0.5 * vec2<f32>(view.size)) - 1.0;
    if !(max(abs(ndc.x), abs(ndc.y)) <= NDC_LIMIT) {
        return s;
    }
    let f = view.focal;
    let iz2 = iz * iz;
    let rt = transpose(view.rotation);
    s.t0 = rt * vec3<f32>(f.x * iz, 0.0, -f.x * c.x * iz2);
    s.t1 = rt * vec3<f32>(0.0, f.y * iz, -f.y * c.y * iz2);

    let q = vec4<f32>(param3(i, ROTATION), param(i, ROTATION + 3u));
    let len = length(q);
    if !(len > 1e-12) {
        return s;
    }
    s.q_length = len;
    s.unit = q / len;
    s.rotation = rotation_matrix(s.unit);
    s.scale = exp(param3(i, SCALE));
    let m = mat3x3<f32>(
        s.rotation[0] * s.scale.x,
        s.rotation[1] * s.scale.y,
        s.rotation[2] * s.scale.z,
    );
    s.sigma = m * transpose(m);
    s.covariance = vec3<f32>(
        dot(s.t0, s.sigma * s.t0) + DILATION,
        dot(s.t0, s.sigma * s.t1),
        dot(s.t1, s.sigma * s.t1) + DILATION,
    );
    let offset = position - view.eye;
    s.distance = length(offset);
    s.direction = offset / max(s.distance, 1e-12);
    s.camera_point = c;
    s.ok = true;
    return s;
}

fn determinant(covariance: vec3<f32>) -> f32 {
    return covariance.x * covariance.z - covariance.y * covariance.y;
}

const C0: f32 = 0.2820948;
const C1: f32 = 0.4886025;
const K4: f32 = 1.0925484;
const K6: f32 = 0.31539157;
const K8: f32 = 0.5462742;
const K9: f32 = 0.5900436;
const K10: f32 = 2.8906114;
const K11: f32 = 0.4570458;
const K12: f32 = 0.37317633;
const K14: f32 = 1.4453057;

/// The degree-3 SH basis at unit direction `d`, from the eye to the splat,
/// in 3DGS's conventions (as `eval_sh` in `splat.wgsl`).
fn sh_basis(d: vec3<f32>) -> array<f32, 16> {
    let x = d.x;
    let y = d.y;
    let z = d.z;
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    return array<f32, 16>(
        C0,
        -C1 * y,
        C1 * z,
        -C1 * x,
        K4 * x * y,
        -K4 * y * z,
        K6 * (2.0 * zz - xx - yy),
        -K4 * x * z,
        K8 * (xx - yy),
        -K9 * y * (3.0 * xx - yy),
        K10 * x * y * z,
        -K11 * y * (4.0 * zz - xx - yy),
        K12 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy),
        -K11 * x * (4.0 * zz - xx - yy),
        K14 * z * (xx - yy),
        -K9 * x * (xx - 3.0 * yy),
    );
}

/// The gradient of each of `sh_basis` with respect to `d`, taking its three
/// components as independent: the caller projects out the part along `d`,
/// which a unit direction can't move along.
fn sh_basis_gradient(d: vec3<f32>) -> array<vec3<f32>, 16> {
    let x = d.x;
    let y = d.y;
    let z = d.z;
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    return array<vec3<f32>, 16>(
        vec3<f32>(0.0),
        vec3<f32>(0.0, -C1, 0.0),
        vec3<f32>(0.0, 0.0, C1),
        vec3<f32>(-C1, 0.0, 0.0),
        K4 * vec3<f32>(y, x, 0.0),
        -K4 * vec3<f32>(0.0, z, y),
        K6 * vec3<f32>(-2.0 * x, -2.0 * y, 4.0 * z),
        -K4 * vec3<f32>(z, 0.0, x),
        K8 * vec3<f32>(2.0 * x, -2.0 * y, 0.0),
        -K9 * vec3<f32>(6.0 * x * y, 3.0 * xx - 3.0 * yy, 0.0),
        K10 * vec3<f32>(y * z, x * z, x * y),
        -K11 * vec3<f32>(-2.0 * x * y, 4.0 * zz - xx - 3.0 * yy, 8.0 * y * z),
        K12 * vec3<f32>(-6.0 * x * z, -6.0 * y * z, 6.0 * zz - 3.0 * xx - 3.0 * yy),
        -K11 * vec3<f32>(4.0 * zz - 3.0 * xx - yy, -2.0 * x * y, 8.0 * x * z),
        K14 * vec3<f32>(2.0 * x * z, -2.0 * y * z, xx - yy),
        -K9 * vec3<f32>(3.0 * xx - 3.0 * yy, -6.0 * x * y, 0.0),
    );
}

/// The splat's color before clamping.
fn raw_color(i: u32, basis: array<f32, 16>) -> vec3<f32> {
    var color = vec3<f32>(0.5);
    for (var k = 0u; k < COEFFICIENTS; k++) {
        color += param3(i, SH + 3u * k) * basis[k];
    }
    return color;
}

fn sigmoid(x: f32) -> f32 {
    return 1.0 / (1.0 + exp(-x));
}

/// Whether the view's mesh has a surface well in front of a splat at
/// `depth` at pixel `at`.
fn behind_surface(view: View, at: vec2<f32>, depth: f32, slack: f32) -> bool {
    let pixel = vec2<u32>(clamp(at, vec2<f32>(0.0), vec2<f32>(view.size) - 1.0));
    let surface = bitcast<f32>(textureLoad(depths, pixel, 0).x);
    return depth > surface + slack;
}

/// Whether the view's mesh hides a splat: the middle of it, `mean` and a
/// third of its `radius` (about its size) around, is behind the surface the
/// view sees there, by more than its own size and a couple of pixels (for
/// how far the surface's depth changes across a pixel).
///
/// Training leaves those out. Seen from outside, a closed surface hides its
/// far side, whose splats the views see from inside: drawn, they show the
/// far side's color through a splat in front, so a splat could turn
/// see-through for no cost, and does: patchy and see-through where nothing
/// is behind it, as seen from a side whose back is hidden. Left out, what
/// shows through a see-through splat is nothing, which the coverage the
/// views hold counts against it.
fn hidden(view: View, mean: vec2<f32>, radius: f32, depth: f32, scale: vec3<f32>) -> bool {
    let reach = max(max(scale.x, scale.y), scale.z);
    let pixel = depth / min(view.focal.x, view.focal.y);
    let slack = 3.0 * reach + 2.0 * pixel;
    let r = radius / 3.0;
    return behind_surface(view, mean, depth, slack)
        && behind_surface(view, mean + vec2<f32>(r, 0.0), depth, slack)
        && behind_surface(view, mean - vec2<f32>(r, 0.0), depth, slack)
        && behind_surface(view, mean + vec2<f32>(0.0, r), depth, slack)
        && behind_surface(view, mean - vec2<f32>(0.0, r), depth, slack);
}

@compute @workgroup_size(256)
fn project_emit(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    let i = linear(wg, groups, lid, 256u);
    if i >= setup.splats {
        return;
    }
    let op = current_op();
    let view = setup.views[op.view];
    let s = seen(i, view);
    if !s.ok {
        return;
    }
    let cov = s.covariance;
    let det = determinant(cov);
    if !(det > 0.0) {
        return;
    }
    let conic = vec3<f32>(cov.z, -cov.y, cov.x) / det;
    let mid = 0.5 * (cov.x + cov.z);
    let major = mid + sqrt(max(mid * mid - det, 0.1));
    let radius = ceil(3.0 * sqrt(major));
    let mean = view.focal * s.camera_point.xy / s.camera_point.z + view.center;
    let depth = s.camera_point.z;
    if op.cull != 0u && hidden(view, mean, radius, depth, s.scale) {
        return;
    }
    let color = max(raw_color(i, sh_basis(s.direction)), vec3<f32>(0.0));
    projected[3u * i] = vec4<f32>(mean, conic.xy);
    projected[3u * i + 1u] = vec4<f32>(conic.z, sigmoid(param(i, OPACITY)), depth, radius);
    projected[3u * i + 2u] = vec4<f32>(color, 0.0);

    // The tiles its square reaches, clamped as floats first: converting
    // one out of i32's range isn't defined.
    let tiles_y = (view.size.y + TILE - 1u) / TILE;
    let limit = vec2<f32>(f32(view.tiles_x), f32(tiles_y));
    let lo = clamp(floor((mean - radius) / f32(TILE)), vec2<f32>(-1.0), limit);
    let hi = clamp(floor((mean + radius) / f32(TILE)), vec2<f32>(-1.0), limit);
    let x0 = max(i32(lo.x), 0);
    let y0 = max(i32(lo.y), 0);
    let x1 = min(i32(hi.x), i32(view.tiles_x) - 1);
    let y1 = min(i32(hi.y), i32(tiles_y) - 1);
    if x0 > x1 || y0 > y1 {
        return;
    }
    let n = u32(x1 - x0 + 1) * u32(y1 - y0 + 1);
    let offset = atomicAdd(&control.total, n);
    if offset + n > setup.capacity {
        // Counted, so the host makes room for next time.
        return;
    }
    let levels = f32((1u << view.tile_shift) - 1u);
    let q = u32(clamp((depth - view.near) / (view.far - view.near), 0.0, 1.0) * levels);
    var k = offset;
    for (var y = u32(y0); y <= u32(y1); y++) {
        for (var x = u32(x0); x <= u32(x1); x++) {
            keys[k] = ((y * view.tiles_x + x) << view.tile_shift) | q;
            values[k] = i;
            k++;
        }
    }
}

@compute @workgroup_size(1)
fn finish_emit() {
    let total = atomicLoad(&control.total);
    atomicMax(&control.peak, total);
    let len = min(total, setup.capacity);
    sort_len[0] = len;
    let groups = max((len + 255u) / 256u, 1u);
    let x = min(groups, 65535u);
    dispatch[0] = x;
    dispatch[1] = (groups + x - 1u) / x;
    dispatch[2] = 1u;
}

@compute @workgroup_size(256)
fn tile_ranges(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    let i = linear(wg, groups, lid, 256u);
    let n = sort_len[0];
    if i >= n {
        return;
    }
    let shift = setup.views[current_op().view].tile_shift;
    let tile = keys[i] >> shift;
    if i == 0u || (keys[i - 1u] >> shift) != tile {
        ranges[tile].x = i;
    }
    if i + 1u == n || (keys[i + 1u] >> shift) != tile {
        ranges[tile].y = i + 1u;
    }
}

// ---- Drawing ----
//
// As 3DGS's rasterizer draws: 16 × 16 pixel tiles, each with the splats
// that reach it sorted by depth, front to back.

const FWD_BATCH: u32 = 256u;
// A batch of the tile's splats, three vec4s each (as in `projected`).
var<workgroup> fwd_splats: array<vec4<f32>, 768>;
var<workgroup> fwd_range: vec2<u32>;
var<workgroup> fwd_done: atomic<u32>;
var<workgroup> fwd_all: u32;

struct Drawn {
    // Premultiplied RGB and coverage.
    color: vec4<f32>,
    transmittance: f32,
    last: u32,
    inside: bool,
    pixel: vec2<u32>,
};

/// Draws the pixel of thread `lid` of tile `wg`, front to back. Called by
/// every thread of the workgroup (it has barriers).
fn draw(wg: vec2<u32>, lid: u32, view: View) -> Drawn {
    let tile = wg.y * view.tiles_x + wg.x;
    let px = wg * TILE + vec2<u32>(lid % TILE, lid / TILE);
    let inside = px.x < view.size.x && px.y < view.size.y;
    let at = vec2<f32>(px) + 0.5;
    if lid == 0u {
        fwd_range = ranges[tile];
        atomicStore(&fwd_done, 0u);
    }
    // Through workgroup memory, so the loop's bounds are uniform, as its
    // barriers need.
    let range = workgroupUniformLoad(&fwd_range);
    var t = 1.0;
    var color = vec3<f32>(0.0);
    var last = 0u;
    var done = !inside;
    var counted = false;
    for (var start = range.x; start < range.y; start += FWD_BATCH) {
        let j = start + lid;
        if j < range.y {
            let s = values[j];
            fwd_splats[3u * lid] = projected[3u * s];
            fwd_splats[3u * lid + 1u] = projected[3u * s + 1u];
            fwd_splats[3u * lid + 2u] = projected[3u * s + 2u];
        }
        workgroupBarrier();
        let count = min(FWD_BATCH, range.y - start);
        for (var k = 0u; k < count; k++) {
            // No `break` on `done`: uniformity analysis would then count
            // the rest of the loop as non-uniform.
            if !done {
                let a = fwd_splats[3u * k];
                let b = fwd_splats[3u * k + 1u];
                let d = at - a.xy;
                let power = -0.5 * (a.z * d.x * d.x + b.x * d.y * d.y) - a.w * d.x * d.y;
                let alpha = min(b.y * exp(power), MAX_ALPHA);
                if power <= 0.0 && alpha >= MIN_ALPHA {
                    let next = t * (1.0 - alpha);
                    if next < MIN_TRANSMITTANCE {
                        done = true;
                    } else {
                        color += fwd_splats[3u * k + 2u].xyz * (alpha * t);
                        t = next;
                        last = start - range.x + k + 1u;
                    }
                }
            }
        }
        if done && !counted {
            atomicAdd(&fwd_done, 1u);
            counted = true;
        }
        workgroupBarrier();
        if lid == 0u {
            fwd_all = atomicLoad(&fwd_done);
        }
        // Every pixel full (or outside): the rest can't show.
        if workgroupUniformLoad(&fwd_all) == TILE_PIXELS {
            break;
        }
    }
    var drawn: Drawn;
    drawn.color = vec4<f32>(color, 1.0 - t);
    drawn.transmittance = t;
    drawn.last = last;
    drawn.inside = inside;
    drawn.pixel = px;
    return drawn;
}

@compute @workgroup_size(256)
fn forward(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let op = current_op();
    let view = setup.views[op.view];
    let drawn = draw(wg.xy, lid, view);
    let index = (wg.y * view.tiles_x + wg.x) * TILE_PIXELS + lid;
    var d = vec4<f32>(0.0);
    var last = 0u;
    if drawn.inside {
        // L1: the residual's sign, over the pixel count.
        let wanted = textureLoad(targets, drawn.pixel, 0);
        d = sign(drawn.color - wanted) / f32(view.size.x * view.size.y);
        last = drawn.last;
    }
    pixels[2u * index] = d;
    pixels[2u * index + 1u] = vec4<f32>(drawn.transmittance, bitcast<f32>(last), 0.0, 0.0);
}

var<workgroup> eval_sum: array<vec2<f32>, 256>;

@compute @workgroup_size(256)
fn evaluate(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let op = current_op();
    let view = setup.views[op.view];
    let drawn = draw(wg.xy, lid, view);
    var e = vec2<f32>(0.0);
    if drawn.inside {
        let wanted = textureLoad(targets, drawn.pixel, 0);
        // Only pixels the mesh or the splats cover count.
        if !(wanted.a == 0.0 && drawn.color.a < MIN_ALPHA) {
            let r = drawn.color - wanted;
            e = vec2<f32>(dot(r, r), 4.0);
        }
    }
    eval_sum[lid] = e;
    for (var w = 128u; w > 0u; w >>= 1u) {
        workgroupBarrier();
        if lid < w {
            eval_sum[lid] += eval_sum[lid + w];
        }
    }
    if lid == 0u {
        partials[op.slot * setup.tiles + wg.y * view.tiles_x + wg.x] = eval_sum[0];
    }
}

// ---- The backward pass ----
//
// A pixel's color is C = Σ cᵢ·αᵢ·Tᵢ, so ∂C/∂αⱼ = Tⱼ·(cⱼ - Sⱼ), with Sⱼ the
// color of what is behind splat j as seen through it; its coverage is
// 1 - T, with ∂T/∂αⱼ = -T/(1 - αⱼ). Going back to front builds up Sⱼ and
// Tⱼ (T divided by each splat's 1 - α in turn).
//
// 64 threads a tile, each with 4 pixels (a column of the tile, 4 rows
// apart), so the per-splat sums over the tile are over 64 threads. Splats
// are taken GROUP at a time: each thread adds up its pixels' shares of
// all four in registers, then 36 threads each sum one of the 36 values
// over the 64 threads and add it to the splat's gradient. Two barriers
// per GROUP splats; one atomic add per value, splat and tile.
//
// Every index into a thread's state is a constant (a struct per pixel, an
// accumulator per splat of the group, passed to functions by pointer): a
// local array indexed by a loop counter is kept in memory rather than registers unless the driver unrolls the loop.

const BWD_THREADS: u32 = 64u;
const BWD_BATCH: u32 = 64u;
const GROUP: u32 = 4u;
// A row a value of the group, padded to 65 so the 36 summing threads read
// different memory banks.
const ROW: u32 = 65u;
var<workgroup> bwd_splats: array<vec4<f32>, 192>;
var<workgroup> bwd_ids: array<u32, 64>;
var<workgroup> bwd_partial: array<f32, 2340>;
var<workgroup> bwd_range: vec2<u32>;
var<workgroup> bwd_last: atomic<u32>;
var<workgroup> bwd_count: u32;

/// A pixel of the backward pass, back to front.
struct BackPixel {
    at: vec2<f32>,
    // The light reaching the splat being taken, and past them all.
    t: f32,
    t_final: f32,
    // The color of what is behind it, as seen through it.
    behind: vec3<f32>,
    // The loss's gradient with respect to the pixel.
    d: vec4<f32>,
    // The pairs it drew.
    last: u32,
};

/// A splat's gradient with respect to what the view sees of it.
struct Grad {
    mean: vec2<f32>,
    conic: vec3<f32>,
    color: vec3<f32>,
    opacity: f32,
};

/// Adds `v` to gradient float `i`, by compare-and-swap.
fn add_gradient(i: u32, v: f32) {
    var old = atomicLoad(&grads[i]);
    loop {
        let r = atomicCompareExchangeWeak(&grads[i], old, bitcast<u32>(bitcast<f32>(old) + v));
        if r.exchanged {
            break;
        }
        old = r.old_value;
    }
}

fn back_pixel(tile: u32, wg: vec2<u32>, local: u32) -> BackPixel {
    let index = tile * TILE_PIXELS + local;
    let state = pixels[2u * index + 1u];
    var p: BackPixel;
    p.at = vec2<f32>(wg * TILE + vec2<u32>(local % TILE, local / TILE)) + 0.5;
    p.d = pixels[2u * index];
    p.t = state.x;
    p.t_final = state.x;
    p.behind = vec3<f32>(0.0);
    p.last = bitcast<u32>(state.y);
    return p;
}

/// Pixel `p`'s share of the gradient of splat `j`, batch entry `b`, added
/// to `g`; `p` moves on past it.
fn pixel_backward(p: ptr<function, BackPixel>, j: u32, b: u32, g: ptr<function, Grad>) {
    if j >= (*p).last {
        return;
    }
    let a0 = bwd_splats[3u * b];
    let a1 = bwd_splats[3u * b + 1u];
    let color = bwd_splats[3u * b + 2u].xyz;
    let conic = vec3<f32>(a0.zw, a1.x);
    let opacity = a1.y;
    let o = (*p).at - a0.xy;
    let power = -0.5 * (conic.x * o.x * o.x + conic.z * o.y * o.y) - conic.y * o.x * o.y;
    let falloff = exp(power);
    let alpha = min(opacity * falloff, MAX_ALPHA);
    if power > 0.0 || alpha < MIN_ALPHA {
        return;
    }
    // The light reaching splat j.
    let t = (*p).t / (1.0 - alpha);
    (*p).t = t;
    let dc = (*p).d.xyz;
    (*g).color += dc * (alpha * t);
    let behind = (*p).behind;
    let d_alpha = dot(color - behind, dc) * t + (*p).d.w * (*p).t_final / (1.0 - alpha);
    (*p).behind = color * alpha + behind * (1.0 - alpha);
    if opacity * falloff >= MAX_ALPHA {
        // Clamped: it does not change with the splat.
        return;
    }
    (*g).opacity += falloff * d_alpha;
    let d_power = opacity * falloff * d_alpha;
    (*g).conic += vec3<f32>(-0.5 * o.x * o.x, -o.x * o.y, -0.5 * o.y * o.y) * d_power;
    (*g).mean += vec2<f32>(conic.x * o.x + conic.y * o.y, conic.y * o.x + conic.z * o.y)
        * d_power;
}

/// Splat `j` (batch entry `b`) through all four of a thread's pixels.
fn splat_backward(
    j: u32,
    b: u32,
    p0: ptr<function, BackPixel>,
    p1: ptr<function, BackPixel>,
    p2: ptr<function, BackPixel>,
    p3: ptr<function, BackPixel>,
) -> Grad {
    var g: Grad;
    pixel_backward(p0, j, b, &g);
    pixel_backward(p1, j, b, &g);
    pixel_backward(p2, j, b, &g);
    pixel_backward(p3, j, b, &g);
    return g;
}

/// Puts this thread's share of the group's splat `slot` where the summing
/// threads read it.
fn share(slot: u32, lid: u32, g: Grad) {
    let row = slot * GRADS * ROW + lid;
    bwd_partial[row] = g.mean.x;
    bwd_partial[row + ROW] = g.mean.y;
    bwd_partial[row + 2u * ROW] = g.conic.x;
    bwd_partial[row + 3u * ROW] = g.conic.y;
    bwd_partial[row + 4u * ROW] = g.conic.z;
    bwd_partial[row + 5u * ROW] = g.color.x;
    bwd_partial[row + 6u * ROW] = g.color.y;
    bwd_partial[row + 7u * ROW] = g.color.z;
    bwd_partial[row + 8u * ROW] = g.opacity;
}

@compute @workgroup_size(64)
fn backward(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let op = current_op();
    let view = setup.views[op.view];
    let tile = wg.y * view.tiles_x + wg.x;
    if lid == 0u {
        bwd_range = ranges[tile];
        atomicStore(&bwd_last, 0u);
    }
    var p0 = back_pixel(tile, wg.xy, lid);
    var p1 = back_pixel(tile, wg.xy, lid + BWD_THREADS);
    var p2 = back_pixel(tile, wg.xy, lid + 2u * BWD_THREADS);
    var p3 = back_pixel(tile, wg.xy, lid + 3u * BWD_THREADS);
    workgroupBarrier();
    atomicMax(&bwd_last, max(max(p0.last, p1.last), max(p2.last, p3.last)));
    workgroupBarrier();
    if lid == 0u {
        bwd_count = atomicLoad(&bwd_last);
    }
    let count = workgroupUniformLoad(&bwd_count);
    let range = workgroupUniformLoad(&bwd_range);

    // Pairs [start, end) of the tile in each batch, from the back.
    var end = count;
    loop {
        if end == 0u {
            break;
        }
        let start = end - min(end, BWD_BATCH);
        let j = start + lid;
        if j < end {
            let s = values[range.x + j];
            bwd_ids[lid] = s;
            bwd_splats[3u * lid] = projected[3u * s];
            bwd_splats[3u * lid + 1u] = projected[3u * s + 1u];
            bwd_splats[3u * lid + 2u] = projected[3u * s + 2u];
        }
        workgroupBarrier();
        // Groups of the batch from the back: splats k - 1 down to k - n.
        var k = end;
        loop {
            if k == start {
                break;
            }
            let n = min(k - start, GROUP);
            var g0: Grad;
            var g1: Grad;
            var g2: Grad;
            var g3: Grad;
            g0 = splat_backward(k - 1u, k - 1u - start, &p0, &p1, &p2, &p3);
            if n > 1u {
                g1 = splat_backward(k - 2u, k - 2u - start, &p0, &p1, &p2, &p3);
            }
            if n > 2u {
                g2 = splat_backward(k - 3u, k - 3u - start, &p0, &p1, &p2, &p3);
            }
            if n > 3u {
                g3 = splat_backward(k - 4u, k - 4u - start, &p0, &p1, &p2, &p3);
            }
            share(0u, lid, g0);
            share(1u, lid, g1);
            share(2u, lid, g2);
            share(3u, lid, g3);
            workgroupBarrier();
            if lid < GROUP * GRADS {
                let slot = lid / GRADS;
                if slot < n {
                    var sum = 0.0;
                    for (var q = 0u; q < BWD_THREADS; q++) {
                        sum += bwd_partial[lid * ROW + q];
                    }
                    if sum != 0.0 {
                        let s = bwd_ids[k - 1u - slot - start];
                        add_gradient(s * GRADS + lid % GRADS, sum);
                    }
                }
            }
            workgroupBarrier();
            k -= n;
        }
        end = start;
    }
}

// ---- Through the projection, and Adam ----
//
// From the gradient with respect to the projected splat (mean, conic,
// color, opacity) to its parameters':
//   the conic is the 2D covariance's inverse Q: dΣ₂ = -Q·G·Q, with G the
//     conic's gradient, its off-diagonal halved (it is in the matrix twice);
//   Σ₂ = T·Σ·Tᵀ with T = J·R (the Jacobian times the camera's rotation):
//     dΣ = Tᵀ·dΣ₂·T, and dT = 2·dΣ₂·T·Σ, which reaches J and, through J
//     and the mean, the camera-space center;
//   Σ = M·Mᵀ with M = R·S: dM = 2·dΣ·M, dR = dM·S, dSₖ = (Rᵀ·dM)ₖₖ, and
//     the log-scales' gradients are the scales' times the scales;
//   the rotation is q/|q|: the gradient for q is the unit quaternion's with
//     its part along it removed, over |q|;
//   the color is the SH plus 0.5, at least 0: the coefficients' gradients
//     are the basis times the color's, and the view direction's pulls on
//     the position.

/// `rotation_matrix`'s derivative with respect to (w, x, y, z), contracted
/// with `d`, the gradient with respect to the matrix.
fn rotation_gradient(q: vec4<f32>, d: mat3x3<f32>) -> vec4<f32> {
    let w = q.x;
    let x = q.y;
    let y = q.z;
    let z = q.w;
    // d[c][r]: row r, column c.
    let dw = 2.0 * (-z * d[1][0] + y * d[2][0] + z * d[0][1] - x * d[2][1] - y * d[0][2]
        + x * d[1][2]);
    let dx = 2.0 * (y * d[1][0] + z * d[2][0] + y * d[0][1] - 2.0 * x * d[1][1] - w * d[2][1]
        + z * d[0][2] + w * d[1][2] - 2.0 * x * d[2][2]);
    let dy = 2.0 * (-2.0 * y * d[0][0] + x * d[1][0] + w * d[2][0] + x * d[0][1] + z * d[2][1]
        - w * d[0][2] + z * d[1][2] - 2.0 * y * d[2][2]);
    let dz = 2.0 * (-2.0 * z * d[0][0] - w * d[1][0] + x * d[2][0] + w * d[0][1]
        - 2.0 * z * d[1][1] + y * d[2][1] + x * d[0][2] + y * d[1][2]);
    return vec4<f32>(dw, dx, dy, dz);
}

fn outer(u: vec3<f32>, v: vec3<f32>) -> mat3x3<f32> {
    return mat3x3<f32>(u * v.x, u * v.y, u * v.z);
}

fn rate(k: u32) -> f32 {
    return setup.rates[k / 4u][k % 4u];
}

/// One Adam step of parameter `k` of splat `i`, down `grad`.
fn adam(i: u32, k: u32, grad: f32, step: f32, op: Op) {
    let a = at(i, k);
    let m = setup.beta1 * first_moments[a] + (1.0 - setup.beta1) * grad;
    let v = setup.beta2 * second_moments[a] + (1.0 - setup.beta2) * grad * grad;
    first_moments[a] = m;
    second_moments[a] = v;
    params[a] -= step * (m / op.correct1) / (sqrt(v / op.correct2) + setup.epsilon);
}

@compute @workgroup_size(64)
fn update(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    let i = linear(wg, groups, lid, 64u);
    if i >= setup.splats {
        return;
    }
    let op = current_op();
    let view = setup.views[op.view];
    // Splats the view doesn't see keep their moments (sparse Adam).
    let s = seen(i, view);
    if !s.ok {
        return;
    }
    let cov = s.covariance;
    let det = determinant(cov);
    if !(det > 0.0) {
        return;
    }
    var g: array<f32, 9>;
    for (var k = 0u; k < GRADS; k++) {
        g[k] = bitcast<f32>(atomicLoad(&grads[i * GRADS + k]));
        atomicStore(&grads[i * GRADS + k], 0u);
    }
    let g_mean = vec2<f32>(g[0], g[1]);
    let g_conic = vec3<f32>(g[2], g[3], g[4]);
    let g_color = vec3<f32>(g[5], g[6], g[7]);

    // Color: each parameter is read before its own step changes it.
    let basis = sh_basis(s.direction);
    let gradient = sh_basis_gradient(s.direction);
    let raw = raw_color(i, basis);
    let d_color = select(vec3<f32>(0.0), g_color, raw > vec3<f32>(0.0));
    var d_direction = vec3<f32>(0.0);
    for (var k = 0u; k < COEFFICIENTS; k++) {
        let at = SH + 3u * k;
        d_direction += gradient[k] * dot(param3(i, at), d_color);
        let dk = d_color * basis[k];
        adam(i, at, dk.x, rate(at), op);
        adam(i, at + 1u, dk.y, rate(at + 1u), op);
        adam(i, at + 2u, dk.z, rate(at + 2u), op);
    }
    var d_world = (d_direction - s.direction * dot(s.direction, d_direction))
        / max(s.distance, 1e-12);

    let o = sigmoid(param(i, OPACITY));
    adam(i, OPACITY, g[8] * o * (1.0 - o), rate(OPACITY), op);

    // The conic is the 2D covariance's inverse: dΣ₂ = -Q·G·Q.
    let q = mat2x2<f32>(vec2<f32>(cov.z, -cov.y) / det, vec2<f32>(-cov.y, cov.x) / det);
    let gm = mat2x2<f32>(
        vec2<f32>(g_conic.x, 0.5 * g_conic.y),
        vec2<f32>(0.5 * g_conic.y, g_conic.z),
    );
    let d_cov = q * gm * q * -1.0;
    let g00 = d_cov[0][0];
    let g01 = d_cov[1][0];
    let g11 = d_cov[1][1];
    let t0 = s.t0;
    let t1 = s.t1;
    let d_sigma = outer(t0, t0) * g00 + (outer(t0, t1) + outer(t1, t0)) * g01
        + outer(t1, t1) * g11;
    let st0 = s.sigma * t0;
    let st1 = s.sigma * t1;
    let d_j0 = view.rotation * (2.0 * (g00 * st0 + g01 * st1));
    let d_j1 = view.rotation * (2.0 * (g01 * st0 + g11 * st1));

    let pc = s.camera_point;
    let f = view.focal;
    let iz = 1.0 / pc.z;
    let iz2 = iz * iz;
    let iz3 = iz2 * iz;
    var d_camera = vec3<f32>(
        d_j0.z * (-f.x * iz2),
        d_j1.z * (-f.y * iz2),
        d_j0.x * (-f.x * iz2) + d_j0.z * (2.0 * f.x * pc.x * iz3) + d_j1.y * (-f.y * iz2)
            + d_j1.z * (2.0 * f.y * pc.y * iz3),
    );
    d_camera += vec3<f32>(
        g_mean.x * f.x * iz,
        g_mean.y * f.y * iz,
        -g_mean.x * f.x * pc.x * iz2 - g_mean.y * f.y * pc.y * iz2,
    );
    d_world += transpose(view.rotation) * d_camera;

    // Σ = M·Mᵀ with M = R·S.
    let m = mat3x3<f32>(
        s.rotation[0] * s.scale.x,
        s.rotation[1] * s.scale.y,
        s.rotation[2] * s.scale.z,
    );
    let d_m = d_sigma * m * 2.0;
    let d_r = mat3x3<f32>(d_m[0] * s.scale.x, d_m[1] * s.scale.y, d_m[2] * s.scale.z);
    for (var k = 0u; k < 3u; k++) {
        adam(i, SCALE + k, dot(s.rotation[k], d_m[k]) * s.scale[k], rate(SCALE + k), op);
    }
    let d_unit = rotation_gradient(s.unit, d_r);
    let d_q = (d_unit - s.unit * dot(s.unit, d_unit)) / s.q_length;
    for (var k = 0u; k < 4u; k++) {
        adam(i, ROTATION + k, d_q[k], rate(ROTATION + k), op);
    }
    let step = op.position_rate * sizes[i];
    for (var k = 0u; k < 3u; k++) {
        adam(i, POSITION + k, d_world[k], step, op);
    }
}
