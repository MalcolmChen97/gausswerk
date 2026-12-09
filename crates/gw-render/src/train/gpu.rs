//! [`TrainJob`]: the kernels of `train.wgsl` driven a few ops at a time,
//! with nothing waiting on the GPU (as on the web it can't).
//!
//! A job is a fixed list of ops, laid out up front: counting each view's
//! tile-and-splat pairs (to size the sort's buffers), measuring the held-out
//! views, the training steps, measuring again. Each op but a count draws
//! its view first ([`TrainViews`]), in the same submission. Each submission holds as many
//! ops as take about [`TARGET`] on the GPU, so the viewport keeps drawing in
//! between, and reads back the control block: the most pairs an op made,
//! which grows the buffers when an op made more than they hold.

use std::collections::VecDeque;

use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use gw_core::SplatCloud;
use gw_core::views::ViewCamera;
use rayon::prelude::*;
use web_time::{Duration, Instant};
use wgpu::util::DeviceExt as _;

use super::camera::Camera;
use super::{
    Adam, BETA1, BETA2, COLOR_FORMAT, DEPTH_FORMAT, EPSILON, Order, PARAMS, TrainReport,
    TrainSettings, TrainViews, Trained, ViewTargets, psnr, rates, rest_of, sizes, split_views,
    to_cloud, to_params, usable,
};
use crate::radix_sort::{RadixSorter, SortBuffers};
use crate::readback::Readback;

const TILE: u32 = 16;
const TILE_PIXELS: u32 = 256;
/// Bytes per pixel of the `pixels` buffer: two `vec4<f32>`.
const PIXEL_BYTES: u64 = 32;
const GRADS: usize = 9;
/// How long a submission should keep the GPU busy.
const TARGET: Duration = Duration::from_millis(25);
/// The most ops a submission holds.
const MAX_CHUNK: usize = 64;
/// Submissions in flight: one runs while the next waits, so the GPU isn't
/// idle while a frame notices the first is done.
const IN_FLIGHT: usize = 2;
/// Pairs allowed for beyond the most counted, as the splats grow.
const HEADROOM: f32 = 1.25;

/// `View` in `train.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuView {
    rotation: [[f32; 4]; 3],
    translation: [f32; 3],
    near: f32,
    eye: [f32; 3],
    far: f32,
    focal: [f32; 2],
    center: [f32; 2],
    size: [u32; 2],
    tiles_x: u32,
    tile_shift: u32,
}

/// `Setup` in `train.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuSetup {
    splats: u32,
    capacity: u32,
    tiles: u32,
    _pad0: u32,
    beta1: f32,
    beta2: f32,
    epsilon: f32,
    _pad1: f32,
    rates: [[f32; 4]; 15],
}

/// `Op` in `train.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuOp {
    view: GpuView,
    slot: u32,
    /// 1 to leave out splats behind the view's surface (`project_emit`).
    cull: u32,
    position_rate: f32,
    correct1: f32,
    correct2: f32,
    _pad: [f32; 3],
}

impl GpuView {
    /// `camera`'s view, with depths quantized over where `lo`..`hi` (the
    /// splats' centers) lie in front of it.
    fn new(camera: &Camera, [lo, hi]: [Vec3; 2]) -> Self {
        let depths = (0..8).map(|corner: u32| {
            let pick = |bit: u32, l: f32, h: f32| if corner & bit == 0 { l } else { h };
            let p = Vec3::new(
                pick(1, lo.x, hi.x),
                pick(2, lo.y, hi.y),
                pick(4, lo.z, hi.z),
            );
            (camera.rotation * p + camera.translation).z
        });
        let (near, far) = depths.fold((f32::MAX, f32::MIN), |(n, f), z| (n.min(z), f.max(z)));
        let near = near.max(0.0);
        let far = if far > near { far } else { near + 1.0 };
        let tiles_x = camera.width.div_ceil(TILE);
        let tiles = tiles_x * camera.height.div_ceil(TILE);
        // The fewest bits that number every tile, the rest for depth.
        let tile_bits = (u32::BITS - (tiles - 1).leading_zeros()).max(1);
        let column = |v: Vec3| [v.x, v.y, v.z, 0.0];
        Self {
            rotation: [
                column(camera.rotation.x_axis),
                column(camera.rotation.y_axis),
                column(camera.rotation.z_axis),
            ],
            translation: camera.translation.to_array(),
            near,
            eye: camera.eye.to_array(),
            far,
            focal: camera.focal.to_array(),
            center: camera.center.to_array(),
            size: [camera.width, camera.height],
            tiles_x,
            tile_shift: 32 - tile_bits,
        }
    }
}

