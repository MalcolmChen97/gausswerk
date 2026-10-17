// Gaussian splat rasterizer: one instanced quad per splat, drawn back to front
// in the order given by `order`, blended with premultiplied alpha.
// `project.wgsl` is prepended to this file.

struct Uniforms {
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    // World-space camera position (xyz).
    eye: vec4<f32>,
    // Viewport size in physical pixels.
    viewport: vec2<f32>,
    // x: 1 to hide splats behind meshes (`mesh_depth`); y: exposure, a
    //    multiplier of linear light (1 = as captured).
    occlusion: vec2<f32>,
    // x: 1 if the render target is sRGB (the shader must output linear color).
    // y: SH degree to evaluate (0-3).
    // z: u32 words per splat in `sh`.
    // w: 1 to apply the Mip-Splatting 2D filter.
    flags: vec4<u32>,
    // x: selection preview mode: 0 = none, else 1 + SelectionMode (Set, Add,
    //    Subtract, Intersect), combining `hits` with the current selection.
    // y: 1 = tint locked splats.
    // z: paint preview mode: 0 = none, else 1 + PaintMode (Paint, Tint),
    //    applied to the splats in `hits`.
    // w: bit 0 = don't highlight selected splats; bit 1 = paint only selected ones.
    selection: vec4<u32>,
    // Depth range to show: x = near, y = far, z = 1 if on.
    range: vec4<f32>,
    // Paint preview: rgb = color, a = strength.
    paint: vec4<f32>,
    // Paint preview: x = target opacity, y = 1 to paint opacity, z = 1 to paint color.
    paint_opacity: vec4<f32>,
    // x: strength of the contact shadows in `sky_shade` (0 = off).
    // y: in the sky occluder pass, depth-map units per world unit; z: which
    //    casting layers it draws (1 = captured, 2 = added); w: the sky
    //    direction's number (seeds its random choices).
    sky: vec4<f32>,
    place: Placement,
    // Control points of the lattice in `place`.
    lattice: array<vec4<f32>, 256>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
// xyz: position, w: opacity after the sigmoid.
@group(0) @binding(1) var<storage, read> centers: array<vec4<f32>>;
// Upper triangle of the 3D covariance per splat: xx, xy, xz, yy, yz, zz.
@group(0) @binding(2) var<storage, read> covs: array<f32>;
// Splat indices sorted back to front.
@group(0) @binding(3) var<storage, read> order: array<u32>;
// Per splat: RGB triples of f16 for each SH coefficient, packed two halves per
// word. Coefficient 0 holds the base color 0.5 + C0 * dc.
@group(0) @binding(4) var<storage, read> sh: array<u32>;
// Per-splat state: flags (gw_core::SplatState) in the low byte, layer index above.
@group(0) @binding(5) var<storage, read> state: array<u32>;
// Bitset of splats hit by the selection in progress.
@group(0) @binding(6) var<storage, read> hits: array<u32>;
@group(0) @binding(7) var<storage, read> layers: array<LayerGpu>;
// Per splat, four to a word: how much meshes darken it (contact shadows, 0–255).
@group(0) @binding(8) var<storage, read> sky_shade: array<u32>;
// View depth of the meshes drawn under the splats, per viewport pixel.
@group(1) @binding(0) var mesh_depth: texture_2d<f32>;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    // Quad coordinate in units where the Gaussian is exp(-dot(local, local)).
    @location(0) local: vec2<f32>,
    @location(1) color: vec4<f32>,
    // Position in the viewport (0–1, y down).
    @location(2) screen: vec2<f32>,
    // View depth of the splat's center.
    @location(3) @interpolate(flat) depth: f32,
    // The splat's index (for the sky occluder pass's random choices).
    @location(4) @interpolate(flat) id: u32,
};

const CULLED = vec4<f32>(0.0, 0.0, 2.0, 1.0);

const SELECTED: u32 = 1u;
const HIDDEN: u32 = 2u;
const LOCKED: u32 = 4u;
const DELETED: u32 = 8u;
const SELECTION_TINT = vec3<f32>(1.0, 0.78, 0.1);
const LOCKED_TINT = vec3<f32>(0.3, 0.5, 0.9);
const NEAR_GRAY = vec3<f32>(0.85, 0.95, 1.15);
const FAR_GRAY = vec3<f32>(1.1, 0.95, 0.8);

