// Splat projection shared by the render and selection shaders, so selection
// always matches what is drawn. Prepended to those shaders at build time.

struct Footprint {
    // False if the splat is culled (invisible, behind the camera or off screen).
    visible: bool,
    // Center in normalized device coordinates (y up).
    ndc: vec2<f32>,
    // Dilated 2D covariance in pixels (y up): [[cov.x, cov.y], [cov.y, cov.z]].
    cov: vec3<f32>,
    // Opacity after the optional Mip-Splatting compensation.
    alpha: f32,
};

// `center.w` is the opacity after the sigmoid; `focal` is in pixels.
fn project_splat(
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    focal: vec2<f32>,
    center: vec4<f32>,
    cov3d: mat3x3<f32>,
    mip: bool,
) -> Footprint {
    var f: Footprint;
    f.visible = false;
    let opacity = center.w;
    if opacity < 1.0 / 255.0 {
        return f;
    }

    let cam = view * vec4<f32>(center.xyz, 1.0);
    let depth = -cam.z;
    if depth < 0.01 {
        return f;
    }
    let clip = proj * cam;
    let ndc = clip.xy / clip.w;
    if any(abs(ndc) > vec2<f32>(1.3)) {
        return f;
    }

    // Jacobian of the perspective projection at the splat center (EWA splatting),
    // mapping camera space to pixels. Columns are d(pixel)/d(cam.x, cam.y, cam.z).
    let d2 = depth * depth;
    let jac = mat3x3<f32>(
        vec3<f32>(focal.x / depth, 0.0, 0.0),
        vec3<f32>(0.0, focal.y / depth, 0.0),
        vec3<f32>(focal.x * cam.x / d2, focal.y * cam.y / d2, 0.0),
    );
    let view_rot = mat3x3<f32>(view[0].xyz, view[1].xyz, view[2].xyz);
    let t = jac * view_rot;
    let cov2d = t * cov3d * transpose(t);

    // Low-pass dilation keeps sub-pixel splats from aliasing. Standard 3DGS adds
    // 0.3 px² and leaves opacity alone. The Mip-Splatting 2D filter adds 0.1 px²
    // and scales opacity so the splat's total energy is preserved; scenes
    // trained with it look too thin rendered without it, and vice versa.
    let dilation = select(0.3, 0.1, mip);
    let off = cov2d[0][1];
    let det_before = max(cov2d[0][0] * cov2d[1][1] - off * off, 1e-6);
    let a = cov2d[0][0] + dilation;
    let c = cov2d[1][1] + dilation;
    var alpha = opacity;
    if mip {
        alpha *= sqrt(det_before / max(a * c - off * off, 1e-6));
    }

    f.visible = true;
    f.ndc = ndc;
    f.cov = vec3<f32>(a, off, c);
    f.alpha = alpha;
    return f;
}

struct EllipseAxes {
    // Eigenvalues (variances along the axes), lambda1 >= lambda2.
    lambda1: f32,
    lambda2: f32,
    // Unit direction of the major axis; the minor axis is perpendicular.
    major_dir: vec2<f32>,
};

// Eigen-decomposition of a 2x2 covariance [[cov.x, cov.y], [cov.y, cov.z]].
fn ellipse_axes(cov: vec3<f32>) -> EllipseAxes {
    let a = cov.x;
    let off = cov.y;
    let c = cov.z;
    let mid = 0.5 * (a + c);
    let radius = length(vec2<f32>(0.5 * (a - c), off));
    var e: EllipseAxes;
    e.lambda1 = mid + radius;
    e.lambda2 = max(mid - radius, 0.1);
    e.major_dir = vec2<f32>(1.0, 0.0);
    if abs(off) > 1e-9 {
        e.major_dir = normalize(vec2<f32>(off, e.lambda1 - a));
    } else if c > a {
        e.major_dir = vec2<f32>(0.0, 1.0);
    }
    return e;
}

// Per-layer settings, one entry per layer in the `layers` storage buffer.
struct LayerGpu {
    // Local to world.
    model: mat4x4<f32>,
    model_inv: mat4x4<f32>,
    // Color adjustment (hue, saturation, brightness) applied to linear RGB.
    color: mat3x3<f32>,
    // x: opacity multiplier, y: 1 if visible.
    params: vec4<f32>,
};

// A transform being previewed on the selected splats (while a gizmo is dragged).
struct Placement {
    // World-space delta applied after the layer's model matrix.
    preview: mat4x4<f32>,
    preview_inv: mat4x4<f32>,
    // x: 1 while a transform preview is active.
    flags: vec4<u32>,
};

struct Placed {
    center: vec3<f32>,
    cov: mat3x3<f32>,
    // World-to-local for directions (for view-dependent color).
    to_local: mat3x3<f32>,
};

fn upper3(m: mat4x4<f32>) -> mat3x3<f32> {
    return mat3x3<f32>(m[0].xyz, m[1].xyz, m[2].xyz);
}

// Per-splat state word: flags in the low byte, layer index above.
fn state_flags(word: u32) -> u32 {
    return word & 0xffu;
}

fn state_layer(word: u32) -> u32 {
    return word >> 8u;
}

// Moves a splat (center and covariance) from its layer's space into the world.
fn place_splat(p: Placement, layer: LayerGpu, selected: bool, center: vec3<f32>, cov: mat3x3<f32>) -> Placed {
    var m = layer.model;
    var inv = layer.model_inv;
    if p.flags.x != 0u && selected {
        m = p.preview * m;
        inv = layer.model_inv * p.preview_inv;
    }
    let a = upper3(m);
    var out: Placed;
    out.center = (m * vec4<f32>(center, 1.0)).xyz;
    out.cov = a * cov * transpose(a);
    out.to_local = upper3(inv);
    return out;
}
