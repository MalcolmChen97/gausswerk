// Baking mesh shading into splat colors (docs/design/mesh-to-splat.md). Each
// invocation takes one sample placed on a mesh (gw_core::bake::Sample),
// samples its material, lights it from many directions, maps the light to
// display colors as the viewport does, and fits degree-3 spherical harmonics.
// `frame.wgsl`, `material.wgsl`, `pbr.wgsl` and `tonemap.wgsl` are prepended.
//
// The fit is a projection with a quadrature rule that is exact for
// polynomials up to degree 23 on the sphere (Gauss-Legendre in cos θ times
// uniform in φ, set up on the CPU in the disc's frame). Such a rule stays
// exact when rotated, so projecting onto the SH basis at the *world*
// directions is the exact least-squares fit for band-limited colors, with no
// per-splat SH rotation. Only the front hemisphere is shaded: the back gets
// its mirror image (z → -z in the disc's frame), which a closed mesh never
// shows and which keeps the function smooth across the horizon, so the fit
// doesn't ring there.
//
// Lighting is the mesh pass's, with two things only a bake can afford: sky
// occlusion from more directions than the viewport's contact shadows (the
// frame's `sky` maps are the bake's own, of the meshes around), and a sun
// with a disc rather than a point (`soft_sun_visibility`).

struct BakeSample {
    // xyz: world position.
    position: vec4<f32>,
    // The disc's orientation (x, y, z, w quaternion): Z is its normal.
    rotation: vec4<f32>,
    // xyz: interpolated unit normal.
    normal: vec4<f32>,
    // xyz: tangent, w: bitangent sign.
    tangent: vec4<f32>,
    // xy: UV set 0, zw: UV set 1.
    uv: vec4<f32>,
    // UV change over one spacing along the disc's X (xy) and Y (zw), sets 0 and 1.
    footprint0: vec4<f32>,
    footprint1: vec4<f32>,
    // Linear RGBA vertex color.
    color: vec4<f32>,
};

struct Bake {
    // Color adjustment of the layer and node (linear RGB).
    color: mat3x3<f32>,
    // x: opacity, y: exposure multiplier, z: tone mapping mode, w: lowest roughness.
    params: vec4<f32>,
    // x: first sample, y: sample count, z: direction count.
    range: vec4<u32>,
};

@group(2) @binding(0) var<uniform> bake: Bake;
@group(2) @binding(1) var<storage, read> samples: array<BakeSample>;
// Front-hemisphere directions in the disc's frame (xyz, z > 0) and their
// quadrature weights (w, for the whole sphere: each also stands for its mirror).
@group(2) @binding(2) var<storage, read> directions: array<vec4<f32>>;
// Per sample: 16 RGB SH coefficients (coefficient-major), then opacity.
@group(2) @binding(3) var<storage, read_write> baked: array<f32>;

// The sun's shadow maps, seen from points spread over its disc, so shadows
// get soft edges as wide as the sun makes them (`soft_sun_visibility`).
struct BakeSun {
    // World to each map: xy in NDC, z the depth (0–1).
    matrices: array<mat4x4<f32>, 16>,
    // x: maps (0 = no shadows), y: their texel size in world units.
    params: vec4<f32>,
};

@group(2) @binding(4) var<uniform> bake_sun: BakeSun;
@group(2) @binding(5) var sun_maps: texture_depth_2d_array;

const FLOATS: u32 = 49u;

// Fraction of the sun's disc seen from `world`, on a surface facing `n`;
// `sun_visibility` with a map per point of the disc.
fn soft_sun_visibility(world: vec3<f32>, n: vec3<f32>) -> f32 {
    let count = u32(bake_sun.params.x);
    if count == 0u {
        return 1.0;
    }
    // Offsetting along the normal keeps surfaces from shadowing themselves.
    let offset = world + n * bake_sun.params.y * 1.5;
    var sum = 0.0;
    for (var j = 0u; j < count; j++) {
        let p = bake_sun.matrices[j] * vec4<f32>(offset, 1.0);
        let uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
        if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || p.z > 1.0 {
            sum += 1.0;
        } else {
            sum += textureSampleCompareLevel(sun_maps, shadow_sampler, uv, j, p.z);
        }
    }
    return sum / f32(count);
}

fn rotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

