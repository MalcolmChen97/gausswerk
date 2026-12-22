//! What's drawn: colors, previews and tints, rings, relighting, plugins'
//! colors, layers, how far faint splats reach, and what resizing keeps.

use super::*;

/// Draws one big splat at the center of a 64 px target and returns the
/// center pixel, with the splat selected or not.
fn render_center_pixel(selected: bool) -> Option<[u8; 4]> {
    render_center_pixel_placed(selected, Mat4::IDENTITY, None)
}

fn render_center_pixel_placed(
    selected: bool,
    model: Mat4,
    selection_transform: Option<Mat4>,
) -> Option<[u8; 4]> {
    let layer = LayerParams {
        model,
        ..Default::default()
    };
    render_center_pixel_layer(selected, layer, selection_transform)
}

fn render_center_pixel_layer(
    selected: bool,
    layer: LayerParams,
    selection_transform: Option<Mat4>,
) -> Option<[u8; 4]> {
    let (device, queue) = device()?;
    let mut cloud = SplatCloud::with_capacity(1, 0);
    push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
    let renderer = SplatRenderer::new(&device, TEST_FORMAT);
    let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
    let mut state = SplatState::default();
    state.set(SplatState::SELECTED, selected);
    splats.write_state(&queue, &[state], &[0], &[0..1]);
    Some(render_center(
        &device,
        &queue,
        &renderer,
        &mut splats,
        layer,
        selection_transform,
    ))
}

const TEST_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Renders `splats` with an identity camera looking down -Z, and returns
/// the center pixel.
fn render_center(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &SplatRenderer,
    splats: &mut GpuSplats,
    layer: LayerParams,
    selection_transform: Option<Mat4>,
) -> [u8; 4] {
    let previews = Previews {
        transform: selection_transform,
        ..Default::default()
    };
    render_center_with(device, queue, renderer, splats, layer, previews)
}

/// What a frame previews, for [`render_center_with`].
#[derive(Default)]
struct Previews {
    /// Moves the selected splats.
    transform: Option<Mat4>,
    /// Bends the selected splats.
    lattice: Option<Lattice>,
    /// A selection stroke in progress: its shape and mode.
    stroke: Option<(SelectionRequest, SelectionMode)>,
    /// Relights the splats.
    relight: Option<Relight>,
    /// Draws rings at the splats' edges.
    rings: bool,
    /// A plugin's colors.
    colors: Option<ShaderColors>,
    /// The selection's color (the default if `None`).
    selection_color: Option<Vec3>,
    /// The SH degree drawn (0 unless set).
    sh_degree: u32,
    /// Paints `stroke`'s hits (which then aren't a selection to show).
    paint: Option<gw_core::paint::PaintPreview>,
}

/// Side of the image [`render_image`] draws, in pixels.
const TEST_SIZE: u32 = 64;

/// [`render_center`], with any of the [`Previews`].
fn render_center_with(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &SplatRenderer,
    splats: &mut GpuSplats,
    layer: LayerParams,
    previews: Previews,
) -> [u8; 4] {
    let pixels = render_image(device, queue, renderer, splats, layer, previews);
    let i = ((TEST_SIZE / 2 * TEST_SIZE + TEST_SIZE / 2) * 4) as usize;
    pixels[i..i + 4].try_into().unwrap()
}

/// Renders `splats` like [`render_center_with`], and returns the whole
/// `TEST_SIZE`² image (RGBA, row by row).
fn render_image(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &SplatRenderer,
    splats: &mut GpuSplats,
    layer: LayerParams,
    previews: Previews,
) -> Vec<u8> {
    let Previews {
        transform: selection_transform,
        lattice: selection_lattice,
        stroke,
        relight,
        rings,
        colors,
        selection_color,
        sh_degree,
        paint,
    } = previews;
    let format = TEST_FORMAT;
    let size = TEST_SIZE;
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let frame = FrameParams {
        view: Mat4::IDENTITY,
        proj: glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0),
        viewport_px: [size as f32; 2],
        max_sh_degree: sh_degree,
        mip_filter: false,
        selection_preview: stroke
            .as_ref()
            .filter(|_| paint.is_none())
            .map(|(_, mode)| *mode),
        selection: stroke.map(|(request, _)| request),
        tint_locked: true,
        layers: vec![layer],
        selection_transform,
        selection_lattice,
        selection_soft: None,
        pick: None,
        depth_range: None,
        paint_preview: paint,
        tint_selected: true,
        selection_color: selection_color.unwrap_or(crate::DEFAULT_SELECTION_COLOR),
        only_selected: false,
        rings,
        mesh_occlusion: false,
        exposure: 1.0,
        relight,
        split_plane: None,
        colors,
    };
    let mut encoder = device.create_command_encoder(&Default::default());
    renderer.prepare(device, queue, &mut encoder, splats, &frame);
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        renderer.paint(&mut pass, splats, None);
    }
    // Rows of a texture copy must be 256-byte aligned: 64 px * 4 bytes = 256.
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(size * size * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 4),
                rows_per_image: None,
            },
        },
        target.size(),
    );
    queue.submit([encoder.finish()]);
    readback.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    readback.get_mapped_range(..).unwrap().to_vec()
}

