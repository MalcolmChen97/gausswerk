// Writes a paint stroke's colors of its own per splat into `hits`, after
// the weights, where the render shader reads them (`own_color` in
// splat.wgsl). See `SelectionBuffers::set_paint_colors`.

struct ColorParams {
    // Colors to write.
    count: u32,
    // Where the colors start in `hits`, in words.
    colors_at: u32,
    // Splats `hits` has room for: indices past it are skipped.
    capacity: u32,
    _pad: u32,
};

@group(0) @binding(0) var<uniform> params: ColorParams;
// Per color, the splat's index and the packed color.
@group(0) @binding(1) var<storage, read> pairs: array<u32>;
@group(0) @binding(2) var<storage, read_write> hits: array<u32>;

@compute @workgroup_size(256)
fn main(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let k = id.x + id.y * groups.x * 256u;
    if k >= params.count {
        return;
    }
    let i = pairs[2u * k];
    if i < params.capacity {
        hits[params.colors_at + i] = pairs[2u * k + 1u];
    }
}
