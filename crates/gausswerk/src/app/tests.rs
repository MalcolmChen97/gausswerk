//! End-to-end UI tests: the real app, rendered headlessly with wgpu, driven by
//! simulated mouse and keyboard input through `egui_kittest`.
//!
//! Set `GAUSSWERK_TEST_SHOTS=<dir>` to save the rendered frames as PNGs.
//!
//! The tests are in a module per area (`tests/*.rs`); this file holds the
//! helpers more than one area uses (the harness, input, pixels), which the
//! areas see through `use super::*`. A helper one area uses stays there.

use std::sync::Arc;

use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use glam::Vec3;
use gw_core::{
    Document, Edit, Faces, Layer, LayerChange, LayerContent, NewLayer, SelectionMode,
    SelectionShape, SplatCloud, Splats, faces,
};
use gw_plugin_api::{Job, JobHandle, JobOutcome, JobOutput, StrokeUse, icons};
use gw_render::{Projection, UpAxis, wgpu};

use super::persisted::{Persisted, STORAGE_KEY};
use super::picking::{Pick, PickUse};
use super::*;
use crate::loader::{Content, LoadMode, Loaded};

// The macros come before the modules: `macro_rules!` macros are seen only
// by the code after them (in this file and the modules declared below it),
// unlike functions.

/// What the `Option` `$option` holds, or the end of the test, saying why,
/// when it holds nothing: by default for want of a GPU (the harnesses are
/// `None` without one).
macro_rules! or_skip {
    ($option:expr) => {
        or_skip!($option, "no GPU adapter")
    };
    ($option:expr, $why:expr) => {
        match $option {
            Some(value) => value,
            None => {
                eprintln!("{}; skipping", $why);
                return;
            }
        }
    };
}

/// The real-scene variable `$name` (`docs/notes/testing.md`), or the end of
/// the test when it isn't set.
macro_rules! scene_var {
    ($name:literal) => {
        or_skip!(std::env::var($name).ok(), concat!($name, " not set"))
    };
}

mod camera;
mod capture;
mod crop;
mod forms;
mod keys;
mod layers;
mod lighting;
mod measure;
mod meshes;
mod opening;
mod output;
mod picked_files;
mod rails;
mod recipes;
#[cfg(feature = "wasm-plugins")]
mod sandboxed_commands;
#[cfg(feature = "wasm-plugins")]
mod sandboxed_plugins;
mod sections;
mod selection;
mod shell;
mod third_party_plugins;
mod tools;
mod transform;

impl GausswerkApp {
    /// A mesh layer of `scene`, as opening the file `name` makes.
    pub(super) fn mesh_layer(&self, name: &str, scene: gw_core::mesh::MeshScene) -> Layer {
        gw_plugin_api::mesh_layer(files::file_stem(name), scene, self.up_axis())
    }

    /// Adds `layer`, a mesh layer made for a test, to the scene.
    pub(super) fn import_mesh_layer(&mut self, name: String, layer: Layer) {
        if !self.can_edit() {
            return;
        }
        let settings = LayerChange::settings_of(&layer);
        let Layer {
            name: layer_name,
            content: LayerContent::Mesh(scene),
            ..
        } = layer
        else {
            return;
        };
        let add = Edit::AddLayer {
            name: layer_name,
            content: NewLayer::Mesh(scene),
            settings,
            select: false,
        };
        self.edit(format!("Import {name}"), add);
    }
}