fn lattice_point(i: u32) -> vec3<f32> {
    return u.lattice[i].xyz;
}

fn splat_state(i: u32) -> u32 {
    return state_flags(state[i]);
}

// Whether splat `i` is drawn as selected, including the selection in progress.
fn shows_selected(i: u32, flags: u32) -> bool {
    let selected = (flags & SELECTED) != 0u;
    let mode = u.selection.x;
    if mode == 0u || (flags & (HIDDEN | LOCKED)) != 0u {
        return selected && (u.selection.w & 1u) == 0u;
    }
    let hit = is_hit(i);
    switch mode {
        case 1u: { return hit; }
        case 2u: { return selected || hit; }
        case 3u: { return selected && !hit; }
        default: { return selected && hit; }
    }
}

fn is_hit(i: u32) -> bool {
    return (hits[i / 32u] & (1u << (i % 32u))) != 0u;
}

const LUMA = vec3<f32>(0.2126, 0.7152, 0.0722);

// `color`'s hue and saturation at `base`'s luma (gw_core::paint::tint).
fn tint(base: vec3<f32>, color: vec3<f32>) -> vec3<f32> {
    let luma = clamp(dot(base, LUMA), 0.0, 1.0);
    let color_luma = dot(color, LUMA);
    if color_luma < 1e-4 {
        return vec3<f32>(luma);
    }
    let t = color * (luma / color_luma);
    let m = max(t.x, max(t.y, t.z));
    if m <= 1.0 {
        return t;
    }
    return luma + (t - luma) * ((1.0 - luma) / max(m - luma, 1e-6));
}

// How strongly the paint stroke in progress paints splat `i`: its strength
// if the splat was hit (and may be painted), else 0.
fn paint_weight(i: u32, flags: u32) -> f32 {
    if u.selection.z == 0u || (flags & (HIDDEN | LOCKED)) != 0u || !is_hit(i) {
        return 0.0;
    }
    if (u.selection.w & 2u) != 0u && (flags & SELECTED) == 0u {
        return 0.0;
    }
    return u.paint.a;
}

// A display color as the paint stroke in progress would leave it, at weight `w`.
fn painted(rgb: vec3<f32>, w: f32) -> vec3<f32> {
    if w == 0.0 || u.paint_opacity.z == 0.0 {
        return rgb;
    }
    var goal = u.paint.rgb;
    if u.selection.z == 2u {
        goal = tint(rgb, goal);
    }
    return mix(rgb, goal, w);
}

// An opacity (as seen) as the paint stroke in progress would leave it.
fn painted_alpha(alpha: f32, w: f32) -> f32 {
    if w == 0.0 || u.paint_opacity.y == 0.0 {
        return alpha;
    }
    return mix(alpha, u.paint_opacity.x, w);
}

fn sh_half(base: u32, h: u32) -> f32 {
    let pair = unpack2x16float(sh[base + h / 2u]);
    return select(pair.x, pair.y, (h & 1u) == 1u);
}

fn sh_coeff(base: u32, k: u32) -> vec3<f32> {
    return vec3<f32>(sh_half(base, 3u * k), sh_half(base, 3u * k + 1u), sh_half(base, 3u * k + 2u));
}

