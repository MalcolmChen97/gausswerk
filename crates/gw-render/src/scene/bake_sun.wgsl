// A bake's sun: shadow maps of the meshes seen from points of the sun's
// disc, for shadows with soft edges. Shared by the bake (`bake.wgsl`) and
// its views of the mesh (`bake_view.wgsl`), which bind it in different
// groups: `BAKE_GROUP` is replaced by the group's number (`bake_sun_source`
// in `bake.rs`). `frame.wgsl` is prepended, for its shadow sampler.

// The sun's shadow maps, seen from points spread over its disc, so shadows
// get soft edges as wide as the sun makes them (`soft_sun_visibility`).
struct BakeSun {
    // World to each map: xy in NDC, z the depth (0–1).
    matrices: array<mat4x4<f32>, 16>,
    // x: maps (0 = no shadows), y: their texel size in world units.
    params: vec4<f32>,
};

@group(BAKE_GROUP) @binding(4) var<uniform> bake_sun: BakeSun;
@group(BAKE_GROUP) @binding(5) var sun_maps: texture_depth_2d_array;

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