/// A 100 × 100 grid of small splats in the z = 0 plane, x and y in [-1, 1].
fn grid_cloud() -> SplatCloud {
    let n = 100;
    let mut cloud = SplatCloud::with_capacity(n * n, 0);
    for j in 0..n {
        for i in 0..n {
            let x = i as f32 / (n - 1) as f32 * 2.0 - 1.0;
            let y = j as f32 / (n - 1) as f32 * 2.0 - 1.0;
            cloud.positions.push([x, y, 0.0]);
            cloud.scales.push([0.006f32.ln(); 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(3.0);
            cloud.sh_dc.push([0.0; 3]);
        }
    }
    cloud
}

/// A file dropped on the window: only its path.
#[derive(Debug)]
pub(super) struct DroppedPath(std::path::PathBuf);

impl DroppedPath {
    pub(super) fn handle(path: &std::path::Path) -> egui::DroppedFileHandle {
        std::sync::Arc::new(Self(path.to_owned()))
    }
}

impl egui::DroppedFile for DroppedPath {
    fn path(&self) -> &std::path::Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

/// kittest prefers software rasterizers for reproducible snapshots, but those
/// take tens of seconds per frame to JIT our shaders. Prefer real GPUs (and
/// Vulkan, whose shader compilation is fast); fall back to software.
fn hardware_first_setup() -> eframe::egui_wgpu::WgpuSetup {
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew};
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    let backends = &mut setup.instance_descriptor.backends;
    backends.remove(wgpu::Backends::BROWSER_WEBGPU);
    // Each harness's render state holds the instance's adapters, GL's among
    // them even when the app runs on another backend. On Linux, dropping a
    // GL adapter makes its EGL context current, which fails (`BadAccess`)
    // while another test's thread has it current: tests then panic at
    // random as they finish. So no GL, unless WGPU_BACKEND asks for it alone.
    if *backends != wgpu::Backends::GL {
        backends.remove(wgpu::Backends::GL);
    }
    setup.native_adapter_selector = Some(std::sync::Arc::new(|adapters, _surface| {
        let rank = |a: &&wgpu::Adapter| {
            let info = a.get_info();
            let device = match info.device_type {
                wgpu::DeviceType::DiscreteGpu => 0,
                wgpu::DeviceType::IntegratedGpu => 1,
                wgpu::DeviceType::Cpu => 3,
                _ => 2,
            };
            (device, info.backend != wgpu::Backend::Vulkan)
        };
        adapters
            .iter()
            .min_by_key(rank)
            .cloned()
            .ok_or_else(|| "no adapter".to_owned())
    }));
    // Same limits as the real app, so large scenes fit.
    crate::request_device_capabilities(&mut setup);
    WgpuSetup::CreateNew(setup)
}

/// The `.gwproj` format, as the app's plugins registered it: tests reach
/// plugins through the registry, as the app does, not by their types.
fn gwproj() -> std::sync::Arc<dyn gw_plugin_api::ProjectFormat> {
    super::plugins::registry()
        .project_formats()
        .iter()
        .find(|f| f.extensions().contains(&gw_io::project::EXTENSION))
        .expect("the File Formats plugin registers .gwproj")
        .clone()
}

/// Builds the app with a GPU, or returns `None` on machines without one.
fn harness() -> Option<Harness<'static, GausswerkApp>> {
    harness_with(grid_cloud())
}

/// The device every test's app renders with, made by the first test to ask
/// (`None` on machines without a GPU). Tests run in parallel, and NVIDIA's
/// Vulkan driver sometimes deadlocks when a device is created while other
/// threads create or use theirs, so no test makes its own.
fn shared_gpu() -> Option<eframe::egui_wgpu::WgpuSetup> {
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupExisting};
    // `OnceLock` runs the setup once; threads asking meanwhile wait for it.
    static GPU: std::sync::OnceLock<Option<WgpuSetupExisting>> = std::sync::OnceLock::new();
    let gpu = GPU.get_or_init(|| {
        // What `hardware_first_setup` would have the harness create.
        let WgpuSetup::CreateNew(setup) = hardware_first_setup() else {
            unreachable!("it describes a new device");
        };
        let backends = setup.instance_descriptor.backends;
        let instance = wgpu::Instance::new(setup.instance_descriptor);
        let adapters = pollster::block_on(instance.enumerate_adapters(backends));
        let select = setup.native_adapter_selector.as_ref()?;
        let adapter = select(&adapters, None).ok()?;
        let descriptor = (setup.device_descriptor)(&adapter);
        #[expect(own_gpu_device, reason = "this is the test device the others share")]
        let (device, queue) = pollster::block_on(adapter.request_device(&descriptor)).ok()?;
        Some(WgpuSetupExisting {
            instance,
            adapter,
            device,
            queue,
        })
    });
    // The clones are handles to the same device.
    gpu.clone().map(WgpuSetup::Existing)
}

/// The app as it starts, with nothing open, in the default (Floating) theme.
/// The window is tall enough for the tools rail to show every built-in tool;
/// an options bar wider than the viewport scrolls (`scroll_into_view`): a
/// button scrolled out of sight still has its rect, and a click there lands
/// on what covers it.
fn empty_harness() -> Option<Harness<'static, GausswerkApp>> {
    empty_harness_of(crate::Gausswerk::default())
}

/// [`empty_harness`], with `app`'s plugins.
fn empty_harness_of(app: crate::Gausswerk) -> Option<Harness<'static, GausswerkApp>> {
    let mut harness = Harness::builder()
        .with_size([1200.0, 800.0])
        .wgpu_setup(shared_gpu()?)
        .build_eframe(|cc| GausswerkApp::new(cc, app.registry));
    harness.set_render_every_step(true);
    Some(harness)
}