// View-dependent color from spherical harmonics, as in the reference 3DGS code.
// `dir` is the unit vector from the camera to the splat, in world space.
fn eval_sh(idx: u32, dir: vec3<f32>) -> vec3<f32> {
    let base = idx * u.flags.z;
    let degree = u.flags.y;
    var color = sh_coeff(base, 0u);
    if degree == 0u {
        return color;
    }
    let x = dir.x;
    let y = dir.y;
    let z = dir.z;
    let c1 = 0.4886025119029199;
    color += c1 * (-y * sh_coeff(base, 1u) + z * sh_coeff(base, 2u) - x * sh_coeff(base, 3u));
    if degree == 1u {
        return color;
    }
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    color += 1.0925484305920792 * x * y * sh_coeff(base, 4u)
        - 1.0925484305920792 * y * z * sh_coeff(base, 5u)
        + 0.31539156525252005 * (2.0 * zz - xx - yy) * sh_coeff(base, 6u)
        - 1.0925484305920792 * x * z * sh_coeff(base, 7u)
        + 0.5462742152960396 * (xx - yy) * sh_coeff(base, 8u);
    if degree == 2u {
        return color;
    }
    color += -0.5900435899266435 * y * (3.0 * xx - yy) * sh_coeff(base, 9u)
        + 2.890611442640554 * x * y * z * sh_coeff(base, 10u)
        - 0.4570457994644658 * y * (4.0 * zz - xx - yy) * sh_coeff(base, 11u)
        + 0.3731763325901154 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy) * sh_coeff(base, 12u)
        - 0.4570457994644658 * x * (4.0 * zz - xx - yy) * sh_coeff(base, 13u)
        + 1.445305721320277 * z * (xx - yy) * sh_coeff(base, 14u)
        - 0.5900435899266435 * x * (xx - 3.0 * yy) * sh_coeff(base, 15u);
    return color;
}

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VsOut {
    var out: VsOut;
    out.position = CULLED;

    // In the sky occluder pass, `order` lists the splats its maps see.
    let idx = order[ii];
    let word = state[idx];
    let flags = state_flags(word);
    let layer = layers[min(state_layer(word), arrayLength(&layers) - 1u)];
    if (flags & (HIDDEN | DELETED)) != 0u || layer.params.y == 0.0 {
        return out;
    }
    if u.sky.y > 0.0 {
        // A sky occluder pass draws the casting layers of one kind: captured
        // (z = 1) or added (z = 2).
        let contact = layer_contact(layer);
        let captured = (contact & CONTACT_CAPTURED) != 0u;
        if (contact & CONTACT_CASTS) == 0u || captured != (u.sky.z == 1.0) {
            return out;
        }
    }

    let center = centers[idx];
    let b = idx * 6u;
    let cov3d = mat3x3<f32>(
        covs[b + 0u], covs[b + 1u], covs[b + 2u],
        covs[b + 1u], covs[b + 3u], covs[b + 4u],
        covs[b + 2u], covs[b + 4u], covs[b + 5u],
    );
    let placed = place_splat(u.place, layer, (flags & SELECTED) != 0u, center.xyz, cov3d);
    let f = project_splat(u.view, u.proj, u.viewport, vec4<f32>(placed.center, center.w), placed.cov, u.flags.w != 0u);
    if !f.visible {
        return out;
    }

    let axes = ellipse_axes(f.cov);
    let major = min(sqrt(2.0 * axes.lambda1), 1024.0) * axes.major_dir;
    let minor = min(sqrt(2.0 * axes.lambda2), 1024.0) * vec2<f32>(axes.major_dir.y, -axes.major_dir.x);

    // Triangle strip corners. |local| = 2 is where the Gaussian drops to exp(-4).
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u)) * 4.0 - 2.0;
    let offset_px = corner.x * major + corner.y * minor;

    out.position = vec4<f32>(f.ndc + offset_px * 2.0 / u.viewport, 0.5, 1.0);
    out.local = corner;
    out.screen = vec2<f32>(out.position.x * 0.5 + 0.5, 0.5 - out.position.y * 0.5);
    out.depth = -(u.view * vec4<f32>(placed.center, 1.0)).z;
    out.id = idx;
    // SH coefficients are in the splat's local frame, so look up the color
    // with the view direction mapped back into it.
    let dir = normalize(placed.to_local * view_dir(u.view, u.proj, u.eye.xyz, placed.center));
    // The layer's color adjustment is linear, so it applies before clamping.
    var rgb = clamp(layer.color * eval_sh(idx, dir), vec3<f32>(0.0), vec3<f32>(1.0));
    if u.sky.x > 0.0 {
        let dark = f32((sky_shade[idx / 4u] >> (8u * (idx % 4u))) & 0xffu) / 255.0;
        // Occlusion takes light away, so it scales linear color; 3DGS colors
        // are sRGB-encoded.
        rgb *= pow(1.0 - u.sky.x * dark, 1.0 / 2.2);
    }
    if u.occlusion.y != 1.0 {
        // Exposure, in linear light like the meshes'; captured colors have
        // nothing above white to bring down.
        rgb = min(rgb * pow(max(u.occlusion.y, 0.0), 1.0 / 2.2), vec3<f32>(1.0));
    }
    let paint_w = paint_weight(idx, flags);
    rgb = painted(rgb, paint_w);
    if u.range.z != 0.0 && (out.depth < u.range.x || out.depth > u.range.y) {
        // Outside the Range selection: flat gray, cool in front of it and
        // warm beyond it. Before the selection tint, which stays visible.
        let gray = 0.25 + 0.5 * dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        rgb = gray * select(FAR_GRAY, NEAR_GRAY, out.depth < u.range.x);
    }
    if shows_selected(idx, flags) {
        rgb = mix(rgb, SELECTION_TINT, 0.6);
    } else if u.selection.y != 0u && (flags & LOCKED) != 0u {
        // Gray (keeping the brightness, so detail stays visible), tinted blue.
        let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        rgb = mix(vec3<f32>(luma), LOCKED_TINT, 0.45);
    }
    if u.flags.x != 0u {
        // 3DGS colors are sRGB-encoded; an sRGB target expects linear output.
        rgb = pow(rgb, vec3<f32>(2.2));
    }
    out.color = vec4<f32>(rgb, painted_alpha(f.alpha * layer.params.x, paint_w));
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let r2 = dot(in.local, in.local);
    if r2 > 4.0 {
        discard;
    }
    let alpha = min(exp(-r2) * in.color.a, 0.99);
    if alpha < 1.0 / 255.0 {
        discard;
    }
    if u.occlusion.x != 0.0 {
        let size = textureDimensions(mesh_depth);
        let texel = min(vec2<u32>(in.screen * vec2<f32>(size)), size - 1u);
        if in.depth > textureLoad(mesh_depth, texel, 0).r {
            discard;
        }
    }
    return vec4<f32>(in.color.rgb * alpha, alpha);
}

