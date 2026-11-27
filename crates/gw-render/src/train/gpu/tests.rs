//! The kernels' gradients against finite differences, and training as a
//! whole.

use super::super::tests::{StoredViews, cameras_of, checker_views, disturbed, grid, plane_hits};
use super::super::{MeshView, OPACITY, POSITION, ROTATION, SCALE, SH};
use super::*;
use crate::radix_sort::tests::device;

fn wait(device: &wgpu::Device) {
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
}

/// `buffer`'s contents, waiting for them.
fn read(device: &wgpu::Device, queue: &wgpu::Queue, buffer: &wgpu::Buffer) -> Vec<f32> {
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut readback = Readback::new(device, "test readback", buffer.size());
    readback.copy(&mut encoder, buffer);
    queue.submit([encoder.finish()]);
    readback.start();
    loop {
        wait(device);
        if let Some(bytes) = readback.poll(device) {
            return bytemuck::pod_collect_to_vec(&bytes);
        }
    }
}

impl TrainJob {
    /// Runs the counting ops, so the pairs have room.
    fn count(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, views: &mut StoredViews) {
        let counting = self
            .plan
            .iter()
            .take_while(|p| p.kind == Kind::Count)
            .count();
        self.submit(device, queue, counting, views);
        let mut flight = self.in_flight.pop_front().unwrap();
        let bytes = loop {
            wait(device);
            if let Some(bytes) = flight.readback.poll(device) {
                break bytes;
            }
        };
        let control: [u32; 4] = bytemuck::pod_read_unaligned(&bytes[..16]);
        self.grow(device, queue, control[2]).unwrap();
        self.done = counting;
    }

    /// Runs op `op` (a training step), all of it or up to its update.
    fn run_op(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        views: &mut StoredViews,
        op: usize,
        update: bool,
    ) {
        let before = (op as u32).wrapping_sub(1);
        queue.write_buffer(&self.buffers.control, 0, bytemuck::bytes_of(&before));
        let mut encoder = device.create_command_encoder(&Default::default());
        self.encode_through(device, queue, &mut encoder, self.plan[op], update, views);
        queue.submit([encoder.finish()]);
        wait(device);
    }

    fn first_step(&self) -> usize {
        self.plan
            .iter()
            .position(|p| p.kind == Kind::Train)
            .unwrap()
    }
}

/// Runs `job` to the end.
fn finish(
    job: &mut TrainJob,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    views: &mut StoredViews,
) -> (SplatCloud, TrainReport) {
    loop {
        if let Some(done) = job.step(device, queue, views).unwrap() {
            return (done.cloud, done.report);
        }
        wait(device);
    }
}

/// Five splats overlapping in front of one 64 px camera, at different
/// depths, turned every way, see-through and colored away from where the
/// kernels clamp (opacity below 0.99, colors between 0 and 1, light left
/// past them all), with a little of every SH degree, and rotations not of
/// unit length. They're discs, each wide enough to reach every tile of the
/// view however it turns, so the tiles' lists of splats never change.
fn tangle() -> (SplatCloud, gw_core::views::ViewCamera) {
    let n = 5;
    let mut cloud = SplatCloud::with_capacity(n, 45);
    for i in 0..n {
        let f = i as f32;
        cloud
            .positions
            .push([(f - 2.0) * 0.06, (f * 1.7).sin() * 0.1, 0.3 - 0.15 * f]);
        cloud.scales.push([
            (0.55 + 0.03 * f).ln(),
            (0.48 - 0.02 * f).ln(),
            (0.08 + 0.01 * f).ln(),
        ]);
        let axis = Vec3::new(1.0 + f, 2.0 - f, 0.5 * f + 0.3).normalize();
        let q = glam::Quat::from_axis_angle(axis, 0.4 + 0.5 * f) * (1.1 + 0.1 * f);
        cloud.rotations.push([q.w, q.x, q.y, q.z]);
        cloud.opacities.push(-0.3 + 0.3 * f);
        cloud.sh_dc.push([
            0.6 * (f * 0.9).sin(),
            0.6 * (f * 1.4 + 1.0).cos(),
            0.6 * (f * 0.6 + 2.0).sin(),
        ]);
        cloud
            .sh_rest
            .extend((0..45).map(|k| 0.06 * ((k as f32 + 1.0) * (f + 1.3)).sin()));
    }
    let eye = Vec3::new(0.4, -0.5, 2.6);
    let camera = gw_core::views::ViewCamera::look_to(eye, -eye, Vec3::Y, 0.7, 64, 64);
    (cloud, camera)
}