fn harness_with(cloud: SplatCloud) -> Option<Harness<'static, GausswerkApp>> {
    harness_of(crate::Gausswerk::default(), cloud)
}

/// [`harness_with`], with `app`'s plugins.
fn harness_of(app: crate::Gausswerk, cloud: SplatCloud) -> Option<Harness<'static, GausswerkApp>> {
    let mut harness = empty_harness_of(app)?;
    harness.state_mut().set_cloud("test".into(), cloud);
    // The grid and orientation overlays would show up in pixel checks (and
    // the view cube take clicks); their own tests turn them on.
    let view = &mut harness.state_mut().session.shared.view_settings;
    view.grid = false;
    view.origin_axes = false;
    view.view_cube = false;
    // Look at the grid face-on.
    let camera = &mut harness.state_mut().camera;
    camera.pitch = 0.0;
    camera.yaw = std::f32::consts::PI;
    harness.step();
    Some(harness)
}

fn shot(harness: &mut Harness<'_, GausswerkApp>, name: &str) {
    if let Ok(dir) = std::env::var("GAUSSWERK_TEST_SHOTS") {
        let image = harness.render().expect("render");
        image
            .save(std::path::Path::new(&dir).join(format!("{name}.png")))
            .expect("save screenshot");
    }
}

/// Steps until the selection has been read back and applied.
fn settle(harness: &mut Harness<'_, GausswerkApp>) {
    for _ in 0..30 {
        harness.step();
        if harness.state().selecting.pending.is_none() {
            return;
        }
    }
    panic!("selection never finished");
}

/// Steps until the background job has finished and its edit is made.
/// Fails only once the job stops moving: its progress the same for a
/// minute. A bound on steps or on its whole time would fail a slow
/// machine, or a busy one (its work runs beside the steps, on the CPU the
/// other tests share), as well as a job that hangs.
fn finish_job(harness: &mut Harness<'_, GausswerkApp>) {
    const STILL: std::time::Duration = std::time::Duration::from_secs(60);
    let mut seen = f32::NAN;
    let mut moved = std::time::Instant::now();
    loop {
        harness.step();
        let Some((_, handle)) = harness.state().jobs.running() else {
            return;
        };
        let now = handle.fraction();
        // NaN at first, which equals nothing: the first look counts as a move.
        if now != seen {
            seen = now;
            moved = std::time::Instant::now();
        } else if moved.elapsed() > STILL {
            panic!("the job stopped moving at {:.0}%", seen * 100.0);
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Changes the scene's lighting in place, not as an edit: for setting a
/// test up. A saved scene stays saved.
fn light(app: &mut GausswerkApp, change: impl FnOnce(&mut gw_plugin_api::LightingSettings)) {
    let saved = !app.session.has_unsaved_changes();
    let doc = app.session.document_mut().expect("a scene, not shared");
    let mut lighting = doc.lighting().clone();
    change(&mut lighting);
    doc.set_lighting(lighting);
    if saved {
        app.session.mark_saved();
    }
}

fn set_modifiers(harness: &mut Harness<'_, GausswerkApp>, modifiers: Modifiers) {
    harness.event(Event::ModifiersChanged(modifiers));
    harness.step();
}

/// Changes the theme, as Preferences does.
fn set_theme(harness: &mut Harness<'_, GausswerkApp>, theme: crate::theme::Theme) {
    let ctx = harness.ctx.clone();
    harness.state_mut().appearance.set_theme(&ctx, theme);
}

/// Shows the selection in yellow, whatever the theme's color, for tests that
/// tell it by its pixels.
fn select_in_yellow(harness: &mut Harness<'_, GausswerkApp>) {
    let yellow = egui::Color32::from_rgb(255, 199, 26);
    let appearance = &mut harness.state_mut().appearance;
    appearance.set_own_selection_color(Some(yellow));
}

/// Makes the tool called `name` the active one.
fn pick_tool(harness: &mut Harness<'_, GausswerkApp>, name: &str) {
    let app = harness.state_mut();
    let i = app
        .registry
        .tools_mut()
        .iter()
        .position(|t| t.about().name == name)
        .unwrap_or_else(|| panic!("no tool {name}"));
    app.set_tool(Some(i));
    harness.step();
}

/// Left-drags from `a` to `b` over several frames.
fn drag(harness: &mut Harness<'_, GausswerkApp>, a: Pos2, b: Pos2) {
    let modifiers = harness.ctx.input(|i| i.modifiers);
    let press = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    };
    harness.event(Event::PointerMoved(a));
    harness.step();
    harness.event(press(a, true));
    harness.step();
    for k in 1..=8 {
        harness.event(Event::PointerMoved(a + (b - a) * (k as f32 / 8.0)));
        harness.step();
    }
    harness.event(press(b, false));
    harness.step();
    settle(harness);
}

fn key(harness: &mut Harness<'_, GausswerkApp>, key: Key, modifiers: Modifiers) {
    for pressed in [true, false] {
        harness.event(Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        });
    }
    harness.step();
}

fn selected(harness: &Harness<'_, GausswerkApp>) -> usize {
    harness.state().session.shared.counts.selected
}

/// eframe's storage, in memory.
#[derive(Default)]
struct MemoryStorage(std::collections::HashMap<String, String>);

impl eframe::Storage for MemoryStorage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.to_owned(), value);
    }

    fn remove_string(&mut self, key: &str) {
        self.0.remove(key);
    }

    fn flush(&mut self) {}
}