struct SurfaceOut {
    @location(0) depth: f32,
    @builtin(frag_depth) order: f32,
};

// The surface depth pass: of the fragments at least SURFACE_ALPHA opaque, the
// depth test keeps the nearest, whose view depth goes to the color target.
// `order` only has to grow with the view depth (which is negative behind the
// eye in orthographic views), not be precise.
@fragment
fn fs_surface(in: VsOut) -> SurfaceOut {
    let r2 = dot(in.local, in.local);
    if r2 > 4.0 || exp(-r2) * in.color.a < SURFACE_ALPHA {
        discard;
    }
    var out: SurfaceOut;
    out.depth = in.depth;
    out.order = 0.5 + atan(in.depth) / 3.14159265;
    return out;
}

// PCG hash (Jarzynski & Olano 2020): well-mixed bits from any input.
fn pcg(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

// The sky occluder pass (contact shadows): the depth along a sky direction
// (0–1 over the map's range) of the nearest fragment kept. Each fragment is
// kept with the probability of its opacity (stochastic transparency), with
// choices independent per splat, texel and direction: so several translucent
// layers block as much as their combined opacity does, nearest first,
// without sorting, and the noise averages out over the directions.
@fragment
fn fs_occluder(in: VsOut) -> @builtin(frag_depth) f32 {
    let r2 = dot(in.local, in.local);
    let z = in.depth * u.sky.y;
    let alpha = exp(-r2) * in.color.a;
    let texel = vec2<u32>(in.position.xy);
    let h = pcg(in.id ^ pcg(texel.x ^ pcg(texel.y ^ pcg(u32(u.sky.w)))));
    let chance = f32(h >> 8u) / 16777216.0;
    // Nearly invisible fragments (faint floaters) are left out.
    if r2 > 4.0 || alpha < 0.05 || alpha <= chance || z < 0.0 || z > 1.0 {
        discard;
    }
    return z;
}
