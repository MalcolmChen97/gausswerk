// Plugins' lines, markers and meshes (`SceneGeometry`), drawn after the
// meshes into two color targets that share the meshes' depth (4× MSAA,
// reversed depth), so meshes hide them: opaque geometry writes the depth
// the splats test against and goes under them, see-through geometry over
// them. Colors aren't tone-mapped: they're composited as given. Lines and markers are expanded on screen in the
// vertex shader.

struct Geometry {
    view: mat4x4<f32>,
    // The camera's projection, with reversed depth.
    proj: mat4x4<f32>,
    // xy: viewport size in pixels; z: 1 for an orthographic camera.
    viewport: vec4<f32>,
};

@group(0) @binding(0) var<uniform> geo: Geometry;

// Lines and markers often lie on a surface: they're pulled this fraction of
// their distance towards the camera so the surface doesn't hide them.
const NUDGE: f32 = 2e-3;

// Corners of a marker's disc.
const SEGMENTS: u32 = 16u;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// Premultiplied linear color of an sRGB color with unmultiplied alpha.
fn premultiplied(srgba: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(srgb_to_linear(srgba.rgb) * srgba.a, srgba.a);
}

fn nudged_clip(world: vec3<f32>) -> vec4<f32> {
    var v = geo.view * vec4<f32>(world, 1.0);
    if geo.viewport.z != 0.0 {
        v.z *= 1.0 - NUDGE;
    } else {
        // Along the view ray, which keeps the point where it is on screen.
        v = vec4<f32>(v.xyz * (1.0 - NUDGE), 1.0);
    }
    return geo.proj * v;
}

// How far in front of the near plane a clip-space point is (negative
// behind it). Depth is reversed: 1 at the near plane.
fn in_front(c: vec4<f32>) -> f32 {
    return c.w - c.z;
}

// Moves `c` by `px` pixels on screen.
fn offset_px(c: vec4<f32>, px: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(c.xy + px * 2.0 / geo.viewport.xy * c.w, c.zw);
}

struct Colored {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

// Off screen (a degenerate triangle there draws nothing).
fn culled() -> Colored {
    var out: Colored;
    out.position = vec4<f32>(0.0, 0.0, -2.0, 1.0);
    out.color = vec4<f32>(0.0);
    return out;
}

struct Line {
    @location(0) a: vec3<f32>,
    @location(1) b: vec3<f32>,
    @location(2) width: f32,
    @location(3) color: vec4<f32>,
};

// Six vertices per line: a quad along it, `width` pixels wide and
// lengthened by half that at both ends, so the lines of a strip meet.
@vertex
fn vs_line(@builtin(vertex_index) vi: u32, line: Line) -> Colored {
    var a = nudged_clip(line.a);
    var b = nudged_clip(line.b);
    let da = in_front(a);
    let db = in_front(b);
    if da < 0.0 && db < 0.0 {
        return culled();
    }
    // Cut off the part behind the near plane.
    if da < 0.0 {
        a = mix(a, b, da / (da - db));
    } else if db < 0.0 {
        b = mix(b, a, db / (db - da));
    }
    // In pixels, y up.
    let sa = a.xy / a.w * geo.viewport.xy * 0.5;
    let sb = b.xy / b.w * geo.viewport.xy * 0.5;
    var dir = vec2<f32>(1.0, 0.0);
    if distance(sa, sb) > 1e-4 {
        dir = normalize(sb - sa);
    }
    let normal = vec2<f32>(-dir.y, dir.x);
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
    );
    let corner = corners[vi];
    let half = 0.5 * line.width;
    let end = select(a, b, corner.x > 0.5);
    let along = select(-dir, dir, corner.x > 0.5);
    var out: Colored;
    out.position = offset_px(end, normal * corner.y * half + along * half);
    out.color = premultiplied(line.color);
    return out;
}

struct Marker {
    @location(0) center: vec3<f32>,
    @location(1) radius: f32,
    @location(2) color: vec4<f32>,
};

// A fan of `SEGMENTS` triangles around the center.
@vertex
fn vs_marker(@builtin(vertex_index) vi: u32, marker: Marker) -> Colored {
    let c = nudged_clip(marker.center);
    if in_front(c) < 0.0 {
        return culled();
    }
    let corner = vi % 3u;
    var px = vec2<f32>(0.0);
    if corner != 0u {
        let k = vi / 3u + corner - 1u;
        let angle = f32(k) * 6.2831853 / f32(SEGMENTS);
        px = vec2<f32>(cos(angle), sin(angle)) * marker.radius;
    }
    var out: Colored;
    out.position = offset_px(c, px);
    out.color = premultiplied(marker.color);
    return out;
}

@fragment
fn fs_colored(in: Colored) -> @location(0) vec4<f32> {
    return in.color;
}

struct MeshIn {
    @location(0) position: vec3<f32>,
    @location(1) model_0: vec4<f32>,
    @location(2) model_1: vec4<f32>,
    @location(3) model_2: vec4<f32>,
    @location(4) model_3: vec4<f32>,
    @location(5) color: vec4<f32>,
};

struct MeshOut {
    @builtin(position) position: vec4<f32>,
    @location(0) view_pos: vec3<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_mesh(in: MeshIn) -> MeshOut {
    let model = mat4x4<f32>(in.model_0, in.model_1, in.model_2, in.model_3);
    let v = geo.view * model * vec4<f32>(in.position, 1.0);
    var out: MeshOut;
    out.position = geo.proj * v;
    out.view_pos = v.xyz;
    out.color = premultiplied(in.color);
    return out;
}

// Shaded by how squarely each face looks at the camera, so shapes read
// without lights.
@fragment
fn fs_mesh(in: MeshOut) -> @location(0) vec4<f32> {
    let n = normalize(cross(dpdx(in.view_pos), dpdy(in.view_pos)));
    var to_eye = vec3<f32>(0.0, 0.0, 1.0);
    if geo.viewport.z == 0.0 {
        to_eye = normalize(-in.view_pos);
    }
    let shade = 0.45 + 0.55 * abs(dot(n, to_eye));
    return vec4<f32>(in.color.rgb * shade, in.color.a);
}

// Compositing the resolved geometry over the meshes, in the viewport.

// The viewport is sRGB (expects linear output).
override SRGB_TARGET: bool = true;

@group(0) @binding(1) var resolved: texture_2d<f32>;

struct Fullscreen {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_composite(@builtin(vertex_index) vi: u32) -> Fullscreen {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    var out: Fullscreen;
    out.position = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    return out;
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

@fragment
fn fs_composite(in: Fullscreen) -> @location(0) vec4<f32> {
    let size = textureDimensions(resolved);
    let texel = min(vec2<u32>(in.uv * vec2<f32>(size)), size - 1u);
    let c = textureLoad(resolved, texel, 0);
    if SRGB_TARGET || c.a <= 0.0 {
        return c;
    }
    return vec4<f32>(linear_to_srgb(c.rgb / c.a) * c.a, c.a);
}
