// A glTF metallic-roughness material and its textures. Prepended to the
// shaders that shade mesh surfaces (after `frame.wgsl`), and to
// `shadow_masked.wgsl`, which cuts out what a material masks.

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

fn has_texture(k: u32) -> bool {
    return (material.textures.x & (1u << k)) != 0u;
}

// Texture k's coordinates, picked from the two UV sets and transformed.
fn texture_uv(k: u32, uv0: vec2<f32>, uv1: vec2<f32>) -> vec2<f32> {
    let uv = select(uv0, uv1, (material.textures.y & (1u << k)) != 0u);
    let a = material.uv_transforms[2u * k];
    let b = material.uv_transforms[2u * k + 1u];
    return a.xy * uv.x + a.zw * uv.y + b.xy;
}

// A change of texture coordinates (a derivative) as texture k sees it: the
// UV transform without its translation.
fn texture_duv(k: u32, d0: vec2<f32>, d1: vec2<f32>) -> vec2<f32> {
    let d = select(d0, d1, (material.textures.y & (1u << k)) != 0u);
    let a = material.uv_transforms[2u * k];
    return a.xy * d.x + a.zw * d.y;
}

// The surface's base color (linear RGBA, before the layer's color
// adjustment) from the material, a vertex color and a base-color texel.
fn material_base_color(vertex_color: vec4<f32>, texel: vec4<f32>) -> vec4<f32> {
    return material.base_color * vertex_color * texel;
}

// Metallic and roughness from the factors and a metallic-roughness texel.
fn material_metallic_roughness(texel: vec4<f32>) -> vec2<f32> {
    let metallic = clamp(material.factors.x * texel.b, 0.0, 1.0);
    let roughness = clamp(material.factors.y * texel.g, 0.03, 1.0);
    return vec2<f32>(metallic, roughness);
}

// Ambient occlusion from an occlusion texel.
fn material_occlusion(texel: vec4<f32>) -> f32 {
    if has_texture(3u) {
        return 1.0 + material.factors.w * (texel.r - 1.0);
    }
    return 1.0;
}

// The normal-mapped normal for normal-map texel `texel` in the tangent frame
// (t, b, n), or `n` if there is no normal map or the frame is degenerate.
fn material_normal(texel: vec3<f32>, t: vec3<f32>, b: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    if !has_texture(2u) {
        return n;
    }
    var tn = texel * 2.0 - 1.0;
    tn = vec3<f32>(tn.xy * material.factors.z, tn.z);
    let mapped = normalize(mat3x3<f32>(t, b, n) * tn);
    // Degenerate UVs give NaNs; keep the plain normal then.
    return select(n, mapped, all(mapped == mapped));
}
