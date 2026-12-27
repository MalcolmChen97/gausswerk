use glam::Mat4;
use gw_core::SplatCloud;
use gw_gpu::testing::device;

use super::*;
use crate::{FrameParams, LayerParams, SplatRenderer};

const SIZE: u32 = 64;
const SURFACE: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// The faint layers: how many, their opacity and color.
const LAYERS: usize = 25;
const OPACITY: f32 = 0.02;
const TOP: [f32; 3] = [0.6, 0.65, 0.7];
const BASE: [f32; 3] = [0.5; 3];

/// An opaque gray splat with many faint ones in front of it, all facing
/// the camera at the image's center.
fn layered() -> SplatCloud {
    let mut cloud = SplatCloud::with_capacity(LAYERS + 1, 0);
    let mut push = |z: f32, opacity: f32, color: [f32; 3]| {
        cloud.positions.push([0.0, 0.0, z]);
        cloud.scales.push([2.0f32.ln(); 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push((opacity / (1.0 - opacity)).ln());
        cloud
            .sh_dc
            .push(color.map(|c| (c - 0.5) / gw_core::encoding::SH_C0));
    };
    push(-12.0, 0.9999, BASE);
    for i in 0..LAYERS {
        push(-10.0 - i as f32 * 0.001, OPACITY, TOP);
    }
    cloud
}

/// The center pixel of [`layered`] blended in floats (0–255): the base
/// (its opacity capped at 0.99, as the shader does), then the layers.
fn blended_in_floats() -> [f32; 3] {
    let mut c = BASE.map(|b| b * 0.99);
    for _ in 0..LAYERS {
        c = std::array::from_fn(|k| TOP[k] * OPACITY + c[k] * (1.0 - OPACITY));
    }
    c.map(|v| v * 255.0)
}

/// How [`render`] draws the splats onto its 8-bit surface.
#[derive(Clone, Copy, PartialEq)]
enum Draw {
    /// Into the surface itself.
    Direct,
    /// Into a [`ViewportTarget`] that is then drawn onto it, in one pass.
    Target,
    /// As [`Draw::Target`], but chunked as the viewport draws them.
    Chunked,
}

/// The center pixel of [`layered`] on an 8-bit surface, drawn into it
/// directly or through a [`ViewportTarget`].
fn center(device: &wgpu::Device, queue: &wgpu::Queue, via_target: bool) -> [u8; 4] {
    let draw = if via_target {
        Draw::Target
    } else {
        Draw::Direct
    };
    render(device, queue, &layered(), draw)[(SIZE / 2 * SIZE + SIZE / 2) as usize]
}

/// `cloud` seen down -z from the origin on an 8-bit surface, drawn as
/// `draw` says: its pixels, row by row.
fn render(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    cloud: &SplatCloud,
    draw: Draw,
) -> Vec<[u8; 4]> {
    let via_target = draw != Draw::Direct;
    let format = if via_target {
        ViewportTarget::FORMAT
    } else {
        SURFACE
    };
    let renderer = SplatRenderer::new(device, format);
    let mut splats = renderer.upload(device, queue, cloud).unwrap();
    let surface = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: SURFACE,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let surface_view = surface.create_view(&Default::default());
    let frame = FrameParams {
        view: Mat4::IDENTITY,
        proj: glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0),
        viewport_px: [SIZE as f32; 2],
        max_sh_degree: 0,
        mip_filter: false,
        selection: None,
        selection_preview: None,
        tint_locked: false,
        layers: vec![LayerParams::default()],
        selection_transform: None,
        selection_lattice: None,
        selection_soft: None,
        pick: None,
        depth_range: None,
        recolor: None,
        tint_selected: false,
        selection_color: crate::DEFAULT_SELECTION_COLOR,
        only_selected: false,
        rings: false,
        mesh_occlusion: false,
        exposure: 1.0,
        relight: None,
        split_plane: None,
        colors: None,
    };
    let mut target = ViewportTarget::new(device, SURFACE);
    let mut encoder = device.create_command_encoder(&Default::default());
    renderer.prepare(device, queue, &mut encoder, &mut splats, &frame);
    target.start(device, [SIZE; 2]);
    match draw {
        Draw::Direct => {}
        Draw::Target => renderer.paint(&mut target.pass(&mut encoder), &splats, None),
        Draw::Chunked => renderer.paint_chunked(&mut encoder, &mut target, &splats, None, None),
    }
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &surface_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    // Splats are blended under what's there: over
                    // transparent black, as over black.
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        if via_target {
            target.paint(&mut pass);
        } else {
            renderer.paint(&mut pass, &splats, None);
        }
    }
    // 64 px × 4 bytes: rows are already 256-byte aligned.
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(SIZE * SIZE * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        surface.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIZE * 4),
                rows_per_image: None,
            },
        },
        surface.size(),
    );
    queue.submit([encoder.finish()]);
    readback.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes = readback.get_mapped_range(..).unwrap().to_vec();
    bytemuck::cast_slice(&bytes).to_vec()
}

