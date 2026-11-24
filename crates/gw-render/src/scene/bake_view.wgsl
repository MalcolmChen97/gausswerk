// Views of a mesh layer lit as a bake lights it, for training splats
// against (`bake.rs`, `BakeInput::views`): the mesh pass's vertex stage and
// surface (`mesh.wgsl`, with `frame.wgsl`, `material.wgsl`, `pbr.wgsl`,
// `tonemap.wgsl` and `bake_sun.wgsl` in group 3 prepended), lit with what
// the bake has and the viewport doesn't: the sun's disc, the bake's own sky
// maps, its roughness floor. Colors are mapped for display, as the baked
// SH hold them. A surface seen from behind shows what the bake gives the
// backs of its splats (`bake.wgsl`): a double-sided one's back is lit as
// the mesh pass lights it, any other its front's mirror image. (The bake
// mirrors closed double-sided surfaces too, whose backs no view sees.)
// `fs_depth` draws the same views' depth,
// apart (single-sampled, and as f32 bits: an integer target can't be
// resolved, and the trainer can't filter a float one).

struct BakeView {
    // x: exposure multiplier, y: tone mapping mode, z: lowest roughness.
    params: vec4<f32>,
};

@group(3) @binding(0) var<uniform> bake_view: BakeView;

// Premultiplied display color and coverage.
@fragment
fn fs_reference(in: VsOut) -> @location(0) vec4<f32> {
    // The face's own normal on the side its vertex normals face: the disc
    // normal of a splat baked there. Derivatives before `surface`, which
    // may discard.
    let across = cross(dpdx(in.world), dpdy(in.world));
    var face = normalize(in.normal);
    if dot(across, across) > 1e-20 {
        face = normalize(across) * sign(dot(across, in.normal) + 1e-30);
    }
    // Which side is seen, by the normals rather than the winding, which
    // mirrored nodes turn around.
    var v = normalize(frame.eye.xyz - in.world);
    let facing = dot(v, face);
    let back = material.alpha.z != 0.0 && facing < 0.0;
    // A double-sided back face with its normals flipped, as the mesh pass
    // lights it.
    let f = surface(in, !back);
    if back {
        face = -face;
    } else if facing < 0.0 {
        v -= 2.0 * facing * face;
    }
    var s = f.s;
    s.sun_visibility = soft_sun_visibility(in.world, face);
    s.sky = sky_occlusion(in.world, face, s.normal);
    s.roughness = max(s.roughness, bake_view.params.z);
    let color = display_color(light(s, v), bake_view.params.x, u32(bake_view.params.y));
    return vec4<f32>(color * f.alpha, f.alpha);
}

// Depth along the view direction, in world units, where the view sees a
// surface: what training leaves out splats hidden behind (`train.wgsl`).
@fragment
fn fs_depth(in: VsOut) -> @location(0) vec4<u32> {
    let f = surface(in, true);
    // Mostly see-through surfaces don't hide what's behind them.
    if f.alpha < 0.5 {
        discard;
    }
    let depth = dot(in.world - frame.eye.xyz, frame.forward.xyz);
    return vec4<u32>(bitcast<u32>(depth), 0u, 0u, 0u);
}