fn hidden(harness: &Harness<'_, GausswerkApp>) -> usize {
    harness.state().session.shared.counts.hidden
}

/// Opens the command palette, types `query` and runs the best match.
fn run_from_palette(harness: &mut Harness<'_, GausswerkApp>, query: &str) {
    key(harness, Key::K, Modifiers::COMMAND);
    assert!(harness.state().palette.is_open());
    harness.event(Event::Text(query.into()));
    harness.step();
    key(harness, Key::Enter, Modifiers::NONE);
    harness.step();
    assert!(!harness.state().palette.is_open());
}

/// Where a world-space point appears on screen.
fn screen_pos(harness: &Harness<'_, GausswerkApp>, world: glam::Vec3) -> Pos2 {
    let app = harness.state();
    let rect = app.viewport.rect;
    let proj = app.camera.projection_matrix(rect.width() / rect.height());
    let ndc = (proj * app.camera.view_matrix()).project_point3(world);
    pos2(
        rect.left() + (ndc.x + 1.0) * 0.5 * rect.width(),
        rect.top() + (1.0 - ndc.y) * 0.5 * rect.height(),
    )
}

/// What transform tools act on.
fn target(harness: &mut Harness<'_, GausswerkApp>) -> gw_plugin_api::TransformTarget {
    let up_frame = harness.state().camera_focus().up_frame;
    let target = harness.state_mut().session.transform_target(up_frame);
    target.expect("document loaded")
}

fn pivot(harness: &mut Harness<'_, GausswerkApp>) -> glam::Vec3 {
    target(harness).pivot
}

/// Presses at `a` and moves to `b` without releasing.
fn press_and_move(harness: &mut Harness<'_, GausswerkApp>, a: Pos2, b: Pos2) {
    let press = Event::PointerButton {
        pos: a,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    };
    harness.event(Event::PointerMoved(a));
    harness.step();
    harness.event(press);
    harness.step();
    for k in 1..=6 {
        harness.event(Event::PointerMoved(a + (b - a) * (k as f32 / 6.0)));
        harness.step();
    }
}