/// What an op does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Counts the view's pairs.
    Count,
    /// Draws a held-out view and sums its error.
    Measure,
    /// A training step.
    Train,
}

#[derive(Clone, Copy, Debug)]
struct Planned {
    kind: Kind,
    view: usize,
}

/// The job's ops: see the module docs. The GPU's own copies, with their
/// slots, are made from these (their views are filled in after).
fn plan(views: usize, steps: usize) -> (Vec<Planned>, Vec<GpuOp>, usize, usize) {
    let (train, held) = split_views(views);
    let trained = train.len();
    let mut ops = Vec::new();
    let mut gpu = Vec::new();
    let mut push = |kind, view: usize, slot: usize, adam: Option<Adam>| {
        ops.push(Planned { kind, view });
        let adam = adam.unwrap_or(Adam {
            position_rate: 0.0,
            correct1: 1.0,
            correct2: 1.0,
        });
        gpu.push(GpuOp {
            view: GpuView::zeroed(),
            slot: slot as u32,
            // Training leaves out what the view's surface hides; measuring draws all,
            // as the viewer does.
            cull: u32::from(kind == Kind::Train),
            position_rate: adam.position_rate,
            correct1: adam.correct1,
            correct2: adam.correct2,
            _pad: [0.0; 3],
        });
    };
    for view in 0..views {
        push(Kind::Count, view, 0, None);
    }
    for (slot, &view) in held.iter().enumerate() {
        push(Kind::Measure, view, slot, None);
    }
    let mut order = Order::new(train);
    for step in 0..steps {
        push(Kind::Train, order.next(), 0, Some(Adam::new(step, steps)));
    }
    // Counted again: training grows the splats, and a measurement whose
    // pairs overflowed would leave some out.
    for &view in &held {
        push(Kind::Count, view, 0, None);
    }
    for (slot, &view) in held.iter().enumerate() {
        push(Kind::Measure, view, held.len() + slot, None);
    }
    (ops, gpu, trained, held.len())
}

/// Where each run of counting ops in `plan` ends.
fn count_ends(plan: &[Planned]) -> Vec<usize> {
    (1..=plan.len())
        .filter(|&i| {
            plan[i - 1].kind == Kind::Count && plan.get(i).is_none_or(|p| p.kind != Kind::Count)
        })
        .collect()
}

struct Kernels {
    advance: wgpu::ComputePipeline,
    clear_ranges: wgpu::ComputePipeline,
    project_emit: wgpu::ComputePipeline,
    finish_emit: wgpu::ComputePipeline,
    tile_ranges: wgpu::ComputePipeline,
    forward: wgpu::ComputePipeline,
    evaluate: wgpu::ComputePipeline,
    backward: wgpu::ComputePipeline,
    update: wgpu::ComputePipeline,
}

impl Kernels {
    fn new(device: &wgpu::Device) -> Self {
        Self::from_source(device, include_str!("train.wgsl"))
    }

    /// The kernels of `source`, `train.wgsl` or (in tests) a variant of it.
    fn from_source(device: &wgpu::Device, source: &str) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("train"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        // Automatic layouts: each holds the bindings its entry point uses.
        let pipeline = |entry_point| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: None,
                module: &module,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Self {
            advance: pipeline("advance"),
            clear_ranges: pipeline("clear_ranges"),
            project_emit: pipeline("project_emit"),
            finish_emit: pipeline("finish_emit"),
            tile_ranges: pipeline("tile_ranges"),
            forward: pipeline("forward"),
            evaluate: pipeline("evaluate"),
            backward: pipeline("backward"),
            update: pipeline("update"),
        }
    }
}