/// The chunked draw leaves out only what pixels already opaque hide:
/// a pile of splats of all opacities, in front of each other, comes out
/// as drawn in one pass.
#[test]
fn chunked_draw_matches_one_pass() {
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut seed = 1u32;
    let mut random = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1u32 << 24) as f32
    };
    let n = 4000;
    let mut cloud = SplatCloud::with_capacity(n, 0);
    for _ in 0..n {
        let z = -6.0 - 6.0 * random();
        cloud
            .positions
            .push([6.0 * random() - 3.0, 6.0 * random() - 3.0, z]);
        cloud.scales.push([(0.1 + 0.4 * random()).ln(); 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        let opacity = 0.02 + 0.97 * random();
        cloud.opacities.push((opacity / (1.0 - opacity)).ln());
        let color = [random(), random(), random()];
        cloud
            .sh_dc
            .push(color.map(|c| (c - 0.5) / gw_core::encoding::SH_C0));
    }
    let whole = render(&device, &queue, &cloud, Draw::Target);
    let chunked = render(&device, &queue, &cloud, Draw::Chunked);
    // Most pixels are opaque, so the chunks after the first leave them out.
    let opaque = whole.iter().filter(|p| p[3] == 255).count();
    assert!(
        opaque > whole.len() / 2,
        "{opaque} of {} opaque",
        whole.len()
    );
    for (i, (a, b)) in whole.iter().zip(&chunked).enumerate() {
        let off = (0..4).map(|k| a[k].abs_diff(b[k])).max().unwrap();
        assert!(off <= 1, "pixel {i}: {a:?} in one pass, {b:?} chunked");
    }
}

#[test]
fn faint_layers_add_up_as_in_floats() {
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let expected = blended_in_floats();
    let error = |pixel: [u8; 4]| {
        (0..3)
            .map(|k| (f32::from(pixel[k]) - expected[k]).abs())
            .fold(0.0, f32::max)
    };
    // Each layer changes the pixel by under half a step of 8 bits, so
    // blended straight into them, the layers barely show. By how much
    // depends on how the GPU rounds 8-bit blends (AMD's RADV: 9 steps
    // short in red, of the 11 the layers add), so this asks for half.
    let direct = center(&device, &queue, false);
    assert!(error(direct) > 5.0, "{direct:?} vs {expected:?}");
    // 16-bit floats aren't exact either: WARP's blends lose a little
    // each, so these come out up to 2 steps low there.
    let via_target = center(&device, &queue, true);
    assert!(error(via_target) < 3.0, "{via_target:?} vs {expected:?}");
}

/// A target of another size frees the one before it at once, rather than
/// when its last handle goes: the browser holds on to handles for a while.
#[test]
fn a_resized_target_frees_the_old_one() {
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // Whether a pass drawing into `view` can be submitted.
    let usable = |view: &wgpu::TextureView| {
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: Default::default(),
            })],
            ..Default::default()
        });
        queue.submit([encoder.finish()]);
        pollster::block_on(scope.pop()).is_none()
    };
    let view = |target: &ViewportTarget| target.target.as_ref().unwrap().view.clone();

    let mut target = ViewportTarget::new(&device, SURFACE);
    target.start(&device, [SIZE; 2]);
    let first = view(&target);
    target.start(&device, [SIZE; 2]);
    assert!(usable(&first), "the same size keeps it");
    target.start(&device, [SIZE * 2; 2]);
    assert!(!usable(&first), "another size frees it");
    assert!(usable(&view(&target)));
}
