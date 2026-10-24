// The nearest face per pixel, for selecting mesh faces: each fragment
// writes its face's number. Vertices are pulled from storage buffers, so a
// face's number is known without `primitive_index`, and a face too small to
// cover a pixel center can be drawn once more as a point at its centroid.

struct Draw {
    // Model to clip space.
    to_clip: mat4x4<f32>,
    // The number of the primitive's first face.
    first: u32,
    // 1 if `hidden` marks faces to leave out.
    has_hidden: u32,
    // The image's size in pixels.
    size: vec2<f32>,
}

@group(0) @binding(0) var<uniform> draw: Draw;
// Three per face.
@group(0) @binding(1) var<storage, read> indices: array<u32>;
// x, y, z per vertex.
@group(0) @binding(2) var<storage, read> positions: array<f32>;
// Bit `t % 32` of word `t / 32` is set if face `t` is hidden.
@group(0) @binding(3) var<storage, read> hidden: array<u32>;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) face: u32,
}

// Outside the image: nothing is drawn.
const NOWHERE = vec4<f32>(2.0, 2.0, 2.0, 1.0);

fn corner(i: u32) -> vec4<f32> {
    let v = indices[i] * 3u;
    return draw.to_clip * vec4<f32>(positions[v], positions[v + 1u], positions[v + 2u], 1.0);
}

fn is_hidden(t: u32) -> bool {
    return draw.has_hidden != 0u && (hidden[t / 32u] & (1u << (t % 32u))) != 0u;
}

@vertex
fn vs_face(@builtin(vertex_index) i: u32) -> VsOut {
    let t = i / 3u;
    var out: VsOut;
    out.face = draw.first + t;
    out.position = select(corner(i), NOWHERE, is_hidden(t));
    return out;
}

// A corner in pixels (y down) and its depth.
fn to_pixels(clip: vec4<f32>) -> vec3<f32> {
    let ndc = clip.xyz / clip.w;
    return vec3<f32>((ndc.x * 0.5 + 0.5) * draw.size.x, (0.5 - ndc.y * 0.5) * draw.size.y, ndc.z);
}

fn edge(a: vec2<f32>, b: vec2<f32>, p: vec2<f32>) -> f32 {
    let ab = b - a;
    let ap = p - a;
    return ab.x * ap.y - ab.y * ap.x;
}

// Whether the triangle with corners `a`, `b`, `c` (pixels) covers a pixel
// center. Only small ones are tested; bigger ones count as covering one
// unless they're slivers.
fn covers_center(a: vec2<f32>, b: vec2<f32>, c: vec2<f32>) -> bool {
    let area = edge(a, b, c);
    let lo = min(a, min(b, c));
    let hi = max(a, max(b, c));
    if any(hi - lo > vec2<f32>(4.0)) {
        return abs(area) >= 1.0;
    }
    if abs(area) < 1e-12 {
        return false;
    }
    let first = ceil(lo - 0.5);
    let last = floor(hi - 0.5);
    for (var y = first.y; y <= last.y; y += 1.0) {
        for (var x = first.x; x <= last.x; x += 1.0) {
            let p = vec2<f32>(x + 0.5, y + 0.5);
            let w = vec3<f32>(edge(b, c, p), edge(c, a, p), edge(a, b, p)) / area;
            if all(w >= vec3<f32>(0.0)) {
                return true;
            }
        }
    }
    return false;
}

// One vertex per face: a point at its centroid if it covers no pixel center.
@vertex
fn vs_point(@builtin(vertex_index) t: u32) -> VsOut {
    var out: VsOut;
    out.face = draw.first + t;
    out.position = NOWHERE;
    if is_hidden(t) {
        return out;
    }
    let ca = corner(3u * t);
    let cb = corner(3u * t + 1u);
    let cc = corner(3u * t + 2u);
    // Reaching behind the camera: the triangle itself is clipped.
    if min(ca.w, min(cb.w, cc.w)) <= 0.0 {
        return out;
    }
    let a = to_pixels(ca);
    let b = to_pixels(cb);
    let c = to_pixels(cc);
    if covers_center(a.xy, b.xy, c.xy) {
        return out;
    }
    let m = (a + b + c) / 3.0;
    let ndc = vec2<f32>(m.x / draw.size.x * 2.0 - 1.0, 1.0 - m.y / draw.size.y * 2.0);
    out.position = vec4<f32>(ndc, m.z, 1.0);
    return out;
}

@fragment
fn fs_face(in: VsOut) -> @location(0) u32 {
    return in.face;
}