/// The job's buffers but the sort's.
struct Buffers {
    setup: wgpu::Buffer,
    ops: wgpu::Buffer,
    control: wgpu::Buffer,
    params: wgpu::Buffer,
    projected: wgpu::Buffer,
    ranges: wgpu::Buffer,
    pixels: wgpu::Buffer,
    grads: wgpu::Buffer,
    first: wgpu::Buffer,
    second: wgpu::Buffer,
    sizes: wgpu::Buffer,
    partials: wgpu::Buffer,
    dispatch: wgpu::Buffer,
    /// The op's view, as [`TrainViews`] draws it.
    colors: wgpu::Texture,
    colors_view: wgpu::TextureView,
    depths: wgpu::Texture,
    depths_view: wgpu::TextureView,
}

struct Groups {
    advance: wgpu::BindGroup,
    clear_ranges: wgpu::BindGroup,
    project_emit: wgpu::BindGroup,
    finish_emit: wgpu::BindGroup,
    tile_ranges: wgpu::BindGroup,
    forward: wgpu::BindGroup,
    evaluate: wgpu::BindGroup,
    backward: wgpu::BindGroup,
    update: wgpu::BindGroup,
}

impl Groups {
    fn new(device: &wgpu::Device, k: &Kernels, b: &Buffers, sort: &SortBuffers) -> Self {
        use wgpu::BindingResource as R;
        let bind = |pipeline: &wgpu::ComputePipeline, entries: &[(u32, R<'_>)]| {
            let entries: Vec<_> = entries
                .iter()
                .map(|(binding, resource)| wgpu::BindGroupEntry {
                    binding: *binding,
                    resource: resource.clone(),
                })
                .collect();
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries,
            })
        };
        let setup = || (0, b.setup.as_entire_binding());
        let ops = || (1, b.ops.as_entire_binding());
        let control = || (2, b.control.as_entire_binding());
        let params = || (3, b.params.as_entire_binding());
        let projected = || (4, b.projected.as_entire_binding());
        let keys = || (5, sort.keys.as_entire_binding());
        let values = || (6, sort.values.as_entire_binding());
        let ranges = || (7, b.ranges.as_entire_binding());
        let pixels = || (8, b.pixels.as_entire_binding());
        let grads = || (9, b.grads.as_entire_binding());
        let targets = || (12, R::TextureView(&b.colors_view));
        let sort_len = || (14, sort.len.as_entire_binding());
        let drawn = [ops(), control(), projected(), values(), ranges()];
        Self {
            advance: bind(&k.advance, &[control()]),
            clear_ranges: bind(&k.clear_ranges, &[ranges()]),
            project_emit: bind(
                &k.project_emit,
                &[
                    setup(),
                    ops(),
                    control(),
                    params(),
                    projected(),
                    keys(),
                    values(),
                    (17, R::TextureView(&b.depths_view)),
                ],
            ),
            finish_emit: bind(
                &k.finish_emit,
                &[
                    setup(),
                    control(),
                    sort_len(),
                    (15, b.dispatch.as_entire_binding()),
                ],
            ),
            tile_ranges: bind(
                &k.tile_ranges,
                &[ops(), control(), keys(), ranges(), sort_len()],
            ),
            forward: bind(&k.forward, &[&drawn[..], &[pixels(), targets()]].concat()),
            evaluate: bind(
                &k.evaluate,
                &[
                    &drawn[..],
                    &[setup(), targets(), (13, b.partials.as_entire_binding())],
                ]
                .concat(),
            ),
            backward: bind(&k.backward, &[&drawn[..], &[pixels(), grads()]].concat()),
            update: bind(
                &k.update,
                &[
                    setup(),
                    ops(),
                    control(),
                    params(),
                    grads(),
                    (10, b.first.as_entire_binding()),
                    (16, b.second.as_entire_binding()),
                    (11, b.sizes.as_entire_binding()),
                ],
            ),
        }
    }
}

/// A submission on the GPU.
struct Flight {
    readback: Readback,
    /// The op after its last.
    end: usize,
    ops: usize,
    started: Instant,
}

enum Phase {
    Running,
    /// Reading the trained splats and the measurements back.
    Reading {
        params: Readback,
        partials: Readback,
        got: [Option<Vec<u8>>; 2],
    },
    Done,
}

