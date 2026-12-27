//! Times what an edit costs from the document to the GPU: applying it, undoing
//! it, both again while a snapshot is held (as a job or a sandboxed call holds
//! one), what the history keeps for it, and uploading what it changed; then
//! the loops over every splat that edits and panels wait for.
//!
//! `cargo run --release -p gw-render --example edit_bench -- scene.gwproj`
//! `cargo run --release -p gw-render --example edit_bench -- <million splats> <SH rest floats>`
//!
//! The second makes a scene of its own: splats on a bumpy sphere, in one
//! layer. The splats are put in Morton order, as the app opens files. Each
//! time is the median of 5 runs, or of as many as the variable `REPEATS`
//! says. With a snapshot held, adding a layer can take three times the
//! scene's memory.

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use glam::{Mat4, Vec3};
use gw_core::paint::Paint;
use gw_core::{
    Document, Edit, History, Named, NewLayer, SelectionMode, SplatCloud, Splats, StateChange,
};
use gw_render::{GpuSplats, SplatRenderer, ViewportTarget, wgpu};
use rayon::prelude::*;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (label, mut doc) = scene(&args);
    let order = doc.morton_order();
    doc.permute_splats(&order);
    drop(order);
    let repeats = std::env::var("REPEATS").map_or(5, |s| s.parse().expect("a number"));
    let cloud = doc.splats();
    println!(
        "{label}: {} splats, SH rest {}, {} of arrays, {repeats} runs each",
        cloud.len(),
        cloud.sh_rest_count(),
        mb(bytes_of(cloud)),
    );

    let (device, queue) = device();
    let renderer = SplatRenderer::new(&device, ViewportTarget::FORMAT);
    let mut bench = Bench {
        gpu: Gpu::new(&device, &queue, &renderer, &doc),
        doc,
        repeats,
    };
    bench.loops();
    bench.edits();
}

/// The scene `args` ask for, and what to call it.
fn scene(args: &[String]) -> (String, Document) {
    let usage = "usage: edit_bench <scene.gwproj> | <million splats> <SH rest floats>";
    let first = args.first().expect(usage);
    let Ok(millions) = first.parse::<f32>() else {
        let data = std::fs::read(first).expect("read file");
        let content = gw_io::read_file(first, &data, &|_| None).expect("parse");
        let gw_io::Content::Project(project) = content else {
            panic!("{usage}");
        };
        return (first.clone(), project.document);
    };
    let sh = args.get(1).map_or(0, |s| s.parse().expect(usage));
    let cloud = sphere((millions * 1e6) as usize, sh);
    (
        "a bumpy sphere".into(),
        Document::new(cloud, "bumpy sphere"),
    )
}

/// `n` splats on a bumpy sphere of radius 10.
fn sphere(n: usize, sh_rest_count: usize) -> SplatCloud {
    let mut cloud = SplatCloud::with_capacity(n, sh_rest_count);
    for (i, d) in gw_core::sampling::sphere_directions(n).enumerate() {
        let bump = (d.x * 17.0).sin() * (d.y * 23.0).cos() * 0.3;
        cloud.positions.push((d * (10.0 + bump)).to_array());
        cloud.scales.push([-5.0, -5.0, -7.0]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(2.0);
        cloud.sh_dc.push(d.to_array());
        let value = (i % 7) as f32 * 0.01;
        cloud
            .sh_rest
            .extend(std::iter::repeat_n(value, sh_rest_count));
    }
    cloud
}

struct Bench<'a> {
    doc: Document,
    gpu: Gpu<'a>,
    repeats: usize,
}

