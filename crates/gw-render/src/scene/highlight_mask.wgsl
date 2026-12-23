// Highlights drawn over whole primitives, marking faces by a bitset rather
// than an index list of them: only the bitset changes as a selection does.
// Appended to the mesh shader, behind `enable primitive_index;`.
//
// These fragment shaders don't take `@builtin(position)`. naga's HLSL puts
// `SV_PrimitiveID` before `SV_Position` in the pixel shader's input, which
// moves the position off the register the vertex shader writes it to, and
// D3D12 then refuses the pipeline (E_INVALIDARG). Without the position the
// varyings still line up with the vertex shader's outputs.

// Bit `t % 32` of word `t / 32` is set if triangle `t` is highlighted.
@group(3) @binding(0) var<storage, read> face_mask: array<u32>;

fn marked(t: u32) -> bool {
    return (face_mask[t / 32u] & (1u << (t % 32u))) != 0u;
}

@fragment
fn fs_highlight_mask(@builtin(primitive_index) t: u32) -> @location(0) vec4<f32> {
    if !marked(t) {
        discard;
    }
    return highlight_color();
}

@fragment
fn fs_tint_mask(@builtin(primitive_index) t: u32) -> @location(0) vec4<f32> {
    if !marked(t) {
        discard;
    }
    return vec4<f32>(FACE_SELECTION_COVER);
}

// `VsOut` without its position (see the top of the file).
struct MaskIn {
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv0: vec2<f32>,
    @location(3) uv1: vec2<f32>,
    @location(4) color: vec4<f32>,
    @location(5) tangent: vec4<f32>,
};

@fragment
fn fs_locked_mask(
    v: MaskIn,
    @builtin(front_facing) front: bool,
    @builtin(primitive_index) t: u32,
) -> @location(0) vec4<f32> {
    // Shading doesn't read the position: a zero stands in for it.
    let in = VsOut(vec4<f32>(0.0), v.world, v.normal, v.uv0, v.uv1, v.color, v.tangent);
    // Shaded first: texture sampling needs uniform control flow.
    let color = locked_color(in, front);
    if !marked(t) {
        discard;
    }
    return color;
}