/// Splats being trained against views on the GPU (see [`super`]): call
/// [`TrainJob::step`] once a frame until it hands them back.
pub struct TrainJob {
    kernels: Kernels,
    sorter: RadixSorter,
    sort: SortBuffers,
    buffers: Buffers,
    groups: Groups,
    setup: Box<GpuSetup>,
    /// Each view's index in the cameras the job was made with, which
    /// [`TrainViews`] draws by.
    sources: Vec<usize>,
    /// Each view's tiles, across and down.
    tiles: Vec<[u32; 2]>,
    plan: Vec<Planned>,
    /// Where each run of counting ops in `plan` ends: nothing after one is
    /// submitted until it's done and the pairs have room.
    count_ends: Vec<usize>,
    /// The ops before this have been submitted, and finished.
    next: usize,
    done: usize,
    in_flight: VecDeque<Flight>,
    /// Ops a submission holds.
    chunk: usize,
    /// When the last submission finished.
    finished: Option<Instant>,
    phase: Phase,
    trained: usize,
    held: usize,
    /// The splats' SH coefficients per channel besides the DC, which
    /// training keeps.
    rest: usize,
}

impl TrainJob {
    /// Starts training `cloud` against views from `cameras` (those it can
    /// use: perspective, no larger than a texture can be), which each
    /// [`TrainJob::step`] draws as it needs them. Only the cameras are
    /// kept, so there can be as many as steps, each seeing a fresh view.
    pub fn new(
        device: &wgpu::Device,
        cloud: &SplatCloud,
        cameras: &[ViewCamera],
        settings: &TrainSettings,
    ) -> Result<Self, String> {
        let sources: Vec<usize> = (0..cameras.len())
            .filter(|&i| usable(device, &cameras[i]))
            .collect();
        if sources.is_empty() {
            return Err("There are no views to refine the splats against.".into());
        }
        let splats = u32::try_from(cloud.len())
            .ok()
            .filter(|&n| n > 0)
            .ok_or("There are no splats to refine, or too many.")?;
        let largest = largest_binding(device);
        let per_splat = (PARAMS * 4) as u64;
        if u64::from(splats) * per_splat > largest {
            return Err(format!(
                "Too many splats to refine on this GPU: it takes at most {}.",
                largest / per_splat
            ));
        }
        let (plan, mut gpu_ops, trained, held) = plan(sources.len(), settings.steps);
        let cameras: Vec<Camera> = sources
            .iter()
            .map(|&i| Camera::new(&cameras[i]).expect("usable"))
            .collect();
        let tiles: Vec<[u32; 2]> = cameras
            .iter()
            .map(|c| [c.width.div_ceil(TILE), c.height.div_ceil(TILE)])
            .collect();
        let size = cameras
            .iter()
            .fold([1, 1], |[w, h], c| [w.max(c.width), h.max(c.height)]);
        let max_tiles = size[0].div_ceil(TILE) * size[1].div_ceil(TILE);
        if u64::from(max_tiles * TILE_PIXELS) * PIXEL_BYTES > largest {
            let pixels = largest / PIXEL_BYTES;
            return Err(format!(
                "The views are too large to refine against on this GPU: it takes at most {} \
                 pixels across.",
                pixels.isqrt()
            ));
        }

        let bounds = cloud.positions.iter().fold(
            [Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)],
            |[lo, hi], p| [lo.min(Vec3::from(*p)), hi.max(Vec3::from(*p))],
        );
        let mut setup = Box::new(GpuSetup::zeroed());
        setup.splats = splats;
        setup.tiles = max_tiles;
        setup.beta1 = BETA1;
        setup.beta2 = BETA2;
        setup.epsilon = EPSILON;
        let rest = rest_of(cloud);
        for (k, rate) in rates(rest).into_iter().enumerate() {
            setup.rates[k / 4][k % 4] = rate;
        }
        let views: Vec<GpuView> = cameras.iter().map(|c| GpuView::new(c, bounds)).collect();
        for (gpu, op) in gpu_ops.iter_mut().zip(&plan) {
            gpu.view = views[op.view];
        }