impl Bench<'_> {
    fn median(&self, mut run: impl FnMut() -> f64) -> f64 {
        median((0..self.repeats).map(|_| run()).collect())
    }

    /// Loops over every splat, one attribute or all, in the ways the code has.
    fn loops(&self) {
        let doc = &self.doc;
        let cloud = doc.splats();
        println!("\nloops over every splat, ms");
        let print = |label: &str, run: &dyn Fn()| {
            println!("  {label:<34}{:8.1}", self.median(|| ms(run)));
        };
        print("one attribute, one thread", &|| {
            let sum: Vec3 = (0..cloud.len())
                .map(|i| Vec3::from(cloud.positions[i]))
                .sum();
            black_box(sum);
        });
        print("one attribute", &|| {
            let sum: Vec3 = (0..cloud.len())
                .into_par_iter()
                .map(|i| Vec3::from(cloud.positions[i]))
                .sum();
            black_box(sum);
        });
        print("shape and opacity", &|| {
            let sum: f32 = (0..cloud.len())
                .into_par_iter()
                .map(|i| {
                    let g = cloud.gaussian(i);
                    g.scale.element_product() * g.opacity
                })
                .sum();
            black_box(sum);
        });
        print("Morton order", &|| {
            black_box(doc.morton_order());
        });
        print("state counts", &|| {
            black_box(doc.state_counts());
        });
        print("copy of the cloud", &|| {
            black_box(cloud.clone());
        });
        print("copy of the states and layers", &|| {
            black_box((doc.states().to_vec(), doc.layer_of().to_vec()));
        });
    }

    fn edits(&mut self) {
        println!(
            "\nedits, ms (held: with a snapshot; kept: by the history)\n  {:<26}{:>9} {:>8} {:>8} {:>8} {:>8} {:>10} {:>9} {:>8} {:>10}",
            "", "splats", "apply", "undo", "held", "undo", "kept", "peak", "upload", "written"
        );
        let len = self.doc.splats().len();
        // A stroke's splats and a bigger part's, each in one place.
        let stroke = self.ball(len / 1000);
        let part = self.ball(len / 20);
        let select = |splats: Splats| Edit::Select {
            splats,
            mode: SelectionMode::Set,
        };
        let turn = Mat4::from_rotation_z(0.1);
        let paint = |splats: &[u32]| Edit::Paint {
            splats: splats.to_vec(),
            weights: vec![1.0; splats.len()],
            paint: Paint::default(),
        };
        let hide = |splats: &[u32]| Edit::SetStates {
            splats: Splats::Indices(splats.to_vec()),
            change: StateChange::Hide,
        };
        let move_selection = Edit::MoveSelection {
            delta: turn,
            soft: None,
        };

        self.edit("paint one splat", &paint(&stroke[..1]), 1);
        self.edit("paint a stroke", &paint(&stroke), stroke.len());
        self.edit("paint a part", &paint(&part), part.len());
        self.edit("hide a part", &hide(&part), part.len());
        self.edit(
            "select a part",
            &select(Splats::Indices(part.clone())),
            part.len(),
        );
        self.edit("select all", &select(Splats::All), len);
        let copy = self.doc.splats().subset(&part);
        let add = Edit::AddLayer {
            name: "copy".into(),
            content: NewLayer::Splats(copy),
            settings: Vec::new(),
            select: false,
        };
        self.edit("add a part's copy", &add, part.len());
        drop(add);

        for (label, splats) in [
            ("move a stroke", Splats::Indices(stroke)),
            ("move a part", Splats::Indices(part)),
            ("move all", Splats::All),
        ] {
            let named = Named::new("select", select(splats), &self.doc);
            History::default()
                .apply(&mut self.doc, named)
                .expect("a selection");
            let count = self.doc.selected_count();
            self.edit(label, &move_selection, count);
        }
    }

    /// The `count` splats nearest one in the middle of the document.
    fn ball(&self, count: usize) -> Vec<u32> {
        let doc = &self.doc;
        let place = |i: usize| {
            doc.layer_matrix(usize::from(doc.layer_of()[i]))
                .transform_point3(doc.splats().positions[i].into())
        };
        let center = place(doc.splats().len() / 2);
        let mut near: Vec<(f32, u32)> = (0..doc.splats().len())
            .into_par_iter()
            .filter(|&i| doc.is_selectable(i))
            .map(|i| (place(i).distance_squared(center), i as u32))
            .collect();
        let count = count.clamp(1, near.len());
        near.select_nth_unstable_by(count - 1, |a, b| a.0.total_cmp(&b.0));
        near.truncate(count);
        let mut splats: Vec<u32> = near.into_iter().map(|(_, i)| i).collect();
        splats.sort_unstable();
        splats
    }

    fn edit(&mut self, label: &str, edit: &Edit, count: usize) {
        let mut times: [Vec<f64>; 5] = Default::default();
        let (mut kept, mut peak, mut written) = (0, 0, 0);
        for _ in 0..self.repeats {
            for held in [false, true] {
                // Changes the document made before: not this edit's.
                self.doc.take_dirty();
                let mut history = History::default();
                let named = Named::new(label, edit.clone(), &self.doc);
                let snapshot = held.then(|| self.doc.snapshot());
                let before = start_peak();
                let doc = &mut self.doc;
                let apply = ms(|| {
                    assert!(
                        history.apply(doc, named).expect(label),
                        "{label}: no change"
                    );
                });
                if held {
                    peak = PEAK.load(Ordering::Relaxed).saturating_sub(before);
                } else {
                    // The edit's own lists are the history's now.
                    kept = IN_USE.load(Ordering::Relaxed).saturating_sub(before);
                }
                drop(snapshot);
                if !held {
                    let (upload, bytes) = self.gpu.sync(doc);
                    times[4].push(upload);
                    written = bytes;
                }
                let snapshot = held.then(|| doc.snapshot());
                let undo = ms(|| assert!(history.undo(doc)));
                drop(snapshot);
                self.gpu.sync(doc);
                times[usize::from(held) * 2].push(apply);
                times[usize::from(held) * 2 + 1].push(undo);
            }
        }
        let [apply, undo, held, held_undo, upload] = times.map(median);
        println!(
            "  {label:<26}{count:>9} {apply:>8.1} {undo:>8.1} {held:>8.1} {held_undo:>8.1} {:>10} {:>9} {upload:>8.1} {:>10}",
            mb(kept),
            mb(peak),
            mb(written),
        );
    }
}