#[test]
fn rings_show_the_edges_of_faint_splats() {
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut cloud = SplatCloud::with_capacity(1, 0);
    push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
    // Opacity 0.25 %: below what a pixel can show anywhere.
    cloud.opacities[0] = -6.0;
    let renderer = SplatRenderer::new(&device, TEST_FORMAT);
    let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
    // The red channel of the middle row.
    let mut middle_row = |rings| {
        let previews = Previews {
            rings,
            ..Default::default()
        };
        let image = render_image(
            &device,
            &queue,
            &renderer,
            &mut splats,
            LayerParams::default(),
            previews,
        );
        let row = (TEST_SIZE / 2 * TEST_SIZE * 4) as usize;
        (0..TEST_SIZE as usize)
            .map(|x| image[row + 4 * x])
            .collect::<Vec<_>>()
    };
    let plain = middle_row(false);
    assert!(plain.iter().all(|&r| r == 0), "{plain:?}");
    let ringed = middle_row(true);
    let mid = TEST_SIZE as usize / 2;
    // σ = 1 at 10 units with a 1 rad field of view is about 5.9 px, so
    // the edge (|local| = 2, 2√2 σ) is about 16.6 px from the center.
    assert_eq!(ringed[mid], 0, "{ringed:?}");
    let (x, &peak) = ringed.iter().enumerate().max_by_key(|&(_, r)| *r).unwrap();
    assert!(peak > 40, "{ringed:?}");
    assert!(
        (13..=18).contains(&x.abs_diff(mid)),
        "ring at {x}: {ringed:?}"
    );
}

#[test]
fn model_matrix_and_selection_preview_move_splats() {
    let away = Mat4::from_translation(Vec3::new(50.0, 0.0, 0.0));
    let (Some(moved), Some(previewed_back), Some(unselected)) = (
        render_center_pixel_placed(false, away, None),
        // The preview transform only applies to selected splats.
        render_center_pixel_placed(true, away, Some(away.inverse())),
        render_center_pixel_placed(false, away, Some(away.inverse())),
    ) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    assert_eq!(
        moved[..3],
        [0, 0, 0],
        "model matrix should move the splat away"
    );
    assert!(
        previewed_back[0] > 100,
        "preview should bring the selected splat back"
    );
    assert_eq!(
        unselected[..3],
        [0, 0, 0],
        "preview must not move unselected splats"
    );
}

/// The center pixel of a flat gray splat facing the camera, relit.
fn render_relit(relight: Option<Relight>, layer: LayerParams) -> Option<[u8; 4]> {
    let (device, queue) = device()?;
    let mut cloud = SplatCloud::with_capacity(1, 0);
    push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
    // Thin along Z: it faces the camera.
    cloud.scales[0] = [0.0, 0.0, -5.0];
    let renderer = SplatRenderer::new(&device, TEST_FORMAT);
    let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
    splats.write_state(&queue, &[SplatState::default()], &[0], &[0..1]);
    let previews = Previews {
        relight,
        ..Default::default()
    };
    Some(render_center_with(
        &device,
        &queue,
        &renderer,
        &mut splats,
        layer,
        previews,
    ))
}

