// Meshes with glTF metallic-roughness materials, lit by the environment
// (split-sum image-based lighting) and an optional sun with a shadow map.
// Output is linear HDR radiance; tone mapping happens when compositing.
// `frame.wgsl` is prepended to this file.

struct Material {
    base_color: vec4<f32>,
    // rgb: emissive; w: 1 = unlit.
    emissive: vec4<f32>,
    // Metallic, roughness, normal scale, occlusion strength.
    factors: vec4<f32>,
    // x: alpha mode (0 opaque, 1 mask, 2 blend), y: alpha cutoff, z: 1 = double-sided.
    alpha: vec4<f32>,
    // x: bit k set if texture k is present, y: bit k set if it uses UV set 1.
    // Textures: 0 base color, 1 metallic-roughness, 2 normal, 3 occlusion, 4 emissive.
    textures: vec4<u32>,
    // Per texture, two vec4s: the UV transform's columns (c0.xy, c1.xy), (c2.xy, -, -).
    uv_transforms: array<vec4<f32>, 10>,
};

@group(1) @binding(0) var<uniform> material: Material;
@group(1) @binding(1) var base_color_tex: texture_2d<f32>;
@group(1) @binding(2) var base_color_sampler: sampler;
@group(1) @binding(3) var metallic_roughness_tex: texture_2d<f32>;
@group(1) @binding(4) var metallic_roughness_sampler: sampler;
@group(1) @binding(5) var normal_tex: texture_2d<f32>;
@group(1) @binding(6) var normal_sampler: sampler;
@group(1) @binding(7) var occlusion_tex: texture_2d<f32>;
@group(1) @binding(8) var occlusion_sampler: sampler;
@group(1) @binding(9) var emissive_tex: texture_2d<f32>;
@group(1) @binding(10) var emissive_sampler: sampler;

struct Draw {
    model: mat4x4<f32>,
    // Inverse transpose of the model matrix's 3×3 part.
    normal: mat3x3<f32>,
    // Color adjustment of the layer and node (linear RGB).
    color: mat3x3<f32>,
    // x: opacity.
    params: vec4<f32>,
};

@group(2) @binding(0) var<uniform> draw: Draw;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv0: vec2<f32>,
    @location(3) uv1: vec2<f32>,
    @location(4) color: vec4<f32>,
    // w: bitangent sign, or 0 if the mesh has no tangents.
    @location(5) tangent: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv0: vec2<f32>,
    @location(3) uv1: vec2<f32>,
    @location(4) color: vec4<f32>,
    @location(5) tangent: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    let world = draw.model * vec4<f32>(in.position, 1.0);
    out.clip = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = draw.normal * in.normal;
    let model3 = mat3x3<f32>(draw.model[0].xyz, draw.model[1].xyz, draw.model[2].xyz);
    out.tangent = vec4<f32>(model3 * in.tangent.xyz, in.tangent.w);
    out.uv0 = in.uv0;
    out.uv1 = in.uv1;
    out.color = in.color;
    return out;
}

fn has_texture(k: u32) -> bool {
    return (material.textures.x & (1u << k)) != 0u;
}

fn texture_uv(k: u32, in: VsOut) -> vec2<f32> {
    let uv = select(in.uv0, in.uv1, (material.textures.y & (1u << k)) != 0u);
    let a = material.uv_transforms[2u * k];
    let b = material.uv_transforms[2u * k + 1u];
    return a.xy * uv.x + a.zw * uv.y + b.xy;
}

// GGX normal distribution; `a` is the squared roughness.
fn d_ggx(n_dot_h: f32, a: f32) -> f32 {
    let a2 = a * a;
    let f = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    return a2 / (PI * f * f);
}

// Height-correlated Smith visibility (includes the 1 / (4 N·L N·V) term).
fn v_smith(n_dot_v: f32, n_dot_l: f32, a: f32) -> f32 {
    let a2 = a * a;
    let gv = n_dot_l * sqrt(n_dot_v * n_dot_v * (1.0 - a2) + a2);
    let gl = n_dot_v * sqrt(n_dot_l * n_dot_l * (1.0 - a2) + a2);
    return 0.5 / max(gv + gl, 1e-5);
}

fn f_schlick(f0: vec3<f32>, v_dot_h: f32) -> vec3<f32> {
    return f0 + (1.0 - f0) * pow(1.0 - v_dot_h, 5.0);
}

// The split-sum environment BRDF, approximated analytically (Karis 2014).
fn env_brdf(f0: vec3<f32>, roughness: f32, n_dot_v: f32) -> vec3<f32> {
    let c0 = vec4<f32>(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let r = roughness * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * n_dot_v)) * r.x + r.y;
    let ab = vec2<f32>(-1.04, 1.04) * a004 + r.zw;
    return f0 * ab.x + ab.y;
}

// Fraction of sunlight reaching `world` (0 = in shadow).
fn sun_visibility(world: vec3<f32>, n: vec3<f32>) -> f32 {
    if frame.sun_color.w == 0.0 {
        return 1.0;
    }
    // Offsetting along the normal keeps surfaces from shadowing themselves.
    let p = frame.shadow_matrix * vec4<f32>(world + n * frame.shadow.x * 1.5, 1.0);
    let uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || p.z > 1.0 {
        return 1.0;
    }
    return textureSampleCompareLevel(shadow_map, shadow_sampler, uv, p.z);
}

