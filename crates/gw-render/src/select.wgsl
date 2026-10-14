// Marks splats hit by a screen-space selection shape in a bitset.
// `project.wgsl` is prepended to this file, so hits match what is drawn.

struct SelectParams {
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    // Viewport size in physical pixels.
    viewport: vec2<f32>,
    // Focal lengths in pixels.
    focal: vec2<f32>,
    // Rect: p0 = min corner, p1 = max corner. Capsule: segment p0-p1.
    // Viewport pixels, origin top-left, y down.
    p0: vec2<f32>,
    p1: vec2<f32>,
    // Capsule radius in pixels.
    radius: f32,
    // 0 = rect, 1 = capsule.
    kind: u32,
    // 1 = hit if any visible part of the splat touches the shape ("whole
    // Gaussian"); 0 = only the center counts.
    whole: u32,
    // 1 = Mip-Splatting 2D filter, as in rendering.
    mip: u32,
    count: u32,
    // Workgroups per row of the 2D dispatch.
    groups_x: u32,
    _pad: vec2<u32>,
    place: Placement,
    lattice: array<vec4<f32>, 256>,
};

@group(0) @binding(0) var<uniform> params: SelectParams;
@group(0) @binding(1) var<storage, read> centers: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> covs: array<f32>;
@group(0) @binding(3) var<storage, read> state: array<u32>;
@group(0) @binding(4) var<storage, read_write> hits: array<atomic<u32>>;
@group(0) @binding(5) var<storage, read> layers: array<LayerGpu>;

fn lattice_point(i: u32) -> vec3<f32> {
    return params.lattice[i].xyz;
}

// Hidden, locked and deleted splats can't be selected.
const UNSELECTABLE: u32 = 14u;

// Squared distance of `v` in the metric where the ellipse with semi-axes s1
// (along e1) and s2 (perpendicular) is the unit circle.
fn ellipse_dist2(v: vec2<f32>, e1: vec2<f32>, s1: f32, s2: f32) -> f32 {
    let e2 = vec2<f32>(e1.y, -e1.x);
    let x = dot(v, e1) / s1;
    let y = dot(v, e2) / s2;
    return x * x + y * y;
}

// Minimum of `ellipse_dist2` over the segment a-b, relative to center `c`.
// The distance is a quadratic in the segment parameter, minimized in closed form.
fn segment_ellipse_dist2(a: vec2<f32>, b: vec2<f32>, c: vec2<f32>, e1: vec2<f32>, s1: f32, s2: f32) -> f32 {
    let d0 = a - c;
    let e = b - a;
    let e2 = vec2<f32>(e1.y, -e1.x);
    // Coordinates in the ellipse's normalized frame, where the metric is Euclidean.
    let p = vec2<f32>(dot(d0, e1) / s1, dot(d0, e2) / s2);
    let q = vec2<f32>(dot(e, e1) / s1, dot(e, e2) / s2);
    let qq = dot(q, q);
    var t = 0.0;
    if qq > 1e-12 {
        t = clamp(-dot(p, q) / qq, 0.0, 1.0);
    }
    let r = p + t * q;
    return dot(r, r);
}

fn segment_dist(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let e = b - a;
    let ee = dot(e, e);
    var t = 0.0;
    if ee > 1e-12 {
        t = clamp(dot(p - a, e) / ee, 0.0, 1.0);
    }
    return length(p - (a + t * e));
}

@compute @workgroup_size(256)
fn main(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    let i = (wg.y * params.groups_x + wg.x) * 256u + lid;
    if i >= params.count {
        return;
    }
    let word = state[i];
    let flags = state_flags(word);
    let layer = layers[min(state_layer(word), arrayLength(&layers) - 1u)];
    if (flags & UNSELECTABLE) != 0u || layer.params.y == 0.0 {
        return;
    }

    let b = i * 6u;
    let cov3d = mat3x3<f32>(
        covs[b + 0u], covs[b + 1u], covs[b + 2u],
        covs[b + 1u], covs[b + 3u], covs[b + 4u],
        covs[b + 2u], covs[b + 4u], covs[b + 5u],
    );
    let center = centers[i];
    let placed = place_splat(params.place, layer, (flags & 1u) != 0u, center.xyz, cov3d);
    let f = project_splat(
        params.view,
        params.proj,
        params.focal,
        vec4<f32>(placed.center, center.w),
        placed.cov,
        params.mip != 0u,
    );
    if !f.visible {
        return;
    }
    // To viewport pixels with y down; flipping y negates the off-diagonal term.
    let c = vec2<f32>((f.ndc.x + 1.0) * 0.5, (1.0 - f.ndc.y) * 0.5) * params.viewport;

    // A center inside the shape always counts, in both modes: "whole Gaussian"
    // only adds splats that reach into it. (Splats too faint to see from here,
    // like distant ones under the Mip-Splatting filter, still get selected and
    // don't reappear when zoomed in.)
    var hit = false;
    if params.kind == 0u {
        hit = all(c >= params.p0) && all(c <= params.p1);
    } else {
        hit = segment_dist(c, params.p0, params.p1) <= params.radius;
    }
    // The visible extent: where alpha * exp(-m²/2) drops below 1/255, capped at
    // the rendered quad (m² = 8). Faint splats are touched only near their core.
    let m2 = min(8.0, 2.0 * log(255.0 * f.alpha));
    if !hit && params.whole != 0u && m2 > 0.0 {
        let axes = ellipse_axes(vec3<f32>(f.cov.x, -f.cov.y, f.cov.z));
        let s1 = sqrt(m2 * axes.lambda1);
        let s2 = sqrt(m2 * axes.lambda2);
        let e1 = axes.major_dir;
        if params.kind == 0u {
            // Touches the rect if the ellipse reaches one of its edges.
            let p0 = params.p0;
            let p1 = params.p1;
            let p01 = vec2<f32>(p1.x, p0.y);
            let p10 = vec2<f32>(p0.x, p1.y);
            hit = segment_ellipse_dist2(p0, p01, c, e1, s1, s2) <= 1.0
                || segment_ellipse_dist2(p01, p1, c, e1, s1, s2) <= 1.0
                || segment_ellipse_dist2(p1, p10, c, e1, s1, s2) <= 1.0
                || segment_ellipse_dist2(p10, p0, c, e1, s1, s2) <= 1.0;
        } else {
            // The ellipse grown by the brush radius along both axes contains every
            // point within `radius` of the ellipse (slightly more near the
            // diagonals), so touching the capsule = the grown ellipse reaching
            // the segment.
            let r = params.radius;
            hit = segment_ellipse_dist2(params.p0, params.p1, c, e1, s1 + r, s2 + r) <= 1.0;
        }
    }
    if hit {
        atomicOr(&hits[i / 32u], 1u << (i % 32u));
    }
}