fn release(harness: &mut Harness<'_, GausswerkApp>, at: Pos2) {
    harness.event(Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness.step();
}

/// `'a` ties the returned document to the borrow of `harness` (the harness
/// has its own lifetime too, so Rust can't pick one on its own).
fn doc<'a>(harness: &'a Harness<'_, GausswerkApp>) -> &'a Document {
    harness.state().session.document().unwrap()
}

/// Makes `edit` as one undo step named `name`, and checks it changed
/// something.
fn make_edit(harness: &mut Harness<'_, GausswerkApp>, name: &str, edit: Edit) {
    assert!(
        harness.state_mut().edit(name, edit),
        "{name} changes nothing"
    );
}

/// The faces of every placed primitive of the document whose bits (one
/// per triangle) are set in `words`.
fn every_primitive(harness: &Harness<'_, GausswerkApp>, words: &[u32]) -> Faces {
    let placed = doc(harness).placed_primitives();
    Faces::Hits(placed.iter().map(|p| (p.key, words.to_vec())).collect())
}

/// What floats over the viewport (its bars, the instructions, the
/// command panel, the selection bar, toasts), as shown last frame, in
/// points.
fn overlays(harness: &Harness<'_, GausswerkApp>) -> Vec<egui::Rect> {
    let areas = [
        ("tool options", egui::Order::Middle),
        ("command panel", egui::Order::Middle),
        ("view bar", egui::Order::Middle),
        ("rail", egui::Order::Middle),
        ("commands rail", egui::Order::Middle),
        ("instructions", egui::Order::Middle),
        ("selection_bar", egui::Order::Middle),
        ("object_bar", egui::Order::Middle),
        ("toasts", egui::Order::Foreground),
    ];
    harness.ctx.memory(|m| {
        areas
            .iter()
            .map(|&(name, order)| egui::LayerId::new(order, egui::Id::new(name)))
            .filter(|layer| m.areas().is_visible(layer))
            .filter_map(|layer| m.area_rect(layer.id))
            .collect()
    })
}

/// Whether the pixel at `x`, `y` of a render shows the view: in the
/// viewport, off what floats over it.
fn view_pixel(harness: &Harness<'_, GausswerkApp>) -> impl Fn(u32, u32) -> bool + use<> {
    let ppp = harness.ctx.pixels_per_point();
    // A pixel in from the edges: in the Floating theme the viewport's edge
    // touches the cards' antialiased borders, and so do the overlays'.
    let view = (harness.state().viewport.rect * ppp).shrink(1.0);
    let overlays: Vec<_> = overlays(harness)
        .iter()
        .map(|r| (*r * ppp).expand(2.0))
        .collect();
    move |x, y| {
        let at = pos2(x as f32 + 0.5, y as f32 + 0.5);
        view.contains(at) && !overlays.iter().any(|r| r.contains(at))
    }
}

/// Viewport pixels that show something other than the background, off
/// what floats over it.
fn lit_pixels(harness: &mut Harness<'_, GausswerkApp>) -> usize {
    let image = harness.render().expect("render");
    let in_view = view_pixel(harness);
    image
        .enumerate_pixels()
        .filter(|&(x, y, p)| in_view(x, y) && p.0[..3].iter().any(|&c| c > 40))
        .count()
}

/// Splat count and capacity of the GPU copy.
fn gpu_size(harness: &Harness<'_, GausswerkApp>) -> (usize, usize) {
    harness
        .state()
        .with_gpu_splats(|splats, _| (splats.len(), splats.capacity()))
        .expect("GPU splats")
}

fn positions(harness: &Harness<'_, GausswerkApp>) -> Vec<[f32; 3]> {
    doc(harness).splats().positions.to_vec()
}

fn axes(harness: &mut Harness<'_, GausswerkApp>) -> glam::Quat {
    target(harness).orientation
}

/// Presses and releases the left button at `at`, without moving.
fn click_at(harness: &mut Harness<'_, GausswerkApp>, at: Pos2) {
    let press = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    harness.event(Event::PointerMoved(at));
    harness.step();
    harness.event(press(true));
    harness.step();
    harness.event(press(false));
    harness.step();
    settle(harness);
}

/// Clicks `button` at `pos` with `modifiers` held, then waits for any focus
/// pick and the camera's turn to finish.
fn click_with(
    harness: &mut Harness<'_, GausswerkApp>,
    button: PointerButton,
    pos: Pos2,
    modifiers: Modifiers,
) {
    set_modifiers(harness, modifiers);
    harness.event(Event::PointerMoved(pos));
    harness.step();
    for pressed in [true, false] {
        harness.event(Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers,
        });
    }
    harness.step();
    set_modifiers(harness, Modifiers::NONE);
    for _ in 0..200 {
        let app = harness.state();
        if app.picking.pending.is_none()
            && app.picking.focus.is_none()
            && app.picking.request.is_none()
        {
            return;
        }
        harness.step();
    }
    panic!("focus never finished");
}

/// Turns the wheel one notch up (zooming in) over `pos`, and lets egui's
/// smoothed scrolling finish.
fn wheel(harness: &mut Harness<'_, GausswerkApp>, pos: Pos2) {
    harness.event(Event::PointerMoved(pos));
    harness.step();
    harness.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, 100.0),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
    });
    for _ in 0..20 {
        harness.step();
    }
}

/// Two grids of overlapping splats, one 0.3 behind the other.
fn two_grids() -> SplatCloud {
    let n = 60;
    let mut cloud = SplatCloud::with_capacity(2 * n * n, 0);
    for z in [0.0, -0.3] {
        for j in 0..n {
            for i in 0..n {
                let x = i as f32 / (n - 1) as f32 * 2.0 - 1.0;
                let y = j as f32 / (n - 1) as f32 * 2.0 - 1.0;
                cloud.positions.push([x, y, z]);
                cloud
                    .scales
                    .push([0.03f32.ln(), 0.03f32.ln(), 0.003f32.ln()]);
                cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
                cloud.opacities.push(5.0);
                cloud.sh_dc.push([0.0; 3]);
            }
        }
    }
    cloud
}

