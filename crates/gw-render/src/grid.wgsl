// The ground grid, drawn into a layer of its own (`ViewportTarget::paint_layer`)
// that the splats in front of the ground then cover. Each pixel's view ray meets the ground
// plane (through the origin, across the up axis); lines are anti-aliased by
// their size on screen, and the spacing steps by
// powers of ten with the pixel's footprint, so the grid stays evenly dense
// at any scene scale and distance. It fades out around the point the camera
// looks at, so it has no hard edge and doesn't crowd the distance.

struct Grid {
    // Clip to world space of the camera.
    inv_view_proj: mat4x4<f32>,
    // Third row of the view matrix: -dot(view_z, (p, 1)) is p's view depth.
    view_z: vec4<f32>,
    // The plane's axes (xyz): u and v along the ground, n up.
    u: vec4<f32>,
    v: vec4<f32>,
    n: vec4<f32>,
    // sRGB colors, alpha = opacity: the axis lines along u and v, the grid.
    u_color: vec4<f32>,
    v_color: vec4<f32>,
    line_color: vec4<f32>,
    // x: 1 to hide the grid behind meshes (`mesh_depth`); y: 1 if the target
    // is sRGB (expects linear output).
    flags: vec4<f32>,
    // xyz: where the grid is strongest (on or off the plane); w: how far from
    // it the grid is gone, or 0 for no fade.
    fade: vec4<f32>,
};

@group(0) @binding(0) var<uniform> grid: Grid;
// View depth of the meshes drawn under the splats, per viewport pixel, and
// the depth the grid must be beyond (as for the splats, see `splat.wgsl`).
@group(1) @binding(0) var mesh_depth: texture_2d<f32>;
@group(1) @binding(1) var near_depth: texture_2d<f32>;

// The finest lines shown are at least this many pixels apart.
const MIN_SPACING_PX: f32 = 12.0;

struct Fullscreen {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> Fullscreen {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    var out: Fullscreen;
    // At depth 1: what the grid draws over opens the layer's depth there.
    out.position = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 1.0, 1.0);
    out.uv = uv;
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// Coverage of 1-pixel lines every `spacing` along both axes. `footprint` is
// the size of a pixel on the plane, along each axis.
fn lines(coords: vec2<f32>, spacing: f32, footprint: vec2<f32>) -> f32 {
    let cell = coords / spacing;
    // Distance to the nearest line, in pixels.
    let px = abs(fract(cell - 0.5) - 0.5) * spacing / footprint;
    let cover = clamp(1.0 - px, vec2<f32>(0.0), vec2<f32>(1.0));
    return max(cover.x, cover.y);
}

@fragment
fn fs_main(in: Fullscreen) -> @location(0) vec4<f32> {
    let ndc = vec2<f32>(in.uv.x * 2.0 - 1.0, 1.0 - in.uv.y * 2.0);
    let near = grid.inv_view_proj * vec4<f32>(ndc, 0.0, 1.0);
    let far = grid.inv_view_proj * vec4<f32>(ndc, 1.0, 1.0);
    let p0 = near.xyz / near.w;
    let ray = far.xyz / far.w - p0;
    let n = grid.n.xyz;
    let along = dot(n, ray);
    // Rays parallel to the plane give inf/NaN here; `valid` drops them, and
    // everything up to the derivatives stays in uniform control flow.
    let t = -dot(n, p0) / along;
    let hit = p0 + ray * t;
    let coords = vec2<f32>(dot(hit, grid.u.xyz), dot(hit, grid.v.xyz));
    let dx = dpdx(coords);
    let dy = dpdy(coords);
    let footprint = max(
        vec2<f32>(length(vec2<f32>(dx.x, dy.x)), length(vec2<f32>(dx.y, dy.y))),
        vec2<f32>(1e-30),
    );

    // Three decades of lines: the finest fades out as the camera moves away,
    // and the next one takes over its strength. Coarser lines are among the
    // finer ones, so taking the strongest hides the step to the next decade.
    let lod = log2(max(footprint.x, footprint.y) * MIN_SPACING_PX) / log2(10.0);
    let level = floor(lod);
    let fade = lod - level;
    let fine = pow(10.0, level);
    var grid_alpha = lines(coords, fine, footprint) * 0.3 * (1.0 - fade);
    grid_alpha = max(grid_alpha, lines(coords, fine * 10.0, footprint) * mix(0.65, 0.3, fade));
    grid_alpha = max(grid_alpha, lines(coords, fine * 100.0, footprint) * 0.65);

    // The two horizontal axes, about 2 pixels wide.
    let axis = clamp(1.5 - abs(coords.yx) / footprint.yx, vec2<f32>(0.0), vec2<f32>(1.0));

    var color = grid.line_color.rgb;
    var alpha = grid_alpha * grid.line_color.a;
    color = mix(color, grid.u_color.rgb, axis.x);
    alpha = max(alpha, axis.x * grid.u_color.a);
    color = mix(color, grid.v_color.rgb, axis.y);
    alpha = max(alpha, axis.y * grid.v_color.a);

    // Fade towards the horizon, where lines crowd together.
    let facing = abs(along) / max(length(ray), 1e-30);
    alpha *= smoothstep(0.0, 0.15, facing);
    // And away from the point looked at, measured along the plane.
    if grid.fade.w > 0.0 {
        let offset = hit - grid.fade.xyz;
        let dist = length(offset - n * dot(offset, n)) / grid.fade.w;
        alpha *= 1.0 - smoothstep(0.25, 1.0, dist);
    }
    let valid = t >= 0.0 && t <= 1.0 && abs(along) > 1e-12;
    if !valid {
        alpha = 0.0;
    }
    if grid.flags.x != 0.0 {
        let size = textureDimensions(mesh_depth);
        let texel = min(vec2<u32>(in.uv * vec2<f32>(size)), size - 1u);
        let depth = -(dot(grid.view_z.xyz, hit) + grid.view_z.w);
        let near_size = textureDimensions(near_depth);
        let near_texel = min(vec2<u32>(in.uv * vec2<f32>(near_size)), near_size - 1u);
        if depth > textureLoad(mesh_depth, texel, 0).r
            || depth <= textureLoad(near_depth, near_texel, 0).r {
            alpha = 0.0;
        }
    }
    if alpha <= 0.0 {
        discard;
    }
    if grid.flags.y != 0.0 {
        color = srgb_to_linear(color);
    }
    return vec4<f32>(color * alpha, alpha);
}