/// A view from `camera` of `color(x, y)` at each pixel, over no surface.
fn view_of(camera: gw_core::views::ViewCamera, color: impl Fn(u32, u32) -> [u8; 4]) -> MeshView {
    let (w, h) = (camera.width, camera.height);
    MeshView {
        camera,
        pixels: (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| color(x, y))
            .collect(),
        depth: vec![f32::INFINITY; (w * h) as usize],
    }
}

/// The parameters [`a_step_s_gradients_match_finite_differences`] nudges,
/// by kind, each with how far: the position, scales, rotation, opacity,
/// SH DC, and a coefficient of each higher degree.
fn nudged() -> Vec<(&'static str, Vec<usize>, f32)> {
    let rest = |k: usize| SH + 3 * k..SH + 3 * k + 3;
    vec![
        ("position", (POSITION..POSITION + 3).collect(), 1e-3),
        ("scale", (SCALE..SCALE + 3).collect(), 2e-3),
        ("rotation", (ROTATION..ROTATION + 4).collect(), 2e-3),
        ("opacity", vec![OPACITY], 1e-2),
        ("SH DC", (SH..SH + 3).collect(), 2e-2),
        (
            "SH rest",
            rest(1).chain(rest(5)).chain(rest(11)).collect(),
            2e-2,
        ),
    ]
}