#[test]
fn relighting_scales_the_diffuse_color_by_the_new_light() {
    use crate::relight::{eval, overcast_sh};
    use crate::scene::{Lighting, Sun, ToneMapping};
    // Tone mapping None unless said otherwise: then relit colors are
    // just the light, sRGB-encoded.
    let lighting = |sun_toward: Option<Vec3>, intensity: f32, tone_mapping| Lighting {
        sun: sun_toward.map(|direction| Sun {
            direction,
            color: Vec3::ONE,
            intensity,
            shadows: false,
        }),
        tone_mapping,
        ..Default::default()
    };
    let sun = |direction: Vec3| lighting(Some(direction), std::f32::consts::PI, ToneMapping::None);
    let relight = |l: &Lighting| Some(Relight::new(l, overcast_sh()));
    let not_relit = LayerParams {
        relit: false,
        ..Default::default()
    };
    let front = sun(Vec3::Z);
    // About 1.2 in linear light: past white, but not far.
    let bright = lighting(Some(Vec3::Z), 6.5, ToneMapping::None);
    let bright_neutral = lighting(Some(Vec3::Z), 6.5, ToneMapping::Neutral);
    let (Some(plain), Some(overcast), Some(lit), Some(behind), Some(opted_out)) = (
        render_relit(None, LayerParams::default()),
        render_relit(
            relight(&lighting(None, 0.0, ToneMapping::None)),
            LayerParams::default(),
        ),
        render_relit(relight(&front), LayerParams::default()),
        render_relit(relight(&sun(-Vec3::Z)), LayerParams::default()),
        render_relit(relight(&front), not_relit),
    ) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let near = |a: [u8; 4], b: [u8; 4]| a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= 2);
    // The capture's own light gives the capture back.
    assert!(near(plain, overcast), "{plain:?} vs {overcast:?}");
    // The sun behind it lights its back, which isn't seen.
    assert!(near(plain, behind), "{plain:?} vs {behind:?}");
    assert!(near(plain, opted_out), "{plain:?} vs {opted_out:?}");
    // The sun in front adds its light to the sky's, in linear light.
    let decode = |c: f32| ((c + 0.055) / 1.055).powf(2.4);
    let encode = |c: f32| 1.055 * c.min(1.0).powf(1.0 / 2.4) - 0.055;
    let r = relight(&front).unwrap();
    let gain = (eval(&r.sky, Vec3::Z).x + 1.0) / eval(&r.captured, Vec3::Z).x;
    assert!(gain > 2.0, "{gain}");
    // The splat is 99 % opaque over black: 0.5 shows as 0.495.
    let expected = 0.99 * 255.0 * encode(decode(0.5) * gain);
    assert!(
        (f32::from(lit[0]) - expected).abs() < 3.0,
        "{lit:?}, expected {expected}"
    );
    // A layer captured in twice the light takes half of that.
    let captured_brighter = LayerParams {
        captured_light: 2.0,
        ..Default::default()
    };
    let halved = render_relit(relight(&front), captured_brighter).unwrap();
    let expected = 0.99 * 255.0 * encode(decode(0.5) * gain / 2.0);
    assert!(
        (f32::from(halved[0]) - expected).abs() < 3.0,
        "{halved:?}, expected {expected}"
    );
    // Tone mapped as meshes are: PBR Neutral takes 0.04 off mid tones...
    let neutral = render_relit(
        relight(&lighting(None, 0.0, ToneMapping::Neutral)),
        LayerParams::default(),
    )
    .unwrap();
    let expected = 0.99 * 255.0 * encode(decode(0.5) - 0.04);
    assert!(
        (f32::from(neutral[0]) - expected).abs() < 3.0,
        "{neutral:?}, expected {expected}"
    );
    // ... and rolls highlights off where None clips them.
    let clipped = render_relit(relight(&bright), LayerParams::default()).unwrap();
    let rolled = render_relit(relight(&bright_neutral), LayerParams::default()).unwrap();
    assert!(clipped[0] >= 250, "{clipped:?}");
    assert!(rolled[0] < clipped[0] - 5, "{rolled:?} vs {clipped:?}");
}

