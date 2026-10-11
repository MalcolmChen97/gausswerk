// Gaussian splat rasterizer: one instanced quad per splat, drawn back to front
// in the order given by `order`, blended with premultiplied alpha.

struct Uniforms {
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    // World-space camera position (xyz).
    eye: vec4<f32>,
    // Viewport size in physical pixels.
    viewport: vec2<f32>,
    // Focal lengths in pixels.
    focal: vec2<f32>,
    // x: 1 if the render target is sRGB (the shader must output linear color).
    // y: SH degree to evaluate (0-3).
    // z: u32 words per splat in `sh`.
    flags: vec4<u32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
// xyz: position, w: opacity after the sigmoid.
@group(0) @binding(1) var<storage, read> centers: array<vec4<f32>>;
// Upper triangle of the 3D covariance per splat: xx, xy, xz, yy, yz, zz.
@group(0) @binding(2) var<storage, read> covs: array<f32>;
// Splat indices sorted back to front.
@group(0) @binding(3) var<storage, read> order: array<u32>;
// Per splat: RGB triples of f16 for each SH coefficient, packed two halves per
// word. Coefficient 0 holds the base color 0.5 + C0 * dc.
@group(0) @binding(4) var<storage, read> sh: array<u32>;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    // Quad coordinate in units where the Gaussian is exp(-dot(local, local)).
    @location(0) local: vec2<f32>,
    @location(1) color: vec4<f32>,
};

const CULLED = vec4<f32>(0.0, 0.0, 2.0, 1.0);

fn sh_half(base: u32, h: u32) -> f32 {
    let pair = unpack2x16float(sh[base + h / 2u]);
    return select(pair.x, pair.y, (h & 1u) == 1u);
}

fn sh_coeff(base: u32, k: u32) -> vec3<f32> {
    return vec3<f32>(sh_half(base, 3u * k), sh_half(base, 3u * k + 1u), sh_half(base, 3u * k + 2u));
}

// View-dependent color from spherical harmonics, as in the reference 3DGS code.
// `dir` is the unit vector from the camera to the splat, in world space.
fn eval_sh(idx: u32, dir: vec3<f32>) -> vec3<f32> {
    let base = idx * u.flags.z;
    let degree = u.flags.y;
    var color = sh_coeff(base, 0u);
    if degree == 0u {
        return color;
    }
    let x = dir.x;
    let y = dir.y;
    let z = dir.z;
    let c1 = 0.4886025119029199;
    color += c1 * (-y * sh_coeff(base, 1u) + z * sh_coeff(base, 2u) - x * sh_coeff(base, 3u));
    if degree == 1u {
        return color;
    }
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    color += 1.0925484305920792 * x * y * sh_coeff(base, 4u)
        - 1.0925484305920792 * y * z * sh_coeff(base, 5u)
        + 0.31539156525252005 * (2.0 * zz - xx - yy) * sh_coeff(base, 6u)
        - 1.0925484305920792 * x * z * sh_coeff(base, 7u)
        + 0.5462742152960396 * (xx - yy) * sh_coeff(base, 8u);
    if degree == 2u {
        return color;
    }
    color += -0.5900435899266435 * y * (3.0 * xx - yy) * sh_coeff(base, 9u)
        + 2.890611442640554 * x * y * z * sh_coeff(base, 10u)
        - 0.4570457994644658 * y * (4.0 * zz - xx - yy) * sh_coeff(base, 11u)
        + 0.3731763325901154 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy) * sh_coeff(base, 12u)
        - 0.4570457994644658 * x * (4.0 * zz - xx - yy) * sh_coeff(base, 13u)
        + 1.445305721320277 * z * (xx - yy) * sh_coeff(base, 14u)
        - 0.5900435899266435 * x * (xx - 3.0 * yy) * sh_coeff(base, 15u);
    return color;
}

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VsOut {
    var out: VsOut;
    out.position = CULLED;

    let idx = order[ii];
    let center = centers[idx];
    let opacity = center.w;
    if opacity < 1.0 / 255.0 {
        return out;
    }

    let cam = u.view * vec4<f32>(center.xyz, 1.0);
    let depth = -cam.z;
    if depth < 0.01 {
        return out;
    }
    let clip = u.proj * cam;
    let ndc = clip.xy / clip.w;
    if any(abs(ndc) > vec2<f32>(1.3)) {
        return out;
    }

    let b = idx * 6u;
    let cov3d = mat3x3<f32>(
        covs[b + 0u], covs[b + 1u], covs[b + 2u],
        covs[b + 1u], covs[b + 3u], covs[b + 4u],
        covs[b + 2u], covs[b + 4u], covs[b + 5u],
    );

    // Jacobian of the perspective projection at the splat center (EWA splatting),
    // mapping camera space to pixels. Columns are d(pixel)/d(cam.x, cam.y, cam.z).
    let fx = u.focal.x;
    let fy = u.focal.y;
    let d2 = depth * depth;
    let jac = mat3x3<f32>(
        vec3<f32>(fx / depth, 0.0, 0.0),
        vec3<f32>(0.0, fy / depth, 0.0),
        vec3<f32>(fx * cam.x / d2, fy * cam.y / d2, 0.0),
    );
    let view_rot = mat3x3<f32>(u.view[0].xyz, u.view[1].xyz, u.view[2].xyz);
    let t = jac * view_rot;
    let cov2d = t * cov3d * transpose(t);

    // The 0.3 px² low-pass keeps sub-pixel splats from aliasing (as in 3DGS).
    let a = cov2d[0][0] + 0.3;
    let c = cov2d[1][1] + 0.3;
    let off = cov2d[0][1];

    // Eigen-decomposition of the 2x2 covariance gives the ellipse axes.
    let mid = 0.5 * (a + c);
    let radius = length(vec2<f32>(0.5 * (a - c), off));
    let lambda1 = mid + radius;
    let lambda2 = max(mid - radius, 0.1);
    var dir = vec2<f32>(1.0, 0.0);
    if abs(off) > 1e-9 {
        dir = normalize(vec2<f32>(off, lambda1 - a));
    } else if c > a {
        dir = vec2<f32>(0.0, 1.0);
    }
    let major = min(sqrt(2.0 * lambda1), 1024.0) * dir;
    let minor = min(sqrt(2.0 * lambda2), 1024.0) * vec2<f32>(dir.y, -dir.x);

    // Triangle strip corners. |local| = 2 is where the Gaussian drops to exp(-4).
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u)) * 4.0 - 2.0;
    let offset_px = corner.x * major + corner.y * minor;

    out.position = vec4<f32>(ndc + offset_px * 2.0 / u.viewport, 0.5, 1.0);
    out.local = corner;
    var rgb = clamp(eval_sh(idx, normalize(center.xyz - u.eye.xyz)), vec3<f32>(0.0), vec3<f32>(1.0));
    if u.flags.x != 0u {
        // 3DGS colors are sRGB-encoded; an sRGB target expects linear output.
        rgb = pow(rgb, vec3<f32>(2.2));
    }
    out.color = vec4<f32>(rgb, opacity);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let r2 = dot(in.local, in.local);
    if r2 > 4.0 {
        discard;
    }
    let alpha = min(exp(-r2) * in.color.a, 0.99);
    if alpha < 1.0 / 255.0 {
        discard;
    }
    return vec4<f32>(in.color.rgb * alpha, alpha);
}
