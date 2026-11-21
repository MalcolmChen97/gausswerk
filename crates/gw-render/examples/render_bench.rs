//! Times the splat renderer's GPU work per frame on a real scene, with GPU
//! timestamps: shading, listing and sorting the splats (`prepare`) and the draw (`paint`).
//!
//! `cargo run --release -p gw-render --example render_bench -- scene.gwproj [width height]`
//!
//! Uses the project's saved camera and layer visibility. Runs each case twice:
//! with every splat on the GPU (as the app does: hidden layers included) and
//! with only the shown splats uploaded. `RELIGHT=1` relights the splats.

use glam::Vec3;
use gw_core::{Document, SplatState};
use gw_render::{FrameParams, GpuSplats, LayerParams, OrbitCamera, SplatRenderer, UpAxis, wgpu};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const FRAMES: u32 = 40;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args
        .first()
        .expect("usage: render_bench <scene.gwproj> [width height]");
    let width: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(2560);
    let height: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1440);

    let data = std::fs::read(path).expect("read file");
    let project = match gw_io::read_file(path, &data, &|_| None).expect("parse") {
        gw_io::Content::Project(p) => p,
        _ => panic!("expected a .gwproj"),
    };
    drop(data);
    let doc = project.document;
    let settings = &project.settings;
    let camera = camera_from(settings);
    let max_sh_degree = settings["view"]["max_sh_degree"].as_u64().unwrap_or(3) as u32;
    let mip_filter = settings["view"]["mip_filter"].as_bool().unwrap_or(false);
    let layers: Vec<LayerParams> = doc.layers().iter().map(LayerParams::from_layer).collect();

    let (device, queue) = device();
    let renderer = SplatRenderer::new(&device, FORMAT);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("bench target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let timer = Timer::new(&device, &queue);

    let shown: Vec<u32> = (0..doc.splats().len() as u32)
        .filter(|&i| {
            let s = doc.states()[i as usize];
            !s.has(SplatState::HIDDEN | SplatState::DELETED)
                && doc.layers()[doc.layer_of()[i as usize] as usize].is_shown()
        })
        .collect();
    println!(
        "{path}: {} splats, {} shown, SH rest {}, {width}×{height}, SH ≤ {max_sh_degree}, mip {mip_filter}",
        doc.splats().len(),
        shown.len(),
        doc.splats().sh_rest_count
    );

    for compact in [false, true] {
        let mut gpu = upload(
            &renderer,
            &device,
            &queue,
            &doc,
            compact.then_some(&shown[..]),
        );
        println!(
            "\n{} ({} splats on the GPU, SH degree {})",
            if compact {
                "shown splats only"
            } else {
                "all splats (as the app)"
            },
            gpu.len(),
            gpu.sh_degree()
        );
        let mut up = camera.clone();
        up.look(0.0, -1.4);
        let mut down = camera.clone();
        down.look(0.0, 1.4);
        let mut close = camera.clone();
        close.distance *= 0.1;
        // RELIGHT=1: relight with the default sky and a sun, with sun shadows
        // and sky occlusion (made and timed first) over the shown splats.
        let relight = std::env::var_os("RELIGHT").map(|_| {
            let lighting = gw_render::Lighting {
                sun: Some(gw_render::Sun {
                    direction: Vec3::new(0.3, 0.5, 0.8).normalize(),
                    color: Vec3::ONE,
                    intensity: 3.0,
                    shadows: true,
                }),
                ..Default::default()
            };
            let sky = gw_render::relight::irradiance_sh(&gw_render::scene::default_sky());
            let sample: Vec<[f32; 3]> = shown
                .iter()
                .step_by(100)
                .map(|&i| {
                    let i = i as usize;
                    let m = doc.layers()[doc.layer_of()[i] as usize].transform.matrix();
                    m.transform_point3(doc.splats().positions[i].into()).into()
                })
                .collect();
            let relight = gw_render::Relight {
                region: gw_core::bounds::robust_bounds(&sample),
                sun_shadows: true,
                sky_occlusion: true,
                ..gw_render::Relight::new(&lighting, &sky, 1.0)
            };
            (lighting, relight)
        });
        if let Some((lighting, relight)) = &relight {
            time_relight_maps(
                &device, &queue, &renderer, &mut gpu, &layers, lighting, relight,
            );
        }
        let relight = relight.map(|(_, r)| r);
        for (label, start) in [
            ("saved view", &camera),
            ("close up (a tenth of the distance)", &close),
            ("look 80° one way", &up),
            ("look 80° the other way", &down),
        ] {
            let frame = |cam: &OrbitCamera| FrameParams {
                view: cam.view_matrix(),
                proj: cam.projection_matrix(width as f32 / height as f32),
                viewport_px: [width as f32, height as f32],
                max_sh_degree,
                mip_filter,
                selection: None,
                selection_preview: None,
                paint_preview: None,
                tint_selected: true,
                only_selected: false,
                rings: false,
                tint_locked: true,
                layers: layers.clone(),
                selection_transform: None,
                selection_lattice: None,
                selection_soft: None,
                pick: None,
                depth_range: None,
                mesh_occlusion: false,
                exposure: 1.0,
                relight,
                split_plane: None,
                colors: None,
            };
            let mut cam = start.clone();
            // Warm up (pipelines, first sort). Orbiting turns the view a little
            // each frame, so every frame shades and sorts; still frames repeat
            // the last one, which only draws.
            for _ in 0..3 {
                cam.orbit(0.01, 0.0);
                timer.frame(&device, &queue, &renderer, &mut gpu, &frame(&cam), &view);
            }
            let mut orbit = Stats::default();
            for _ in 0..FRAMES {
                cam.orbit(0.01, 0.0);
                orbit.add(timer.frame(&device, &queue, &renderer, &mut gpu, &frame(&cam), &view));
            }
            let mut still = Stats::default();
            for _ in 0..FRAMES {
                still.add(timer.frame(&device, &queue, &renderer, &mut gpu, &frame(&cam), &view));
            }
            println!("  {label}:");
            println!(
                "    orbiting: prep+sort {:6.2} ms  draw {:6.2} ms  total {:6.2} ms",
                orbit.mean(0),
                orbit.mean(1),
                orbit.mean(0) + orbit.mean(1)
            );
            println!(
                "    still:    prep+sort {:6.2} ms  draw {:6.2} ms  total {:6.2} ms",
                still.mean(0),
                still.mean(1),
                still.mean(0) + still.mean(1)
            );
        }
    }
}