/// The document's splats on the GPU, kept in step as the app keeps them.
struct Gpu<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    renderer: &'a SplatRenderer,
    splats: GpuSplats,
}

impl<'a> Gpu<'a> {
    fn new(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        renderer: &'a SplatRenderer,
        doc: &Document,
    ) -> Self {
        let mut splats = None;
        let time = ms(|| {
            let mut gpu = renderer
                .upload(device, queue, doc.splats())
                .expect("upload");
            let all = 0..doc.splats().len();
            gpu.write_state(queue, doc.states(), doc.layer_of(), &[all]);
            finish(device, queue);
            splats = Some(gpu);
        });
        let splats = splats.expect("uploaded above");
        println!(
            "everything uploaded in {time:.0} ms, SH degree {}",
            splats.sh_degree()
        );
        Self {
            device,
            queue,
            renderer,
            splats,
        }
    }

    /// Uploads what changed, as `gausswerk`'s `gpu_sync` does; the time
    /// until the GPU has it, and the bytes written.
    fn sync(&mut self, doc: &mut Document) -> (f64, usize) {
        let dirty = doc.take_dirty();
        let (device, queue) = (self.device, self.queue);
        let n = doc.splats().len();
        let splats = dirty.splats.ranges(n);
        let states = dirty.state.ranges(n);
        let time = ms(|| {
            let again = self
                .renderer
                .resize(device, queue, &mut self.splats, doc.splats())
                .expect("resize");
            assert!(!again, "the SH layout doesn't change here");
            self.splats.write_splats(queue, doc.splats(), &splats);
            self.splats
                .write_state(queue, doc.states(), doc.layer_of(), &states);
            finish(device, queue);
        });
        let count =
            |ranges: &[std::ops::Range<usize>]| ranges.iter().map(|r| r.len()).sum::<usize>();
        let coefficients = (self.splats.sh_degree() as usize + 1).pow(2);
        let splat_bytes = 16 + 24 + (coefficients * 3).div_ceil(2) * 4;
        (time, count(&splats) * splat_bytes + count(&states) * 4)
    }
}

/// Sends the writes made so far and waits for the GPU to have them.
fn finish(device: &wgpu::Device, queue: &wgpu::Queue) {
    queue.submit([]);
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("the GPU answers");
}

fn ms(run: impl FnOnce()) -> f64 {
    let start = Instant::now();
    run();
    start.elapsed().as_secs_f64() * 1e3
}

fn median(mut times: Vec<f64>) -> f64 {
    times.sort_by(f64::total_cmp);
    times[times.len() / 2]
}

fn bytes_of(cloud: &SplatCloud) -> usize {
    let floats = 14 + cloud.sh_rest_count() + usize::from(cloud.filter_3d.is_some());
    cloud.len() * floats * 4
}

fn mb(bytes: usize) -> String {
    format!("{:.1} MB", bytes as f64 / 1e6)
}

/// Counts the memory the program has allocated.
struct Counted;

static IN_USE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// Starts [`PEAK`] over from what's allocated now, which it returns.
fn start_peak() -> usize {
    let now = IN_USE.load(Ordering::Relaxed);
    PEAK.store(now, Ordering::Relaxed);
    now
}

fn grew(bytes: usize) {
    let now = IN_USE.fetch_add(bytes, Ordering::Relaxed) + bytes;
    PEAK.fetch_max(now, Ordering::Relaxed);
}

// SAFETY: hands every call on to the system's allocator as it came, and
// counts beside it. `realloc` too, which the default would turn into a copy.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grew(layout.size());
        // SAFETY: the caller's promises are the system allocator's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        grew(layout.size());
        // SAFETY: as above.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        IN_USE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: as above.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        grew(size);
        IN_USE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: as above.
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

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