struct Shaded {
    color: vec3<f32>,
    alpha: f32,
};

fn shade(in: VsOut, front: bool) -> Shaded {
    // Sample everything up front, in uniform control flow (missing textures
    // are bound as 1×1 defaults).
    let base_tex = textureSample(base_color_tex, base_color_sampler, texture_uv(0u, in));
    let mr_tex = textureSample(metallic_roughness_tex, metallic_roughness_sampler, texture_uv(1u, in));
    let normal_uv = texture_uv(2u, in);
    let normal_sample = textureSample(normal_tex, normal_sampler, normal_uv).xyz;
    let occlusion_value = textureSample(occlusion_tex, occlusion_sampler, texture_uv(3u, in)).r;
    let emissive_value = textureSample(emissive_tex, emissive_sampler, texture_uv(4u, in)).rgb;
    // Screen-space derivatives for a tangent frame when the mesh has none.
    let dp_dx = dpdx(in.world);
    let dp_dy = dpdy(in.world);
    let duv_dx = dpdx(normal_uv);
    let duv_dy = dpdy(normal_uv);

    var base = material.base_color * in.color * base_tex;
    base = vec4<f32>(draw.color * base.rgb, base.a * draw.params.x);
    let mode = u32(material.alpha.x);
    var alpha = base.a;
    if mode == 1u {
        if alpha < material.alpha.y {
            discard;
        }
        alpha = draw.params.x;
    } else if mode == 0u {
        alpha = draw.params.x;
    }
    let emissive = draw.color * material.emissive.rgb * emissive_value;
    if material.emissive.w != 0.0 {
        return Shaded(base.rgb + emissive, alpha);
    }

    let double_sided = material.alpha.z != 0.0;
    let flip = select(1.0, -1.0, double_sided && !front);
    var n = normalize(in.normal) * flip;
    let geometric_n = n;
    if has_texture(2u) {
        var t: vec3<f32>;
        var b: vec3<f32>;
        if in.tangent.w != 0.0 {
            t = normalize(in.tangent.xyz - n * dot(n, in.tangent.xyz));
            b = cross(n, t) * in.tangent.w;
        } else {
            // As glTF's sample viewer does: T along increasing u.
            let det = duv_dx.x * duv_dy.y - duv_dy.x * duv_dx.y;
            let t_raw = (duv_dy.y * dp_dx - duv_dx.y * dp_dy) * sign(det);
            t = normalize(t_raw - n * dot(n, t_raw));
            b = cross(n, t);
        }
        var tn = normal_sample * 2.0 - 1.0;
        tn = vec3<f32>(tn.xy * material.factors.z, tn.z);
        let mapped = normalize(mat3x3<f32>(t, b, n) * tn);
        // Degenerate UVs give NaNs; keep the plain normal then.
        n = select(n, mapped, all(mapped == mapped));
    }

    let metallic = clamp(material.factors.x * mr_tex.b, 0.0, 1.0);
    let roughness = clamp(material.factors.y * mr_tex.g, 0.03, 1.0);
    let a = roughness * roughness;
    var occlusion = 1.0;
    if has_texture(3u) {
        occlusion = 1.0 + material.factors.w * (occlusion_value - 1.0);
    }

    var v: vec3<f32>;
    if frame.eye.w != 0.0 {
        v = -frame.forward.xyz;
    } else {
        v = normalize(frame.eye.xyz - in.world);
    }
    let n_dot_v = max(dot(n, v), 1e-4);
    let f0 = mix(vec3<f32>(0.04), base.rgb, metallic);
    let diffuse_color = base.rgb * (1.0 - metallic);

    // Image-based lighting.
    let r = reflect(-v, n);
    let specular_env = env_specular_radiance(r, roughness) * env_brdf(f0, roughness, n_dot_v);
    let diffuse_env = diffuse_color * env_irradiance(n);
    var color = (diffuse_env + specular_env) * occlusion * frame.env.x;

    // The sun.
    if frame.sun_dir.w != 0.0 {
        let l = frame.sun_dir.xyz;
        let n_dot_l = dot(n, l);
        if n_dot_l > 0.0 {
            let h = normalize(l + v);
            let n_dot_h = max(dot(n, h), 0.0);
            let v_dot_h = max(dot(v, h), 0.0);
            let f = f_schlick(f0, v_dot_h);
            let specular = f * d_ggx(n_dot_h, a) * v_smith(n_dot_v, n_dot_l, a);
            let diffuse = (1.0 - f) * diffuse_color / PI;
            let shadow = sun_visibility(in.world, geometric_n);
            color += (diffuse + specular) * frame.sun_color.rgb * n_dot_l * shadow;
        }
    }
    return Shaded(color + emissive, alpha);
}

@fragment
fn fs_opaque(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let s = shade(in, front);
    return vec4<f32>(s.color, 1.0);
}

// Premultiplied alpha, for blending.
@fragment
fn fs_blend(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let s = shade(in, front);
    return vec4<f32>(s.color * s.alpha, s.alpha);
}
