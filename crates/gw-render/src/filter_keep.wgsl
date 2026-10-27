// The entry point of a filter (gw_core::ShaderFilter): adds the splats its
// `keep` keeps to the selection's hit bitset. See `filter.wgsl`.

@group(0) @binding(6) var<storage, read_write> gw_hits: array<atomic<u32>>;

@compute @workgroup_size(256)
fn gw_cs_keep(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    let i = gw_index(lid, wg);
    if i >= gw_params.counts.x || !gw_asked(i) {
        return;
    }
    if keep(i) {
        atomicOr(&gw_hits[i / 32u], 1u << (i % 32u));
    }
}