/// Relit splats baked (`bake_light`) and shown unrelit look as they
/// did relit, from the front, at an angle and from behind.
#[test]
fn baked_light_looks_as_relit() {
    use crate::relight::overcast_sh;
    use crate::scene::{Lighting, Sun, ToneMapping};
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let lighting = Lighting {
        sun: Some(Sun {
            direction: Vec3::new(0.3, 0.5, 1.0).normalize(),
            color: Vec3::new(1.0, 0.9, 0.8),
            intensity: 2.0,
            shadows: false,
        }),
        tone_mapping: ToneMapping::Neutral,
        ..Default::default()
    };
    let relight = Relight::new(&lighting, overcast_sh());
    let layer = LayerParams {
        captured_light: 1.4,
        ..Default::default()
    };
    let renderer = SplatRenderer::new(&device, TEST_FORMAT);
    let mut worst = 0u8;
    let mut report = Vec::new();
    for log_thickness in [-5.0f32, -1.0, 0.0] {
        for degrees in [0.0f32, 30.0, 60.0, 75.0, 105.0, 150.0, 180.0] {
            // A colored splat with some view-dependent color, thin along
            // its Z, turned about Y: at 0° it faces the camera.
            let mut cloud = SplatCloud::with_capacity(1, 45);
            push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
            cloud.scales[0] = [0.0, 0.0, log_thickness];
            let half = degrees.to_radians() / 2.0;
            cloud.rotations[0] = [half.cos(), 0.0, half.sin(), 0.0];
            cloud.sh_dc[0] = [0.4, -0.3, 0.1];
            for (k, r) in cloud.sh_rest.iter_mut().enumerate() {
                *r = 0.04 * (k as f32 * 1.7).sin();
            }
            let draw = |cloud: &SplatCloud, relight: Option<Relight>| {
                let mut splats = renderer.upload(&device, &queue, cloud).unwrap();
                splats.write_state(&queue, &[SplatState::default()], &[0], &[0..1]);
                let previews = Previews {
                    relight,
                    sh_degree: 3,
                    ..Default::default()
                };
                let layer = layer.clone();
                let pixel =
                    render_center_with(&device, &queue, &renderer, &mut splats, layer, previews);
                (pixel, splats)
            };
            let (relit, splats) = draw(&cloud, Some(relight));
            let frame = FrameParams {
                view: Mat4::IDENTITY,
                proj: Mat4::IDENTITY,
                viewport_px: [1.0; 2],
                max_sh_degree: 3,
                mip_filter: false,
                selection_preview: None,
                selection: None,
                tint_locked: false,
                layers: vec![layer.clone()],
                selection_transform: None,
                selection_lattice: None,
                selection_soft: None,
                pick: None,
                depth_range: None,
                paint_preview: None,
                tint_selected: false,
                selection_color: crate::DEFAULT_SELECTION_COLOR,
                only_selected: false,
                rings: false,
                mesh_occlusion: false,
                exposure: 1.0,
                relight: Some(relight),
                split_plane: None,
                colors: None,
            };
            let baked = renderer
                .start_light_bake(&device, &splats, &frame, &[0])
                .finish(&device, &queue);
            assert_eq!(baked[48], 1.0);
            cloud.sh_dc[0] = [baked[0], baked[1], baked[2]];
            for c in 0..3 {
                for k in 1..16 {
                    cloud.sh_rest[c * 15 + k - 1] = baked[3 * k + c];
                }
            }
            let (unrelit, _) = draw(&cloud, None);
            let diff = relit[..3]
                .iter()
                .zip(&unrelit[..3])
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            worst = worst.max(diff);
            report.push(format!(
                "thickness e^{log_thickness} at {degrees}°: relit {relit:?} baked {unrelit:?} (off by {diff})"
            ));
        }
    }
    eprintln!("{}", report.join("\n"));
    // Without sky occlusion the fit weighs both sides alike, and the
    // sun's edge between them costs a few percent.
    assert!(worst <= 10, "{}", report.join("\n"));
}

#[test]
fn layer_visibility_and_color() {
    let hidden = LayerParams {
        visible: false,
        ..Default::default()
    };
    let darker = LayerParams {
        color: Mat3::from_diagonal(Vec3::splat(0.5)),
        ..Default::default()
    };
    let (Some(plain), Some(hidden), Some(darker)) = (
        render_center_pixel_layer(false, LayerParams::default(), None),
        render_center_pixel_layer(false, hidden, None),
        render_center_pixel_layer(false, darker, None),
    ) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    assert_eq!(hidden[..3], [0, 0, 0]);
    let ratio = darker[0] as f32 / plain[0] as f32;
    assert!((ratio - 0.5).abs() < 0.03, "{plain:?} vs {darker:?}");
}

#[test]
fn plugin_colors_replace_the_drawn_color_and_keep_the_selection_tint() {
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let renderer = SplatRenderer::new(&device, TEST_FORMAT);
    let mut cloud = SplatCloud::with_capacity(1, 0);
    push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
    let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
    let mut draw = |selected: bool, colors: Option<ShaderColors>| {
        let mut state = SplatState::default();
        state.set(SplatState::SELECTED, selected);
        splats.write_state(&queue, &[state], &[0], &[0..1]);
        let previews = Previews {
            colors,
            ..Default::default()
        };
        let layer = LayerParams::default();
        render_center_with(&device, &queue, &renderer, &mut splats, layer, previews)
    };
    // param(0): the color, and how much of it.
    let source: std::sync::Arc<str> = "fn color(i: u32) -> vec4<f32> { return param(0u); }".into();
    let colors = |c: [f32; 4]| {
        Some(ShaderColors {
            source: source.clone(),
            params: vec![c],
        })
    };
    let plain = draw(false, None);
    let red = draw(false, colors([1.0, 0.0, 0.0, 1.0]));
    assert!(red[0] > 240 && red[1] < 10 && red[2] < 10, "{red:?}");
    let half = draw(false, colors([1.0, 0.0, 0.0, 0.5]));
    assert!(
        half[0] > plain[0] && half[1] < plain[1],
        "{half:?} vs {plain:?}"
    );
    let kept = draw(false, colors([1.0, 0.0, 0.0, 0.0]));
    assert!(
        kept[..3]
            .iter()
            .zip(&plain)
            .all(|(a, b)| a.abs_diff(*b) <= 1)
    );
    // Blue, but still tinted towards yellow when selected.
    let selected = draw(true, colors([0.0, 0.0, 1.0, 1.0]));
    assert!(
        selected[0] > 120 && selected[0] > selected[2],
        "{selected:?}"
    );
    assert!(renderer.take_filter_error().is_none());

    // One that doesn't compile draws the splats as they are, and says
    // why once, though it's shaded again.
    let broken = Some(ShaderColors {
        source: "fn color(i: u32) -> vec4<f32> { return nope; }".into(),
        params: vec![],
    });
    assert_eq!(draw(false, broken.clone()), plain);
    let error = renderer.take_filter_error().expect("an error");
    assert!(error.contains("nope"), "{error}");
    draw(true, broken);
    assert!(renderer.take_filter_error().is_none());
}

