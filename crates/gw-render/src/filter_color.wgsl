// The entry point of splat colors (gw_core::ShaderColors): after `cs_project`
// has shaded the splats (`splat.wgsl`), mixes each drawn splat's color with
// what `color` gives it. See `filter.wgsl`.

// `splat.wgsl`'s `projected_out`: view depths (NOT_DRAWN for splats that
// aren't drawn), then from word `gw_params.draw.x` seven words per splat
// (`RECORD_WORDS`), the color in words 4 and 5 (rg, ba as f16 pairs).
@group(0) @binding(6) var<storage, read_write> gw_projected: array<u32>;

const GW_NOT_DRAWN: u32 = 0xffffffffu;

@compute @workgroup_size(256)
fn gw_cs_color(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    let i = gw_index(lid, wg);
    if i >= gw_params.counts.x || gw_projected[i] == GW_NOT_DRAWN {
        return;
    }
    let base = gw_params.draw.x + i * 7u + 4u;
    let rg = unpack2x16float(gw_projected[base]);
    let ba = unpack2x16float(gw_projected[base + 1u]);
    // draw.y bit 0: the target is sRGB, so the color is linear; the
    // plugin's is sRGB-encoded, like the splats' own.
    let linear = (gw_params.draw.y & 1u) != 0u;
    var rgb = vec3<f32>(rg, ba.x);
    if linear {
        rgb = pow(rgb, vec3<f32>(1.0 / 2.2));
    }
    let c = color(i);
    rgb = mix(rgb, clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(c.a, 0.0, 1.0));
    // draw.y bit 1: selected splats are highlighted, as `splat.wgsl` does,
    // in the color packed in draw.z.
    if (gw_params.draw.y & 2u) != 0u && splat_selected(i) {
        rgb = mix(rgb, unpack4x8unorm(gw_params.draw.z).rgb, 0.6);
    }
    if linear {
        rgb = pow(rgb, vec3<f32>(2.2));
    }
    gw_projected[base] = pack2x16float(rgb.rg);
    gw_projected[base + 1u] = pack2x16float(vec2<f32>(rgb.b, ba.y));
}
