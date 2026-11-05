// Lists the splats drawn at one pixel (under the cursor) with their depth and
// opacity there, so the CPU can composite them front to back and find the
// depth of what is seen, for focusing the camera on it.
// `project.wgsl` is prepended to this file, so this matches what is drawn.

struct PickParams {
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    // Viewport size in physical pixels.
    viewport: vec2<f32>,
    // The pixel, in viewport pixels (origin top-left, y down).
    cursor: vec2<f32>,
    count: u32,
    // Workgroups per row of the 2D dispatch.
    groups_x: u32,
    _pad: vec2<u32>,
    // x: room in `picks` for this many entries, y: 1 = Mip-Splatting 2D filter.
    flags: vec4<u32>,
    place: Placement,
    lattice: array<vec4<f32>, 256>,
};

@group(0) @binding(0) var<uniform> params: PickParams;
@group(0) @binding(1) var<storage, read> centers: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> covs: array<f32>;
@group(0) @binding(3) var<storage, read> state: array<u32>;
// [0]: number of entries found (may exceed the room); then per entry the bits
// of its depth and of its opacity at the pixel.
@group(0) @binding(4) var<storage, read_write> picks: array<atomic<u32>>;
@group(0) @binding(5) var<storage, read> layers: array<LayerGpu>;

// `project.wgsl`'s crop code reads crop volumes through this.
fn layer_entry(i: u32) -> LayerGpu {
    return layers[min(i, arrayLength(&layers) - 1u)];
}

fn lattice_point(i: u32) -> vec3<f32> {
    return params.lattice[i].xyz;
}

// No soft selection preview here (see `project.wgsl`): only the splat pass
// shows it.
fn soft_size() -> vec3<i32> {
    return vec3<i32>(0);
}

fn soft_level(c: vec3<i32>) -> f32 {
    return 1.0;
}

// Hidden and deleted splats aren't drawn.
const NOT_DRAWN: u32 = 10u;

@compute @workgroup_size(256)
fn main(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    let i = (wg.y * params.groups_x + wg.x) * 256u + lid;
    if i >= params.count {
        return;
    }
    let word = state[i];
    let flags = state_flags(word);
    let layer = layers[min(state_layer(word), arrayLength(&layers) - 1u)];
    if (flags & NOT_DRAWN) != 0u || !layer_shows(layer, centers[i].xyz) {
        return;
    }

    let b = i * 6u;
    let cov3d = mat3x3<f32>(
        covs[b + 0u], covs[b + 1u], covs[b + 2u],
        covs[b + 1u], covs[b + 3u], covs[b + 4u],
        covs[b + 2u], covs[b + 4u], covs[b + 5u],
    );
    let center = centers[i];
    let placed = place_splat(params.place, layer, flags, center.xyz, cov3d);
    let f = project_splat(
        params.view,
        params.proj,
        params.viewport,
        vec4<f32>(placed.center, center.w),
        placed.cov,
        params.flags.y != 0u,
        MIN_OPACITY,
    );
    if !f.visible {
        return;
    }
    // To viewport pixels with y down; flipping y negates the off-diagonal term.
    let c = vec2<f32>((f.ndc.x + 1.0) * 0.5, (1.0 - f.ndc.y) * 0.5) * params.viewport;
    let d = params.cursor - c;
    let a = f.cov.x;
    let off = -f.cov.y;
    let cc = f.cov.z;
    let det = max(a * cc - off * off, 1e-12);
    // Squared Mahalanobis distance dᵀ Σ⁻¹ d. The rasterizer draws the
    // Gaussian as exp(-m2 / 2) and stops at m2 = 8.
    let m2 = (cc * d.x * d.x - 2.0 * off * d.x * d.y + a * d.y * d.y) / det;
    if m2 > 8.0 {
        return;
    }
    let alpha = min(exp(-0.5 * m2) * f.alpha * layer.params.x, 0.99);
    if alpha < 1.0 / 255.0 {
        return;
    }
    let depth = -(params.view * vec4<f32>(placed.center, 1.0)).z;
    let k = atomicAdd(&picks[0], 1u);
    if k >= params.flags.x {
        return;
    }
    atomicStore(&picks[1u + 2u * k], bitcast<u32>(depth));
    atomicStore(&picks[2u + 2u * k], bitcast<u32>(alpha));
}
