// The entry point of per-splat values (gw_core::ShaderValues): writes each
// splat's `value`, NaN for those not asked about. See `filter.wgsl`.

@group(0) @binding(6) var<storage, read_write> gw_values: array<f32>;

@compute @workgroup_size(256)
fn gw_cs_value(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    let i = gw_index(lid, wg);
    if i >= gw_params.counts.x {
        return;
    }
    // WGSL has no NaN literal, and folds constant expressions that make one:
    // the bits of a quiet NaN.
    gw_values[i] = select(bitcast<f32>(0x7fc00000u), value(i), gw_asked(i));
}
