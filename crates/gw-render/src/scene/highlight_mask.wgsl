// Highlights drawn over whole primitives, marking faces by a bitset rather
// than an index list of them: only the bitset changes as a selection does.
// Appended to the mesh shader, behind `enable primitive_index;`.

// Bit `t % 32` of word `t / 32` is set if triangle `t` is highlighted.
@group(3) @binding(0) var<storage, read> face_mask: array<u32>;

fn marked(t: u32) -> bool {
    return (face_mask[t / 32u] & (1u << (t % 32u))) != 0u;
}

@fragment
fn fs_highlight_mask(in: VsOut, @builtin(primitive_index) t: u32) -> @location(0) vec4<f32> {
    if !marked(t) {
        discard;
    }
    return highlight_color();
}

@fragment
fn fs_locked_mask(
    in: VsOut,
    @builtin(front_facing) front: bool,
    @builtin(primitive_index) t: u32,
) -> @location(0) vec4<f32> {
    // Shaded first: texture sampling needs uniform control flow.
    let color = locked_color(in, front);
    if !marked(t) {
        discard;
    }
    return color;
}