// The SH basis exactly as `eval_sh` in `splat.wgsl` evaluates it (3DGS
// conventions), at unit direction `d` from the eye to the splat.
fn sh_basis(d: vec3<f32>) -> array<f32, 16> {
    let x = d.x;
    let y = d.y;
    let z = d.z;
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    let c1 = 0.4886025119029199;
    return array<f32, 16>(
        0.28209479177387814,
        -c1 * y,
        c1 * z,
        -c1 * x,
        1.0925484305920792 * x * y,
        -1.0925484305920792 * y * z,
        0.31539156525252005 * (2.0 * zz - xx - yy),
        -1.0925484305920792 * x * z,
        0.5462742152960396 * (xx - yy),
        -0.5900435899266435 * y * (3.0 * xx - yy),
        2.890611442640554 * x * y * z,
        -0.4570457994644658 * y * (4.0 * zz - xx - yy),
        0.3731763325901154 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy),
        -0.4570457994644658 * x * (4.0 * zz - xx - yy),
        1.445305721320277 * z * (xx - yy),
        -0.5900435899266435 * x * (xx - 3.0 * yy),
    );
}

@compute @workgroup_size(64)
fn bake_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= bake.range.y {
        return;
    }
    let index = bake.range.x + gid.x;
    let p = samples[index];
    let uv0 = p.uv.xy;
    let uv1 = p.uv.zw;
    let dx0 = p.footprint0.xy;
    let dy0 = p.footprint0.zw;
    let dx1 = p.footprint1.xy;
    let dy1 = p.footprint1.zw;

    // Filtered over the splat's footprint.
    let base_tex = textureSampleGrad(
        base_color_tex,
        base_color_sampler,
        texture_uv(0u, uv0, uv1),
        texture_duv(0u, dx0, dx1),
        texture_duv(0u, dy0, dy1),
    );
    let mr_tex = textureSampleGrad(
        metallic_roughness_tex,
        metallic_roughness_sampler,
        texture_uv(1u, uv0, uv1),
        texture_duv(1u, dx0, dx1),
        texture_duv(1u, dy0, dy1),
    );
    let normal_tex_value = textureSampleGrad(
        normal_tex,
        normal_sampler,
        texture_uv(2u, uv0, uv1),
        texture_duv(2u, dx0, dx1),
        texture_duv(2u, dy0, dy1),
    ).xyz;
    let occlusion_tex_value = textureSampleGrad(
        occlusion_tex,
        occlusion_sampler,
        texture_uv(3u, uv0, uv1),
        texture_duv(3u, dx0, dx1),
        texture_duv(3u, dy0, dy1),
    );
    let emissive_value = textureSampleGrad(
        emissive_tex,
        emissive_sampler,
        texture_uv(4u, uv0, uv1),
        texture_duv(4u, dx0, dx1),
        texture_duv(4u, dy0, dy1),
    ).rgb;

    var base = material_base_color(p.color, base_tex);
    base = vec4<f32>(bake.color * base.rgb, base.a);
    let mode = u32(material.alpha.x);
    var alpha = bake.params.x;
    if mode == 1u && base.a < material.alpha.y {
        alpha = 0.0;
    } else if mode == 2u {
        alpha *= base.a;
    }

    let disc_normal = rotate(p.rotation, vec3<f32>(0.0, 0.0, 1.0));
    let n0 = normalize(p.normal.xyz);
    let t = normalize(p.tangent.xyz - n0 * dot(n0, p.tangent.xyz));
    let b = cross(n0, t) * p.tangent.w;
    let mr = material_metallic_roughness(mr_tex);
    var s: Surface;
    s.world = p.position.xyz;
    s.sun_visibility = soft_sun_visibility(s.world, disc_normal);
    s.normal = material_normal(normal_tex_value, t, b, n0);
    // The bake's own sky maps of the meshes around (off: none).
    s.sky = sky_occlusion(s.world, disc_normal, s.normal);
    s.base_color = base.rgb;
    s.metallic = mr.x;
    // Highlights sharper than SH 3 can hold would ring; blur them instead.
    s.roughness = max(mr.y, bake.params.w);
    s.occlusion = material_occlusion(occlusion_tex_value);
    s.emissive = bake.color * material.emissive.rgb * emissive_value;
    s.unlit = material.emissive.w != 0.0;

    var sum: array<vec3<f32>, 16>;
    for (var k = 0u; k < bake.range.z; k++) {
        let d = directions[k];
        let v = rotate(p.rotation, d.xyz);
        let mirrored = rotate(p.rotation, vec3<f32>(d.x, d.y, -d.z));
        // Fit around the base color 0.5 that SH colors are offset by.
        let c = (display_color(light(s, v), bake.params.y, u32(bake.params.z)) - 0.5) * d.w;
        // SH are looked up with the direction from the eye: -v.
        let y = sh_basis(-v);
        let ym = sh_basis(-mirrored);
        for (var i = 0u; i < 16u; i++) {
            sum[i] += c * (y[i] + ym[i]);
        }
    }

    let out = index * FLOATS;
    for (var i = 0u; i < 16u; i++) {
        baked[out + 3u * i] = sum[i].r;
        baked[out + 3u * i + 1u] = sum[i].g;
        baked[out + 3u * i + 2u] = sum[i].b;
    }
    baked[out + 48u] = alpha;
}
