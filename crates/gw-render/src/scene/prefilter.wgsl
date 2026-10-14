// Prefilters an equirectangular environment map for GGX specular lighting
// (the first half of the split-sum approximation): each output texel
// averages the radiance around its direction, weighted by a GGX lobe of the
// level's roughness. Filtered importance sampling reads blurrier source mips
// for sparser samples, so few samples suffice without noise.

struct Params {
    roughness: f32,
    sample_count: u32,
    // Size of the source's top mip, and its number of mips.
    source_size: vec2<f32>,
    source_mips: f32,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var source_sampler: sampler;
@group(0) @binding(3) var output: texture_storage_2d<rgba16float, write>;

const PI: f32 = 3.14159265358979;

fn equirect_uv(d: vec3<f32>) -> vec2<f32> {
    return vec2<f32>(0.5 + atan2(d.x, -d.z) / (2.0 * PI), acos(clamp(d.y, -1.0, 1.0)) / PI);
}

fn equirect_dir(uv: vec2<f32>) -> vec3<f32> {
    let phi = (uv.x - 0.5) * 2.0 * PI;
    let theta = uv.y * PI;
    return vec3<f32>(sin(theta) * sin(phi), cos(theta), -sin(theta) * cos(phi));
}

fn hammersley(i: u32, n: u32) -> vec2<f32> {
    let radical = f32(reverseBits(i)) * 2.3283064365386963e-10;
    return vec2<f32>(f32(i) / f32(n), radical);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(output);
    if id.x >= size.x || id.y >= size.y {
        return;
    }
    let uv = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(size);
    let n = equirect_dir(uv);
    // Solid angle of one source texel (at the equator).
    let texel_angle = 4.0 * PI / (params.source_size.x * params.source_size.y);

    if params.roughness <= 0.0 {
        // A mirror: the source, at a resolution matching this level.
        let lod = max(log2(params.source_size.x / f32(size.x)), 0.0);
        let c = textureSampleLevel(source, source_sampler, equirect_uv(n), lod);
        textureStore(output, id.xy, vec4<f32>(c.rgb, 1.0));
        return;
    }

    let a = params.roughness * params.roughness;
    // A tangent frame around the normal.
    let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(n.y) > 0.999);
    let tx = normalize(cross(up, n));
    let ty = cross(n, tx);

    var sum = vec3<f32>(0.0);
    var weight = 0.0;
    for (var i = 0u; i < params.sample_count; i++) {
        let xi = hammersley(i, params.sample_count);
        // GGX importance sample of the half vector (view = normal).
        let phi = 2.0 * PI * xi.x;
        let cos_theta = sqrt((1.0 - xi.y) / (1.0 + (a * a - 1.0) * xi.y));
        let sin_theta = sqrt(1.0 - cos_theta * cos_theta);
        let h = normalize(tx * (sin_theta * cos(phi)) + ty * (sin_theta * sin(phi)) + n * cos_theta);
        let l = 2.0 * dot(n, h) * h - n;
        let n_dot_l = dot(n, l);
        if n_dot_l > 0.0 {
            let n_dot_h = max(dot(n, h), 0.0);
            let a2 = a * a;
            let f = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
            let d = a2 / (PI * f * f);
            // pdf of l = D · N·H / (4 V·H), and V·H = N·H here.
            let pdf = d / 4.0;
            let sample_angle = 1.0 / (f32(params.sample_count) * pdf + 1e-6);
            let lod = clamp(0.5 * log2(sample_angle / texel_angle) + 1.0, 0.0, params.source_mips - 1.0);
            let c = textureSampleLevel(source, source_sampler, equirect_uv(l), lod).rgb;
            sum += c * n_dot_l;
            weight += n_dot_l;
        }
    }
    textureStore(output, id.xy, vec4<f32>(sum / max(weight, 1e-6), 1.0));
}