/// A closed surface of flat splats in the z = 0 plane, x and y in [-1, 1],
/// with a square hole in the middle.
fn holed_surface() -> SplatCloud {
    let n = 60;
    let spacing = 2.0 / n as f32;
    let mut cloud = SplatCloud::with_capacity(n * n, 0);
    for j in 0..n {
        for i in 0..n {
            let x = (i as f32 + 0.5) * spacing - 1.0;
            let y = (j as f32 + 0.5) * spacing - 1.0;
            if x.abs() < 0.25 && y.abs() < 0.25 {
                continue;
            }
            cloud.positions.push([x, y, 0.0]);
            let sigma = (spacing * 0.7).ln();
            cloud.scales.push([sigma, sigma, (spacing * 0.05).ln()]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(3.0);
            cloud
                .sh_dc
                .push(gw_core::encoding::rgb_to_sh_dc(glam::Vec3::new(
                    0.7, 0.5, 0.3,
                )));
        }
    }
    cloud
}

/// Drags with `button` from `a` to `b` without first moving the pointer
/// there in a frame of its own: as when the mouse rests, then a button goes down.
fn drag_with(harness: &mut Harness<'_, GausswerkApp>, button: PointerButton, a: Pos2, b: Pos2) {
    let modifiers = harness.ctx.input(|i| i.modifiers);
    let press = |pos, pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers,
    };
    harness.event(press(a, true));
    harness.step();
    for k in 1..=8 {
        harness.event(Event::PointerMoved(a + (b - a) * (k as f32 / 8.0)));
        harness.step();
    }
    harness.event(press(b, false));
    harness.step();
}

/// A red, unlit rectangle at depth `z` spanning `x0..x1` × `y0..y1`, facing
/// both ways.
fn red_quad(x0: f32, x1: f32, y0: f32, y1: f32, z: f32) -> gw_core::mesh::MeshScene {
    use gw_core::mesh::{Material, Mesh, MeshScene, Primitive};
    let material = Material {
        name: "red".into(),
        base_color: [1.0, 0.0, 0.0, 1.0],
        unlit: true,
        double_sided: true,
        ..Default::default()
    };
    let p = Primitive::new(
        vec![[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]],
        None,
        vec![0, 1, 2, 0, 2, 3],
        std::sync::Arc::new(material),
    );
    MeshScene::single(Mesh::new("quad", vec![p]))
}

/// The rendered color at a point of the window.
fn pixel_at(harness: &mut Harness<'_, GausswerkApp>, pos: Pos2) -> [u8; 4] {
    let image = harness.render().expect("render");
    let p = pos * harness.ctx.pixels_per_point();
    image.get_pixel(p.x as u32, p.y as u32).0
}

fn is_red(p: [u8; 4]) -> bool {
    p[0] > 180 && p[1] < 60 && p[2] < 60
}

/// A UV sphere of radius `r` around `center`, with smooth normals.
fn sphere(center: glam::Vec3, r: f32, material: gw_core::mesh::Material) -> gw_core::mesh::Mesh {
    use gw_core::mesh::{Mesh, Primitive};
    let (rings, segments) = (24u32, 48u32);
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    for i in 0..=rings {
        let theta = std::f32::consts::PI * i as f32 / rings as f32;
        for j in 0..=segments {
            let phi = std::f32::consts::TAU * j as f32 / segments as f32;
            let n = glam::Vec3::new(
                theta.sin() * phi.cos(),
                theta.cos(),
                theta.sin() * phi.sin(),
            );
            positions.push((center + n * r).to_array());
            normals.push(n.to_array());
        }
    }
    let mut indices = Vec::new();
    let row = segments + 1;
    for i in 0..rings {
        for j in 0..segments {
            let (a, b) = (i * row + j, (i + 1) * row + j);
            indices.extend([a, a + 1, b, b, a + 1, b + 1]);
        }
    }
    let p = Primitive::new(
        positions,
        Some(normals),
        indices,
        std::sync::Arc::new(material),
    );
    Mesh::new("sphere", vec![p])
}

/// Flat red splats on a sphere of radius `r` around the origin, facing out.
fn splat_sphere(r: f32, count: usize) -> SplatCloud {
    let mut cloud = SplatCloud::with_capacity(count, 0);
    let spacing = (4.0 * std::f32::consts::PI * r * r / count as f32).sqrt();
    for n in gw_core::sampling::sphere_directions(count) {
        let rot = glam::Quat::from_rotation_arc(glam::Vec3::Z, n);
        cloud.positions.push((n * r).into());
        cloud
            .scales
            .push([spacing * 0.7, spacing * 0.7, spacing * 0.05].map(f32::ln));
        cloud.rotations.push([rot.w, rot.x, rot.y, rot.z]);
        cloud.opacities.push(3.0);
        cloud
            .sh_dc
            .push(gw_core::encoding::rgb_to_sh_dc(glam::Vec3::X));
    }
    cloud
}