/// A training step's gradient (read from Adam's first moments, a tenth of
/// it after one step) against the loss's own change when each parameter is
/// nudged either way, measured by drawing (`evaluate`).
///
/// The target is a checker of quadrants: 1 in every channel, or black and
/// opaque, which what's drawn never crosses (no color reaches 1, and every
/// splat's is above 0), so the L1 loss is linear in what's drawn: the sum
/// of the drawn values whose target is 0, `S₀`, less the sum of those whose
/// target is 1, `S₁`, plus a constant, over the pixel count. A splat moving
/// across a quadrant's edge changes it, so its position's and rotation's
/// gradients are far larger than f32's rounding of the sums.
///
/// `evaluate` sums squared errors `E`. Against a uniform `b`, `E` differs
/// from against 1 by `(b - 1)·(2·S - (1 + b)·values)`, giving the sum of
/// every value `S`; against the checker it differs from against `b` by
/// `2·b·S - 2·S₁ - Σ(b² - target²)`.
///
/// The kernels are built without the cutoff below which a splat isn't
/// drawn into a pixel (1/255): the gradient leaves it out, as 3DGS's does,
/// but with it the sums jump as a splat's faint edge crosses pixels, which
/// puts the position's, scales' and rotation's a few percent off.
#[test]
fn a_step_s_gradients_match_finite_differences() {
    let Some((device, queue)) = device() else {
        return;
    };
    let (cloud, camera) = tangle();
    let b = 128.0 / 255.0;
    let half = camera.width / 2;
    let lit = |x: u32, y: u32| (x < half) == (y < half);
    let checker = view_of(
        camera,
        |x, y| if lit(x, y) { [255; 4] } else { [0, 0, 0, 255] },
    );
    let mut targets = StoredViews::new(&device, &queue, std::slice::from_ref(&checker));
    let mut ones = StoredViews::new(&device, &queue, &[view_of(camera, |_, _| [255; 4])]);
    let mut halves = StoredViews::new(&device, &queue, &[view_of(camera, |_, _| [128; 4])]);
    // Σ(b² - target²) over every value of the checker.
    let ones_in_checker = checker
        .pixels
        .iter()
        .flatten()
        .filter(|&&v| v == 255)
        .count() as f64;
    let values = 4.0 * f64::from(camera.width * camera.height);
    let constant = values * b * b - ones_in_checker;

    let settings = TrainSettings { steps: 1 };
    let mut job = TrainJob::new(&device, &cloud, &[camera], &settings).unwrap();
    job.count(&device, &queue, &mut targets);
    // Every splat drawn into every pixel of the tiles it reaches.
    let cutoff = "const MIN_ALPHA: f32 = 1.0 / 255.0;";
    let source = include_str!("../train.wgsl");
    assert!(source.contains(cutoff));
    job.kernels = Kernels::from_source(
        &device,
        &source.replace(cutoff, "const MIN_ALPHA: f32 = 0.0;"),
    );
    job.groups = Groups::new(&device, &job.kernels, &job.buffers, &job.sort);
    let measure = job
        .plan
        .iter()
        .position(|p| p.kind == Kind::Measure)
        .unwrap();
    let tiles = job.setup.tiles as usize;
    // What the loss's linearity rests on: colors (`projected`: three vec4s
    // a splat, the color in the third) between 0 and 1.
    job.run_op(&device, &queue, &mut targets, measure, false);
    let projected = read(&device, &queue, &job.buffers.projected);
    for splat in projected.chunks(12) {
        assert!(
            splat[8..11].iter().all(|c| (0.05..0.95).contains(c)),
            "{splat:?}"
        );
    }
    // The loss, but for a constant, times the pixel count.
    let mut loss = |job: &TrainJob| {
        let [e_checker, e1, eb] = [&mut targets, &mut ones, &mut halves].map(|views| {
            job.run_op(&device, &queue, views, measure, false);
            let partials = read(&device, &queue, &job.buffers.partials);
            partials[..2 * tiles]
                .chunks(2)
                .map(|p| f64::from(p[0]))
                .sum::<f64>()
        });
        let all = ((e1 - eb) / (b - 1.0) + (1.0 + b) * values) / 2.0;
        let on_ones = (2.0 * b * all - (e_checker - eb) - constant) / 2.0;
        all - 2.0 * on_ones
    };

    let n = cloud.len();
    let params = by_parameter(&to_params(&cloud));
    let set = |k: usize, i: usize, v: f32| {
        queue.write_buffer(
            &job.buffers.params,
            ((k * n + i) * 4) as u64,
            bytemuck::bytes_of(&v),
        );
    };
    let pixels = f64::from(camera.width * camera.height);
    let mut differences = Vec::new();
    for (name, ks, eps) in nudged() {
        let mut numeric = Vec::new();
        for &k in &ks {
            for i in 0..n {
                let v = params[k * n + i];
                set(k, i, v + eps);
                let up = loss(&job);
                set(k, i, v - eps);
                let down = loss(&job);
                set(k, i, v);
                numeric.push((up - down) / (2.0 * f64::from(eps) * pixels));
            }
        }
        differences.push((name, ks, numeric));
    }

    job.run_op(&device, &queue, &mut targets, job.first_step(), true);
    let moments = read(&device, &queue, &job.buffers.first);
    let mut errors = Vec::new();
    for (name, ks, numeric) in differences {
        let analytic: Vec<f64> = ks
            .iter()
            .flat_map(|&k| (0..n).map(move |i| k * n + i))
            .map(|at| f64::from(moments[at]) / f64::from(1.0 - BETA1))
            .collect();
        let size = norm(analytic.iter().copied());
        assert!(size > 0.0, "{name}: no gradient");
        let error = norm(numeric.iter().zip(&analytic).map(|(a, b)| a - b)) / size;
        eprintln!("{name}: relative error {error:.2e}");
        errors.push((name, error));
    }
    for &(name, error) in &errors {
        assert!(error < 3e-3, "{name}: relative error {error} {errors:?}");
    }
}

/// The L2 norm.
fn norm(v: impl Iterator<Item = f64>) -> f64 {
    v.map(|x| x * x).sum::<f64>().sqrt()
}

/// Training from gray, half-opaque splats too large and out of place
/// reaches the checker, and gets closer to it than the grid it's drawn
/// from, whose splats blur its edges.
#[test]
fn training_recovers_the_checker_from_views_of_it() {
    let Some((device, queue)) = device() else {
        return;
    };
    let truth = grid();
    let views = checker_views();
    let mut stored = StoredViews::new(&device, &queue, &views);
    let cameras = cameras_of(&views);
    let mut measure = |cloud: &SplatCloud, steps| {
        let mut job = TrainJob::new(&device, cloud, &cameras, &TrainSettings { steps }).unwrap();
        finish(&mut job, &device, &queue, &mut stored)
    };
    let (trained, report) = measure(&disturbed(&truth), 400);
    let (_, grid) = measure(&truth, 1);
    eprintln!("{report:?}, the grid {:.2} dB", grid.before);
    assert_eq!(report.held_out, 2);
    assert_eq!(trained.len(), truth.len());
    assert!(report.after > report.before + 4.0, "{report:?}");
    assert!(report.after > grid.before + 2.0, "{report:?} {grid:?}");
}

