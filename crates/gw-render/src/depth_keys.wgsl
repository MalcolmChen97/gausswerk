// Writes one radix-sort key per splat so that ascending keys are back to front,
// and the identity permutation as the values to sort.
// `project.wgsl` is prepended to this file (for layers and `Placement`).

struct KeyParams {
    // World-space view direction (xyz).
    forward: vec4<f32>,
    count: u32,
    // Workgroups per row of the 2D dispatch (see `dispatch_size` in splat.rs).
    groups_x: u32,
    _pad: vec2<u32>,
    place: Placement,
    lattice: array<vec4<f32>, 256>,
};

@group(0) @binding(0) var<uniform> params: KeyParams;
@group(0) @binding(1) var<storage, read> centers: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> keys: array<u32>;
@group(0) @binding(3) var<storage, read_write> values: array<u32>;
@group(0) @binding(4) var<storage, read> state: array<u32>;
@group(0) @binding(5) var<storage, read> layers: array<LayerGpu>;

fn lattice_point(i: u32) -> vec3<f32> {
    return params.lattice[i].xyz;
}

@compute @workgroup_size(256)
fn main(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    let i = (wg.y * params.groups_x + wg.x) * 256u + lid;
    if i >= params.count {
        return;
    }
    let word = state[i];
    let layer = layers[min(state_layer(word), arrayLength(&layers) - 1u)];
    // Selected splats may be placed differently while a transform is previewed.
    let selected = (state_flags(word) & 1u) != 0u;
    let world = place_center(params.place, layer, selected, centers[i].xyz);
    let depth = dot(world, params.forward.xyz);
    // Map the float to a u32 with the same ordering: flip all bits of negatives,
    // only the sign bit of positives. Then invert so far splats sort first.
    let bits = bitcast<u32>(depth);
    let mask = select(0x80000000u, 0xffffffffu, (bits >> 31u) == 1u);
    keys[i] = ~(bits ^ mask);
    values[i] = i;
}