/// Picks `label` (a tool's name and key, or a command's name and "…") on
/// its rail.
fn rail_pick(harness: &mut Harness<'_, GausswerkApp>, label: &str) {
    harness.get_by_label(label).click();
    harness.run_steps(2);
}

/// Shows the panel `title`: a section unfolds, a page or a command opens
/// (whose first frame is a sizing pass, so two steps).
fn open_panel(harness: &mut Harness<'_, GausswerkApp>, title: &str) {
    let app = harness.state_mut();
    let panels = panel_infos(&mut app.registry);
    let panel = panels.iter().find(|p| p.title == title);
    app.show_panel(&panel.unwrap_or_else(|| panic!("no panel {title}")).id);
    settle_plugins(harness);
}

/// Types `value` into the drag value showing `now` (a slider's): focused,
/// it selects its text, so the typing replaces it.
fn set_drag_value(harness: &mut Harness<'_, GausswerkApp>, now: f32, value: f32) {
    let shows = |node: &egui_kittest::Node<'_>| {
        node.value()
            .and_then(|v| v.split_whitespace().next()?.parse::<f32>().ok())
            .is_some_and(|v| (v - now).abs() < 1e-3)
    };
    harness
        .get_all_by_role(egui::accesskit::Role::SpinButton)
        .find(|node| shows(node))
        .unwrap_or_else(|| panic!("no drag value shows {now}"))
        .focus();
    harness.step();
    harness
        .get_all_by_role(egui::accesskit::Role::SpinButton)
        .find(|node| shows(node))
        .expect("still there")
        .type_text(&value.to_string());
    harness.step();
    key(harness, Key::Enter, Modifiers::NONE);
    harness.step();
}

/// Opens the active layer's ⋯ menu under the layer list (a menu's first
/// frame only measures it: its buttons are disabled).
fn open_layer_menu(harness: &mut Harness<'_, GausswerkApp>) {
    harness
        .get_by_label(gw_plugin_api::icons::DOTS_THREE)
        .click();
    harness.run_steps(2);
}

/// Scrolls the widget `find` gives into view (Properties holds several
/// sections, more than the small test window shows), waiting out the
/// scroll's animation.
fn scroll_into_view(
    harness: &mut Harness<'_, GausswerkApp>,
    find: impl for<'n> Fn(&'n Harness<'_, GausswerkApp>) -> egui_kittest::Node<'n>,
) {
    find(harness).scroll_to_me();
    harness.run_steps(30);
}

/// Where the egui area `id` (a bar, a rail or a panel over the viewport)
/// was drawn last.
fn area(harness: &Harness<'_, GausswerkApp>, id: &str) -> egui::Rect {
    (harness.ctx)
        .memory(|m| m.area_rect(egui::Id::new(id)))
        .unwrap_or_else(|| panic!("no area {id}"))
}

/// Double-clicks at `at`. The test's frames take longer than a double click
/// may, so the delay allowed between its clicks goes up first.
fn double_click(harness: &mut Harness<'_, GausswerkApp>, at: Pos2) {
    harness
        .ctx
        .options_mut(|o| o.input_options.max_double_click_delay = 3.0);
    harness.event(Event::PointerMoved(at));
    harness.step();
    for _ in 0..2 {
        for pressed in [true, false] {
            harness.event(Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        harness.step();
    }
}

/// A path of the test's own in the temp folder, `name` apart from other
/// runs' by the process id. Tests running at once use different names.
fn temp_path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("gausswerk_test_{}_{name}", std::process::id()))
}

/// The real-scene number `name`, or `default` when it isn't set.
fn scene_number(name: &str, default: f32) -> f32 {
    std::env::var(name).map_or(default, |v| v.parse().expect(name))
}

/// Sets the scene's up axis to `GAUSSWERK_TEST_UP` (`+y`, `-y`, `+z` or
/// `-z`) when it's set.
fn scene_up(harness: &mut Harness<'_, GausswerkApp>) {
    if let Ok(up) = std::env::var("GAUSSWERK_TEST_UP") {
        let labels = ["+y", "-y", "+z", "-z"];
        let i = (labels.iter())
            .position(|l| *l == up)
            .expect("+y, -y, +z or -z");
        let up = UpAxis::ALL[i];
        let app = harness.state_mut();
        app.edit("Set Up Axis", Edit::SetUpAxis { up });
        app.sync_gpu();
    }
}