fn camera_from(settings: &serde_json::Value) -> OrbitCamera {
    let c = &settings["camera"];
    let f = |v: &serde_json::Value| v.as_f64().unwrap_or(0.0) as f32;
    OrbitCamera {
        target: Vec3::new(f(&c["target"][0]), f(&c["target"][1]), f(&c["target"][2])),
        yaw: f(&c["yaw"]),
        pitch: f(&c["pitch"]),
        distance: f(&c["distance"]).max(0.01),
        fov_y: f(&c["fov_degrees"]).max(1.0).to_radians(),
        up: UpAxis::ALL
            .get(c["up_axis"].as_u64().unwrap_or(0) as usize)
            .copied()
            .unwrap_or_default(),
        ..Default::default()
    }
}

fn upload(
    renderer: &SplatRenderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    doc: &Document,
    only: Option<&[u32]>,
) -> GpuSplats {
    let (cloud, state, layer_of) = match only {
        None => (
            doc.splats().clone(),
            doc.states().to_vec(),
            doc.layer_of().to_vec(),
        ),
        Some(indices) => (
            doc.splats().subset(indices),
            indices.iter().map(|&i| doc.states()[i as usize]).collect(),
            indices
                .iter()
                .map(|&i| doc.layer_of()[i as usize])
                .collect(),
        ),
    };
    let mut gpu = renderer.upload(device, queue, &cloud).expect("upload");
    gpu.write_state(
        queue,
        &state,
        &layer_of,
        std::slice::from_ref(&(0..cloud.len())),
    );
    gpu
}

/// Per-frame GPU times in ms: [prepare, paint].
#[derive(Default)]
struct Stats {
    sums: [f64; 2],
    n: u32,
}

impl Stats {
    fn add(&mut self, t: [f64; 2]) {
        self.sums[0] += t[0];
        self.sums[1] += t[1];
        self.n += 1;
    }
    fn mean(&self, i: usize) -> f64 {
        self.sums[i] / self.n.max(1) as f64
    }
}

struct Timer {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    period_ns: f64,
}