        let buffers = Buffers::new(device, cloud, &setup, &gpu_ops, max_tiles, held, size);
        let kernels = Kernels::new(device);
        let sorter = RadixSorter::new(device);
        // Room for nothing yet: the counting ops find how much is needed.
        let sort = sorter.create_buffers(device, 0, 32, wgpu::BufferUsages::empty());
        let groups = Groups::new(device, &kernels, &buffers, &sort);
        Ok(Self {
            kernels,
            sorter,
            sort,
            buffers,
            groups,
            setup,
            sources,
            tiles,
            count_ends: count_ends(&plan),
            plan,
            next: 0,
            done: 0,
            in_flight: VecDeque::new(),
            chunk: 1,
            finished: None,
            phase: Phase::Running,
            trained,
            held,
            rest,
        })
    }

    /// How far along it is, 0 to 1.
    pub fn fraction(&self) -> f32 {
        let ops = self.done as f32 / self.plan.len() as f32;
        match self.phase {
            Phase::Running => 0.98 * ops,
            Phase::Reading { .. } => 0.98,
            Phase::Done => 1.0,
        }
    }

    /// Moves the job on: call once a frame, with the same `views` each
    /// time. Returns the trained splats once it's done.
    pub fn step(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        views: &mut dyn TrainViews,
    ) -> Result<Option<Trained>, String> {
        match self.phase {
            Phase::Running => {
                self.run(device, queue, views)?;
                Ok(None)
            }
            Phase::Reading { .. } => self.read(device),
            Phase::Done => Err("The training has finished already.".into()),
        }
    }

    fn run(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        views: &mut dyn TrainViews,
    ) -> Result<(), String> {
        while let Some(flight) = self.in_flight.front_mut() {
            let Some(bytes) = flight.readback.poll(device) else {
                if !flight.readback.busy() {
                    return Err("Reading back from the GPU failed.".into());
                }
                break;
            };
            let flight = self.in_flight.pop_front().expect("polled");
            self.done = flight.end;
            let now = Instant::now();
            // It ran from when it was sent or when the one before it ended,
            // whichever was later.
            let began = self
                .finished
                .map_or(flight.started, |f| f.max(flight.started));
            self.finished = Some(now);
            let per_op = (now - began).as_secs_f32() / flight.ops as f32;
            let ideal = (TARGET.as_secs_f32() / per_op.max(1e-6)) as usize;
            self.chunk = ideal.clamp(1, (2 * self.chunk).min(MAX_CHUNK));
            let control: [u32; 4] = bytemuck::pod_read_unaligned(&bytes[..16]);
            let peak = control[2];
            if peak > self.setup.capacity {
                self.grow(device, queue, peak)?;
            }
        }
        while self.in_flight.len() < IN_FLIGHT && self.next < self.plan.len() {
            let ends = &self.count_ends;
            let counted = ends.iter().rev().find(|&&e| e <= self.next);
            if counted.is_some_and(|&e| self.done < e) {
                break;
            }
            let limit = ends.iter().find(|&&e| e > self.next);
            let end = (self.next + self.chunk).min(limit.copied().unwrap_or(self.plan.len()));
            self.submit(device, queue, end, views);
        }
        if self.done == self.plan.len() && self.in_flight.is_empty() {
            self.start_reading(device, queue);
        }
        Ok(())
    }

    /// Makes room for `peak` pairs and then some.
    fn grow(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        peak: u32,
    ) -> Result<(), String> {
        let wanted = (peak as f32 * HEADROOM) as u64 + 1024;
        let capacity = wanted
            .min(largest_binding(device) / 4)
            .min(u64::from(u32::MAX)) as u32;
        if capacity <= self.setup.capacity {
            return Err("The splats cover the views too many times over for this GPU.".into());
        }
        self.sort = self
            .sorter
            .create_buffers(device, capacity, 32, wgpu::BufferUsages::empty());
        self.groups = Groups::new(device, &self.kernels, &self.buffers, &self.sort);
        self.setup.capacity = capacity;
        // Written before the next submission runs, after those in flight.
        queue.write_buffer(&self.buffers.setup, 0, bytemuck::bytes_of(&*self.setup));
        Ok(())
    }

    fn submit(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        end: usize,
        views: &mut dyn TrainViews,
    ) {
        let new_encoder = || {
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("train"),
            })
        };
        let mut encoder = new_encoder();
        for op in self.next..end {
            if op > self.next && views.uses_queue() && self.plan[op].kind != Kind::Count {
                queue.submit([std::mem::replace(&mut encoder, new_encoder()).finish()]);
            }
            self.encode_through(device, queue, &mut encoder, self.plan[op], true, views);
        }
        let mut readback = Readback::new(device, "train control", 16);
        readback.copy(&mut encoder, &self.buffers.control);
        queue.submit([encoder.finish()]);
        readback.start();
        self.in_flight.push_back(Flight {
            readback,
            end,
            ops: end - self.next,
            started: Instant::now(),
        });
        self.next = end;
    }

    /// Records `op` (drawing its view with `views` first), a training
    /// step's update only if `update`.
    fn encode_through(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        op: Planned,
        update: bool,
        views: &mut dyn TrainViews,
    ) {
        if op.kind != Kind::Count {
            let targets = ViewTargets {
                colors: &self.buffers.colors,
                depths: &self.buffers.depths,
            };
            views.draw(device, queue, encoder, self.sources[op.view], &targets);
        }
        let (k, g) = (&self.kernels, &self.groups);
        let splats = self.setup.splats;
        let [tiles_x, tiles_y] = self.tiles[op.view];
        let run = |pass: &mut wgpu::ComputePass<'_>, pipeline, group, [x, y]: [u32; 2]| {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(x, y, 1);
        };
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
            run(&mut pass, &k.advance, &g.advance, [1, 1]);
            let tiles = self.setup.tiles.div_ceil(256);
            run(&mut pass, &k.clear_ranges, &g.clear_ranges, [tiles, 1]);
            run(
                &mut pass,
                &k.project_emit,
                &g.project_emit,
                spread(splats, 256),
            );
            run(&mut pass, &k.finish_emit, &g.finish_emit, [1, 1]);
        }
        if op.kind == Kind::Count {
            return;
        }
        self.sorter.encode(encoder, &self.sort);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        pass.set_pipeline(&k.tile_ranges);
        pass.set_bind_group(0, &g.tile_ranges, &[]);
        pass.dispatch_workgroups_indirect(&self.buffers.dispatch, 0);
        let tiles = [tiles_x, tiles_y];
        if op.kind == Kind::Measure {
            run(&mut pass, &k.evaluate, &g.evaluate, tiles);
            return;
        }
        run(&mut pass, &k.forward, &g.forward, tiles);
        run(&mut pass, &k.backward, &g.backward, tiles);
        if update {
            run(&mut pass, &k.update, &g.update, spread(splats, 64));
        }
    }

    fn start_reading(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("train readback"),
        });
        let b = &self.buffers;
        let mut params = Readback::new(device, "trained splats", b.params.size());
        params.copy(&mut encoder, &b.params);
        let mut partials = Readback::new(device, "training measurements", b.partials.size());
        partials.copy(&mut encoder, &b.partials);
        queue.submit([encoder.finish()]);
        params.start();
        partials.start();
        self.phase = Phase::Reading {
            params,
            partials,
            got: [None, None],
        };
    }

    fn read(&mut self, device: &wgpu::Device) -> Result<Option<Trained>, String> {
        let Phase::Reading {
            params,
            partials,
            got,
        } = &mut self.phase
        else {
            unreachable!("reading");
        };
        for (readback, got) in [params, partials].into_iter().zip(got.iter_mut()) {
            if got.is_none() {
                *got = readback.poll(device);
                if got.is_none() && !readback.busy() {
                    return Err("Reading the trained splats back from the GPU failed.".into());
                }
            }
        }
        let [Some(params), Some(partials)] = got else {
            return Ok(None);
        };
        let params: Vec<f32> = bytemuck::pod_collect_to_vec(params);
        let partials: Vec<[f32; 2]> = bytemuck::pod_collect_to_vec(partials);
        let tiles = self.setup.tiles as usize;
        let measure = |slots: std::ops::Range<usize>| {
            let (sum, n) = partials[slots.start * tiles..slots.end * tiles]
                .iter()
                .fold((0.0, 0.0), |(s, n), p| {
                    (s + f64::from(p[0]), n + f64::from(p[1]))
                });
            psnr(sum, n)
        };
        let report = TrainReport {
            before: measure(0..self.held),
            after: measure(self.held..2 * self.held),
            trained: self.trained,
            held_out: self.held,
        };
        let (cloud, kept) = to_cloud(&by_splat(&params), self.rest);
        self.phase = Phase::Done;
        Ok(Some(Trained {
            cloud,
            kept,
            report,
        }))
    }
}