/// The 3DGS PLY at `path`, a real scene's.
fn scene_ply(path: &str) -> SplatCloud {
    gw_io::read_splat_ply(&std::fs::read(path).unwrap()).unwrap()
}

/// The app with the project at `path` open, in a window large enough for a
/// real scene's panels; `None` without a GPU.
fn project_harness(path: &str) -> Option<Harness<'static, GausswerkApp>> {
    let file = gw_plugin_api::SourceFile::at(path.as_ref()).unwrap();
    let project = gwproj().read(&file, &gw_io::mesh::no_files).unwrap();
    let mut harness = harness()?;
    harness.set_size(egui::vec2(1600.0, 1000.0));
    (harness.state_mut()).open_project("scene".into(), Some(path.into()), project);
    Some(harness)
}

/// Closes the command `id` if it's open, bringing the sections back.
fn close_command(harness: &mut Harness<'_, GausswerkApp>, id: &str) {
    let panel = &mut harness.state_mut().command_panel;
    if panel.command() == Some(id) {
        panel.close_command();
    }
    harness.step();
}

/// Steps until the loader has finished its file jobs.
fn finish_files(harness: &mut Harness<'_, GausswerkApp>) {
    for _ in 0..500 {
        harness.step();
        if !harness.state().loader.is_busy() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the file job never finished");
}

/// A primary click at `pos`, then frames until the picks it asked for have
/// been answered.
fn click_and_pick(harness: &mut Harness<'_, GausswerkApp>, pos: Pos2, modifiers: Modifiers) {
    harness.event(Event::PointerMoved(pos));
    harness.step();
    for pressed in [true, false] {
        harness.event(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        });
    }
    wait_for_picks(harness);
}

/// Steps until no pick is out, then once more for the tool to read it,
/// and on until a sandboxed tool has answered it.
fn wait_for_picks(harness: &mut Harness<'_, GausswerkApp>) {
    for _ in 0..200 {
        harness.step();
        let app = harness.state();
        if app.picking.pending.is_none()
            && app.picking.queued.is_none()
            && app.picking.request.is_none()
            && !app.sampling.is_busy()
        {
            // The tool reads the answer in its next frame.
            harness.step();
            settle_plugins(harness);
            return;
        }
    }
    panic!("the pick never finished");
}

/// Steps until the sandboxed plugins have answered their calls and the app
/// has done what they asked (their edits, marks, options and sections,
/// each asked for in a call of its own): a call's answer is read the frame
/// after it's asked for, and may lead to more calls.
fn settle_plugins(harness: &mut Harness<'_, GausswerkApp>) {
    for _ in 0..4 {
        #[cfg(feature = "wasm-plugins")]
        gw_plugin_wasm::wait_for_calls();
        harness.step();
    }
}

/// Viewport pixels whose color is close to `color` (sRGB).
fn pixels_near(harness: &mut Harness<'_, GausswerkApp>, color: [f32; 3]) -> usize {
    let image = harness.render().expect("render");
    let in_view = view_pixel(harness);
    let target = color.map(|c| c * 255.0);
    image
        .enumerate_pixels()
        .filter(|&(x, y, p)| {
            in_view(x, y) && (0..3).all(|i| (f32::from(p.0[i]) - target[i]).abs() < 40.0)
        })
        .count()
}

/// The example sandboxed plugin (`plugins/wasm-example`), built once per
/// test run; `None` without the `wasm32-wasip2` target.
/// (`pub(super)`: `sandboxed.rs`'s tests use it too.)
#[cfg(feature = "wasm-plugins")]
pub(super) fn wasm_example() -> Option<&'static std::path::Path> {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    static BUILT: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    BUILT
        .get_or_init(|| {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
            let sysroot = Command::new(rustc)
                .args(["--print", "sysroot"])
                .output()
                .ok()?;
            let sysroot = String::from_utf8(sysroot.stdout).ok()?;
            if !Path::new(sysroot.trim())
                .join("lib/rustlib/wasm32-wasip2")
                .exists()
            {
                eprintln!("the wasm32-wasip2 target isn't installed; skipping");
                return None;
            }
            let target_dir = root.join("target/wasm-example-tests");
            let status = Command::new(env!("CARGO"))
                .args(["build", "--release", "--target", "wasm32-wasip2"])
                .arg("--manifest-path")
                .arg(root.join("plugins/wasm-example/Cargo.toml"))
                .arg("--target-dir")
                .arg(&target_dir)
                .status()
                .expect("cargo runs");
            assert!(status.success(), "the example plugin builds");
            Some(target_dir.join("wasm32-wasip2/release/gw_wasm_example.wasm"))
        })
        .as_deref()
}
