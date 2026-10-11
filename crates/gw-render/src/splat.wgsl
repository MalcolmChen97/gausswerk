// Gaussian splat rasterizer: one instanced quad per splat, drawn back to front
// in the order given by `order`, blended with premultiplied alpha.

struct Uniforms {
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    // Viewport size in physical pixels.
    viewport: vec2<f32>,
    // Focal lengths in pixels.
    focal: vec2<f32>,
    // x: 1 if the render target is sRGB (the shader must output linear color).
    flags: vec4<u32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
// xyz: position bits (f32), w: RGBA8 color with sigmoid opacity in alpha.
@group(0) @binding(1) var<storage, read> centers: array<vec4<u32>>;
// Upper triangle of the 3D covariance per splat: xx, xy, xz, yy, yz, zz.
@group(0) @binding(2) var<storage, read> covs: array<f32>;
// Splat indices sorted back to front.
@group(0) @binding(3) var<storage, read> order: array<u32>;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    // Quad coordinate in units where the Gaussian is exp(-dot(local, local)).
    @location(0) local: vec2<f32>,
    @location(1) color: vec4<f32>,
};

const CULLED = vec4<f32>(0.0, 0.0, 2.0, 1.0);

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VsOut {
    var out: VsOut;
    out.position = CULLED;

    let idx = order[ii];
    let packed = centers[idx];
    let color = unpack4x8unorm(packed.w);
    if color.a < 1.0 / 255.0 {
        return out;
    }

    let cam = u.view * vec4<f32>(bitcast<vec3<f32>>(packed.xyz), 1.0);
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
    var rgb = color.rgb;
    if u.flags.x != 0u {
        // 3DGS colors are sRGB-encoded; an sRGB target expects linear output.
        rgb = pow(rgb, vec3<f32>(2.2));
    }
    out.color = vec4<f32>(rgb, color.a);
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