#[test]
fn a_blend_preview_mixes_toward_the_colors_around() {
    use gw_core::encoding::{logit, rgb_to_sh_dc};
    use gw_core::paint::{Paint, PaintPreview};
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // A wall of red splats meeting a wall of blue ones down the middle of
    // the view, a splat every 0.25.
    let n = 24;
    let mut cloud = SplatCloud::with_capacity(n * n, 0);
    for k in 0..n * n {
        let at = |v: usize| (v as f32 - (n - 1) as f32 / 2.0) * 0.25;
        let (x, y) = (at(k % n), at(k / n));
        cloud.positions.push([x, y, -10.0]);
        cloud.scales.push([0.15f32.ln(); 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(logit(0.99));
        let red = if x < 0.0 { 1.0 } else { 0.0 };
        cloud
            .sh_dc
            .push(rgb_to_sh_dc(Vec3::new(red, 0.0, 1.0 - red)));
    }
    let renderer = SplatRenderer::new(&device, TEST_FORMAT);
    let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
    let states = vec![SplatState::default(); n * n];
    splats.write_state(&queue, &states, &vec![0; n * n], &[0..n * n]);
    // A stroke down the seam, blending over 1 world unit (about 6 px),
    // with a capsule twice as wide to take in the splats around it.
    let middle = TEST_SIZE as f32 / 2.0;
    let pixel = 2.0 * 10.0 * 0.5f32.tan() / TEST_SIZE as f32;
    let radius_px = 1.0 / pixel;
    let previews = |blend: Option<f32>, step: Option<bool>| Previews {
        stroke: step.map(|begin| {
            (
                SelectionRequest {
                    shape: SelectionShape::Capsule {
                        a: [middle, 4.0],
                        b: [middle, TEST_SIZE as f32 - 4.0],
                        radius: 2.0 * radius_px,
                    },
                    whole_gaussian: false,
                    depth: DepthLimit::Off,
                    begin,
                    finish: false,
                    live: false,
                    layer: None,
                    falloff: Some(crate::Falloff {
                        hardness: 1.0,
                        span: 0.5,
                    }),
                },
                SelectionMode::Set,
            )
        }),
        paint: Some(PaintPreview {
            hardness: Some(1.0),
            falloff_span: 0.5,
            blend,
            ..PaintPreview::new(Paint {
                strength: 1.0,
                ..Default::default()
            })
        }),
        ..Default::default()
    };
    let at = |image: &[u8], column: f32| {
        let i = ((TEST_SIZE / 2 * TEST_SIZE + column as u32) * 4) as usize;
        [image[i], image[i + 1], image[i + 2]]
    };
    // Left of the seam, between splats the plugin's averages make about
    // 3 % and 30 % blue, and far left of the stroke.
    let (near, far) = (middle - 0.25 / pixel, middle - 2.5 / pixel);
    let mut draw = |blend, step| {
        let image = render_image(
            &device,
            &queue,
            &renderer,
            &mut splats,
            LayerParams::default(),
            previews(blend, step),
        );
        (at(&image, near), at(&image, far))
    };
    // The radius not known yet: drawn as they are.
    let (red, far_red) = draw(Some(0.0), Some(true));
    assert!(red[0] > 2 * red[2], "{red:?}");
    // Known: the splats near the seam take some of the blue across it, in
    // a frame with a step and in one without; those far off don't.
    for step in [Some(false), None] {
        let (mixed, far) = draw(Some(1.0), step);
        assert!(
            mixed[2] > red[2] + 10 && mixed[0] < red[0] - 10,
            "{mixed:?} vs {red:?}"
        );
        assert_eq!(far, far_red);
    }
}

#[test]
fn a_stamp_preview_copies_the_colors_at_its_offset() {
    use glam::Vec2;
    use gw_core::encoding::{logit, rgb_to_sh_dc};
    use gw_core::paint::{Paint, PaintPreview};
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // A wall of red splats left of x = 0 and blue ones right of it, a
    // splat every 0.25.
    let n = 24;
    let mut cloud = SplatCloud::with_capacity(n * n, 0);
    for k in 0..n * n {
        let at = |v: usize| (v as f32 - (n - 1) as f32 / 2.0) * 0.25;
        let (x, y) = (at(k % n), at(k / n));
        cloud.positions.push([x, y, -10.0]);
        cloud.scales.push([0.15f32.ln(); 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(logit(0.99));
        let red = if x < 0.0 { 1.0 } else { 0.0 };
        cloud
            .sh_dc
            .push(rgb_to_sh_dc(Vec3::new(red, 0.0, 1.0 - red)));
    }
    let renderer = SplatRenderer::new(&device, TEST_FORMAT);
    let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
    let states = vec![SplatState::default(); n * n];
    splats.write_state(&queue, &states, &vec![0; n * n], &[0..n * n]);
    // A stroke down x = -1.5 (red), half a world unit wide, copying from
    // 3 world units to the right (blue).
    let pixel = 2.0 * 10.0 * 0.5f32.tan() / TEST_SIZE as f32;
    let middle = TEST_SIZE as f32 / 2.0;
    let column = middle - 1.5 / pixel;
    let previews = |stamp: Option<Vec2>, step: Option<bool>| Previews {
        stroke: step.map(|begin| {
            (
                SelectionRequest {
                    shape: SelectionShape::Capsule {
                        a: [column, 4.0],
                        b: [column, TEST_SIZE as f32 - 4.0],
                        radius: 0.5 / pixel,
                    },
                    whole_gaussian: false,
                    depth: DepthLimit::Off,
                    begin,
                    finish: false,
                    live: false,
                    layer: None,
                    falloff: Some(crate::Falloff {
                        hardness: 1.0,
                        span: 1.0,
                    }),
                },
                SelectionMode::Set,
            )
        }),
        paint: Some(PaintPreview {
            hardness: Some(1.0),
            stamp,
            ..PaintPreview::new(Paint {
                strength: 1.0,
                ..Default::default()
            })
        }),
        ..Default::default()
    };
    let at = |image: &[u8], column: f32| {
        let i = ((TEST_SIZE / 2 * TEST_SIZE + column as u32) * 4) as usize;
        [image[i], image[i + 1], image[i + 2]]
    };
    let far = middle - 2.5 / pixel;
    let mut draw = |stamp, step| {
        let image = render_image(
            &device,
            &queue,
            &renderer,
            &mut splats,
            LayerParams::default(),
            previews(stamp, step),
        );
        (at(&image, column), at(&image, far))
    };
    let offset = Vec2::new(3.0 / pixel, 0.0);
    // Copying from the red side itself changes nothing.
    let (red, far_red) = draw(Some(Vec2::new(-0.5 / pixel, 0.0)), Some(true));
    assert!(red[0] > 200 && red[2] < 30, "{red:?}");
    // From the blue side: blue, in a frame with a step and in one without;
    // splats off the stroke stay red.
    for (step, begin) in [(Some(true), true), (None, false)] {
        let (stamped, far) = draw(Some(offset), step);
        assert!(stamped[2] > 200 && stamped[0] < 30, "{stamped:?} ({begin})");
        assert_eq!(far, far_red);
    }
    // From off the viewport: as they are.
    let (off, _) = draw(Some(Vec2::new(-200.0, 0.0)), Some(true));
    assert_eq!(off, red);
}

#[test]
fn draws_splats_and_tints_selected_ones() {
    let (Some(plain), Some(selected)) = (render_center_pixel(false), render_center_pixel(true))
    else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // An opaque gray splat covers the center.
    assert!(
        plain[0] > 100 && plain[0] == plain[1] && plain[1] == plain[2],
        "{plain:?}"
    );
    // Selected splats are tinted towards yellow: more red than blue.
    assert!(selected[0] > selected[2] + 50, "{selected:?}");
}

#[test]
fn selected_splats_take_the_selection_color() {
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let renderer = SplatRenderer::new(&device, TEST_FORMAT);
    let mut cloud = SplatCloud::with_capacity(1, 0);
    push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
    let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
    let mut selected = SplatState::default();
    selected.set(SplatState::SELECTED, true);
    splats.write_state(&queue, &[selected], &[0], &[0..1]);
    let mut draw = |color: Vec3, colors: Option<ShaderColors>| {
        let previews = Previews {
            colors,
            selection_color: Some(color),
            ..Default::default()
        };
        let layer = LayerParams::default();
        render_center_with(&device, &queue, &renderer, &mut splats, layer, previews)
    };
    // The gray splat, drawn as it is and by a plugin's colors of the same
    // gray: tinted alike. Nothing else changes between the draws, so the
    // color alone has to shade the splats again.
    let gray = ShaderColors {
        source: "fn color(i: u32) -> vec4<f32> { return vec4<f32>(0.5, 0.5, 0.5, 1.0); }".into(),
        params: vec![],
    };
    for colors in [None, Some(gray)] {
        let green = draw(Vec3::Y, colors.clone());
        let blue = draw(Vec3::Z, colors);
        assert!(green[1] > green[0].max(green[2]) + 100, "{green:?}");
        assert!(blue[2] > blue[0].max(blue[1]) + 100, "{blue:?}");
    }
    assert!(renderer.take_filter_error().is_none());
}

#[test]
fn subtract_and_intersect_strokes_show_what_they_would_drop() {
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut cloud = SplatCloud::with_capacity(1, 0);
    push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
    let renderer = SplatRenderer::new(&device, TEST_FORMAT);
    let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
    let mut selected = SplatState::default();
    selected.set(SplatState::SELECTED, true);
    splats.write_state(&queue, &[selected], &[0], &[0..1]);
    // A box in the corner of the 64 px view: it misses the splat, or
    // one over the middle that hits it.
    let stroke = |hit: bool, mode: SelectionMode| {
        let (min, max) = if hit {
            ([24.0, 24.0], [40.0, 40.0])
        } else {
            ([0.0, 0.0], [4.0, 4.0])
        };
        let request = SelectionRequest {
            shape: gw_core::SelectionShape::Rect { min, max },
            whole_gaussian: false,
            depth: DepthLimit::Off,
            begin: true,
            finish: false,
            live: false,
            layer: None,
            falloff: None,
        };
        Some((request, mode))
    };
    let mut render = |stroke| {
        let layer = LayerParams::default();
        render_center_with(
            &device,
            &queue,
            &renderer,
            &mut splats,
            layer,
            Previews {
                stroke,
                ..Default::default()
            },
        )
    };
    let tinted = render(None);
    let kept = render(stroke(true, SelectionMode::Intersect));
    let dropped = render(stroke(false, SelectionMode::Intersect));
    let subtracted = render(stroke(true, SelectionMode::Subtract));
    let replaced = render(stroke(false, SelectionMode::Set));
    // Kept by the intersection: the full selection tint.
    assert_eq!(kept, tinted);
    // Dropped: still warm, but much less than the selection.
    let warmth = |p: [u8; 4]| i32::from(p[0]) - i32::from(p[2]);
    for p in [dropped, subtracted] {
        assert!(
            warmth(p) > 10 && warmth(p) < warmth(tinted) - 30,
            "{p:?} vs {tinted:?}"
        );
    }
    // Set mode doesn't show what it replaces: plain gray.
    assert_eq!(warmth(replaced), 0, "{replaced:?}");
}

#[test]
fn draws_locked_splats_gray_and_darker() {
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut cloud = SplatCloud::with_capacity(1, 0);
    push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
    // Orange.
    cloud.sh_dc[0] = [1.0, 0.0, -1.0];
    let renderer = SplatRenderer::new(&device, TEST_FORMAT);
    let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
    let plain = {
        let layer = LayerParams::default();
        render_center(&device, &queue, &renderer, &mut splats, layer, None)
    };
    let mut locked = SplatState::default();
    locked.set(SplatState::LOCKED, true);
    splats.write_state(&queue, &[locked], &[0], &[0..1]);
    let layer = LayerParams::default();
    let pixel = render_center(&device, &queue, &renderer, &mut splats, layer, None);
    assert!(plain[0] > plain[2] + 50, "{plain:?}");
    assert!(pixel[0] == pixel[1] && pixel[1] == pixel[2], "{pixel:?}");
    assert!(
        pixel[1] > 40 && pixel[1] + 30 < plain[1],
        "{pixel:?} vs {plain:?}"
    );
}

#[test]
fn lattice_preview_bends_only_selected_splats() {
    use gw_core::lattice::Interpolation;
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // The layer moves the splat out of view; a lattice around it, shifted
    // back, brings it into view again, but only if it's selected.
    let away = Vec3::new(50.0, 0.0, 0.0);
    let layer = LayerParams {
        model: Mat4::from_translation(away),
        ..Default::default()
    };
    let mut cloud = SplatCloud::with_capacity(1, 0);
    push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
    let renderer = SplatRenderer::new(&device, TEST_FORMAT);
    let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
    for interpolation in Interpolation::ALL {
        let center = away + Vec3::new(0.0, 0.0, -10.0);
        // A turned lattice: its bounds are in its own frame.
        let turn = glam::Quat::from_euler(glam::EulerRot::XYZ, 0.4, 0.9, -0.3);
        let c = turn.inverse() * center;
        let mut lattice = Lattice::around(c, c, turn, [3, 2, 4], interpolation);
        for p in &mut lattice.points {
            *p -= away;
        }
        for selected in [true, false] {
            let mut state = SplatState::default();
            state.set(SplatState::SELECTED, selected);
            splats.write_state(&queue, &[state], &[0], &[0..1]);
            let pixel = render_center_with(
                &device,
                &queue,
                &renderer,
                &mut splats,
                layer.clone(),
                Previews {
                    lattice: Some(lattice.clone()),
                    ..Default::default()
                },
            );
            if selected {
                assert!(pixel[0] > 100, "{interpolation:?}: {pixel:?}");
            } else {
                assert_eq!(pixel[..3], [0, 0, 0], "{interpolation:?}");
            }
        }
    }
}

/// A faint splat's triangle, fitted to its opacity, still covers every
/// pixel the splat shows in: the image is the Gaussian, out to where it
/// falls under 1/255.
#[test]
fn faint_splats_cover_all_they_show() {
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let (opacity, scale, depth) = (0.05f32, 2.0f32, 10.0f32);
    let mut cloud = SplatCloud::with_capacity(1, 0);
    cloud.positions.push([0.0, 0.0, -depth]);
    cloud.scales.push([scale.ln(); 3]);
    cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
    cloud.opacities.push((opacity / (1.0 - opacity)).ln());
    // White: 0.5 + SH_C0 * dc = 1.
    cloud.sh_dc.push([0.5 / SH_C0; 3]);
    let renderer = SplatRenderer::new(&device, TEST_FORMAT);
    let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
    let layer = LayerParams::default();
    let pixels = render_image(
        &device,
        &queue,
        &renderer,
        &mut splats,
        layer,
        Previews::default(),
    );

    // `render_image`'s camera: a 1 rad field of view over TEST_SIZE px.
    let half = TEST_SIZE as f32 / 2.0;
    let px_per_unit = half / 0.5f32.tan() / depth;
    // The splat's variance in px², with the 0.3 px² low-pass dilation.
    let variance = (scale * px_per_unit).powi(2) + 0.3;
    let mut drawn = 0;
    for y in 0..TEST_SIZE {
        for x in 0..TEST_SIZE {
            let dx = x as f32 + 0.5 - half;
            let dy = y as f32 + 0.5 - half;
            let alpha = opacity * (-(dx * dx + dy * dy) / (2.0 * variance)).exp();
            let red = pixels[((y * TEST_SIZE + x) * 4) as usize];
            // Clear of the cut-off, where rounding could go either way.
            if alpha > 1.5 / 255.0 {
                assert!(red > 0, "({x}, {y}) not drawn, alpha {alpha}");
                drawn += 1;
            } else if alpha < 0.5 / 255.0 {
                assert_eq!(red, 0, "({x}, {y}) drawn, alpha {alpha}");
            }
            assert!(
                (f32::from(red) - alpha * 255.0).abs() < 3.0,
                "({x}, {y}): {red}, not {}",
                alpha * 255.0
            );
        }
    }
    // Most of the image: the splat reaches about 26 px from the center.
    assert!(drawn > 1500, "only {drawn} pixels drawn");
}

#[test]
fn resize_keeps_uploaded_splats() {
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let renderer = SplatRenderer::new(&device, TEST_FORMAT);
    let draw = |splats: &mut GpuSplats, shift_x: f32| {
        let layer = LayerParams {
            model: Mat4::from_translation(Vec3::new(shift_x, 0.0, 0.0)),
            ..Default::default()
        };
        render_center(&device, &queue, &renderer, splats, layer, None)[0]
    };
    // One splat off to the side.
    let mut cloud = SplatCloud::with_capacity(1, 0);
    push_gray_splat(&mut cloud, [5.0, 0.0, -10.0]);
    let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
    splats.write_state(&queue, &[SplatState::default()], &[0], &[0..1]);
    assert_eq!(draw(&mut splats, 0.0), 0);

    // Append one in the middle: the buffers grow.
    push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
    let state = [SplatState::default(); 2];
    assert!(
        !renderer
            .resize(&device, &queue, &mut splats, &cloud)
            .unwrap()
    );
    splats.write_splats(&queue, &cloud, &[1..2]);
    splats.write_state(&queue, &state, &[0, 0], &[1..2]);
    assert_eq!(splats.len(), 2);
    assert!(draw(&mut splats, 0.0) > 50);
    // The first splat was copied over (shifted into the middle here).
    assert!(draw(&mut splats, -5.0) > 50);

    // Undoing the append only lowers the count.
    let capacity = splats.capacity();
    cloud.truncate(1);
    assert!(
        !renderer
            .resize(&device, &queue, &mut splats, &cloud)
            .unwrap()
    );
    assert_eq!((splats.len(), splats.capacity()), (1, capacity));
    assert_eq!(draw(&mut splats, 0.0), 0);
    push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
    assert!(
        !renderer
            .resize(&device, &queue, &mut splats, &cloud)
            .unwrap()
    );
    splats.write_splats(&queue, &cloud, &[1..2]);
    splats.write_state(&queue, &state, &[0, 0], &[1..2]);
    assert!(draw(&mut splats, 0.0) > 50);

    // A different SH layout needs a full upload.
    cloud.set_sh_rest_count(9);
    assert!(
        renderer
            .resize(&device, &queue, &mut splats, &cloud)
            .unwrap()
    );
    assert_eq!((splats.len(), splats.sh_degree()), (2, 1));
}