#[cfg(test)]
mod tests;

/// `params` ([`PARAMS`] floats a splat) parameter-major, as the kernels
/// hold them.
fn by_parameter(params: &[f32]) -> Vec<f32> {
    let n = params.len() / PARAMS;
    let mut out = vec![0.0; params.len()];
    out.par_chunks_mut(n.max(1))
        .enumerate()
        .for_each(|(k, row)| {
            for (i, v) in row.iter_mut().enumerate() {
                *v = params[i * PARAMS + k];
            }
        });
    out
}

/// [`by_parameter`] undone.
fn by_splat(params: &[f32]) -> Vec<f32> {
    let n = params.len() / PARAMS;
    let mut out = vec![0.0; params.len()];
    out.par_chunks_mut(PARAMS)
        .enumerate()
        .for_each(|(i, splat)| {
            for (k, v) in splat.iter_mut().enumerate() {
                *v = params[k * n + i];
            }
        });
    out
}

/// The largest buffer a kernel can bind, in bytes.
fn largest_binding(device: &wgpu::Device) -> u64 {
    let limits = device.limits();
    limits
        .max_storage_buffer_binding_size
        .min(limits.max_buffer_size)
}

/// Workgroups for `threads` threads, `size` a workgroup: across x and, past
/// its limit, y.
fn spread(threads: u32, size: u32) -> [u32; 2] {
    let groups = threads.div_ceil(size).max(1);
    let x = groups.min(65_535);
    [x, groups.div_ceil(x)]
}