/// Trained against views of other splats ([`SplatViews`]), splats too
/// large, out of place and gray come to look like those: as they do
/// against views of the checker (above), and closer than at the start by
/// far. Many views a submission, each writing the renderer's uniforms
/// through the queue: the job submits before each, or all of a
/// submission's views would be drawn from its last camera.
#[test]
fn training_against_views_of_splats_recovers_them() {
    let Some((device, queue)) = device() else {
        return;
    };
    let truth = grid();
    let cameras = cameras_of(&checker_views());
    let mut views = super::super::SplatViews::new(&device, &queue, &truth, cameras).unwrap();
    let settings = TrainSettings { steps: 400 };
    let mut job = TrainJob::new(&device, &disturbed(&truth), views.cameras(), &settings).unwrap();
    let trained = loop {
        if let Some(done) = job.step(&device, &queue, &mut views).unwrap() {
            break done;
        }
        wait(&device);
    };
    let report = trained.report;
    eprintln!("{report:?}");
    assert_eq!(trained.cloud.len(), truth.len());
    assert!(report.after > report.before + 6.0, "{report:?}");
    assert!(report.after > 25.0, "{report:?}");
}

/// Training keeps the splats' SH degree: a degree-0 cloud comes back
/// with no view-dependent color, as a document's splats can't gain any.
/// And it says which splats it hands back.
#[test]
fn training_keeps_the_sh_degree_and_says_what_it_kept() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut flat = disturbed(&grid());
    flat.sh_rest.clear();
    flat.sh_rest_count = 0;
    let views = checker_views();
    let mut stored = StoredViews::new(&device, &queue, &views);
    let settings = TrainSettings { steps: 50 };
    let mut job = TrainJob::new(&device, &flat, &cameras_of(&views), &settings).unwrap();
    let trained = loop {
        if let Some(done) = job.step(&device, &queue, &mut stored).unwrap() {
            break done;
        }
        wait(&device);
    };
    assert_eq!(trained.cloud.sh_rest_count, 0);
    assert!(trained.cloud.sh_rest.is_empty());
    assert_eq!(trained.kept.len(), trained.cloud.len());
    assert!(trained.kept.is_sorted() && trained.kept.iter().all(|&i| (i as usize) < flat.len()));
}

/// The pairs `cloud` makes on the first training step against `views`, and
/// on the first measurement.
fn pairs(cloud: &SplatCloud, views: &[MeshView]) -> [u32; 2] {
    let (device, queue) = device().expect("checked by the caller");
    let settings = TrainSettings { steps: 1 };
    let mut stored = StoredViews::new(&device, &queue, views);
    let mut job = TrainJob::new(&device, cloud, &cameras_of(views), &settings).unwrap();
    job.count(&device, &queue, &mut stored);
    let mut run = |op| {
        job.run_op(&device, &queue, &mut stored, op, false);
        read(&device, &queue, &job.buffers.control)[1].to_bits()
    };
    let measure = job
        .plan
        .iter()
        .position(|p| p.kind == Kind::Measure)
        .unwrap();
    [run(job.first_step()), run(measure)]
}

/// Training leaves out the splats behind the surface each view sees, and
/// only those; measuring draws them all, as the viewer does. (Drawn, the
/// far side of a closed surface shows through a see-through splat in front,
/// and with colors alike a splat there turns see-through for no cost.)
#[test]
fn training_leaves_out_what_the_mesh_hides() {
    if device().is_none() {
        return;
    }
    let front = grid();
    // The whole plane as the surface, past the square too, so that the
    // grid behind it is hidden from every side.
    let mut views = checker_views();
    for view in &mut views {
        view.depth = plane_hits(&view.camera)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
    }
    let mut both = front.clone();
    let mut back = front.clone();
    for p in &mut back.positions {
        p[2] -= 1.0;
    }
    both.append(&back);
    let [front_trained, front_measured] = pairs(&front, &views);
    let [trained, measured] = pairs(&both, &views);
    assert_eq!(trained, front_trained);
    assert!(
        measured > front_measured + front_measured / 2,
        "{measured} {front_measured}"
    );
}