impl Timer {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: None,
            ty: wgpu::QueryType::Timestamp,
            count: 3,
        });
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 24,
                usage,
                mapped_at_creation: false,
            })
        };
        Self {
            queries,
            resolve: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
            read: buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST),
            period_ns: queue.get_timestamp_period() as f64,
        }
    }

    /// Renders one frame and returns its GPU times in ms.
    fn frame(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SplatRenderer,
        splats: &mut GpuSplats,
        frame: &FrameParams,
        target: &wgpu::TextureView,
    ) -> [f64; 2] {
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.write_timestamp(&self.queries, 0);
        renderer.prepare(device, queue, &mut encoder, splats, frame);
        encoder.write_timestamp(&self.queries, 1);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("bench splats"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            renderer.paint(&mut pass, splats, None);
        }
        encoder.write_timestamp(&self.queries, 2);
        encoder.resolve_query_set(&self.queries, 0..3, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.read, 0, 24);
        queue.submit([encoder.finish()]);
        self.read.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let t: [u64; 3] = {
            let view = self.read.get_mapped_range(..).unwrap();
            *bytemuck::from_bytes(&view[..24])
        };
        self.read.unmap();
        let ms = |a: u64, b: u64| b.saturating_sub(a) as f64 * self.period_ns / 1e6;
        [ms(t[0], t[1]), ms(t[1], t[2])]
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "a benchmark of its own, with no tests beside it"
)]
fn device() -> (wgpu::Device, wgpu::Queue) {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&Default::default())).expect("no GPU adapter");
    let info = adapter.get_info();
    println!("adapter: {} ({:?})", info.name, info.backend);
    let available = adapter.limits();
    let desc = wgpu::DeviceDescriptor {
        required_features: (adapter.features() & wgpu::Features::FLOAT32_BLENDABLE)
            | wgpu::Features::TIMESTAMP_QUERY
            | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS,
        // As the app asks for (see its `request_device_capabilities`).
        required_limits: wgpu::Limits {
            max_buffer_size: available.max_buffer_size,
            max_storage_buffer_binding_size: available.max_storage_buffer_binding_size,
            ..Default::default()
        },
        ..Default::default()
    };
    pollster::block_on(adapter.request_device(&desc)).expect("device")
}

/// Times making the relit splats' sun shadow map and a full sky occlusion
/// run (wall clock, waiting for the GPU after each frame's work), leaving
/// both on `gpu` for the frames timed after.
fn time_relight_maps(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &SplatRenderer,
    gpu: &mut GpuSplats,
    layers: &[LayerParams],
    lighting: &gw_render::Lighting,
    relight: &gw_render::Relight,
) {
    let mut scene = gw_render::SceneRenderer::new(device, queue, FORMAT);
    let scene_frame = gw_render::SceneFrame {
        view: glam::Mat4::IDENTITY,
        proj: glam::Mat4::IDENTITY,
        viewport_px: [1.0; 2],
        draws: Vec::new(),
        lighting: lighting.clone(),
        pick: None,
        highlights: Vec::new(),
        depth_range: None,
        geometry: Default::default(),
    };
    let frame = FrameParams {
        view: glam::Mat4::IDENTITY,
        proj: glam::Mat4::IDENTITY,
        viewport_px: [1.0; 2],
        max_sh_degree: 0,
        mip_filter: false,
        selection: None,
        selection_preview: None,
        paint_preview: None,
        tint_selected: true,
        only_selected: false,
        rings: false,
        tint_locked: true,
        layers: layers.to_vec(),
        selection_transform: None,
        selection_lattice: None,
        selection_soft: None,
        pick: None,
        depth_range: None,
        mesh_occlusion: false,
        exposure: 1.0,
        relight: Some(*relight),
        split_plane: None,
        colors: None,
    };
    let wait = || {
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    };
    wait();
    let t = std::time::Instant::now();
    let mut encoder = device.create_command_encoder(&Default::default());
    scene.update_sun_shadows(
        device,
        queue,
        &mut encoder,
        &scene_frame,
        Some((renderer, gpu)),
        &frame,
    );
    queue.submit([encoder.finish()]);
    wait();
    println!(
        "  sun shadow map (splats, 4096²): {:.1} ms",
        t.elapsed().as_secs_f64() * 1e3
    );

    let mut batches = Vec::new();
    let run = std::time::Instant::now();
    loop {
        let t = std::time::Instant::now();
        let mut encoder = device.create_command_encoder(&Default::default());
        let busy = scene.update_sky_light(
            device,
            queue,
            &mut encoder,
            &scene_frame,
            Some((renderer, gpu)),
            &frame,
        );
        queue.submit([encoder.finish()]);
        wait();
        batches.push(t.elapsed().as_secs_f64() * 1e3);
        if !busy {
            break;
        }
    }
    let rest = &batches[1..];
    println!(
        "  sky occlusion: {} frames in {:.0} ms; first {:.1} ms (pipelines), then {:.1}–{:.1} ms, mean {:.1} ms",
        batches.len(),
        run.elapsed().as_secs_f64() * 1e3,
        batches[0],
        rest.iter().copied().fold(f64::INFINITY, f64::min),
        rest.iter().copied().fold(0.0, f64::max),
        rest.iter().sum::<f64>() / rest.len().max(1) as f64,
    );
}
