// Splat attributes (gw_core::attributes), for selecting splats by them: a
// filter that marks the splats passing its rules in the selection's hit
// bitset (`cs_filter`), and histograms of every attribute over the
// selectable splats (`cs_bounds`, then `cs_histogram`).
// `project.wgsl` is prepended to this file. `splat_values` must match
// `gw_core::attributes::Evaluator::values`.

// gw_core::attributes::Attribute, in its order.
const HUE: u32 = 0u;
const SATURATION: u32 = 1u;
const BRIGHTNESS: u32 = 2u;
const RED: u32 = 3u;
const GREEN: u32 = 4u;
const BLUE: u32 = 5u;
const COLOR_DIFFERENCE: u32 = 6u;
const OPACITY: u32 = 7u;
const SIZE: u32 = 8u;
const AREA: u32 = 9u;
const ELONGATION: u32 = 10u;
const HEIGHT: u32 = 11u;
const DISTANCE: u32 = 12u;
const VIEW_DEPENDENCE: u32 = 13u;
const ATTRIBUTES: u32 = 14u;
// Histogram axes in log10 (gw_core::attributes::Scale::Log).
fn is_log(a: u32) -> bool {
    return a == SIZE || a == AREA || a == ELONGATION;
}

const ANY_LAYER: u32 = 0xffffffffu;

const BINS: u32 = 128u;
// Per attribute: below the domain, the bins, above it.
const SLOTS: u32 = 130u;

struct AttributeParams {
    // xyz: the scene's up direction (Height).
    up: vec4<f32>,
    // xyz: the center for Distance, world space.
    center: vec4<f32>,
    // xyz: the reference color for Color difference, in Oklab; w: how much
    // lightness counts.
    lab: vec4<f32>,
    // x: splat count; y: workgroups per row of the 2D dispatch; z: u32 words
    // per splat in `sh`; w: SH coefficients per channel uploaded (1, 4, 9, 16).
    counts: vec4<u32>,
    // x: number of rules.
    rule_count: vec4<u32>,
    // x: only splats of this layer count; ANY_LAYER: any layer's.
    scope: vec4<u32>,
    // Per rule: x = min, y = max, z = attribute, w = flags (bit 0: invert,
    // bit 1: the range wraps around).
    rules: array<vec4<f32>, 16>,
    // Per attribute: x, y = the domain to bin (axis units); z = 1 to bin
    // the values' own range (from `cs_bounds`) instead.
    domains: array<vec4<f32>, 16>,
};

@group(0) @binding(0) var<uniform> params: AttributeParams;
// xyz: position, w: opacity after the sigmoid (and the 3D filter).
@group(0) @binding(1) var<storage, read> centers: array<vec4<f32>>;
// Upper triangle of the local 3D covariance per splat.
@group(0) @binding(2) var<storage, read> covs: array<f32>;
// f16 SH coefficients, as in `splat.wgsl`; coefficient 0 is 0.5 + C0 * dc.
// Only the splats of `sh_part`, which a dispatch is over.
@group(0) @binding(3) var<storage, read> sh: array<u32>;
@group(0) @binding(4) var<storage, read> state: array<u32>;
@group(0) @binding(5) var<storage, read> layers: array<LayerGpu>;
// The selection's hit bitset (`cs_filter`).
@group(0) @binding(6) var<storage, read_write> hits: array<atomic<u32>>;
// `cs_bounds` and `cs_histogram`: per attribute the values' range (two
// words: !ordered(min), ordered(max), so that both grow with atomicMax
// from zero), then per attribute SLOTS counts of all splats, then SLOTS
// counts of the selected ones.
@group(0) @binding(7) var<storage, read_write> histogram: array<atomic<u32>>;
// The splats `sh` holds: x = the first, y = the first after them.
@group(0) @binding(8) var<uniform> sh_part: vec4<u32>;

// `project.wgsl`'s crop code reads crop volumes through this.
fn layer_entry(i: u32) -> LayerGpu {
    return layers[min(i, arrayLength(&layers) - 1u)];
}

// `project.wgsl`'s lattice code calls this; attributes ignore previews.
fn lattice_point(i: u32) -> vec3<f32> {
    return vec3<f32>(0.0);
}