/// A million splats on a unit sphere, about as a bake spaces them, and
/// eight 1024 px views of it.
fn sphere() -> (SplatCloud, Vec<MeshView>) {
    let n = 1_000_000;
    let mut cloud = SplatCloud::with_capacity(n, 45);
    let golden = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    let spacing = (4.0 * std::f32::consts::PI / n as f32).sqrt();
    for i in 0..n {
        let y = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
        let r = (1.0 - y * y).sqrt();
        let phi = i as f32 * golden;
        let p = Vec3::new(r * phi.cos(), y, r * phi.sin());
        cloud.positions.push(p.to_array());
        let s = (0.7 * spacing).ln();
        cloud.scales.push([s, s, s - 2.3]);
        let q = glam::Quat::from_rotation_arc(Vec3::Z, p);
        cloud.rotations.push([q.w, q.x, q.y, q.z]);
        cloud.opacities.push(2.0);
        cloud.sh_dc.push([0.3 * p.x, 0.3 * p.y, 0.3 * p.z]);
        cloud.sh_rest.extend([0.0; 45]);
    }
    let views = (0..8)
        .map(|i| {
            let a = i as f32 * 0.8;
            let dir = Vec3::new(a.cos() * 0.8, 0.6, a.sin() * 0.8).normalize();
            let camera =
                gw_core::views::ViewCamera::look_to(dir * 3.0, -dir, Vec3::Y, 0.7, 1024, 1024);
            MeshView {
                camera,
                pixels: vec![[128, 100, 80, 255]; 1024 * 1024],
                depth: vec![f32::INFINITY; 1024 * 1024],
            }
        })
        .collect();
    (cloud, views)
}

/// How long each stage of a training step takes at the panel's default
/// size, each line with the stages before it: where to look when making
/// it faster.
#[test]
#[ignore = "a benchmark: prints how long a step's stages take at a million splats"]
fn timing_a_step_at_a_million_splats() {
    let Some((device, queue)) = device() else {
        return;
    };
    let (cloud, views) = sphere();
    let settings = TrainSettings { steps: 1 };
    let mut stored = StoredViews::new(&device, &queue, &views);
    let mut job = TrainJob::new(&device, &cloud, &cameras_of(&views), &settings).unwrap();
    job.count(&device, &queue, &mut stored);
    let op = job.first_step();
    let view = job.plan[op].view;
    eprintln!("room for {} pairs", job.setup.capacity);
    let mut time = |label: &str, kind: Kind, update: bool| {
        let reps = 20;
        wait(&device);
        let start = std::time::Instant::now();
        for _ in 0..reps {
            // The op index moves on with each: set it back.
            let before = (op as u32).wrapping_sub(1);
            queue.write_buffer(&job.buffers.control, 0, bytemuck::bytes_of(&before));
            let mut encoder = device.create_command_encoder(&Default::default());
            let op = Planned { kind, view };
            job.encode_through(&device, &queue, &mut encoder, op, update, &mut stored);
            queue.submit([encoder.finish()]);
        }
        wait(&device);
        let ms = start.elapsed().as_secs_f64() * 1e3 / f64::from(reps);
        eprintln!("{label}: {ms:.2} ms");
    };
    time("projecting, emitting pairs", Kind::Count, false);
    time("+ sorting, drawing", Kind::Measure, false);
    time(
        "+ drawing, backward pass (not measuring)",
        Kind::Train,
        false,
    );
    time("+ updating", Kind::Train, true);
}

#[test]
fn every_measurement_follows_a_count_of_its_view() {
    // Training grows the splats, so the pairs are counted again before the
    // measurement after it: one whose pairs overflowed would leave some out.
    let (plan, ..) = plan(20, 50);
    let ends = count_ends(&plan);
    for (i, op) in plan
        .iter()
        .enumerate()
        .filter(|(_, p)| p.kind == Kind::Measure)
    {
        let counted = ends
            .iter()
            .rev()
            .find(|&&e| e <= i)
            .expect("a count before");
        let run = plan[..*counted]
            .iter()
            .rev()
            .take_while(|p| p.kind == Kind::Count);
        assert!(run.clone().any(|p| p.view == op.view), "op {i}");
        assert!(plan[*counted..i].iter().all(|p| p.kind == Kind::Measure));
    }
}