impl Buffers {
    fn new(
        device: &wgpu::Device,
        cloud: &SplatCloud,
        setup: &GpuSetup,
        ops: &[GpuOp],
        max_tiles: u32,
        held: usize,
        [width, height]: [u32; 2],
    ) -> Self {
        use wgpu::BufferUsages as U;
        let init = |label, contents: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        // wgpu zeroes new buffers.
        let zeroed = |label, size: u64, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size.max(16),
                usage,
                mapped_at_creation: false,
            })
        };
        let n = cloud.len() as u64;
        let params = (n * PARAMS as u64) * 4;
        let pixels = u64::from(max_tiles * TILE_PIXELS);
        let target = |label, format| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let colors = target("train view", COLOR_FORMAT);
        let depths = target("train view depths", DEPTH_FORMAT);
        Self {
            setup: init(
                "train setup",
                bytemuck::bytes_of(setup),
                U::UNIFORM | U::COPY_DST,
            ),
            ops: init("train ops", bytemuck::cast_slice(ops), U::STORAGE),
            // The op index starts at u32 max, so the first `advance` makes it 0.
            control: init(
                "train control",
                bytemuck::cast_slice(&[u32::MAX, 0, 0, 0]),
                // COPY_DST: tests set the op.
                U::STORAGE | U::COPY_SRC | U::COPY_DST,
            ),
            params: init(
                "train params",
                bytemuck::cast_slice(&by_parameter(&to_params(cloud))),
                // COPY_DST: tests nudge parameters.
                U::STORAGE | U::COPY_SRC | U::COPY_DST,
            ),
            projected: zeroed("train projected", n * 48, U::STORAGE | U::COPY_SRC),
            ranges: zeroed("train ranges", u64::from(max_tiles) * 8, U::STORAGE),
            pixels: zeroed(
                "train pixels",
                pixels * PIXEL_BYTES,
                U::STORAGE | U::COPY_SRC,
            ),
            grads: zeroed(
                "train gradients",
                n * GRADS as u64 * 4,
                U::STORAGE | U::COPY_SRC,
            ),
            // COPY_SRC: tests read the gradient from the first step's.
            first: zeroed("train moments", params, U::STORAGE | U::COPY_SRC),
            second: zeroed("train moments", params, U::STORAGE),
            sizes: init(
                "train sizes",
                bytemuck::cast_slice(&sizes(cloud)),
                U::STORAGE,
            ),
            partials: zeroed(
                "train measurements",
                (2 * held.max(1)) as u64 * u64::from(max_tiles) * 8,
                U::STORAGE | U::COPY_SRC,
            ),
            dispatch: zeroed("train dispatch", 12, U::STORAGE | U::INDIRECT),
            colors_view: colors.create_view(&Default::default()),
            colors,
            depths_view: depths.create_view(&Default::default()),
            depths,
        }
    }
}