// No soft selection preview here (see `project.wgsl`): only the splat pass
// shows it.
fn soft_size() -> vec3<i32> {
    return vec3<i32>(0);
}

fn soft_level(c: vec3<i32>) -> f32 {
    return 1.0;
}

const SELECTED: u32 = 1u;
// Hidden, locked and deleted splats can't be selected.
const UNSELECTABLE: u32 = 14u;

fn splat_index(lid: u32, wg: vec3<u32>) -> u32 {
    return sh_part.x + (wg.y * params.counts.y + wg.x) * 256u + lid;
}

fn sh_half(base: u32, h: u32) -> f32 {
    let pair = unpack2x16float(sh[base + h / 2u]);
    return select(pair.x, pair.y, (h & 1u) == 1u);
}

fn sh_coeff(base: u32, k: u32) -> vec3<f32> {
    return vec3<f32>(sh_half(base, 3u * k), sh_half(base, 3u * k + 1u), sh_half(base, 3u * k + 2u));
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let low = c / 12.92;
    let high = pow((max(c, vec3<f32>(0.0)) + 0.055) / 1.055, vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

fn cbrt(x: f32) -> f32 {
    return select(0.0, pow(x, 1.0 / 3.0), x > 0.0);
}

// gw_core::attributes::oklab.
fn oklab(rgb: vec3<f32>) -> vec3<f32> {
    let c = srgb_to_linear(rgb);
    let l = cbrt(0.41222146 * c.r + 0.53633255 * c.g + 0.051445995 * c.b);
    let m = cbrt(0.2119035 * c.r + 0.6806995 * c.g + 0.10739696 * c.b);
    let s = cbrt(0.08830246 * c.r + 0.28171885 * c.g + 0.6299787 * c.b);
    return vec3<f32>(
        0.21045426 * l + 0.7936178 * m - 0.004072047 * s,
        1.9779985 * l - 2.4285922 * m + 0.4505937 * s,
        0.025904037 * l + 0.78277177 * m - 0.80867577 * s,
    );
}

// gw_core::attributes::hsv: hue in degrees, saturation, value.
fn hsv(rgb: vec3<f32>) -> vec3<f32> {
    let mx = max(rgb.r, max(rgb.g, rgb.b));
    let mn = min(rgb.r, min(rgb.g, rgb.b));
    let chroma = mx - mn;
    var hue = 0.0;
    if chroma > 1e-6 {
        if mx == rgb.r {
            let h = (rgb.g - rgb.b) / chroma;
            // rem_euclid(h, 6)
            hue = 60.0 * (h - 6.0 * floor(h / 6.0));
        } else if mx == rgb.g {
            hue = 60.0 * ((rgb.b - rgb.r) / chroma + 2.0);
        } else {
            hue = 60.0 * ((rgb.r - rgb.g) / chroma + 4.0);
        }
    }
    var saturation = 0.0;
    if mx > 1e-6 {
        saturation = chroma / mx;
    }
    return vec3<f32>(hue, saturation, mx);
}

// gw_core::attributes::top_eigenvalues.
fn top_eigenvalues(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> vec2<f32> {
    let trace = a + d + f;
    let q = trace / 3.0;
    let p1 = b * b + c * c + e * e;
    let p2 = (a - q) * (a - q) + (d - q) * (d - q) + (f - q) * (f - q) + 2.0 * p1;
    if p2 <= 1e-12 * trace * trace {
        return vec2<f32>(max(q, 0.0));
    }
    let p = sqrt(p2 / 6.0);
    let ba = (a - q) / p;
    let bd = (d - q) / p;
    let bf = (f - q) / p;
    let bb = b / p;
    let bc = c / p;
    let be = e / p;
    let det_b = ba * (bd * bf - be * be) - bb * (bb * bf - be * bc) + bc * (bb * be - bd * bc);
    let phi = acos(clamp(det_b * 0.5, -1.0, 1.0)) / 3.0;
    let l1 = q + 2.0 * p * cos(phi);
    let det = a * (d * f - e * e) - b * (b * f - e * c) + c * (b * e - d * c);
    let sum = max(trace - l1, 0.0);
    let product = max(det / max(l1, 1e-30), 0.0);
    let l2 = 0.5 * (sum + sqrt(max(sum * sum - 4.0 * product, 0.0)));
    return vec2<f32>(max(l1, 0.0), l2);
}

const FOUR_PI: f32 = 12.566370614359172;

// All attributes of splat `i` in `layer` (gw_core::attributes::Evaluator::values).
fn splat_values(i: u32, layer: LayerGpu) -> array<f32, 14> {
    var v: array<f32, 14>;
    let base = (i - sh_part.x) * params.counts.z;
    let rgb = clamp(layer.color * sh_coeff(base, 0u), vec3<f32>(0.0), vec3<f32>(1.0));
    let h = hsv(rgb);
    v[HUE] = h.x;
    v[SATURATION] = h.y;
    v[BRIGHTNESS] = h.z;
    v[RED] = rgb.r;
    v[GREEN] = rgb.g;
    v[BLUE] = rgb.b;
    let dl = oklab(rgb) - params.lab.xyz;
    v[COLOR_DIFFERENCE] = length(vec3<f32>(dl.x * params.lab.w, dl.y, dl.z));

    let center = centers[i];
    v[OPACITY] = center.w * layer.params.x;

    let k = i * 6u;
    let local = mat3x3<f32>(
        covs[k + 0u], covs[k + 1u], covs[k + 2u],
        covs[k + 1u], covs[k + 3u], covs[k + 4u],
        covs[k + 2u], covs[k + 4u], covs[k + 5u],
    );
    let a = upper3(layer.model);
    let cov = a * local * transpose(a);
    let l = top_eigenvalues(cov[0][0], cov[1][0], cov[2][0], cov[1][1], cov[2][1], cov[2][2]);
    let s1 = sqrt(l.x);
    let s2 = sqrt(l.y);
    v[SIZE] = s1;
    v[AREA] = s1 * s2;
    v[ELONGATION] = s1 / max(s2, 1e-30);

    let p = (layer.model * vec4<f32>(center.xyz, 1.0)).xyz;
    v[HEIGHT] = dot(p, params.up.xyz);
    v[DISTANCE] = length(p - params.center.xyz);

    var sum = 0.0;
    for (var c = 1u; c < params.counts.w; c++) {
        let rest = layer.color * sh_coeff(base, c);
        sum += dot(rest, rest);
    }
    v[VIEW_DEPENDENCE] = sqrt(sum / (3.0 * FOUR_PI));
    return v;
}

struct Splat {
    // False for splats that can't be selected (hidden, locked, deleted, in
    // a hidden layer, outside the scope's layer, or past the count).
    ok: bool,
    selected: bool,
    layer: LayerGpu,
};

fn splat_at(i: u32) -> Splat {
    var s: Splat;
    s.ok = false;
    if i >= min(params.counts.x, sh_part.y) {
        return s;
    }
    let word = state[i];
    let flags = state_flags(word);
    s.layer = layers[min(state_layer(word), arrayLength(&layers) - 1u)];
    let scoped = params.scope.x == ANY_LAYER || state_layer(word) == params.scope.x;
    s.ok = scoped && (flags & UNSELECTABLE) == 0u && layer_shows(s.layer, centers[i].xyz);
    s.selected = (flags & SELECTED) != 0u;
    return s;
}

fn passes(v: array<f32, 14>) -> bool {
    var values = v;
    for (var r = 0u; r < params.rule_count.x; r++) {
        let rule = params.rules[r];
        let x = values[u32(rule.z)];
        let flags = u32(rule.w);
        var inside: bool;
        if (flags & 2u) != 0u {
            inside = x >= rule.x || x <= rule.y;
        } else {
            inside = x >= rule.x && x <= rule.y;
        }
        if inside == ((flags & 1u) != 0u) {
            return false;
        }
    }
    return true;
}

@compute @workgroup_size(256)
fn cs_filter(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    let i = splat_index(lid, wg);
    let s = splat_at(i);
    if s.ok && passes(splat_values(i, s.layer)) {
        atomicOr(&hits[i / 32u], 1u << (i % 32u));
    }
}

fn to_axis(a: u32, value: f32) -> f32 {
    if is_log(a) {
        return log2(max(value, 1e-30)) * 0.30102999566398120;
    }
    return value;
}

// Floats as unsigned integers in the same order.
fn ordered(f: f32) -> u32 {
    let b = bitcast<u32>(f);
    if (b & 0x80000000u) != 0u {
        return ~b;
    }
    return b | 0x80000000u;
}

fn unordered(u: u32) -> f32 {
    if (u & 0x80000000u) != 0u {
        return bitcast<f32>(u & 0x7fffffffu);
    }
    return bitcast<f32>(~u);
}

var<workgroup> group_min: array<atomic<u32>, 14>;
var<workgroup> group_max: array<atomic<u32>, 14>;

@compute @workgroup_size(256)
fn cs_bounds(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    if lid < ATTRIBUTES {
        atomicStore(&group_min[lid], 0u);
        atomicStore(&group_max[lid], 0u);
    }
    workgroupBarrier();
    let i = splat_index(lid, wg);
    let s = splat_at(i);
    if s.ok {
        let v = splat_values(i, s.layer);
        for (var a = 0u; a < ATTRIBUTES; a++) {
            let o = ordered(to_axis(a, v[a]));
            atomicMax(&group_min[a], ~o);
            atomicMax(&group_max[a], o);
        }
    }
    workgroupBarrier();
    if lid < ATTRIBUTES {
        let lo = atomicLoad(&group_min[lid]);
        let hi = atomicLoad(&group_max[lid]);
        if hi != 0u {
            atomicMax(&histogram[2u * lid], lo);
            atomicMax(&histogram[2u * lid + 1u], hi);
        }
    }
}

// Per attribute and slot: all splats in the low 16 bits, selected ones in
// the high 16 (a workgroup has at most 256 splats).
var<workgroup> group_bins: array<atomic<u32>, 1820>;
var<workgroup> group_domains: array<vec2<f32>, 14>;

// The domain attribute `a` is binned over (gw_core::attributes::widen).
fn domain(a: u32) -> vec2<f32> {
    let d = params.domains[a];
    var lo = d.x;
    var hi = d.y;
    if d.z != 0.0 {
        lo = unordered(~atomicLoad(&histogram[2u * a]));
        hi = unordered(atomicLoad(&histogram[2u * a + 1u]));
    }
    if !(hi > lo) {
        let w = max(abs(lo) * 0.01, 1e-3);
        lo -= w;
        hi += w;
    }
    return vec2<f32>(lo, hi);
}

@compute @workgroup_size(256)
fn cs_histogram(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    for (var k = lid; k < ATTRIBUTES * SLOTS; k += 256u) {
        atomicStore(&group_bins[k], 0u);
    }
    if lid < ATTRIBUTES {
        group_domains[lid] = domain(lid);
    }
    workgroupBarrier();
    let i = splat_index(lid, wg);
    let s = splat_at(i);
    if s.ok {
        let v = splat_values(i, s.layer);
        let count = 1u + (u32(s.selected) << 16u);
        for (var a = 0u; a < ATTRIBUTES; a++) {
            let d = group_domains[a];
            let x = to_axis(a, v[a]);
            var slot: u32;
            if x < d.x {
                slot = 0u;
            } else if x > d.y {
                slot = SLOTS - 1u;
            } else {
                slot = 1u + min(u32((x - d.x) / (d.y - d.x) * f32(BINS)), BINS - 1u);
            }
            atomicAdd(&group_bins[a * SLOTS + slot], count);
        }
    }
    workgroupBarrier();
    let selected_at = 2u * ATTRIBUTES + ATTRIBUTES * SLOTS;
    for (var k = lid; k < ATTRIBUTES * SLOTS; k += 256u) {
        let c = atomicLoad(&group_bins[k]);
        if c != 0u {
            atomicAdd(&histogram[2u * ATTRIBUTES + k], c & 0xffffu);
            if (c >> 16u) != 0u {
                atomicAdd(&histogram[selected_at + k], c >> 16u);
            }
        }
    }
}
