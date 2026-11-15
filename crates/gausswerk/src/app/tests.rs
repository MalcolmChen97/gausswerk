//! End-to-end UI tests: the real app, rendered headlessly with wgpu, driven by
//! simulated mouse and keyboard input through `egui_kittest`.
//!
//! Set `GAUSSWERK_TEST_SHOTS=<dir>` to save the rendered frames as PNGs.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;

use super::persisted::{Persisted, STORAGE_KEY};
use super::picking::{Pick, PickUse};
use super::*;
use glam::Vec3;
use gw_core::faces;
use gw_core::{DepthLimit, SelectionChange, SelectionMode, SelectionShape};
use gw_plugin_api::{Job, JobHandle, JobOutcome, JobOutput, StrokeUse, icons};
use gw_render::wgpu;
use gw_render::{Projection, UpAxis};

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

/// kittest prefers software rasterizers for reproducible snapshots, but those
/// take tens of seconds per frame to JIT our shaders. Prefer real GPUs (and
/// Vulkan, whose shader compilation is fast); fall back to software.
fn hardware_first_setup() -> eframe::egui_wgpu::WgpuSetup {
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew};
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    setup
        .instance_descriptor
        .backends
        .remove(wgpu::Backends::BROWSER_WEBGPU);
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

/// The app as it starts, with nothing open.
fn empty_harness() -> Option<Harness<'static, GausswerkApp>> {
    let mut harness = Harness::builder()
        .with_size([900.0, 600.0])
        .wgpu_setup(shared_gpu()?)
        .build_eframe(|cc| GausswerkApp::new(cc));
    harness.set_render_every_step(true);
    Some(harness)
}

fn harness_with(cloud: SplatCloud) -> Option<Harness<'static, GausswerkApp>> {
    let mut harness = empty_harness()?;
    harness.state_mut().set_cloud("test".into(), cloud);
    // The grid and orientation overlays would show up in pixel checks (and
    // the view cube take clicks); their own tests turn them on.
    let view = &mut harness.state_mut().shared.view_settings;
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
fn finish_job(harness: &mut Harness<'_, GausswerkApp>) {
    for _ in 0..500 {
        harness.step();
        if !harness.state().jobs.running().is_some() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the job never finished");
}

fn set_modifiers(harness: &mut Harness<'_, GausswerkApp>, modifiers: Modifiers) {
    harness.event(Event::ModifiersChanged(modifiers));
    harness.step();
}

/// Makes the tool called `name` the active one.
fn pick_tool(harness: &mut Harness<'_, GausswerkApp>, name: &str) {
    let app = harness.state_mut();
    let i = app
        .registry
        .tools_mut()
        .iter()
        .position(|t| t.name() == name)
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

/// Left-drags along `path`, one point per frame.
fn drag_path(harness: &mut Harness<'_, GausswerkApp>, path: &[Pos2]) {
    let modifiers = harness.ctx.input(|i| i.modifiers);
    let press = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    };
    harness.event(Event::PointerMoved(path[0]));
    harness.step();
    harness.event(press(path[0], true));
    harness.step();
    for &p in &path[1..] {
        harness.event(Event::PointerMoved(p));
        harness.step();
    }
    harness.event(press(path[path.len() - 1], false));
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
    harness.state().shared.counts.selected
}

#[test]
fn box_and_brush_selection_with_modes_and_undo() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let view = harness.state().viewport_rect;
    assert!(view.width() > 100.0, "viewport not laid out: {view:?}");
    shot(&mut harness, "0_loaded");

    // Box-select the left half of the viewport. The grid is framed in the
    // middle, so this takes roughly the half with x < 0.
    harness.get_by_label("Box Select (Q)").click();
    harness.step();
    let mid_x = view.center().x;
    drag(
        &mut harness,
        pos2(view.left() + 5.0, view.top() + 5.0),
        pos2(mid_x, view.bottom() - 5.0),
    );
    let half = selected(&harness);
    assert!((4500..=5600).contains(&half), "left half selected {half}");
    shot(&mut harness, "1_box_left_half");

    // Shift adds the top half: three quarters.
    set_modifiers(&mut harness, Modifiers::SHIFT);
    drag(
        &mut harness,
        pos2(view.left() + 5.0, view.top() + 5.0),
        pos2(view.right() - 5.0, view.center().y),
    );
    set_modifiers(&mut harness, Modifiers::NONE);
    let three_quarters = selected(&harness);
    assert!(
        (7000..=8000).contains(&three_quarters),
        "after adding top half {three_quarters}"
    );
    shot(&mut harness, "2_box_add_top");

    // Undo and redo step through the history.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(selected(&harness), half);
    key(&mut harness, Key::Y, Modifiers::COMMAND);
    assert_eq!(selected(&harness), three_quarters);

    // Ctrl + brush stroke across the middle subtracts a horizontal band.
    harness.get_by_label("Brush Select (Q)").click();
    harness.step();
    let view = harness.state().viewport_rect;
    set_modifiers(&mut harness, Modifiers::COMMAND);
    let y = view.center().y - 40.0;
    drag(
        &mut harness,
        pos2(view.left() + 5.0, y),
        pos2(view.right() - 5.0, y),
    );
    set_modifiers(&mut harness, Modifiers::NONE);
    let after_brush = selected(&harness);
    assert!(
        after_brush < three_quarters - 500,
        "brush subtract {three_quarters} -> {after_brush}"
    );
    shot(&mut harness, "3_brush_subtract");

    // Intersect mode from the panel: keep only the selection inside a box.
    harness.get_by_label("Box Select (Q)").click();
    harness.get_by_label("Intersect").click();
    harness.step();
    let view = harness.state().viewport_rect;
    let c = view.center();
    drag(
        &mut harness,
        c - egui::vec2(60.0, 60.0),
        c + egui::vec2(60.0, 60.0),
    );
    let intersected = selected(&harness);
    assert!(
        intersected > 0 && intersected < after_brush / 4,
        "intersect {after_brush} -> {intersected}"
    );
    shot(&mut harness, "4_box_intersect");

    // Delete removes the selection; undo restores it.
    key(&mut harness, Key::Delete, Modifiers::NONE);
    let doc = harness.state().document.as_ref().unwrap();
    assert_eq!(doc.live_count(), 10_000 - intersected);
    assert_eq!(selected(&harness), 0);
    shot(&mut harness, "5_deleted");
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(selected(&harness), intersected);
}

/// Escape during a drag cancels just the drag; the next one leaves the tool.
/// Backspace deletes (a Mac's delete key) and Alt+A selects nothing.
#[test]
fn escape_cancels_the_drag_first_and_alternative_keys() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // On Box Select, where the app starts (Q would move on to Brush).
    let view = harness.state().viewport_rect;
    let (a, b) = (view.left_top() + egui::vec2(5.0, 5.0), view.center());
    let press = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    harness.event(Event::PointerMoved(a));
    harness.step();
    harness.event(press(a, true));
    harness.step();
    for k in 1..=4 {
        harness.event(Event::PointerMoved(a + (b - a) * (k as f32 / 4.0)));
        harness.step();
    }
    key(&mut harness, Key::Escape, Modifiers::NONE);
    // The rest of the press does nothing, its release included.
    harness.event(Event::PointerMoved(
        view.right_bottom() - egui::vec2(5.0, 5.0),
    ));
    harness.step();
    harness.event(press(b, false));
    harness.step();
    settle(&mut harness);
    assert_eq!(selected(&harness), 0, "the cancelled box selected");
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Box Select")
    );
    // The next drag works as usual.
    drag(&mut harness, a, b);
    assert!(selected(&harness) > 0);
    // With nothing to cancel, Escape leaves the tool and the selection be.
    key(&mut harness, Key::Escape, Modifiers::NONE);
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Box Select")
    );
    assert!(selected(&harness) > 0, "Escape cleared the selection");

    key(&mut harness, Key::A, Modifiers::ALT);
    assert_eq!(selected(&harness), 0);
    key(&mut harness, Key::A, Modifiers::COMMAND);
    key(&mut harness, Key::Backspace, Modifiers::NONE);
    assert_eq!(harness.state().document.as_ref().unwrap().live_count(), 0);
}

/// A layer's "Select contents" replaces the selection, splats and mesh
/// faces alike; with Shift it adds.
#[test]
fn select_contents_of_mesh_and_splat_layers() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let triangle = gw_core::mesh::Primitive::new(
        vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        None,
        vec![0, 1, 2],
        Default::default(),
    );
    let scene = gw_core::mesh::MeshScene::single(gw_core::mesh::Mesh::new("m", vec![triangle]));
    harness
        .state_mut()
        .execute(Box::new(gw_core::AddLayer::mesh(
            "Import",
            gw_core::Layer::mesh("Mesh", scene),
        )));
    harness.step();
    let faces =
        |h: &Harness<'_, GausswerkApp>| h.state().document.as_ref().unwrap().selected_face_count();
    // The Layer menu acts on the active layer. A menu's first frame only
    // measures it (its buttons are disabled).
    let select_contents = |h: &mut Harness<'_, GausswerkApp>, modifiers| {
        h.get_by_label("Layer ⏷").click();
        h.step();
        h.step();
        set_modifiers(h, modifiers);
        h.get_by_label("Select contents").click();
        h.step();
        set_modifiers(h, Modifiers::NONE);
        settle(h);
    };

    // The mesh layer, just added, is the active one.
    key(&mut harness, Key::A, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 10_000);
    select_contents(&mut harness, Modifiers::NONE);
    assert_eq!((selected(&harness), faces(&harness)), (0, 1));

    // The splat layer, made active directly (the Layers panel's rows are
    // covered elsewhere).
    let doc = harness.state_mut().document.as_mut().unwrap();
    std::sync::Arc::get_mut(doc).unwrap().set_active_layer(0);
    harness.step();
    select_contents(&mut harness, Modifiers::SHIFT);
    assert_eq!((selected(&harness), faces(&harness)), (10_000, 1));
    select_contents(&mut harness, Modifiers::NONE);
    assert_eq!((selected(&harness), faces(&harness)), (10_000, 0));
}

#[test]
fn help_menu_shows_licenses() {
    let Some(mut harness) = harness() else { return };
    harness.get_by_label("Help").click();
    harness.run_steps(2);
    harness.get_by_label("Licenses").click();
    harness.run_steps(2);
    assert!(harness.state().windows.licenses);
    // The first line of Gausswerk's own license, at the top of the list.
    harness.get_by_label("MIT License");
    shot(&mut harness, "licenses");
}

#[test]
fn help_menu_shows_the_version() {
    let Some(mut harness) = harness() else { return };
    harness.get_by_label("Help").click();
    harness.run_steps(2);
    harness.get_by_label("About Gausswerk").click();
    harness.run_steps(2);
    assert!(harness.state().windows.about);
    harness.get_by_label(&format!("Version {}", env!("CARGO_PKG_VERSION")));
}

#[test]
fn help_menu_lists_plugins() {
    let Some(mut harness) = harness() else { return };
    harness.get_by_label("Help").click();
    harness.run_steps(2);
    harness.get_by_label("Plugins").click();
    harness.run_steps(2);
    // Each built-in feature is a plugin of its own, listed by name.
    harness.get_by_label("Selection Tools");
    // Sandboxed plugins can be installed from there.
    #[cfg(feature = "wasm-plugins")]
    harness.get_by_label("Install plugin…");
    let registry = &harness.state().registry;
    let plugin = |name| {
        registry
            .plugins()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("no {name} plugin"))
    };
    let select = plugin("Selection Tools");
    assert!(select.tools.contains(&"Box Select"), "{:?}", select.tools);
    let layers = plugin("Layers");
    assert!(layers.panels.contains(&"Layers"), "{:?}", layers.panels);
    let formats = plugin("File Formats");
    assert!(
        formats.formats.contains(&"3DGS PLY"),
        "{:?}",
        formats.formats
    );
    let edit = plugin("Edit Menu");
    assert!(edit.menu_items.contains(&"Hide Selected"));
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

#[test]
fn tools_settings_are_saved_with_the_ui_state() {
    let Some(mut harness) = harness() else { return };
    let app = harness.state_mut();
    // Settings of a plugin this build doesn't have stay for when it's back.
    app.plugin_settings
        .insert("panel/Elsewhere".into(), "kept".into());
    let brush = app
        .registry
        .tools_mut()
        .iter_mut()
        .find(|t| t.name() == "Brush Select")
        .expect("brush");
    brush.load_settings("40");
    let mut storage = MemoryStorage::default();
    eframe::App::save(app, &mut storage);
    let saved: Persisted = eframe::get_value(&storage, STORAGE_KEY).expect("saved");
    let settings = saved.plugin_settings.0.expect("settings");
    assert_eq!(settings["tool/Brush Select"], "40");
    assert_eq!(settings["panel/Elsewhere"], "kept");
    assert!(settings.contains_key("tool/Paint"));
}

/// A plugin's WGSL that doesn't compile selects nothing, and the status bar
/// says why (rather than wgpu taking the app down).
#[test]
fn a_shader_filter_that_does_not_compile_selects_nothing() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let filter = gw_core::ShaderFilter {
        source: "fn keep(i: u32) -> bool { return nope; }".into(),
        params: Vec::new(),
    };
    harness
        .state_mut()
        .frame_actions
        .push(ToolAction::Select(gw_plugin_api::SelectionStep {
            shape: SelectionShape::Shader(Arc::new(filter)),
            mode: SelectionMode::Set,
            whole_gaussian: false,
            depth: DepthLimit::Off,
            begin: true,
            finish: true,
            purpose: StrokeUse::Select,
            label: Some("Broken".into()),
            amend: None,
        }));
    settle(&mut harness);
    harness.step();
    assert_eq!(selected(&harness), 0);
    let status = &harness.state().status;
    assert!(
        status.contains("doesn't compile") && status.contains("nope"),
        "{status}"
    );
}

fn hidden(harness: &Harness<'_, GausswerkApp>) -> usize {
    harness.state().shared.counts.hidden
}

/// The Properties tab follows what's being worked on: the layer, the
/// selection, the tool. Asking for one of its sections unfolds it there.
#[test]
fn properties_follow_the_layer_selection_and_tool() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let active_tab = |harness: &mut Harness<'_, GausswerkApp>| {
        harness
            .state_mut()
            .dock
            .find_active_focused()
            .map(|(_, t)| t.clone())
    };
    // The layer's settings and transform, with nothing selected.
    run_from_palette(&mut harness, "properties");
    harness.run_steps(2);
    assert_eq!(active_tab(&mut harness), Some(dock::Tab::Properties));
    harness.get_by_label("Hue");
    harness.get_by_label("Layer: test");
    // Not in the Layers panel any more.
    assert!(
        harness
            .query_by_label("Its color and shading are under Properties.")
            .is_some()
    );

    // The selection.
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.run_steps(2);
    assert!(harness.query_by_label("Layer: test").is_none());
    harness.get_by_label("Relative to the selection's center; preview, then Apply.");

    // A folded section unfolds when asked for, by the palette too. (Transform
    // folded first: in the small test window it pushes Layer out of view.)
    harness.get_by_label("Transform").click();
    harness.run_steps(2);
    harness.get_by_label("Layer").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Hue").is_none());
    run_from_palette(&mut harness, "saturation");
    harness.run_steps(2);
    harness.get_by_label("Hue");

    // The tool, picked from the palette.
    run_from_palette(&mut harness, "brush select");
    harness.run_steps(2);
    shot(&mut harness, "properties");
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Brush Select")
    );
}

/// Before a file is open, the viewport says how to open one and lists the
/// recent files; one that's gone is said so and dropped.
#[test]
fn the_welcome_screen_opens_files() {
    let Some(mut harness) = empty_harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let gone = std::env::temp_dir()
        .join("gausswerk-test-gone")
        .join("scan.ply");
    harness.state_mut().remember_file(gone.clone());
    harness.run_steps(2);
    harness.get_by_label_contains("Open a File");
    harness.get_by_label("Recent");
    shot(&mut harness, "welcome");
    harness.get_by_label_contains("scan.ply").click();
    harness.run_steps(2);
    assert!(harness.state().recent_files.is_empty());
    assert_eq!(
        harness.state().toasts.texts(),
        [format!("{} is no longer there", gone.display())]
    );
    assert!(harness.query_by_label("Recent").is_none());
    // Gone once a file is open.
    harness.state_mut().set_cloud("a.ply".into(), grid_cloud());
    harness.run_steps(2);
    assert!(harness.query_by_label_contains("Open a File").is_none());
}

/// Tooltips say what a tool does and why a control is greyed out, and
/// rarely changed settings wait in a closed Advanced section.
#[test]
fn the_ui_explains_itself() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness
        .ctx
        .all_styles_mut(|style| style.interaction.tooltip_delay = 0.0);
    harness.get_by_label("Box Select (Q)").hover();
    harness.run_steps(2);
    harness.get_by_label("Selects the splats inside a dragged rectangle.");

    open_panel(&mut harness, "Fill Holes");
    harness.get_by_label("Fill holes").hover();
    harness.run_steps(2);
    harness.get_by_label("Select the area around the holes first.");
    assert!(harness.query_by_label("Surface depth").is_none());
    harness.get_by_label("Advanced").click();
    harness.run_steps(2);
    harness.get_by_label("Surface depth");
}

/// Workspaces switch layouts and keep the changes made to each until it's
/// reset; new ones copy the current layout.
#[test]
fn workspaces_keep_their_layouts() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let tabs = |harness: &Harness<'_, GausswerkApp>| harness.state().dock.iter_all_tabs().count();
    let has = |harness: &Harness<'_, GausswerkApp>, tab: dock::Tab| {
        harness.state().dock.find_tab(&tab).is_some()
    };
    harness.run_steps(2);
    let editing = tabs(&harness);
    assert!(has(&harness, dock::Tab::Properties));
    // Close History in Editing.
    let history = harness
        .state()
        .dock
        .find_tab(&dock::Tab::History)
        .expect("history");
    harness.state_mut().dock.remove_tab(history);
    harness.run_steps(2);

    harness.get_by_label("Viewing").click();
    harness.run_steps(2);
    assert_eq!(tabs(&harness), 1);
    // Back, and on to Scene Setup, by keys.
    key(&mut harness, Key::PageDown, Modifiers::COMMAND);
    harness.run_steps(2);
    assert_eq!(harness.state().workspaces.active, 0);
    assert_eq!(tabs(&harness), editing - 1);
    assert!(!has(&harness, dock::Tab::History));
    key(&mut harness, Key::PageDown, Modifiers::COMMAND);
    harness.run_steps(2);
    assert!(has(&harness, dock::Tab::Panel("Lighting".into())));
    assert!(has(&harness, dock::Tab::History));
    shot(&mut harness, "workspace-setup");

    run_from_palette(&mut harness, "workspace editing");
    harness.run_steps(2);
    assert!(!has(&harness, dock::Tab::History));
    run_from_palette(&mut harness, "reset layout");
    harness.run_steps(2);
    assert_eq!(tabs(&harness), editing);

    run_from_palette(&mut harness, "new workspace");
    harness.run_steps(2);
    let workspaces = &harness.state().workspaces;
    assert_eq!(workspaces.active, workspaces.list.len() - 1);
    assert_eq!(workspaces.list[workspaces.active].name, "Workspace 2");
    assert_eq!(tabs(&harness), editing);
    harness.get_by_label("Workspace 2");
}

/// A layout saved with the tabs there were remembers which ones were
/// closed, and still gets panels added since.
#[test]
fn a_closed_tab_stays_closed() {
    let mut registry = plugins::registry();
    let panels = panel_infos(&mut registry);
    let mut layout = dock::default_layout(&panels);
    let history = layout.find_tab(&dock::Tab::History).expect("history");
    layout.remove_tab(history);
    let lighting = dock::Tab::Panel("Lighting".into());
    let path = layout.find_tab(&lighting).expect("lighting");
    layout.remove_tab(path);
    // Lighting is new since it was saved; History was closed.
    let known: Vec<String> = dock::known_tabs(&panels)
        .into_iter()
        .filter(|t| t != "Lighting")
        .collect();
    let restored = dock::with_panels(layout.clone(), &panels, Some(&known));
    assert!(restored.find_tab(&dock::Tab::History).is_none());
    assert!(restored.find_tab(&lighting).is_some());
    // Saved before that was kept: every tab.
    let old = dock::with_panels(layout, &panels, None);
    assert!(old.find_tab(&dock::Tab::History).is_some());
}

/// Saved workspaces come back, with any built-in one missing; state from before workspaces gets the built-in ones, its layout
/// the first's.
#[test]
fn workspaces_are_saved() {
    let mut registry = plugins::registry();
    let panels = panel_infos(&mut registry);
    let workspaces = workspaces::Workspaces::new(&panels);
    let viewing = DockState::new(vec![dock::Tab::Viewport]);
    let mut saved = workspaces.to_save(&viewing, &panels);
    saved.truncate(2);
    let (restored, layout) =
        workspaces::Workspaces::restore(saved, 0, dock::default_layout(&panels), &panels);
    // Viewing was missing, so added back.
    assert_eq!(restored.list.len(), 3);
    assert_eq!(restored.list[2].name, "Viewing");
    assert_eq!(layout.iter_all_tabs().count(), 1);

    let legacy = DockState::new(vec![dock::Tab::Viewport, dock::Tab::History]);
    let (restored, layout) = workspaces::Workspaces::restore(Vec::new(), 5, legacy, &panels);
    assert_eq!(restored.active, 0);
    assert_eq!(restored.list.len(), 3);
    assert!(layout.find_tab(&dock::Tab::Properties).is_some());
}

/// The Edit menu's commands are menu items of the Edit Menu plugin; their
/// shortcuts need their modifiers exactly, and letters don't fire while
/// flying.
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

#[test]
fn the_command_palette_finds_tools_panels_and_menu_items() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // A tool by its initials.
    run_from_palette(&mut harness, "bs");
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Box Select")
    );
    // A tab by its name, and a dialog by a keyword.
    run_from_palette(&mut harness, "history");
    let active = harness
        .state_mut()
        .dock
        .find_active_focused()
        .map(|(_, t)| t.clone());
    assert_eq!(active, Some(dock::Tab::History));
    run_from_palette(&mut harness, "reduce");
    assert!(harness.state().dialogs.is_open("Decimate"));
    // A menu item, by words of its name; it's remembered as recent.
    run_from_palette(&mut harness, "select all");
    assert_eq!(selected(&harness), 10_000);
    assert_eq!(harness.state().palette.recent[0], "menu/Select All");
    // Escape closes it without running anything, and the tool stays.
    key(&mut harness, Key::K, Modifiers::COMMAND);
    harness.event(Event::Text("invert".into()));
    harness.run_steps(2);
    shot(&mut harness, "command_palette");
    key(&mut harness, Key::Escape, Modifiers::NONE);
    harness.step();
    assert!(!harness.state().palette.is_open());
    assert_eq!(selected(&harness), 10_000);
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Box Select")
    );
    // Ctrl+Shift+P too, for browsers that take Ctrl+K: it opens and closes it.
    let ctrl_shift = Modifiers::COMMAND | Modifiers::SHIFT;
    key(&mut harness, Key::P, ctrl_shift);
    assert!(harness.state().palette.is_open());
    key(&mut harness, Key::P, ctrl_shift);
    assert!(!harness.state().palette.is_open());
}

#[test]
fn edit_menu_items_and_their_shortcuts() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    assert_eq!(selected(&harness), 10_000);
    // Ctrl+H isn't H.
    key(&mut harness, Key::H, Modifiers::COMMAND);
    harness.step();
    assert_eq!(hidden(&harness), 0);
    // Not while right-dragging, where letters fly the camera.
    let center = harness.state().viewport_rect.center();
    let right_button = |pressed| Event::PointerButton {
        pos: center,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    harness.event(Event::PointerMoved(center));
    harness.event(right_button(true));
    harness.step();
    key(&mut harness, Key::H, Modifiers::NONE);
    harness.event(right_button(false));
    harness.step();
    assert_eq!(hidden(&harness), 0);
    key(&mut harness, Key::H, Modifiers::NONE);
    harness.step();
    assert_eq!(hidden(&harness), 10_000);

    // From the menu, with the shortcut shown.
    harness.get_by_label("Edit").click();
    harness.run_steps(2);
    shot(&mut harness, "edit_menu");
    // (A button's label includes its shortcut.)
    harness.get_by_label_contains("Unhide All").click();
    harness.run_steps(2);
    assert_eq!(hidden(&harness), 0);
    assert_eq!(
        harness.state().history.undo_name(),
        Some("Unhide All"),
        "one undo step"
    );
}

/// The selection bar shows while something is selected and runs the Edit
/// menu's commands; a right click (but not a right drag, which flies) opens
/// the Edit menu in the viewport.
#[test]
fn selection_bar_and_right_click_menu() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // By its Hide button: the Transform panel says "… splats selected" too.
    let hide_label = format!("{} Hide", icons::EYE_SLASH);
    let bar_shown =
        |harness: &Harness<'_, GausswerkApp>| harness.query_by_label(&hide_label).is_some();
    let menu_open = |harness: &Harness<'_, GausswerkApp>| {
        harness
            .query_all_by_label_contains("Find a Command")
            .next()
            .is_some()
    };
    assert!(!bar_shown(&harness));

    // Box-select a patch off-centre, and frame it.
    run_from_palette(&mut harness, "bs");
    let (a, b) = (glam::vec3(0.2, 0.2, 0.0), glam::vec3(0.9, 0.9, 0.0));
    let (pa, pb) = (screen_pos(&harness, a), screen_pos(&harness, b));
    drag(&mut harness, pa.min(pb), pa.max(pb));
    let patch = selected(&harness);
    assert!((1000..3000).contains(&patch), "selected {patch}");
    harness.run_steps(2);
    assert!(bar_shown(&harness));
    shot(&mut harness, "selection_bar");
    run_from_palette(&mut harness, "frame selection");
    let target = harness.state().camera.target;
    let middle = (a + b) * 0.5;
    assert!(
        target.distance(middle) < 0.1,
        "framed {target}, patch around {middle}"
    );

    // A right drag turns the camera, and opens nothing.
    let center = harness.state().viewport_rect.center();
    harness.event(Event::PointerMoved(center));
    harness.step();
    drag_with(
        &mut harness,
        PointerButton::Secondary,
        center,
        center + egui::vec2(40.0, 0.0),
    );
    harness.run_steps(2);
    assert!(!menu_open(&harness));

    // A right click opens the Edit menu where it was clicked.
    let right_button = |pressed| Event::PointerButton {
        pos: center,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    harness.event(Event::PointerMoved(center));
    harness.step();
    harness.event(right_button(true));
    harness.step();
    harness.event(right_button(false));
    harness.run_steps(3);
    assert!(menu_open(&harness));
    shot(&mut harness, "viewport_menu");
    harness.get_by_label_contains("Invert Selection").click();
    harness.run_steps(2);
    assert!(!menu_open(&harness));
    assert_eq!(selected(&harness), 10_000 - patch);

    // The bar's buttons are the menu's items.
    harness.get_by_label(&hide_label).click();
    harness.run_steps(2);
    assert_eq!(hidden(&harness), 10_000 - patch);
    assert_eq!(bar_shown(&harness), selected(&harness) > 0);
}

/// The example Probe tool's pins stay drawn after switching away from it
/// ([`gw_plugin_api::Tool::viewport_overlay`]).
#[cfg(feature = "example-plugin")]
#[test]
fn an_inactive_tool_draws_its_overlay() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let at = screen_pos(&harness, glam::Vec3::new(0.5, 0.5, 0.0));
    // The pin's color (`probe_tool::PIN`) just around `at`: while the tool
    // is active, the hover ring darkens its very center.
    let pinned = |h: &mut Harness<'_, GausswerkApp>| {
        let image = h.render().expect("render");
        let ppp = h.ctx.pixels_per_point();
        [[-3.0, 0.0], [3.0, 0.0], [0.0, -3.0], [0.0, 3.0]]
            .into_iter()
            .all(|[dx, dy]| {
                let p = (at + egui::vec2(dx, dy)) * ppp;
                let [r, g, b, _] = image.get_pixel(p.x as u32, p.y as u32).0;
                b > 200 && g > 170 && (60..180).contains(&r)
            })
    };
    assert!(!pinned(&mut harness), "no pin yet");
    let probe = harness
        .state_mut()
        .registry
        .tools_mut()
        .iter()
        .position(|t| t.name() == "Probe")
        .expect("Probe tool");
    harness.state_mut().set_tool(Some(probe));
    harness.event(Event::PointerMoved(at));
    harness.step();
    for pressed in [true, false] {
        harness.event(Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    // The click's pick takes a few frames to come back.
    harness.run_steps(10);
    assert!(pinned(&mut harness), "pinned while active");
    harness.state_mut().set_tool(None);
    harness.step();
    assert!(pinned(&mut harness), "still drawn after leaving");
}

/// The example plugin's panels and menu item, end to end: dialogs and a
/// Properties section like built-in ones, their edits undoable. (`cargo test --features
/// example-plugin`.)
#[cfg(feature = "example-plugin")]
#[test]
fn the_example_plugins_panels_and_menu_item_work() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    let panels = panel_infos(&mut harness.state_mut().registry);
    assert!(dock::is_dialog(&panels, "Thin Out"));
    assert!(dock::is_dialog(&panels, "Height Filter"));
    assert!(dock::is_section(&panels, "Notes"));
    open_panel(&mut harness, "Thin Out");
    harness.get_by_label("Thin out selection").click();
    harness.run_steps(2);
    let kept = selected(&harness);
    assert!((4_500..5_500).contains(&kept), "kept {kept}");
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 10_000);
    close_dialog(&mut harness, "Thin Out");

    // Its Notes section of Properties keeps a note on the layer, as one
    // undo step.
    open_panel(&mut harness, "Notes");
    let field = egui::accesskit::Role::MultilineTextInput;
    scroll_into_view(&mut harness, |h| h.get_by_role(field));
    harness.get_by_role(field).click();
    harness.step();
    harness.event(Event::Text("the porch".into()));
    harness.step();
    key(&mut harness, Key::Escape, Modifiers::NONE);
    harness.run_steps(2);
    let note = |h: &Harness<'_, GausswerkApp>| {
        let data = &doc(h).layers()[0].plugin_data;
        // The example plugin's `NOTE_KEY`, as it's saved in projects.
        data.get("example/note").cloned()
    };
    assert_eq!(note(&harness).as_deref(), Some("the porch"));
    assert_eq!(harness.state().history.undo_name(), Some("Edit Note"));
    assert!(harness.state().has_unsaved_changes());
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(note(&harness), None);
    key(&mut harness, Key::Y, Modifiers::COMMAND);

    // Its Height Filter panel: a WGSL rule run on the GPU, counting
    // without selecting, then selecting. The grid is the plane z = 0,
    // y from -1 to 1; the default up axis is -Y.
    open_panel(&mut harness, "Height Filter");
    // Off the splats, whose colors are looked at below.
    move_dialog_aside(&mut harness, "Height Filter");
    key(&mut harness, Key::A, Modifiers::COMMAND | Modifiers::SHIFT);
    harness.get_by_label("Count above").click();
    settle(&mut harness);
    harness.step();
    // Height 0 along -Y: the half with y < 0.
    harness.get_by_label("5\u{a0}000 splats above");
    assert_eq!(selected(&harness), 0);
    harness.get_by_label("Select above").click();
    settle(&mut harness);
    assert_eq!(selected(&harness), 5000);
    assert_eq!(
        harness.state().history.undo_name(),
        Some("Select Above Height")
    );
    for i in 0..10_000 {
        let y = doc(&harness).splats().positions[i][1];
        assert_eq!(doc(&harness).states()[i].is_selected(), y < 0.0, "{i}: {y}");
    }
    // Per-splat values worked out on the GPU: the heights along -Y. Rows
    // of the grid are 2/99 apart, so the median is the row just above 0.
    harness.get_by_label("Measure heights").click();
    settle(&mut harness);
    harness.run_steps(2);
    harness.get_by_label("10\u{a0}000 splats: lowest -1.000, median 0.010, highest 1.000");
    // Drawn: a ramp over those heights, blue at the lowest (y = 1, up being
    // -Y) to red at the highest. Without a selection, which stays tinted.
    key(&mut harness, Key::A, Modifiers::COMMAND | Modifiers::SHIFT);
    harness.get_by_label("Color by height").click_accesskit();
    harness.run_steps(3);
    assert!(harness.state().shared.splat_colors.is_some());
    let color_at = |h: &mut Harness<'_, GausswerkApp>, y: f32| {
        let at = screen_pos(h, glam::Vec3::new(0.0, y, 0.0)) * h.ctx.pixels_per_point();
        let image = h.render().expect("render");
        image.get_pixel(at.x as u32, at.y as u32).0
    };
    let [r, _, b, _] = color_at(&mut harness, -0.9);
    assert!(r > 100 && r > 3 * b, "high: {r}, {b}");
    let [r, _, b, _] = color_at(&mut harness, 0.9);
    assert!(b > 100 && b > 3 * r, "low: {r}, {b}");
    harness.get_by_label("Color by height").click_accesskit();
    harness.run_steps(2);
    assert!(harness.state().shared.splat_colors.is_none());
    // The selection back, for the menu item below.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 5000);
    // The height drawn in the scene: a see-through square on y = 0 across
    // the splats, with an opaque outline. The edge nearer the camera is in
    // front of the grid of splats, so it shows.
    harness.get_by_label("Show the plane").click_accesskit();
    harness.run_steps(3);
    let (_, radius) = gw_core::bounds::robust_bounds(&doc(&harness).splats().positions).unwrap();
    let front = harness.state().camera.eye().z.signum() * radius;
    let at =
        screen_pos(&harness, glam::Vec3::new(0.0, 0.0, front)) * harness.ctx.pixels_per_point();
    let image = harness.render().expect("render");
    let [r, g, b, _] = image.get_pixel(at.x as u32, at.y as u32).0;
    assert!(
        r > 200 && (130..230).contains(&g) && b < 120,
        "outline: {r}, {g}, {b}"
    );
    // Drawn only while the dialog is open.
    close_dialog(&mut harness, "Height Filter");
    harness.run_steps(2);
    let image = harness.render().expect("render");
    let [r, g, b, _] = image.get_pixel(at.x as u32, at.y as u32).0;
    assert!(
        !(r > 200 && (130..230).contains(&g) && b < 120),
        "outline still drawn: {r}, {g}, {b}"
    );
    open_panel(&mut harness, "Height Filter");
    harness.get_by_label("Show the plane").click_accesskit();
    harness.run_steps(2);
    close_dialog(&mut harness, "Height Filter");

    // Its file format: an XYZ point cloud imported as a layer of splats.
    let path = std::env::temp_dir().join(format!("gw_points_{}.xyz", std::process::id()));
    std::fs::write(
        &path,
        "0 0 0 255 0 0
0.5 0.5 0
1 1 1 0 0 255
",
    )
    .unwrap();
    let ctx = harness.ctx.clone();
    harness
        .state_mut()
        .loader
        .load_path(&ctx, path.clone(), LoadMode::Import);
    finish_files(&mut harness);
    let _ = std::fs::remove_file(&path);
    let d = doc(&harness);
    assert_eq!(d.splats().len(), 10_003, "{}", harness.state().status);
    assert_eq!(
        d.layers().last().map(|l| l.name.as_str()),
        Some(path.file_stem().unwrap().to_str().unwrap())
    );
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(doc(&harness).splats().len(), 10_000);

    // Its mesh format: an OFF square imported as a mesh layer.
    let path = std::env::temp_dir().join(format!("gw_square_{}.off", std::process::id()));
    std::fs::write(&path, "OFF\n4 1 0\n0 0 0\n1 0 0\n1 1 0\n0 1 0\n4 0 1 2 3\n").unwrap();
    let layers = doc(&harness).layers().len();
    harness
        .state_mut()
        .loader
        .load_path(&ctx, path.clone(), LoadMode::Import);
    finish_files(&mut harness);
    let _ = std::fs::remove_file(&path);
    let d = doc(&harness);
    assert_eq!(d.layers().len(), layers + 1, "{}", harness.state().status);
    let gw_core::LayerContent::Mesh(scene) = &d.layers()[layers].content else {
        panic!("not a mesh layer");
    };
    assert_eq!(scene.stats().triangles, 2);
    key(&mut harness, Key::Z, Modifiers::COMMAND);

    // Its menu item, by shortcut: half of those 5000.
    key(&mut harness, Key::T, Modifiers::ALT);
    harness.step();
    let kept = selected(&harness);
    assert!((2_200..2_800).contains(&kept), "kept {kept}");
    assert_eq!(
        harness.state().history.undo_name(),
        Some("Thin Out Selection")
    );
}

/// The example plugin's project format: a file of two layers and a camera
/// opens as a scene, and File → "Export scene as" offers it.
#[cfg(feature = "example-plugin")]
#[test]
fn the_example_project_format_opens_a_scene() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let path = std::env::temp_dir().join(format!("gw_scene_{}.xyzs", std::process::id()));
    let scene = "XYZ scene
camera 0 -2 5 0 0 0 +Z
layer Red
0 0 0 255 0 0
1 0 0 255 0 0
layer Blue
0 1 0 0 0 255
";
    std::fs::write(&path, scene).unwrap();
    let ctx = harness.ctx.clone();
    harness
        .state_mut()
        .loader
        .load_path(&ctx, path.clone(), LoadMode::Open);
    finish_files(&mut harness);
    let _ = std::fs::remove_file(&path);
    let d = doc(&harness);
    let names: Vec<_> = d.layers().iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["Red", "Blue"], "{}", harness.state().status);
    assert_eq!(d.splats().len(), 3);
    let app = harness.state();
    assert_eq!(app.camera.up, gw_render::UpAxis::PosZ);
    let eye = app.camera.eye();
    assert!(
        eye.abs_diff_eq(glam::Vec3::new(0.0, -2.0, 5.0), 1e-3),
        "{eye}"
    );
    // Not a Gausswerk project: Save Project asks where.
    assert!(app.project.path.is_none());
    assert!(!app.has_unsaved_changes());

    harness.get_by_label("File").click();
    harness.run_steps(2);
    harness.get_by_label("Export scene as");
    harness.get_by_label("XYZ scene…");
}

#[test]
fn right_drag_flies_with_wasd() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let center = harness.state().viewport_rect.center();
    let start_eye = harness.state().camera.eye();
    let forward = (harness.state().camera.target - start_eye).normalize();

    let right_button = |pressed| Event::PointerButton {
        pos: center,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let w_key = |pressed| Event::Key {
        key: Key::W,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    harness.event(Event::PointerMoved(center));
    harness.step();
    harness.event(right_button(true));
    harness.step();
    harness.event(w_key(true));
    for _ in 0..10 {
        harness.step();
    }
    harness.event(w_key(false));
    harness.event(right_button(false));
    harness.step();

    let moved = harness.state().camera.eye() - start_eye;
    assert!(moved.length() > 0.1, "camera didn't move: {moved}");
    // Straight ahead, without turning: the mouse didn't move.
    assert!(
        moved.normalize().dot(forward) > 0.99,
        "moved {moved}, forward {forward}"
    );
}

#[test]
fn tab_while_right_dragging_walks_on_the_floor() {
    // A 10 × 10 floor in the y = 0 plane; the scene is −Y up (the default).
    let floor = gw_core::primitive::Shape::Plane {
        width: 10.0,
        depth: 10.0,
    };
    let surfels = floor.surfels(0.05, 0.3, 1);
    let colors = vec![glam::Vec3::splat(0.6); surfels.len()];
    let style = gw_core::primitive::SplatStyle::default();
    let cloud = gw_core::primitive::surfels_to_cloud(&surfels, &colors, &style);
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // Eye 3 m above the floor, looking along the horizon.
    let camera = &mut harness.state_mut().camera;
    camera.pitch = 0.0;
    camera.target += glam::Vec3::new(0.0, -3.0, 0.0) - camera.eye();
    let center = harness.state().viewport_rect.center();
    let right_button = |pressed| Event::PointerButton {
        pos: center,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let hold = |harness: &mut Harness<'_, GausswerkApp>, key, pressed| {
        harness.event(Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
    };
    harness.event(Event::PointerMoved(center));
    harness.step();
    harness.event(right_button(true));
    harness.step();
    key(&mut harness, Key::Tab, Modifiers::NONE);
    assert!(harness.state().walk.enabled);
    for _ in 0..60 {
        harness.step();
    }
    // The scale is guessed from the scene's size when walking starts.
    let settings = &harness.state().walk_settings;
    let u = settings.units_per_meter;
    assert!(u > 0.2 && u < 1.0, "{u} units per meter");
    let eye_height = settings.eye_height * u;
    let eye = harness.state().camera.eye();
    // Up is −Y: standing on the floor puts the eye at y = −eye height.
    assert!((eye.y + eye_height).abs() < 0.01 * u, "eye at {eye}");

    // Walking keeps the height.
    hold(&mut harness, Key::W, true);
    for _ in 0..10 {
        harness.step();
    }
    hold(&mut harness, Key::W, false);
    harness.step();
    let walked = harness.state().camera.eye() - eye;
    assert!(walked.length() > 0.3, "walked {walked}");
    assert!(walked.y.abs() < 0.02, "walked {walked}");

    // Ctrl crouches (the eye eases down to 60 %), and letting go stands up.
    let eye_y = |harness: &Harness<'_, GausswerkApp>| harness.state().camera.eye().y;
    set_modifiers(&mut harness, Modifiers::COMMAND);
    for _ in 0..20 {
        harness.step();
    }
    assert!(harness.state().walk.crouching);
    let crouched = eye_y(&harness);
    assert!(
        (crouched + 0.6 * eye_height).abs() < 0.01 * u,
        "eye at {crouched}"
    );
    set_modifiers(&mut harness, Modifiers::NONE);
    for _ in 0..20 {
        harness.step();
    }
    assert!(!harness.state().walk.crouching);
    let standing = eye_y(&harness);
    assert!(
        (standing + eye_height).abs() < 0.01 * u,
        "eye at {standing}"
    );

    // E takes off into flight, which stays on for the next drag.
    key(&mut harness, Key::E, Modifiers::NONE);
    assert!(!harness.state().walk.enabled);
    harness.event(right_button(false));
    harness.step();
    harness.event(right_button(true));
    harness.step();
    assert!(!harness.state().walk.enabled);
    harness.event(right_button(false));
    harness.step();
}

/// Walks through a real scene, printing where the walker goes and saving
/// frames: `GAUSSWERK_TEST_PLY=scene.ply [GAUSSWERK_TEST_UP=+z]
/// GAUSSWERK_TEST_SHOTS=dir cargo test --release -p gausswerk -- --ignored
/// --nocapture real_scene_walk`
#[test]
#[ignore = "needs GAUSSWERK_TEST_PLY"]
fn real_scene_walk() {
    let Ok(path) = std::env::var("GAUSSWERK_TEST_PLY") else {
        eprintln!("GAUSSWERK_TEST_PLY not set");
        return;
    };
    let cloud = gw_io::read_splat_ply(&std::fs::read(path).unwrap()).unwrap();
    let Some(mut harness) = harness_with(cloud) else {
        return;
    };
    if let Ok(up) = std::env::var("GAUSSWERK_TEST_UP") {
        let labels = ["+y", "-y", "+z", "-z"];
        let i = labels
            .iter()
            .position(|l| *l == up)
            .expect("+y, -y, +z or -z");
        harness.state_mut().camera.up = UpAxis::ALL[i];
    }
    // Start a little above the middle of the scene, looking along the horizon.
    let positions = &doc(&harness).splats().positions;
    let sample: Vec<[f32; 3]> = positions.iter().step_by(100).copied().collect();
    let (middle, radius) = gw_core::bounds::robust_bounds(&sample).unwrap();
    let camera = &mut harness.state_mut().camera;
    let up = camera.up.to_y_up().inverse() * glam::Vec3::Y;
    camera.pitch = 0.0;
    camera.target += middle + up * radius * 0.3 - camera.eye();
    let center = harness.state().viewport_rect.center();
    let right_button = |pressed| Event::PointerButton {
        pos: center,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let report = |harness: &Harness<'_, GausswerkApp>, what: &str| {
        let app = harness.state();
        eprintln!(
            "{what}: eye {:.3}, {:.3} units per meter, {:?}",
            app.camera.eye(),
            app.walk_settings.units_per_meter,
            app.walk.note()
        );
    };
    harness.event(Event::PointerMoved(center));
    harness.step();
    harness.event(right_button(true));
    harness.step();
    report(&harness, "start");
    key(&mut harness, Key::Tab, Modifiers::NONE);
    let t = std::time::Instant::now();
    harness.step();
    eprintln!("collision grid built in {:?}", t.elapsed());
    for _ in 0..40 {
        harness.step();
    }
    report(&harness, "landed");
    // `GAUSSWERK_TEST_UNITS` overrides the guessed scale (units per meter).
    if let Ok(units) = std::env::var("GAUSSWERK_TEST_UNITS") {
        harness.state_mut().walk_settings.units_per_meter = units.parse().unwrap();
        for _ in 0..20 {
            harness.step();
        }
        report(&harness, "rescaled");
    }
    shot(&mut harness, "walk_0_landed");
    for (i, turn) in [0.0, 200.0, 200.0].into_iter().enumerate() {
        // 0.004 rad per point: 200 points turn about 46°.
        harness.event(Event::PointerMoved(center + egui::vec2(turn, 0.0)));
        harness.step();
        harness.event(Event::Key {
            key: Key::W,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        for _ in 0..30 {
            harness.step();
        }
        harness.event(Event::Key {
            key: Key::W,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        harness.step();
        report(&harness, &format!("walked {i}"));
        shot(&mut harness, &format!("walk_{}_walked", i + 1));
    }
    harness.event(right_button(false));
    harness.step();
}

/// Renders a real scene as captured and relit (sky only, then the sun from
/// a few directions, with shadows) into `GAUSSWERK_TEST_SHOTS`:
/// `GAUSSWERK_TEST_PLY=scene.ply [GAUSSWERK_TEST_UP=+z] GAUSSWERK_TEST_SHOTS=dir
/// cargo test --release -p gausswerk -- --ignored --nocapture real_scene_relit`
#[test]
#[ignore = "needs GAUSSWERK_TEST_PLY"]
fn real_scene_relit() {
    let Ok(path) = std::env::var("GAUSSWERK_TEST_PLY") else {
        eprintln!("GAUSSWERK_TEST_PLY not set");
        return;
    };
    let cloud = gw_io::read_splat_ply(&std::fs::read(path).unwrap()).unwrap();
    let Some(mut harness) = harness_with(cloud) else {
        return;
    };
    if let Ok(up) = std::env::var("GAUSSWERK_TEST_UP") {
        let labels = ["+y", "-y", "+z", "-z"];
        let i = labels
            .iter()
            .position(|l| *l == up)
            .expect("+y, -y, +z or -z");
        harness.state_mut().camera.up = UpAxis::ALL[i];
    }
    // From above at an angle, the whole scene in view.
    let (middle, radius) = edit::scene_sphere(doc(&harness), None).unwrap();
    let camera = &mut harness.state_mut().camera;
    camera.pitch = -0.6;
    camera.yaw = 0.6;
    camera.frame_sphere(middle, radius * 0.7);
    harness.step();
    shot(&mut harness, "relit_0_captured");
    eprintln!("captured: luma {:.1}", mean_luma(&mut harness));
    // Relit by the sky alone; sky occlusion takes a few frames.
    let lighting = &mut harness.state_mut().shared.lighting;
    lighting.relight = true;
    lighting.sun = false;
    let t = std::time::Instant::now();
    for _ in 0..20 {
        harness.step();
    }
    eprintln!("sky occlusion: 20 frames in {:.0?}", t.elapsed());
    shot(&mut harness, "relit_1_sky");
    eprintln!("sky: luma {:.1}", mean_luma(&mut harness));
    for (k, azimuth) in [-120.0, 0.0, 120.0].into_iter().enumerate() {
        let lighting = &mut harness.state_mut().shared.lighting;
        lighting.sun = true;
        lighting.shadows = true;
        lighting.sun_azimuth = azimuth;
        lighting.sun_elevation = 35.0;
        let t = std::time::Instant::now();
        harness.step();
        eprintln!(
            "sun at {azimuth}°: frame {:.0?}, luma {:.1}",
            t.elapsed(),
            mean_luma(&mut harness)
        );
        shot(&mut harness, &format!("relit_{}_sun_{azimuth}", k + 2));
    }
    // Close up: as captured, relit without and with sky occlusion.
    harness
        .state_mut()
        .camera
        .frame_sphere(middle, radius * 0.2);
    harness.state_mut().shared.lighting.relight = false;
    harness.step();
    shot(&mut harness, "relit_5_close_captured");
    let lighting = &mut harness.state_mut().shared.lighting;
    lighting.relight = true;
    lighting.sky_occlusion = false;
    harness.step();
    shot(&mut harness, "relit_6_close_no_sky_occlusion");
    harness.state_mut().shared.lighting.sky_occlusion = true;
    for _ in 0..20 {
        harness.step();
    }
    shot(&mut harness, "relit_7_close");
    // The sun's light alone shows its shadows plainly.
    harness.state_mut().shared.lighting.environment_intensity = 0.0;
    harness.step();
    shot(&mut harness, "relit_8_close_sun_only");
    harness
        .state_mut()
        .camera
        .frame_sphere(middle, radius * 0.7);
    harness.step();
    shot(&mut harness, "relit_9_sun_only");
}

/// Mean luma of the viewport.
fn mean_luma(harness: &mut Harness<'_, GausswerkApp>) -> f32 {
    let rect = harness.state().viewport_rect;
    let image = harness.render().expect("render");
    let ppp = harness.ctx.pixels_per_point();
    let (mut sum, mut n) = (0.0f32, 0.0f32);
    for y in (rect.top() * ppp) as u32..(rect.bottom() * ppp) as u32 {
        for x in (rect.left() * ppp) as u32..(rect.right() * ppp) as u32 {
            let [r, g, b, _] = image.get_pixel(x, y).0;
            sum += 0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b);
            n += 1.0;
        }
    }
    sum / n.max(1.0)
}
/// Renders a real mesh file, lit by the default sky and a sun, into
/// `GAUSSWERK_TEST_SHOTS`: `GAUSSWERK_TEST_MESH=model.glb
/// GAUSSWERK_TEST_SHOTS=dir cargo test -p gausswerk -- --ignored real_mesh`
#[test]
#[ignore = "needs GAUSSWERK_TEST_MESH"]
fn real_mesh_renders() {
    let Ok(path) = std::env::var("GAUSSWERK_TEST_MESH") else {
        eprintln!("GAUSSWERK_TEST_MESH not set");
        return;
    };
    let path = std::path::PathBuf::from(path);
    let dir = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let resolve = |rel: &str| std::fs::read(dir.join(rel)).ok();
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let t = std::time::Instant::now();
    let data = std::fs::read(&path).unwrap();
    let gw_io::Content::Mesh(scene) = gw_io::read_file(&name, &data, &resolve).unwrap() else {
        panic!("not a mesh");
    };
    eprintln!("loaded in {:?}: {:?}", t.elapsed(), scene.stats());
    let Some(mut harness) = harness() else {
        return;
    };
    let app = harness.state_mut();
    app.camera.up = UpAxis::PosY;
    let layer = app.mesh_layer(&name, scene);
    app.set_document(name.clone(), Document::with_layer(layer));
    app.camera.yaw = 0.6;
    app.camera.pitch = 0.3;
    // Meshes made from splats keep the capture's axes: view them with its up
    // (`GAUSSWERK_TEST_UP`), from `_YAW`/`_PITCH` (radians), `_ZOOM` × closer.
    let env = |name: &str| std::env::var(name).ok();
    if let Some(up) = env("GAUSSWERK_TEST_UP") {
        let labels = ["+y", "-y", "+z", "-z"];
        let i = labels
            .iter()
            .position(|l| *l == up)
            .expect("+y, -y, +z or -z");
        app.camera.up = UpAxis::ALL[i];
    }
    if let Some(yaw) = env("GAUSSWERK_TEST_YAW") {
        app.camera.yaw = yaw.parse().unwrap();
    }
    if let Some(pitch) = env("GAUSSWERK_TEST_PITCH") {
        app.camera.pitch = pitch.parse().unwrap();
    }
    if let Some(zoom) = env("GAUSSWERK_TEST_ZOOM") {
        app.camera.distance /= zoom.parse::<f32>().unwrap();
    }
    app.shared.lighting.show_environment = true;
    app.shared.lighting.sun = true;
    // Optionally an environment map too, with the sun matched to it.
    if let Ok(hdri) = std::env::var("GAUSSWERK_TEST_HDRI") {
        let image = gw_io::read_environment(&hdri, &std::fs::read(&hdri).unwrap()).unwrap();
        app.shared.lighting.match_sun_to(&image);
        eprintln!(
            "sun at azimuth {:.0}°, elevation {:.0}°",
            app.shared.lighting.sun_azimuth, app.shared.lighting.sun_elevation
        );
        app.set_environment(Some(Arc::new(image)));
    }
    harness.step();
    harness.step();
    shot(&mut harness, "real_mesh");
    assert!(lit_pixels(&mut harness) > 1000);
}

/// Selection timing on a real scene:
/// `GAUSSWERK_TEST_PLY=scene.ply cargo test --release -p gausswerk -- --ignored --nocapture`
#[test]
#[ignore = "needs GAUSSWERK_TEST_PLY"]
fn large_scene_selection_timing() {
    let Ok(path) = std::env::var("GAUSSWERK_TEST_PLY") else {
        eprintln!("GAUSSWERK_TEST_PLY not set");
        return;
    };
    let t = std::time::Instant::now();
    let cloud = gw_io::read_splat_ply(&std::fs::read(path).unwrap()).unwrap();
    let n = cloud.len();
    eprintln!("loaded {n} splats in {:?}", t.elapsed());
    let Some(mut harness) = harness_with(cloud) else {
        return;
    };
    eprintln!("status: {}", harness.state().status);
    let view = harness.state().viewport_rect;

    harness.get_by_label("Box Select (Q)").click();
    harness.step();
    let t = std::time::Instant::now();
    drag(
        &mut harness,
        view.min + egui::vec2(2.0, 2.0),
        view.max - egui::vec2(2.0, 2.0),
    );
    eprintln!(
        "box select of the whole view: {} selected, {:?} for 10 frames + readback",
        selected(&harness),
        t.elapsed()
    );
    let t = std::time::Instant::now();
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    eprintln!("undo: {:?}", t.elapsed());

    harness.get_by_label("Brush Select (Q)").click();
    harness.step();
    let t = std::time::Instant::now();
    let y = view.center().y;
    drag(
        &mut harness,
        pos2(view.left() + 50.0, y),
        pos2(view.right() - 50.0, y),
    );
    eprintln!(
        "brush stroke: {} selected, {:?}",
        selected(&harness),
        t.elapsed()
    );
    assert!(selected(&harness) > 0);

    // Move the selection: committing bakes it into the data and re-uploads.
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    let center = screen_pos(&harness, pivot(&harness));
    let t = std::time::Instant::now();
    drag(
        &mut harness,
        center + egui::vec2(-50.0, 0.0),
        center + egui::vec2(-90.0, 0.0),
    );
    eprintln!("move selection (drag + commit): {:?}", t.elapsed());
    let t = std::time::Instant::now();
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    eprintln!("undo move: {:?}", t.elapsed());

    // Appending splats and undoing that, with buffers that grow with headroom.
    let mut time = |name: &str, k: Key, modifiers: Modifiers| {
        let t = std::time::Instant::now();
        key(&mut harness, k, modifiers);
        eprintln!("{name}: {:?}", t.elapsed());
    };
    time("duplicate", Key::D, Modifiers::COMMAND);
    time("undo duplicate", Key::Z, Modifiers::COMMAND);
    time("redo duplicate", Key::Y, Modifiers::COMMAND);
    time("hide", Key::H, Modifiers::NONE);
    time("unhide all", Key::H, Modifiers::ALT);
    drop(time);

    // Small edits on a big scene.
    harness.get_by_label("Box Select (Q)").click();
    harness.step();
    let c = view.center();
    drag(
        &mut harness,
        c - egui::vec2(10.0, 10.0),
        c + egui::vec2(10.0, 10.0),
    );
    eprintln!("small selection: {} selected", selected(&harness));
    let mut time = |name: &str, k: Key, modifiers: Modifiers| {
        let t = std::time::Instant::now();
        key(&mut harness, k, modifiers);
        eprintln!("{name}: {:?}", t.elapsed());
    };
    time("duplicate small", Key::D, Modifiers::COMMAND);
    time("undo duplicate small", Key::Z, Modifiers::COMMAND);
    time("redo duplicate small", Key::Y, Modifiers::COMMAND);
    time("hide small", Key::H, Modifiers::NONE);
    // For comparison: a frame with nothing to do (no splat is selected now).
    time("no-op (hide nothing)", Key::H, Modifiers::NONE);
}

/// Where a world-space point appears on screen.
fn screen_pos(harness: &Harness<'_, GausswerkApp>, world: glam::Vec3) -> Pos2 {
    let app = harness.state();
    let rect = app.viewport_rect;
    let proj = app.camera.projection_matrix(rect.width() / rect.height());
    let ndc = (proj * app.camera.view_matrix()).project_point3(world);
    pos2(
        rect.left() + (ndc.x + 1.0) * 0.5 * rect.width(),
        rect.top() + (1.0 - ndc.y) * 0.5 * rect.height(),
    )
}

fn pivot(harness: &Harness<'_, GausswerkApp>) -> glam::Vec3 {
    harness.state().target.frame.expect("document loaded").pivot
}

#[test]
fn gizmo_moves_whole_cloud_or_selection() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // Move tool; nothing selected, so the whole cloud moves.
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    let center = screen_pos(&harness, pivot(&harness));
    // Grab the X arrow (it points left on screen from this side) and pull it
    // further along. The center would hit the Z axis, which faces the camera.
    drag(
        &mut harness,
        center + egui::vec2(-50.0, 0.0),
        center + egui::vec2(-110.0, 0.0),
    );
    shot(&mut harness, "6_moved_cloud");
    let doc = harness.state().document.as_ref().unwrap();
    let moved = doc.layers()[0].transform.translation;
    assert!(
        moved.x > 0.1 && moved.y.abs() < 1e-4 && moved.z.abs() < 1e-4,
        "expected a move along +X: {moved}"
    );
    assert_eq!(
        doc.splats().positions[0],
        [-1.0, -1.0, 0.0],
        "data must not change"
    );

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    let doc = harness.state().document.as_ref().unwrap();
    assert_eq!(doc.layers()[0].transform, gw_core::Trs::IDENTITY);

    // Select the left half, then move only that.
    harness.get_by_label("Box Select (Q)").click();
    harness.step();
    let view = harness.state().viewport_rect;
    drag(
        &mut harness,
        pos2(view.left() + 5.0, view.top() + 5.0),
        pos2(view.center().x, view.bottom() - 5.0),
    );
    let selected = selected(&harness);
    assert!(selected > 4000, "selected {selected}");
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    let center = screen_pos(&harness, pivot(&harness));
    drag(
        &mut harness,
        center + egui::vec2(-50.0, 0.0),
        center + egui::vec2(-100.0, 0.0),
    );
    shot(&mut harness, "7_moved_selection");
    let doc = harness.state().document.as_ref().unwrap();
    assert_eq!(
        doc.layers()[0].transform,
        gw_core::Trs::IDENTITY,
        "only the selection moves"
    );
    let (moved, kept): (Vec<usize>, Vec<usize>) =
        (0..doc.splats().len()).partition(|&i| doc.states()[i].is_selected());
    let original = grid_cloud();
    // Selected splats moved along +X only.
    for &i in &moved {
        let [x, y, z] = doc.splats().positions[i];
        let [x0, y0, z0] = original.positions[i];
        assert!(x > x0 + 0.05 && y == y0 && z == z0, "splat {i} moved oddly");
    }
    assert!(
        kept.iter()
            .all(|&i| doc.splats().positions[i] == original.positions[i])
    );

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    let doc = harness.state().document.as_ref().unwrap();
    for (a, b) in doc.splats().positions.iter().zip(&original.positions) {
        assert!((glam::Vec3::from(*a) - glam::Vec3::from(*b)).length() < 1e-5);
    }
}

#[test]
fn gizmo_scales_whole_cloud() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    key(&mut harness, Key::R, Modifiers::NONE);
    harness.step();
    let center = screen_pos(&harness, pivot(&harness));
    // The outer ring (about 100 px out) scales uniformly; drag it outwards.
    drag(
        &mut harness,
        center + egui::vec2(100.0, 0.0),
        center + egui::vec2(160.0, 0.0),
    );
    shot(&mut harness, "8_scaled_cloud");
    let scale = harness.state().document.as_ref().unwrap().layers()[0]
        .transform
        .scale;
    assert!(
        (scale.x - scale.y).abs() < 1e-4 && (scale.x - 1.0).abs() > 0.05,
        "scale {scale}"
    );
}

#[test]
fn every_theme_renders() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    for theme in crate::theme::Theme::ALL {
        theme.apply(&harness.ctx);
        harness.state_mut().theme = theme;
        harness.step();
        shot(&mut harness, &format!("theme_{}", theme.label()));
    }
}

/// There's no Navigate tool: the app starts on Box Select, the camera moves
/// with the other buttons, and its options are in the tool strip.
#[test]
fn the_app_starts_on_box_select_with_the_camera_options_in_the_strip() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Box Select")
    );
    assert!(harness.query_by_label_contains("Navigate").is_none());
    // A plain left drag selects rather than orbits.
    let view = harness.state().viewport_rect;
    let yaw = harness.state().camera.yaw;
    drag(
        &mut harness,
        view.left_top() + egui::vec2(5.0, 5.0),
        view.right_bottom() - egui::vec2(5.0, 5.0),
    );
    settle(&mut harness);
    assert!(selected(&harness) > 0);
    assert_eq!(harness.state().camera.yaw, yaw);

    // The Scene panel has the views too; the popup adds its own.
    let tops = |harness: &Harness<'_, GausswerkApp>| harness.query_all_by_label("Top").count();
    let docked = tops(&harness);
    harness.get_by_label("Camera options").click();
    harness.run_steps(2);
    assert_eq!(tops(&harness), docked + 1);
    // The popup's is the last one.
    harness.query_all_by_label("Top").last().unwrap().click();
    harness.run_steps(2);
    assert_eq!(
        harness.state().camera.pitch,
        std::f32::consts::FRAC_PI_2,
        "not looking down from the top"
    );
    // Still open, for the next view.
    assert_eq!(tops(&harness), docked + 1);
}

/// Tools sharing a key take turns on it: Q goes back to the selection tool
/// used last, then on to the next one; Shift+Q back.
#[test]
fn q_cycles_the_selection_tools_and_brings_back_the_last_one() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut press = |key_: Key, modifiers| {
        key(&mut harness, key_, modifiers);
        harness.state_mut().active_tool_name().unwrap()
    };
    // In the strip's order, from Box Select (where the app starts).
    assert_eq!(press(Key::Q, Modifiers::NONE), "Brush Select");
    assert_eq!(press(Key::Q, Modifiers::NONE), "Lasso Select");
    assert_eq!(press(Key::Q, Modifiers::NONE), "Box Select");
    assert_eq!(press(Key::Q, Modifiers::SHIFT), "Lasso Select");
    // From another tool, Q brings back the last one.
    assert_eq!(press(Key::W, Modifiers::NONE), "Move");
    assert_eq!(press(Key::Q, Modifiers::NONE), "Lasso Select");
    // Keys no tool shares still just pick theirs.
    assert_eq!(press(Key::E, Modifiers::NONE), "Rotate");
    assert_eq!(press(Key::E, Modifiers::NONE), "Rotate");
}

/// F frames the selection, or the scene when nothing is selected; Home and
/// Shift+F always the scene.
#[test]
fn f_frames_the_selection_and_home_the_scene() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let framed = |harness: &mut Harness<'_, GausswerkApp>, key_: Key, modifiers| {
        // Look from elsewhere first, so framing has something to do.
        harness.state_mut().camera.distance *= 3.0;
        harness.state_mut().camera.target += glam::Vec3::X;
        key(harness, key_, modifiers);
        let camera = &harness.state().camera;
        (camera.target, camera.distance)
    };
    let (scene_target, scene_distance) = framed(&mut harness, Key::Home, Modifiers::NONE);
    let same = |(t, d): (glam::Vec3, f32)| {
        (t - scene_target).length() < 1e-4 && (d - scene_distance).abs() < 1e-4
    };
    assert!(
        same(framed(&mut harness, Key::F, Modifiers::NONE)),
        "nothing selected"
    );
    assert!(same(framed(&mut harness, Key::F, Modifiers::SHIFT)));

    // A small corner of the grid, selected.
    let view = harness.state().viewport_rect;
    let corner = view.center() + egui::vec2(view.width() * 0.05, view.height() * 0.05);
    drag(&mut harness, view.center(), corner);
    settle(&mut harness);
    assert!(selected(&harness) > 0);
    let (target, distance) = framed(&mut harness, Key::F, Modifiers::NONE);
    assert!(
        distance < scene_distance * 0.5,
        "{distance} vs {scene_distance}"
    );
    assert!((target - scene_target).length() > 1e-3);
    assert!(same(framed(&mut harness, Key::Home, Modifiers::NONE)));
}

#[test]
fn hide_panels_leaves_the_viewport() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    for theme in [crate::theme::Theme::Graphite, crate::theme::Theme::Floating] {
        theme.apply(&harness.ctx);
        harness.state_mut().theme = theme;
        // Panels take a frame to size themselves in a new theme.
        harness.step();
        harness.step();
        let docked = harness.state().viewport_rect;
        assert!(harness.query_by_label("File").is_some());
        key(&mut harness, Key::Space, Modifiers::COMMAND);
        harness.step();
        assert!(harness.state().panels_hidden);
        // No menu bar or panels; the viewport has their room.
        assert!(harness.query_by_label("File").is_none());
        let alone = harness.state().viewport_rect;
        assert!(alone.contains_rect(docked), "{alone:?} {docked:?}");
        assert!(alone.area() > docked.area() * 1.2, "{alone:?} {docked:?}");
        // The tool strip stays.
        assert!(harness.query_by_label("Box Select (Q)").is_some());
        shot(&mut harness, &format!("panels_hidden_{}", theme.label()));
        key(&mut harness, Key::Space, Modifiers::COMMAND);
        harness.step();
        assert!(!harness.state().panels_hidden);
        assert!(harness.query_by_label("File").is_some());
        // The notice about getting them back goes with them, and was never
        // the status bar's.
        assert!(harness.query_by_label_contains("Panels hidden").is_none());
        harness.step();
        assert_eq!(harness.state().viewport_rect, docked, "{theme:?}");
    }
}

#[test]
fn a_finished_job_s_toast_undoes_its_edit() {
    let Some(mut harness) = harness_with(holed_surface()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // In the Floating theme, which shows the job in the tray.
    let theme = crate::theme::Theme::Floating;
    theme.apply(&harness.ctx);
    harness.state_mut().theme = theme;
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    open_panel(&mut harness, "Fill Holes");
    harness.get_by_label("Fill holes").click();
    harness.step();
    finish_job(&mut harness);
    harness.step();
    assert_eq!(doc(&harness).layers().len(), 2);
    harness.get_by_label("Undo").click();
    harness.step();
    harness.step();
    assert_eq!(doc(&harness).layers().len(), 1);
    // The toast went with it.
    assert!(harness.query_by_label("Undo").is_none());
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

fn cloud_scale(harness: &Harness<'_, GausswerkApp>) -> glam::Vec3 {
    harness.state().document.as_ref().unwrap().layers()[0]
        .transform
        .scale
}

#[test]
fn transform_panel_follows_the_gizmo() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    let center = screen_pos(&harness, pivot(&harness));
    let (a, b) = (
        center + egui::vec2(-50.0, 0.0),
        center + egui::vec2(-110.0, 0.0),
    );
    press_and_move(&mut harness, a, b);
    // Panels show the preview from the previous frame: settle one frame.
    harness.step();
    // Mid-drag the panel shows the gizmo's values, read-only.
    assert!(harness.query_by_label("Gizmo in use…").is_some());
    let preview = harness.state().shared.tool_preview.expect("gizmo preview");
    shot(&mut harness, "9_panel_follows_gizmo");
    release(&mut harness, b);
    assert!(harness.query_by_label("Gizmo in use…").is_none());
    // The committed transform is what was previewed.
    let committed = harness.state().document.as_ref().unwrap().layers()[0]
        .transform
        .matrix();
    assert!(
        committed.abs_diff_eq(preview, 1e-4),
        "{committed} vs {preview}"
    );
}

#[test]
fn scale_dot_is_uniform_and_axes_are_not() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    key(&mut harness, Key::R, Modifiers::NONE);
    harness.step();
    let center = screen_pos(&harness, pivot(&harness));

    // The center dot: up and right grows uniformly.
    drag(&mut harness, center, center + egui::vec2(30.0, -30.0));
    let s = cloud_scale(&harness);
    assert!(s.x > 1.2 && s.x == s.y && s.y == s.z, "dot scale {s}");
    key(&mut harness, Key::Z, Modifiers::COMMAND);

    // The X handle (pointing left from this side) scales only X, even with
    // the panel's "Uniform scale" on: that setting is for numeric input.
    assert!(harness.state().shared.transform_settings.uniform_scale);
    let x_handle = center + egui::vec2(-60.0, 0.0);
    drag(&mut harness, x_handle, x_handle + egui::vec2(-40.0, 0.0));
    let s = cloud_scale(&harness);
    assert!(
        s.x != 1.0 && s.y == 1.0 && s.z == 1.0,
        "single-axis scale {s}"
    );
}

/// `'a` ties the returned document to the borrow of `harness` (the harness
/// has its own lifetime too, so Rust can't pick one on its own).
fn doc<'a>(harness: &'a Harness<'_, GausswerkApp>) -> &'a Document {
    harness.state().document.as_ref().unwrap()
}

#[test]
fn duplicate_paste_and_layer_operations() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // Select the left half and duplicate it into a new layer.
    harness.get_by_label("Box Select (Q)").click();
    harness.step();
    let view = harness.state().viewport_rect;
    drag(
        &mut harness,
        pos2(view.left() + 5.0, view.top() + 5.0),
        pos2(view.center().x, view.bottom() - 5.0),
    );
    let half = selected(&harness);
    key(&mut harness, Key::D, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).splats().len(), 10_000 + half);
    assert_eq!(doc(&harness).layers().len(), 2);
    assert_eq!(doc(&harness).active_layer(), 1);
    // The copies are selected, the originals not.
    assert_eq!(selected(&harness), half);
    assert!(
        doc(&harness)
            .selected_indices()
            .iter()
            .all(|&i| i >= 10_000)
    );
    shot(&mut harness, "10_duplicated");

    // Moving them leaves the originals alone.
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    let center = screen_pos(&harness, pivot(&harness));
    drag(
        &mut harness,
        center + egui::vec2(-50.0, 0.0),
        center + egui::vec2(-150.0, 0.0),
    );
    let original = grid_cloud();
    let d = doc(&harness);
    assert!((0..10_000).all(|i| d.splats().positions[i] == original.positions[i]));
    assert!(d.splats().positions[10_000][0] > original.positions[0][0] + 0.1);
    shot(&mut harness, "11_moved_duplicate");

    // Copy + paste (egui turns Ctrl+C / Ctrl+V into these events).
    harness.event(Event::Copy);
    harness.step();
    let marker = harness.state().status.clone();
    assert!(marker.starts_with("Copied"), "{marker}");
    harness.event(Event::Paste("Gausswerk splats (copied)".into()));
    harness.step();
    harness.step();
    assert_eq!(doc(&harness).layers().len(), 3);
    assert_eq!(doc(&harness).splats().len(), 10_000 + 2 * half);
    // Text that isn't ours doesn't paste splats.
    harness.event(Event::Paste("some other text".into()));
    harness.step();
    assert_eq!(doc(&harness).layers().len(), 3);

    // Delete the pasted layer from the Layers panel's menu, then merge the
    // duplicate into the base layer.
    // A menu's first frame only measures it (its buttons are disabled).
    harness.get_by_label("Layer ⏷").click();
    harness.step();
    harness.step();
    harness.get_by_label("Delete").click();
    harness.step();
    harness.step();
    assert!(doc(&harness).layers()[2].removed);
    assert_eq!(doc(&harness).active_layer(), 1);
    harness.get_by_label("Merge into").click();
    harness.step();
    harness.step();
    let base = doc(&harness).layers()[0].name.clone();
    // The menu's entry is the last button with that name (the list has one).
    harness.get_all_by_label(&base).last().unwrap().click();
    harness.step();
    harness.step();
    let d = doc(&harness);
    assert!(d.layers()[1].removed);
    assert!(d.layer_of().iter().take(10_000 + half).all(|&l| l == 0));
    assert_eq!(gw_core::layer::flatten(d).len(), 10_000 + half);
    shot(&mut harness, "12_merged");

    // Undo everything back to the original scene.
    for _ in 0..10 {
        key(&mut harness, Key::Z, Modifiers::COMMAND);
    }
    let d = doc(&harness);
    assert_eq!(d.splats().len(), 10_000);
    assert_eq!(d.layers().len(), 1);
}

#[test]
fn import_adds_a_layer() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut extra = grid_cloud();
    extra.truncate(100);
    harness.state_mut().import_layer("extra.spz".into(), extra);
    harness.step();
    let d = doc(&harness);
    assert_eq!(d.splats().len(), 10_100);
    assert_eq!(d.layers()[1].name, "extra");
    assert_eq!(d.active_layer(), 1);
    // Listed in the Layers panel with its splat count.
    assert!(harness.query_by_label("extra 100").is_some());
}

/// Viewport pixels that show something other than the background.
fn lit_pixels(harness: &mut Harness<'_, GausswerkApp>) -> usize {
    let image = harness.render().expect("render");
    let view = harness.state().viewport_rect * harness.ctx.pixels_per_point();
    image
        .enumerate_pixels()
        .filter(|&(x, y, p)| {
            view.contains(pos2(x as f32 + 0.5, y as f32 + 0.5)) && p.0[..3].iter().any(|&c| c > 40)
        })
        .count()
}

/// Splat count and capacity of the GPU copy.
fn gpu_size(harness: &Harness<'_, GausswerkApp>) -> (usize, usize) {
    harness
        .state()
        .with_gpu_splats(|splats, _| (splats.len(), splats.capacity()))
        .expect("GPU splats")
}

#[test]
fn hide_lock_and_incremental_gpu_updates() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let shown = lit_pixels(&mut harness);
    assert!(shown > 1000, "{shown}");
    assert_eq!(gpu_size(&harness), (10_000, 10_000));

    // Hide everything, then unhide it: the GPU state follows.
    key(&mut harness, Key::A, Modifiers::COMMAND);
    key(&mut harness, Key::H, Modifiers::NONE);
    assert_eq!(harness.state().shared.counts.hidden, 10_000);
    assert_eq!(selected(&harness), 0);
    assert_eq!(lit_pixels(&mut harness), 0);
    key(&mut harness, Key::H, Modifiers::ALT);
    assert_eq!(harness.state().shared.counts.hidden, 0);
    assert_eq!(lit_pixels(&mut harness), shown);

    // Lock the left half: Select All then skips it.
    harness.get_by_label("Box Select (Q)").click();
    harness.step();
    let view = harness.state().viewport_rect;
    drag(
        &mut harness,
        pos2(view.left() + 5.0, view.top() + 5.0),
        pos2(view.center().x, view.bottom() - 5.0),
    );
    let half = selected(&harness);
    assert!(half > 1000 && half < 9000, "{half}");
    key(&mut harness, Key::L, Modifiers::NONE);
    assert_eq!(harness.state().shared.counts.locked, half);
    shot(&mut harness, "20_locked_left_half");
    // Locked splats are still drawn (the active tool may draw a few pixels).
    assert!(lit_pixels(&mut harness).abs_diff(shown) < shown / 100);
    key(&mut harness, Key::A, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 10_000 - half);

    // Locked splats can't be hidden either; unlocked, Hide Unselected hides
    // the left half again.
    key(&mut harness, Key::H, Modifiers::SHIFT);
    assert_eq!(harness.state().shared.counts.hidden, 0);
    key(&mut harness, Key::L, Modifiers::ALT);
    assert_eq!(harness.state().shared.counts.locked, 0);
    key(&mut harness, Key::H, Modifiers::SHIFT);
    assert_eq!(harness.state().shared.counts.hidden, half);
    let right_only = lit_pixels(&mut harness);
    assert!(right_only < shown * 3 / 4, "{right_only} of {shown}");
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(harness.state().shared.counts.hidden, 0);

    // Duplicating grows the GPU buffers with headroom; undo and redo keep them.
    key(&mut harness, Key::D, Modifiers::COMMAND);
    let n = 10_000 + (10_000 - half);
    let (len, capacity) = gpu_size(&harness);
    assert_eq!(len, n);
    assert!(capacity > n, "no headroom: {capacity}");
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(gpu_size(&harness), (10_000, capacity));
    key(&mut harness, Key::Y, Modifiers::COMMAND);
    assert_eq!(gpu_size(&harness), (n, capacity));
    assert_eq!(doc(&harness).splats().len(), n);
}

/// The lattice the Lattice tool fits around the selection by default.
fn default_lattice(harness: &Harness<'_, GausswerkApp>) -> gw_core::lattice::Lattice {
    let (min, max) = doc(harness).selection_bounds().expect("a selection");
    gw_core::lattice::Lattice::around(
        min,
        max,
        glam::Quat::IDENTITY,
        [3, 3, 3],
        gw_core::lattice::Interpolation::Smooth,
    )
}

/// Box-picks the row of lattice points at the top of the screen, then drags
/// one of them up. Returns that row's y index in the lattice.
fn bend_top_row(harness: &mut Harness<'_, GausswerkApp>) -> usize {
    let lattice = default_lattice(harness);
    let pts: Vec<Pos2> = (0..lattice.points.len())
        .map(|i| screen_pos(harness, lattice.rest_point(i)))
        .collect();
    // The camera's up axis may be -Y, so look at the screen to find the top.
    let row = if pts[lattice.index(0, 0, 1)].y < pts[lattice.index(0, 2, 1)].y {
        0
    } else {
        2
    };
    let top: Vec<Pos2> = (0..pts.len())
        .filter(|&i| lattice.coords(i)[1] == row)
        .map(|i| pts[i])
        .collect();
    let left = top.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
    let right = top.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
    let highest = top.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
    let lowest = top.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
    let middle_row = pts[lattice.index(0, 1, 1)].y;
    assert!(middle_row - lowest > 40.0, "rows too close on screen");
    drag(
        harness,
        pos2(left - 20.0, highest - 20.0),
        pos2(right + 20.0, (lowest + middle_row) * 0.5),
    );
    // The left end of the row, far from the gizmo at the row's center.
    let grab = pts[lattice.index(0, row, 1)];
    drag(harness, grab, grab + egui::vec2(0.0, -60.0));
    row
}

fn positions(harness: &Harness<'_, GausswerkApp>) -> Vec<[f32; 3]> {
    doc(harness).splats().positions.clone()
}

#[test]
fn lattice_bends_the_selection() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let original = grid_cloud().positions;
    // Back off, so the whole lattice and the bend stay in view.
    harness.state_mut().camera.distance *= 1.8;
    key(&mut harness, Key::A, Modifiers::COMMAND);
    key(&mut harness, Key::T, Modifiers::NONE);
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Lattice")
    );
    let edits = |h: &Harness<'_, GausswerkApp>| h.state().history.done_names().count();
    let before = edits(&harness);

    let row = bend_top_row(&mut harness);
    shot(&mut harness, "lattice_bent");
    assert_eq!(positions(&harness), original, "only previewed so far");

    // Undo steps back inside the tool: applying then does nothing.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    key(&mut harness, Key::Enter, Modifiers::NONE);
    assert_eq!(edits(&harness), before);
    assert_eq!(positions(&harness), original);

    // Redo brings the bend back, and Enter applies it.
    key(&mut harness, Key::Y, Modifiers::COMMAND);
    key(&mut harness, Key::Enter, Modifiers::NONE);
    harness.step();
    shot(&mut harness, "lattice_applied");
    assert_eq!(edits(&harness), before + 1);
    assert_eq!(harness.state().history.undo_name(), Some("Lattice Deform"));
    let bent = positions(&harness);
    // How far grid row `j` (at y = -1 + 2j/99) moved; only y may change.
    let shift = |j: usize| {
        let i = j * 100 + 50;
        let (a, b) = (bent[i], original[i]);
        assert!(
            (a[0] - b[0]).abs() < 1e-4 && (a[2] - b[2]).abs() < 1e-4,
            "{a:?}"
        );
        (a[1] - b[1]).abs()
    };
    let (near, far) = if row == 0 { (0, 99) } else { (99, 0) };
    let (near, middle, far) = (shift(near), shift(50), shift(far));
    assert!(near > 0.1, "dragged side moved {near}");
    // Barely: the lattice is padded, so the far side is just inside it.
    assert!(far < near * 0.01, "far side moved {far}");
    // Smooth bending: the middle moves too, but much less.
    assert!(
        middle > 0.01 && middle < near * 0.5,
        "{near} {middle} {far}"
    );

    // Undo (now of the document edit) restores the splats exactly.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(positions(&harness), original);

    // Escape drops a bend but keeps the tool, and can itself be undone.
    harness.step();
    bend_top_row(&mut harness);
    key(&mut harness, Key::Escape, Modifiers::NONE);
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Lattice")
    );
    key(&mut harness, Key::Enter, Modifiers::NONE);
    assert_eq!(positions(&harness), original);
    key(&mut harness, Key::Z, Modifiers::COMMAND);

    // Switching tools applies a pending bend rather than losing it.
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    assert_eq!(harness.state().history.undo_name(), Some("Lattice Deform"));
    let reapplied = positions(&harness);
    for (a, b) in reapplied.iter().zip(&bent) {
        assert!((glam::Vec3::from(*a) - glam::Vec3::from(*b)).length() < 1e-5);
    }
}

/// The test grid stretched to 2 × 4 (long along Y), then turned 70° about
/// Y, so its normal points mostly sideways on screen.
fn tilted_patch() -> (SplatCloud, glam::Quat) {
    let tilt = glam::Quat::from_rotation_y(70f32.to_radians());
    let mut cloud = grid_cloud();
    for p in &mut cloud.positions {
        let v = tilt * glam::Vec3::new(p[0], p[1] * 2.0, p[2]);
        *p = v.into();
    }
    (cloud, tilt)
}

fn axes(harness: &Harness<'_, GausswerkApp>) -> glam::Quat {
    harness
        .state()
        .target
        .frame
        .expect("document loaded")
        .orientation
}

#[test]
fn local_axes_follow_the_selection() {
    let (cloud, tilt) = tilted_patch();
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    // X along the long side, Y the patch's normal (both up to sign).
    let frame = axes(&harness);
    let normal = tilt * glam::Vec3::Z;
    assert!(
        (frame * glam::Vec3::X).dot(glam::Vec3::Y).abs() > 0.999,
        "{frame}"
    );
    assert!((frame * glam::Vec3::Y).dot(normal).abs() > 0.999, "{frame}");

    // Turning the selection turns its axes exactly with it.
    let pivot = pivot(&harness);
    let turn = glam::Quat::from_axis_angle(glam::Vec3::new(0.3, 1.0, -0.2).normalize(), 0.8);
    let delta = glam::Mat4::from_translation(pivot)
        * glam::Mat4::from_quat(turn)
        * glam::Mat4::from_translation(-pivot);
    harness
        .state_mut()
        .frame_actions
        .push(ToolAction::CommitTransform {
            delta,
            name: "Turn".into(),
        });
    harness.step();
    harness.step();
    assert!(axes(&harness).abs_diff_eq(turn * frame, 1e-4));
    // Undoing goes back to the shape's own axes.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert!(axes(&harness).abs_diff_eq(frame, 1e-4));

    // In Local mode, the move gizmo's Y arrow pushes the patch along its normal.
    harness.state_mut().shared.transform_settings.orientation = gw_plugin_api::Orientation::Local;
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    let center = screen_pos(&harness, pivot);
    let y_tip = screen_pos(&harness, pivot + frame * glam::Vec3::Y * 0.1);
    let along = (y_tip - center).normalized();
    let before = positions(&harness);
    drag(&mut harness, center + along * 70.0, center + along * 130.0);
    shot(&mut harness, "local_move_along_normal");
    let after = positions(&harness);
    let moved = glam::Vec3::from(after[0]) - glam::Vec3::from(before[0]);
    assert!(moved.length() > 0.05, "moved {moved}");
    let y = frame * glam::Vec3::Y;
    assert!(
        moved.normalize().dot(y).abs() > 0.999,
        "moved {moved} vs normal {y}"
    );
}

#[test]
fn local_axes_can_be_turned_by_hand() {
    let (cloud, _) = tilted_patch();
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    let auto = axes(&harness);
    let set = |h: &mut Harness<'_, GausswerkApp>, a: Option<glam::Quat>| {
        h.state_mut()
            .frame_actions
            .push(ToolAction::SetLocalAxes(a));
        h.step();
        h.step();
    };

    // Set axes stick, are carried through a transform, and come back on undo.
    let mine = glam::Quat::from_rotation_z(0.4) * auto;
    set(&mut harness, Some(mine));
    assert!(axes(&harness).abs_diff_eq(mine, 1e-6));
    let pivot = pivot(&harness);
    let turn = glam::Quat::from_rotation_y(0.5);
    let delta = glam::Mat4::from_translation(pivot)
        * glam::Mat4::from_quat(turn)
        * glam::Mat4::from_translation(-pivot);
    harness
        .state_mut()
        .frame_actions
        .push(ToolAction::CommitTransform {
            delta,
            name: "Turn".into(),
        });
    harness.step();
    harness.step();
    assert!(axes(&harness).abs_diff_eq(turn * mine, 1e-4));
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert!(axes(&harness).abs_diff_eq(mine, 1e-6));
    // Auto goes back to the axes from the shape.
    set(&mut harness, None);
    assert!(axes(&harness).abs_diff_eq(auto, 1e-6));

    // Holding D and dragging a ring of the axes gizmo turns the axes only.
    harness.event(Event::Key {
        key: Key::D,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    assert!(harness.state().target.editing_axes);
    let center = screen_pos(&harness, pivot);
    let before = positions(&harness);
    // Along the view-axis ring: a circle of 100 points whatever the view, so
    // unlike the axis rings it doesn't move with the viewport's shape.
    drag(
        &mut harness,
        center + egui::vec2(0.0, -100.0),
        center + egui::vec2(70.7, -70.7),
    );
    shot(&mut harness, "edit_axes");
    harness.event(Event::Key {
        key: Key::D,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    assert!(!harness.state().target.editing_axes);
    assert!(
        !axes(&harness).abs_diff_eq(auto, 1e-3),
        "the axes should have turned"
    );
    assert_eq!(
        positions(&harness),
        before,
        "editing axes must not move splats"
    );

    // Esc leaves the Edit toggle.
    harness.state_mut().shared.transform_settings.edit_axes = true;
    harness.step();
    key(&mut harness, Key::Escape, Modifiers::NONE);
    assert!(!harness.state().shared.transform_settings.edit_axes);
}

/// A picked depth turns back into the point it came from, from any camera.
/// Unprojecting the far plane instead gave NaN in ~4% of these, which a
/// double-click then put into the camera angles, blanking the view.
#[test]
fn pick_point_matches_the_pixel_and_depth() {
    use glam::Vec3;
    let mut seed = 12345u32;
    let mut rnd = move || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as f32 / (1u32 << 24) as f32
    };
    for i in 0..20000 {
        let camera = OrbitCamera {
            distance: 10f32.powf(rnd() * 4.0 - 2.0),
            yaw: rnd() * std::f32::consts::TAU,
            pitch: rnd() * 3.0 - 1.5,
            target: (Vec3::new(rnd(), rnd(), rnd()) - 0.5) * 10f32.powf(rnd() * 3.0),
            projection: if i % 4 == 0 {
                Projection::Orthographic
            } else {
                Projection::Perspective
            },
            ..Default::default()
        };
        let pick = Pick {
            view: camera.view_matrix(),
            proj: camera.projection_matrix(1.6),
            ndc: glam::Vec2::new(rnd(), rnd()) * 2.0 - 1.0,
            splat_depth: None,
            mesh_depth: None,
            purpose: PickUse::Focus,
        };
        let depth = camera.distance * (0.01 + rnd() * 3.0);
        let point = pick.point_at(depth);
        // In f64 the far-plane unprojection is exact enough to compare with.
        let inv = (pick.proj.as_dmat4() * pick.view.as_dmat4()).inverse();
        let near = inv.project_point3(pick.ndc.as_dvec2().extend(0.0));
        let far = inv.project_point3(pick.ndc.as_dvec2().extend(1.0));
        let forward = -pick.view.as_dmat4().row(2).truncate();
        let eye = pick.view.as_dmat4().inverse().w_axis.truncate();
        let t = (f64::from(depth) - (near - eye).dot(forward)) / (far - near).dot(forward);
        let expected = near + (far - near) * t;
        // f32 resolves world positions to ~1e-7 of their size.
        let tolerance = 1e-4 * f64::from(depth) + 1e-6 * expected.length();
        assert!(
            point.as_dvec3().distance(expected) <= tolerance,
            "{camera:?} at {} depth {depth}: {point}, expected {expected}",
            pick.ndc
        );
    }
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

#[test]
fn a_middle_click_focuses_on_the_point_under_the_cursor() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let eye = harness.state().camera.eye();
    // A point on the grid (the z = 0 plane), off the view's center.
    let spot = glam::Vec3::new(0.5, 0.3, 0.0);
    let at = screen_pos(&harness, spot);
    click_with(&mut harness, PointerButton::Middle, at, Modifiers::NONE);
    let camera = &harness.state().camera;
    assert!(
        (camera.target - spot).length() < 0.03,
        "target {} vs {spot}",
        camera.target
    );
    assert!(
        (camera.eye() - eye).length() < 1e-3,
        "the eye must stay put"
    );
    // The point is now in the middle of the view.
    let view = harness.state().viewport_rect;
    assert!(screen_pos(&harness, spot).distance(view.center()) < 2.0);

    // With a tool active, a plain click (even a double one) belongs to the
    // tool...
    key(&mut harness, Key::Q, Modifiers::NONE);
    let other = glam::Vec3::new(-0.6, -0.4, 0.0);
    let at = screen_pos(&harness, other);
    harness
        .ctx
        .options_mut(|o| o.input_options.max_double_click_delay = 3.0);
    for _ in 0..2 {
        click_with(&mut harness, PointerButton::Primary, at, Modifiers::NONE);
    }
    settle(&mut harness);
    assert!((harness.state().camera.target - spot).length() < 0.03);
    // ...while a middle click still focuses, and so does Alt + click, its
    // stand-in.
    click_with(&mut harness, PointerButton::Middle, at, Modifiers::NONE);
    assert!((harness.state().camera.target - other).length() < 0.03);
    click_with(&mut harness, PointerButton::Primary, at, Modifiers::ALT);
    assert!((harness.state().camera.target - other).length() < 0.03);
    let back = screen_pos(&harness, spot);
    click_with(&mut harness, PointerButton::Primary, back, Modifiers::ALT);
    assert!((harness.state().camera.target - spot).length() < 0.03);

    // Nothing there: the camera stays.
    let corner = view.left_top() + egui::vec2(3.0, 3.0);
    click_with(&mut harness, PointerButton::Middle, corner, Modifiers::NONE);
    assert!((harness.state().camera.target - spot).length() < 0.03);
    assert!(harness.state().status.contains("Nothing solid"));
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

#[test]
fn the_wheel_zooms_towards_the_cursor_when_asked() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let spot = glam::Vec3::new(0.5, 0.3, 0.0);
    let at = screen_pos(&harness, spot);
    // By default towards the orbit target, which stays put.
    let before = harness.state().camera.clone();
    wheel(&mut harness, at);
    let camera = &harness.state().camera;
    assert!(camera.distance < before.distance * 0.99, "didn't zoom in");
    assert!((camera.target - before.target).length() < 1e-5);

    // Towards the cursor: what's under it stays there, and the target moves
    // towards it.
    harness.state_mut().navigation.settings.zoom_to_cursor = true;
    let at = screen_pos(&harness, spot);
    let before = harness.state().camera.clone();
    wheel(&mut harness, at);
    let camera = &harness.state().camera;
    assert!(camera.distance < before.distance * 0.99, "didn't zoom in");
    let moved = screen_pos(&harness, spot).distance(at);
    assert!(moved < 0.5, "the spot moved {moved} points");
    assert!(
        (camera.target - spot).length() < (before.target - spot).length() * 0.99,
        "the target didn't move towards the spot"
    );
}

#[test]
fn orthographic_views_and_standard_views() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // The grid faces the camera in the target's plane, so switching keeps it
    // the same size on screen.
    let perspective = lit_pixels(&mut harness);
    key(&mut harness, Key::Num5, Modifiers::NONE);
    assert_eq!(harness.state().camera.projection, Projection::Orthographic);
    let ortho = lit_pixels(&mut harness);
    shot(&mut harness, "ortho");
    assert!(
        (ortho as f32 / perspective as f32 - 1.0).abs() < 0.1,
        "{ortho} vs {perspective} lit pixels"
    );

    // Move the eye past the grid: an orthographic view still shows it.
    let camera = &mut harness.state_mut().camera;
    let forward = (camera.target - camera.eye()).normalize();
    camera.target += forward * (camera.distance + 1.0);
    harness.step();
    let behind = lit_pixels(&mut harness);
    assert!(behind as f32 > ortho as f32 * 0.9, "{behind} vs {ortho}");
    let camera = &mut harness.state_mut().camera;
    camera.target -= forward * (camera.distance + 1.0);
    harness.step();

    // Focusing slides over to the point instead of turning.
    let (yaw, pitch) = (harness.state().camera.yaw, harness.state().camera.pitch);
    let spot = glam::Vec3::new(0.5, 0.3, 0.0);
    let at = screen_pos(&harness, spot);
    click_with(&mut harness, PointerButton::Middle, at, Modifiers::NONE);
    let camera = &harness.state().camera;
    assert!((camera.target - spot).length() < 0.03, "{}", camera.target);
    assert_eq!((camera.yaw, camera.pitch), (yaw, pitch));

    // Blender's number keys: 7 = top, Ctrl+1 = back; 5 switches back.
    key(&mut harness, Key::Num7, Modifiers::NONE);
    let camera = &harness.state().camera;
    assert_eq!(camera.pitch, std::f32::consts::FRAC_PI_2);
    key(&mut harness, Key::Num1, Modifiers::COMMAND);
    let camera = &harness.state().camera;
    assert_eq!((camera.yaw, camera.pitch), (std::f32::consts::PI, 0.0));
    key(&mut harness, Key::Num5, Modifiers::NONE);
    assert_eq!(harness.state().camera.projection, Projection::Perspective);
}

/// The view keys and toggles are View menu items (the View Menu plugin):
/// checkboxes and a submenu in the menu, run by their keys, but not while
/// flying.
#[test]
fn view_menu_items_and_their_keys() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // F frames the scene (the grid, around the origin).
    harness.state_mut().camera.target += glam::Vec3::new(5.0, 0.0, 0.0);
    harness.step();
    key(&mut harness, Key::F, Modifiers::NONE);
    let target = harness.state().camera.target;
    assert!(target.length() < 0.1, "{target}");

    // An on/off setting is a checkbox, with its key in the label.
    harness.get_by_label("View").click();
    harness.run_steps(2);
    harness.get_by_label("Mip-Splatting Filter (M)").click();
    harness.step();
    assert!(harness.state().shared.view_settings.mip_filter);
    // (Like any click in a menu, it closes the menu.)
    harness.get_by_label("View").click();
    harness.run_steps(2);
    // (The options bar has an Orthographic toggle button too.)
    harness
        .get_by_role_and_label(egui::accesskit::Role::CheckBox, "Orthographic (5)")
        .click();
    harness.step();
    assert_eq!(harness.state().camera.projection, Projection::Orthographic);

    // The standard views are in a submenu.
    harness.get_by_label("View").click();
    harness.run_steps(2);
    // (egui adds an arrow to a submenu button.)
    harness.get_by_label_contains("Standard Views").click();
    harness.run_steps(2);
    // (A button's label includes its shortcut.)
    harness.get_by_label_contains("Top").click();
    harness.step();
    assert_eq!(harness.state().camera.pitch, std::f32::consts::FRAC_PI_2);
    key(&mut harness, Key::Escape, Modifiers::NONE);

    // Digits don't turn the camera while flying (right drag).
    let center = harness.state().viewport_rect.center();
    let right = |pressed| Event::PointerButton {
        pos: center,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    harness.event(Event::PointerMoved(center));
    harness.event(right(true));
    harness.step();
    key(&mut harness, Key::Num1, Modifiers::NONE);
    assert_eq!(harness.state().camera.pitch, std::f32::consts::FRAC_PI_2);
    harness.event(right(false));
    harness.step();
    key(&mut harness, Key::Num1, Modifiers::NONE);
    assert_eq!(harness.state().camera.pitch, 0.0, "front, once landed");
}

#[test]
fn primitives_are_fitted_to_the_selection_or_placed_in_view() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // Select the left half of the grid: a flat patch in the z = 0 plane.
    harness.get_by_label("Box Select (Q)").click();
    harness.step();
    let view = harness.state().viewport_rect;
    drag(
        &mut harness,
        pos2(view.left() + 5.0, view.top() + 5.0),
        pos2(view.center().x, view.bottom() - 5.0),
    );
    let half = selected(&harness);
    let (min, max) = doc(&harness).selection_bounds().unwrap();

    open_panel(&mut harness, "Primitives");
    harness.get_by_label("Create Plane").click();
    harness.step();
    harness.step();
    let d = doc(&harness);
    assert_eq!(d.layers().len(), 2);
    assert_eq!(d.layers()[1].name, "Plane");
    assert_eq!(d.active_layer(), 1);
    // Deselected, so the transform tools move the new layer.
    assert_eq!(selected(&harness), 0);
    let added = d.splats().len() - 10_000;
    assert!(added > 100, "{added}");
    // It lies in the selection: in the z = 0 plane, facing along Z, and
    // covering the selected patch.
    let layer = &d.layers()[1];
    let normal = layer.transform.rotation * glam::Vec3::Y;
    assert!(normal.z.abs() > 0.999, "{normal}");
    let world =
        gw_core::layer::extract_world(d, &(10_000..d.splats().len() as u32).collect::<Vec<_>>());
    let (mut lo, mut hi) = (glam::Vec3::INFINITY, glam::Vec3::NEG_INFINITY);
    for p in &world.positions {
        lo = lo.min((*p).into());
        hi = hi.max((*p).into());
    }
    assert!(lo.z.abs() < 1e-3 && hi.z.abs() < 1e-3, "{lo} {hi}");
    let tolerance = (max - min).max_element() * 0.05;
    assert!(
        lo.x > min.x - tolerance && hi.x < max.x + tolerance,
        "{lo} {hi} vs {min} {max}"
    );
    assert!(
        hi.x - lo.x > (max.x - min.x) * 0.9,
        "{lo} {hi} vs {min} {max}"
    );
    // Its texture comes from the gray grid.
    let color = gw_core::primitive::sh_dc_to_rgb(world.sh_dc[0]);
    assert!(
        (color - glam::Vec3::splat(0.5)).abs().max_element() < 0.05,
        "{color}"
    );
    assert_eq!(gpu_size(&harness).0, d.splats().len());
    shot(&mut harness, "40_plane");

    // With nothing selected, a box goes to the camera's target.
    harness.get_by_label("Box").click();
    harness.step();
    harness.get_by_label("Create Box").click();
    harness.step();
    harness.step();
    let d = doc(&harness);
    assert_eq!(d.layers().len(), 3);
    let target = harness.state().camera.target;
    assert!(
        d.layers()[2]
            .transform
            .translation
            .abs_diff_eq(target, 1e-5)
    );
    shot(&mut harness, "41_box");

    // One undo step each.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    let d = doc(&harness);
    assert_eq!(d.splats().len(), 10_000);
    assert_eq!(d.layers().len(), 1);
    // The selection the plane was fitted to is back.
    assert_eq!(selected(&harness), half);

    // A mesh plane: a mesh layer of triangles, fitted to the selection too.
    harness.get_by_label("Mesh").click();
    harness.get_by_label("Plane").click();
    harness.step();
    harness.get_by_label("Create Plane").click();
    harness.step();
    harness.step();
    let d = doc(&harness);
    assert_eq!(d.layers().len(), 2);
    let scene = d.layers()[1].mesh_scene().expect("a mesh layer");
    assert_eq!(scene.stats().triangles, 2);
    assert_eq!(d.splats().len(), 10_000);
    let (lo, hi) = d.mesh_bounds(Some(1)).unwrap();
    assert!(lo.z.abs() < 1e-3 && hi.z.abs() < 1e-3, "{lo} {hi}");
    assert!(
        hi.x - lo.x > (max.x - min.x) * 0.9 && hi.x < max.x + tolerance,
        "{lo} {hi} vs {min} {max}"
    );
    shot(&mut harness, "42_mesh_plane");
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
                .push(gw_core::primitive::rgb_to_sh_dc(glam::Vec3::new(
                    0.7, 0.5, 0.3,
                )));
        }
    }
    cloud
}

#[test]
fn fill_holes_patches_the_selected_surface() {
    let Some(mut harness) = harness_with(holed_surface()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let before = doc(&harness).splats().len();
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    open_panel(&mut harness, "Fill Holes");
    shot(&mut harness, "50_hole");
    harness.get_by_label("Fill holes").click();
    harness.step();
    harness.step();
    finish_job(&mut harness);
    // The panel shows how it went (it learns that a frame later).
    harness.step();
    // In the panel, the status bar and a toast.
    assert_eq!(harness.query_all_by_label_contains("Filled").count(), 3);

    let d = doc(&harness);
    assert_eq!(d.layers().len(), 2);
    assert_eq!(d.layers()[1].name, "Fill");
    let added: Vec<u32> = (before as u32..d.splats().len() as u32).collect();
    assert!(added.len() > 50, "{}", added.len());
    // Everything new is in the hole, on the surface, in the surface's color.
    let world = gw_core::layer::extract_world(d, &added);
    for (p, dc) in world.positions.iter().zip(&world.sh_dc) {
        assert!(
            p[0].abs() < 0.35 && p[1].abs() < 0.35 && p[2].abs() < 1e-3,
            "{p:?}"
        );
        let c = gw_core::primitive::sh_dc_to_rgb(*dc);
        assert!(
            (c - glam::Vec3::new(0.7, 0.5, 0.3)).abs().max_element() < 0.1,
            "{c}"
        );
    }
    // The selection stays for another try.
    assert_eq!(selected(&harness), before);
    assert_eq!(gpu_size(&harness).0, d.splats().len());
    shot(&mut harness, "51_filled");
    // Without the selection tint, to see how the patch blends in.
    key(&mut harness, Key::A, Modifiers::COMMAND | Modifiers::SHIFT);
    harness.step();
    shot(&mut harness, "52_filled_deselected");

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(doc(&harness).splats().len(), before);
}

#[test]
fn background_jobs_block_edits_and_can_be_cancelled() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
    let run = |harness: &mut Harness<'_, GausswerkApp>,
               gate: std::sync::Arc<std::sync::Barrier>| {
        let handle = JobHandle::default();
        let work = move |progress: &gw_plugin_api::Progress| {
            let _ = progress.set(0.5);
            // Wait until the test has looked at the running job.
            gate.wait();
            progress.check()?;
            Ok(JobOutput {
                command: SelectionChange::select_all(doc_ref())
                    .map(|c| Box::new(c) as Box<dyn gw_core::Command>),
                message: "Done!".into(),
                ..Default::default()
            })
        };
        harness
            .state_mut()
            .frame_actions
            .push(ToolAction::RunJob(Job {
                name: "Test Job".into(),
                handle: handle.clone(),
                work: Box::new(work),
            }));
        // Started at the end of this frame, shown in the next.
        harness.step();
        harness.step();
        handle
    };
    // A job's work can't borrow the document: here it builds its edit from
    // a document of its own with the same splats.
    fn doc_ref() -> &'static Document {
        static DOC: std::sync::OnceLock<Document> = std::sync::OnceLock::new();
        DOC.get_or_init(|| Document::new(grid_cloud(), "test"))
    }

    // While it runs, edits wait and the status bar shows it.
    let handle = run(&mut harness, gate.clone());
    assert!(handle.is_running());
    harness.get_by_label("Test Job…");
    key(&mut harness, Key::A, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 0);
    // A second job is refused.
    let second = run(
        &mut harness,
        std::sync::Arc::new(std::sync::Barrier::new(1)),
    );
    assert!(matches!(second.outcome(), Some(JobOutcome::Failed(_))));
    gate.wait();
    finish_job(&mut harness);
    assert_eq!(handle.outcome(), Some(JobOutcome::Done("Done!".into())));
    assert_eq!(selected(&harness), doc(&harness).splats().len());
    assert_eq!(harness.state().status, "Done!");
    // And as a toast.
    harness.step();
    harness.get_by_label("Done!");

    // Cancelled: no edit.
    harness.state_mut().undo_document();
    let handle = run(&mut harness, gate.clone());
    harness.get_by_label("Cancel").click();
    harness.step();
    gate.wait();
    finish_job(&mut harness);
    assert_eq!(handle.outcome(), Some(JobOutcome::Cancelled));
    assert_eq!(selected(&harness), 0);
    assert_eq!(
        harness.state().toasts.texts(),
        ["Done!", "Test Job cancelled."]
    );
    shot(&mut harness, "toasts");
    // Each can be dismissed (nothing is selected, so these are the only ✕);
    // the oldest is on top.
    harness
        .get_all_by_label(icons::X)
        .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .unwrap()
        .click();
    harness.run_steps(2);
    assert_eq!(harness.state().toasts.texts(), ["Test Job cancelled."]);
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

#[test]
fn look_speed_scales_mouse_look_and_smoothing_finishes_the_turn() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let center = harness.state().viewport_rect.center();
    let (a, b) = (center, center + egui::vec2(40.0, 0.0));
    let turn = |harness: &mut Harness<'_, GausswerkApp>, speed: f32| {
        harness.state_mut().navigation.settings.look_speed = speed;
        harness.event(Event::PointerMoved(a));
        harness.step();
        let before = harness.state().camera.yaw;
        drag_with(harness, PointerButton::Secondary, a, b);
        // Smoothing eases out the rest of the turn after the drag.
        for _ in 0..30 {
            harness.step();
        }
        harness.state().camera.yaw - before
    };
    let one = turn(&mut harness, 1.0);
    let two = turn(&mut harness, 2.0);
    assert!(one.abs() > 1e-2, "turned {one}");
    assert!((two / one - 2.0).abs() < 1e-3, "turned {one} then {two}");
}

#[test]
fn camera_buttons_work_while_a_gizmo_tool_is_active() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    for tool in [Key::W, Key::T] {
        key(&mut harness, tool, Modifiers::NONE);
        harness.step();
        // Rest the pointer in the viewport, away from the gizmo.
        let view = harness.state().viewport_rect;
        let a = view.center() + egui::vec2(-view.width() * 0.3, view.height() * 0.3);
        let b = a + egui::vec2(60.0, -30.0);
        harness.event(Event::PointerMoved(a));
        harness.step();
        harness.step();

        let before = harness.state().camera.clone();
        drag_with(&mut harness, PointerButton::Middle, a, b);
        let after = harness.state().camera.clone();
        assert!(
            (after.yaw - before.yaw).abs() > 1e-3,
            "{tool:?}: middle drag didn't orbit"
        );

        harness.event(Event::PointerMoved(a));
        harness.step();
        harness.step();
        set_modifiers(&mut harness, Modifiers::SHIFT);
        let before = harness.state().camera.clone();
        drag_with(&mut harness, PointerButton::Middle, a, b);
        set_modifiers(&mut harness, Modifiers::NONE);
        let after = harness.state().camera.clone();
        assert!(
            (after.target - before.target).length() > 1e-3,
            "{tool:?}: Shift + middle drag didn't pan"
        );

        harness.event(Event::PointerMoved(a));
        harness.step();
        harness.step();
        set_modifiers(&mut harness, Modifiers::ALT);
        let before = harness.state().camera.clone();
        drag_with(&mut harness, PointerButton::Primary, a, b);
        set_modifiers(&mut harness, Modifiers::NONE);
        let after = harness.state().camera.clone();
        assert!(
            (after.yaw - before.yaw).abs() > 1e-3,
            "{tool:?}: Alt + left drag didn't orbit"
        );
        // ...and didn't edit anything.
        assert!(harness.state().history.done_names().next().is_none());

        harness.event(Event::PointerMoved(a));
        harness.step();
        harness.step();
        let before = harness.state().camera.clone();
        drag_with(&mut harness, PointerButton::Secondary, a, b);
        let after = harness.state().camera.clone();
        assert!(
            (after.yaw - before.yaw).abs() > 1e-3,
            "{tool:?}: right drag didn't look around"
        );
    }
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

#[test]
fn mesh_layers_hide_splats_merge_and_take_focus() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // A red square between the camera and the left half of the grid.
    let z = harness.state().camera.eye().z * 0.5;
    let mut layer = harness
        .state()
        .mesh_layer("quad.glb", red_quad(-1.2, 0.0, -1.2, 1.2, z));
    layer.transform = gw_core::Trs::IDENTITY;
    harness
        .state_mut()
        .import_mesh_layer("quad.glb".into(), layer);
    harness.step();
    let d = doc(&harness);
    assert_eq!((d.layers().len(), d.active_layer()), (2, 1));
    assert!(d.layers()[1].is_mesh());
    assert!(harness.query_by_label("⏶ quad 2 triangles").is_some());
    let status = &harness.state().status;
    assert!(status.contains("2 triangles in 2 layers"), "{status}");

    // Behind the square, the grid is hidden; beside it, it shows.
    let behind = screen_pos(&harness, glam::Vec3::new(-0.5, 0.3, 0.0));
    let beside = screen_pos(&harness, glam::Vec3::new(0.5, 0.3, 0.0));
    let (hidden, shown) = (
        pixel_at(&mut harness, behind),
        pixel_at(&mut harness, beside),
    );
    shot(&mut harness, "mesh_over_splats");
    assert!(is_red(hidden), "{hidden:?}");
    assert!(!is_red(shown) && shown[0] > 40, "{shown:?}");

    // A middle click on the square focuses on it, not on the grid behind.
    click_with(&mut harness, PointerButton::Middle, behind, Modifiers::NONE);
    let target = harness.state().camera.target;
    assert!((target.z - z).abs() < 0.02 * z.abs(), "{target} vs z = {z}");
    // The camera turned (from where it stood), so the spot moved on screen.
    let behind = screen_pos(&harness, glam::Vec3::new(-0.5, 0.3, 0.0));
    assert!(is_red(pixel_at(&mut harness, behind)));

    // Hiding its only node (as the Outliner does) reveals the grid.
    let old = doc(&harness).layers()[1].clone();
    let mut new = old.clone();
    if let gw_core::LayerContent::Mesh(scene) = &mut new.content {
        scene.nodes[0].visible = false;
    }
    harness.state_mut().execute(Box::new(gw_core::SetLayer {
        name: "Hide Node".into(),
        index: 1,
        old,
        new,
    }));
    harness.step();
    assert!(!is_red(pixel_at(&mut harness, behind)));
    harness.state_mut().undo_document();
    harness.step();
    assert!(is_red(pixel_at(&mut harness, behind)));

    // Mesh layers merge with mesh layers only, and the merge is undoable.
    let second = harness
        .state()
        .mesh_layer("b.obj", red_quad(0.0, 1.0, 0.0, 1.0, z));
    harness
        .state_mut()
        .import_mesh_layer("b.obj".into(), second);
    harness.step();
    let d = doc(&harness);
    assert!(gw_core::MergeLayer::new(d, 2, 0).is_none());
    let merge = gw_core::MergeLayer::new(d, 2, 1).unwrap();
    harness.state_mut().execute(Box::new(merge));
    harness.step();
    let nodes =
        |h: &Harness<'_, GausswerkApp>| doc(h).layers()[1].mesh_scene().map(|s| s.nodes.len());
    assert_eq!(nodes(&harness), Some(2));
    assert!(doc(&harness).layers()[2].removed);
    harness.state_mut().undo_document();
    harness.step();
    assert_eq!(nodes(&harness), Some(1));
}

#[test]
fn layers_reorder_merge_and_rename_in_the_list() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    for name in ["alpha.glb", "beta.glb"] {
        let layer = harness
            .state()
            .mesh_layer(name, red_quad(-0.1, 0.1, -0.1, 0.1, 0.5));
        harness.state_mut().import_mesh_layer(name.into(), layer);
        harness.step();
    }
    // Shown top to bottom: beta, alpha, test.
    assert_eq!(doc(&harness).layer_order(), [0, 1, 2]);
    // A layer's row: the button with its name (the status bar has it too).
    let row = |h: &Harness<'_, GausswerkApp>, name: &str| {
        let by = egui_kittest::kittest::By::new()
            .role(egui::accesskit::Role::Button)
            .label_contains(name);
        h.get(by).rect()
    };

    // Dropping alpha on beta's top edge moves it above beta.
    let (alpha, beta) = (row(&harness, "⏶ alpha"), row(&harness, "⏶ beta"));
    drag(
        &mut harness,
        alpha.center(),
        egui::pos2(beta.center().x, beta.top() + 2.0),
    );
    harness.step();
    assert_eq!(doc(&harness).layer_order(), [0, 2, 1]);
    assert!(doc(&harness).layers().iter().all(|l| !l.removed));
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(doc(&harness).layer_order(), [0, 1, 2]);

    // Dropping it on the middle of beta merges it into beta; on the splat
    // layer (another kind) it only moves.
    let (alpha, beta) = (row(&harness, "⏶ alpha"), row(&harness, "⏶ beta"));
    drag(&mut harness, alpha.center(), beta.center());
    harness.step();
    let d = doc(&harness);
    assert!(d.layers()[1].removed && !d.layers()[2].removed);
    assert_eq!(d.layers()[2].mesh_scene().map(|s| s.nodes.len()), Some(2));
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    let (alpha, test) = (row(&harness, "⏶ alpha"), row(&harness, "test"));
    drag(
        &mut harness,
        alpha.center(),
        test.center() + egui::vec2(0.0, 4.0),
    );
    harness.step();
    assert_eq!(doc(&harness).layer_order(), [1, 0, 2]);
    assert!(doc(&harness).layers().iter().all(|l| !l.removed));

    // Double-clicking a name edits it in place; Enter keeps the new name.
    let test = row(&harness, "test");
    harness
        .ctx
        .options_mut(|o| o.input_options.max_double_click_delay = 3.0);
    harness.event(Event::PointerMoved(test.center()));
    harness.step();
    for _ in 0..2 {
        for pressed in [true, false] {
            harness.event(Event::PointerButton {
                pos: test.center(),
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        harness.step();
    }
    harness.step();
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.event(Event::Text("ground".into()));
    harness.step();
    key(&mut harness, Key::Enter, Modifiers::NONE);
    harness.step();
    assert_eq!(doc(&harness).layers()[0].name, "ground");

    // Mid-drag: the merge outline (alpha over beta), for the screenshot.
    let (alpha, beta) = (row(&harness, "⏶ alpha"), row(&harness, "⏶ beta"));
    harness.event(Event::PointerMoved(alpha.center()));
    harness.step();
    harness.event(Event::PointerButton {
        pos: alpha.center(),
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    for k in 1..=4 {
        let t = k as f32 / 4.0;
        harness.event(Event::PointerMoved(alpha.center().lerp(beta.center(), t)));
        harness.step();
    }
    shot(&mut harness, "layers_panel_drag");
}

#[test]
fn environment_captured_from_the_splats_lights_meshes() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // A mesh square halfway between the camera and the gray grid: the
    // capture is taken from its middle, looking at the grid one way.
    let z = harness.state().camera.eye().z * 0.5;
    let mut layer = harness
        .state()
        .mesh_layer("quad.glb", red_quad(-0.1, 0.1, -0.1, 0.1, z));
    layer.transform = gw_core::Trs::IDENTITY;
    harness
        .state_mut()
        .import_mesh_layer("quad.glb".into(), layer);
    harness.state_mut().shared.lighting.environment_rotation = 30.0;
    harness.step();
    harness
        .state_mut()
        .start_environment_capture(JobHandle::default());
    for _ in 0..60 {
        harness.step();
        if harness.state().environment.capture.is_none() {
            break;
        }
    }
    let app = harness.state();
    assert!(app.environment.capture.is_none(), "{}", app.status);
    let env = app.shared.environment.clone().expect("captured");
    assert_eq!(env.name, "Captured from the splats");
    // It's stored without a turn of its own.
    assert_eq!(app.shared.lighting.environment_rotation, 0.0);
    let world_to_env = glam::Mat3::from_quat(app.camera.up.to_y_up());
    let toward = env.sample(world_to_env * glam::Vec3::new(0.0, 0.0, -z.signum()));
    let away = env.sample(world_to_env * glam::Vec3::new(0.0, 0.0, z.signum()));
    // Away from the grid: the default sky, as it was turned (30°).
    let sky = gw_render::scene::default_sky();
    let turned = glam::Mat3::from_rotation_y(-30f32.to_radians()) * world_to_env;
    let sky_away = sky.sample(turned * glam::Vec3::new(0.0, 0.0, z.signum()));
    assert!(away.abs_diff_eq(sky_away, 0.05), "{away} vs {sky_away}");
    // Towards it: the grid's gray (0.5 as stored, ~0.22 in linear light)
    // over the sky that shows between its small splats: much darker.
    let sky_toward = sky.sample(turned * glam::Vec3::new(0.0, 0.0, -z.signum()));
    assert!(
        toward.x < sky_toward.x * 0.6,
        "{toward} vs sky {sky_toward}"
    );
}

/// Mean luma of the 9 × 9 points around `pos`.
fn luma_around(harness: &mut Harness<'_, GausswerkApp>, pos: Pos2) -> f32 {
    let image = harness.render().expect("render");
    let p = pos * harness.ctx.pixels_per_point();
    let mut sum = 0.0;
    for dy in -4..=4 {
        for dx in -4..=4 {
            let [r, g, b, _] = image
                .get_pixel((p.x as i32 + dx) as u32, (p.y as i32 + dy) as u32)
                .0;
            sum += 0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b);
        }
    }
    sum / 81.0
}

#[test]
fn contact_shadows_darken_splats_around_meshes() {
    // A dense gray splat wall seen face-on, and a mesh square floating just
    // in front of it: it blocks some of the sky of the wall right under it
    // (the scene is −Y up).
    let n = 200;
    let mut wall = SplatCloud::with_capacity(n * n, 0);
    for j in 0..n {
        for i in 0..n {
            let s = |k: usize| k as f32 / (n - 1) as f32 * 2.0 - 1.0;
            wall.positions.push([s(i), s(j), 0.0]);
            wall.scales
                .push([0.008f32.ln(), 0.008f32.ln(), 0.002f32.ln()]);
            wall.rotations.push([1.0, 0.0, 0.0, 0.0]);
            wall.opacities.push(5.0);
            wall.sh_dc.push([0.0; 3]);
        }
    }
    let Some(mut harness) = harness_with(wall) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let z = harness.state().camera.eye().z.signum() * 0.08;
    let mut layer = harness
        .state()
        .mesh_layer("quad.glb", red_quad(-0.3, 0.3, -0.3, 0.3, z));
    layer.transform = gw_core::Trs::IDENTITY;
    harness
        .state_mut()
        .import_mesh_layer("quad.glb".into(), layer);
    harness.step();
    let below = screen_pos(&harness, glam::Vec3::new(0.0, 0.33, 0.0));
    let far = screen_pos(&harness, glam::Vec3::new(0.7, 0.6, 0.0));
    let (below_off, far_off) = (
        luma_around(&mut harness, below),
        luma_around(&mut harness, far),
    );

    // The directions are worked through over a few frames.
    harness.state_mut().shared.lighting.contact_shadows = true;
    for _ in 0..20 {
        harness.step();
    }
    shot(&mut harness, "contact_shadows");
    let (below_on, far_on) = (
        luma_around(&mut harness, below),
        luma_around(&mut harness, far),
    );
    assert!(
        below_on < below_off * 0.95,
        "below {below_on} vs {below_off}"
    );
    assert!((far_on - far_off).abs() < 1.0, "far {far_on} vs {far_off}");

    // Strength 0 turns them off at once.
    harness.state_mut().shared.lighting.contact_strength = 0.0;
    harness.step();
    let below_none = luma_around(&mut harness, below);
    assert!(
        (below_none - below_off).abs() < 1.0,
        "{below_none} vs {below_off}"
    );
}

#[test]
fn relighting_follows_the_sun_and_the_layer_setting() {
    // A gray splat wall seen face-on.
    let n = 100;
    let mut wall = SplatCloud::with_capacity(n * n, 0);
    for j in 0..n {
        for i in 0..n {
            let s = |k: usize| k as f32 / (n - 1) as f32 * 2.0 - 1.0;
            wall.positions.push([s(i), s(j), 0.0]);
            wall.scales
                .push([0.016f32.ln(), 0.016f32.ln(), 0.002f32.ln()]);
            wall.rotations.push([1.0, 0.0, 0.0, 0.0]);
            wall.opacities.push(5.0);
            wall.sh_dc.push([-0.5; 3]);
        }
    }
    let Some(mut harness) = harness_with(wall) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let center = screen_pos(&harness, glam::Vec3::ZERO);
    let captured = luma_around(&mut harness, center);

    let lighting = &mut harness.state_mut().shared.lighting;
    lighting.relight = true;
    lighting.sun = false;
    harness.step();
    let sky_only = luma_around(&mut harness, center);
    // The sun on the horizon, from either side of the wall: the side seen
    // gets brighter, the other changes nothing.
    let mut with_sun = Vec::new();
    for azimuth in [0.0, 180.0] {
        let lighting = &mut harness.state_mut().shared.lighting;
        lighting.sun = true;
        lighting.sun_elevation = 0.0;
        lighting.sun_azimuth = azimuth;
        harness.step();
        with_sun.push(luma_around(&mut harness, center));
    }
    shot(&mut harness, "relit");
    let (back, front) = (with_sun[0].min(with_sun[1]), with_sun[0].max(with_sun[1]));
    assert!(front > sky_only + 20.0, "{front} vs sky {sky_only}");
    // (Nearly: splats this flat still take 3 % of the sun as round ones.)
    assert!((back - sky_only).abs() < 4.0, "{back} vs sky {sky_only}");
    // Captured in a brighter light: darker (the sun is behind now).
    harness.state_mut().shared.lighting.captured_light = 2.0;
    harness.step();
    let dimmer = luma_around(&mut harness, center);
    assert!(dimmer < with_sun[1] - 10.0, "{dimmer} vs {}", with_sun[1]);

    // A layer that isn't relit shows as captured.
    let layer = doc(&harness).layers()[0].clone();
    harness.state_mut().execute(Box::new(gw_core::SetLayer {
        name: "Relit".into(),
        index: 0,
        old: layer.clone(),
        new: gw_core::Layer {
            relit: false,
            ..layer
        },
    }));
    harness.step();
    let opted_out = luma_around(&mut harness, center);
    assert!(
        (opted_out - captured).abs() < 1.0,
        "{opted_out} vs {captured}"
    );
}
#[test]
fn opening_a_mesh_file_replaces_the_scene() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let obj = "o Tri\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n";
    let gw_io::Content::Mesh(scene) =
        gw_io::read_file("tri.obj", obj.as_bytes(), &gw_io::mesh::no_files).unwrap()
    else {
        panic!("not a mesh");
    };
    let layer = harness.state().mesh_layer("tri.obj", scene);
    harness
        .state_mut()
        .set_document("tri.obj".into(), Document::with_layer(layer));
    harness.step();
    let app = harness.state();
    let d = app.document.as_ref().unwrap();
    assert_eq!((d.splats().len(), d.layers().len()), (0, 1));
    assert!(app.status.contains("1 triangles"), "{}", app.status);
    // The Layers panel counts the new document's layer, not the old one's.
    assert!(harness.query_by_label("⏶ tri 1 triangle").is_some());
    let app = harness.state();
    let d = app.document.as_ref().unwrap();
    // Framed: the triangle's center is the camera's target, wherever the
    // scene's up axis turned it.
    let (lo, hi) = d.mesh_bounds(None).unwrap();
    assert!((app.camera.target - (lo + hi) * 0.5).length() < 1e-4);
    // It's drawn (lit by the default sky).
    assert!(lit_pixels(&mut harness) > 100);
    shot(&mut harness, "mesh_only");

    // Box selection finds no splats, but finishes (editing isn't blocked).
    pick_tool(&mut harness, "Box Select");
    let view = harness.state().viewport_rect;
    drag(
        &mut harness,
        view.left_top() + egui::vec2(20.0, 20.0),
        view.center(),
    );
    assert!(harness.state().can_edit());
    assert_eq!(selected(&harness), 0);
}

#[test]
fn environment_background_fills_the_view() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let ppp = harness.ctx.pixels_per_point();
    let view = harness.state().viewport_rect;
    let area = (view.width() * view.height() * ppp * ppp) as usize;
    let before = lit_pixels(&mut harness);
    harness.state_mut().shared.lighting.show_environment = true;
    harness.step();
    // The default sky is bright everywhere, also between the splats.
    let after = lit_pixels(&mut harness);
    assert!(
        after > before && after > area * 9 / 10,
        "{before} → {after} of {area}"
    );
    shot(&mut harness, "environment_background");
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

#[test]
fn spheres_are_lit_by_sun_and_sky() {
    use gw_core::mesh::{Material, MeshNode, MeshScene};
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // Five spheres from rough plastic to polished metal, and a floor.
    let mut scene = MeshScene::default();
    for k in 0..5 {
        let t = k as f32 / 4.0;
        let material = Material {
            base_color: [0.9, 0.5, 0.2, 1.0],
            metallic: t,
            roughness: 1.0 - 0.9 * t,
            ..Default::default()
        };
        let mut node = MeshNode::new(format!("sphere {k}"), None, Mat4::IDENTITY);
        let center = glam::Vec3::new(-1.0 + 0.5 * k as f32, 0.0, 0.0);
        node.mesh = Some(std::sync::Arc::new(sphere(center, 0.2, material)));
        scene.nodes.push(node);
    }
    let gray = Material {
        base_color: [0.5, 0.5, 0.5, 1.0],
        roughness: 0.9,
        ..Default::default()
    };
    let floor = gw_core::mesh::Primitive::new(
        vec![
            [-3.0, -0.2, -3.0],
            [-3.0, -0.2, 3.0],
            [3.0, -0.2, 3.0],
            [3.0, -0.2, -3.0],
        ],
        None,
        vec![0, 1, 2, 0, 2, 3],
        std::sync::Arc::new(gray),
    );
    let mut floor_node = MeshNode::new("floor", None, Mat4::IDENTITY);
    floor_node.mesh = Some(std::sync::Arc::new(gw_core::mesh::Mesh::new(
        "floor",
        vec![floor],
    )));
    scene.nodes.push(floor_node);
    let app = harness.state_mut();
    app.camera.up = UpAxis::PosY;
    let layer = app.mesh_layer("spheres.glb", scene);
    app.set_document("spheres.glb".into(), Document::with_layer(layer));
    // Frame the spheres, from a little above.
    app.camera.target = glam::Vec3::ZERO;
    app.camera.distance = 3.0;
    app.camera.yaw = 0.0;
    app.camera.pitch = 0.35;
    app.shared.lighting.show_environment = true;
    app.shared.lighting.sun = true;
    app.shared.lighting.sun_azimuth = 90.0;
    app.shared.lighting.sun_elevation = 40.0;
    harness.step();
    harness.step();
    shot(&mut harness, "pbr_spheres");
    // The rough sphere's side facing the sun (+X) is brighter than the far side.
    let lum = |p: [u8; 4]| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]);
    let lit = screen_pos(&harness, glam::Vec3::new(-0.85, 0.05, 0.0));
    let dark = screen_pos(&harness, glam::Vec3::new(-1.15, 0.05, 0.0));
    let (lit, dark) = (pixel_at(&mut harness, lit), pixel_at(&mut harness, dark));
    assert!(lum(lit) > lum(dark) + 60, "{lit:?} vs {dark:?}");
}

#[test]
fn mesh_layers_bake_into_splats() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let layer = harness
        .state()
        .mesh_layer("quad.glb", red_quad(-1.2, 1.2, -1.2, 1.2, 0.0));
    harness
        .state_mut()
        .set_document("quad.glb".into(), Document::with_layer(layer));
    harness.step();
    let (lo, hi) = doc(&harness).mesh_bounds(None).unwrap();
    let center = screen_pos(&harness, (lo + hi) * 0.5);
    assert!(is_red(pixel_at(&mut harness, center)));

    // The panel's request, as its button sends it.
    let request = gw_plugin_api::BakeRequest {
        layer: 0,
        spacing: 0.02,
        min_roughness: 0.5,
        sky_occlusion: true,
        sun_size: 0.53,
        style: gw_core::primitive::SplatStyle::default(),
    };
    harness
        .state_mut()
        .frame_actions
        .push(ToolAction::BakeMesh(request, JobHandle::default()));
    finish_job(&mut harness);
    finish_job(&mut harness);
    let d = doc(&harness);
    assert_eq!(d.layers().len(), 2);
    assert!(!d.layers()[0].visible, "the mesh layer is hidden");
    assert!(!d.layers()[1].is_mesh() && d.layers()[1].visible);
    assert_eq!(d.active_layer(), 1);
    // 2.4 × 2.4 at 0.02 apart.
    let n = d.splats().len();
    assert!((n as f32 / 14_400.0 - 1.0).abs() < 0.02, "{n}");
    assert_eq!(d.splats().sh_rest_count, 45);
    let status = harness.state().status.clone();
    assert!(
        status.starts_with("Baked")
            && status.contains(&format!(
                "{} splats",
                gw_plugin_kit::widgets::format_count(n)
            )),
        "{status}"
    );
    // The splats look like the mesh did.
    shot(&mut harness, "baked_quad");
    assert!(is_red(pixel_at(&mut harness, center)));

    // One undo brings the mesh back.
    harness.state_mut().undo_document();
    harness.step();
    let d = doc(&harness);
    assert_eq!((d.layers().len(), d.splats().len()), (1, 0));
    assert!(d.layers()[0].visible);
}

#[test]
fn scale_fields_cannot_flatten_a_layer() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // The Transform panel's Scale X field: right of the "Scale" label,
    // under the "X" column heading.
    let row = harness.get_by_label("Scale").rect().center().y;
    let column = harness
        .get_all_by_label("X")
        .map(|n| n.rect().center())
        .find(|p| (p.y - row).abs() < 120.0 && p.y < row)
        .expect("the X column heading")
        .x;
    let field = pos2(column, row);
    let steps = |h: &Harness<'_, GausswerkApp>| h.state().history.done_names().count();
    let before = steps(&harness);

    // Dragging far left would take the scale through zero; it stops short.
    drag(&mut harness, field, field + egui::vec2(-600.0, 0.0));
    let s = cloud_scale(&harness);
    assert!(s.is_finite() && s.min_element() > 0.0, "{s}");
    assert!(s.max_element() <= 1e-3, "dragged down: {s}");
    assert!(doc(&harness).layers()[0].transform.is_valid());
    assert_eq!(steps(&harness), before + 1, "one undo step for the drag");
    // Nothing keeps committing afterwards, and dragging on stays put.
    for _ in 0..10 {
        harness.step();
    }
    assert_eq!(steps(&harness), before + 1);
    drag(&mut harness, field, field + egui::vec2(-300.0, 0.0));
    assert!(cloud_scale(&harness).is_finite());
    assert!(steps(&harness) <= before + 2);

    // And it can be scaled back up, and undone.
    drag(&mut harness, field, field + egui::vec2(300.0, 0.0));
    assert!(cloud_scale(&harness).x > 0.5, "{}", cloud_scale(&harness));
    while steps(&harness) > before {
        harness.state_mut().undo_document();
    }
    harness.step();
    assert_eq!(cloud_scale(&harness), glam::Vec3::ONE);
}

#[test]
fn lasso_selects_what_it_encloses() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.get_by_label("Lasso Select (Q)").click();
    harness.step();
    // Around the grid's left half (x < 0), in a few strokes.
    let corners = [
        glam::Vec3::new(-1.2, 1.2, 0.0),
        glam::Vec3::new(0.0, 1.2, 0.0),
        glam::Vec3::new(0.0, -1.2, 0.0),
        glam::Vec3::new(-1.2, -1.2, 0.0),
    ];
    let mut path = Vec::new();
    for k in 0..4 {
        let (a, b) = (corners[k], corners[(k + 1) % 4]);
        for t in 0..6 {
            path.push(screen_pos(&harness, a.lerp(b, t as f32 / 6.0)));
        }
    }
    drag_path(&mut harness, &path);
    shot(&mut harness, "60_lasso_left_half");
    let d = doc(&harness);
    let picked = d.selected_indices();
    assert!((4800..=5200).contains(&picked.len()), "{}", picked.len());
    assert!(
        picked
            .iter()
            .all(|&i| d.splats().positions[i as usize][0] < 0.02)
    );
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

#[test]
fn surface_depth_limit_keeps_the_brush_on_the_front_grid() {
    let Some(mut harness) = harness_with(two_grids()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.get_by_label("Brush Select (Q)").click();
    harness.step();
    let stroke = |harness: &mut Harness<'_, GausswerkApp>| {
        let a = screen_pos(harness, glam::Vec3::new(-0.6, 0.1, 0.0));
        let b = screen_pos(harness, glam::Vec3::new(0.6, 0.1, 0.0));
        drag(harness, a, b);
        let d = doc(harness);
        let mut depths: Vec<f32> = d
            .selected_indices()
            .iter()
            .map(|&i| d.splats().positions[i as usize][2])
            .collect();
        let count = depths.len();
        depths.dedup();
        (count, depths)
    };

    // Through the whole depth, the stroke takes both grids.
    let (through, depths) = stroke(&mut harness);
    assert!(through > 100, "{through}");
    assert_eq!(depths.len(), 2, "{depths:?}");
    key(&mut harness, Key::Z, Modifiers::COMMAND);

    // On the surface, only the grid in front, under the stroke. (The test
    // window is narrow: scroll the options bar to the button first.)
    harness.get_by_label("Surface").scroll_to_me();
    for _ in 0..30 {
        harness.step();
    }
    harness.get_by_label("Surface").click();
    harness.step();
    assert!(matches!(
        harness.state().shared.selection_settings.depth,
        DepthLimit::Surface { .. }
    ));
    let (count, depths) = stroke(&mut harness);
    shot(&mut harness, "61_surface_brush");
    assert!(count > 50, "{count}");
    assert_eq!(depths.len(), 1, "{depths:?}");
    // The camera looks at the grids from +Z or -Z: the front one is nearer.
    let eye_z = harness.state().camera.view_matrix().inverse().w_axis.z;
    let front = if eye_z > 0.0 { 0.0 } else { -0.3 };
    assert_eq!(depths[0], front);
}

#[test]
fn range_depth_limit_grays_out_what_it_cannot_reach() {
    let Some(mut harness) = harness_with(two_grids()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.get_by_label("Brush Select (Q)").click();
    harness.step();
    let view = harness.state().camera.view_matrix();
    let depth = |z: f32| -view.transform_point3(glam::Vec3::new(0.0, 0.0, z)).z;
    let front_z = if depth(0.0) < depth(-0.3) { 0.0 } else { -0.3 };
    let front = depth(front_z);
    let center = screen_pos(&harness, glam::Vec3::new(0.0, 0.0, front_z));
    let plain = pixel_at(&mut harness, center);
    let set_range = |harness: &mut Harness<'_, GausswerkApp>, near: f32, far: f32| {
        harness.state_mut().shared.selection_settings.depth = DepthLimit::Range { near, far };
        harness.step();
        harness.step();
    };
    let same = |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 3);

    // In range: as before.
    set_range(&mut harness, front * 0.5, front * 1.5);
    assert!(same(pixel_at(&mut harness, center), plain));
    // In front of the range: cool gray.
    set_range(&mut harness, front * 1.1, front * 1.5);
    shot(&mut harness, "62_range_near");
    let near = pixel_at(&mut harness, center);
    assert!(!same(near, plain) && near[2] > near[0] + 15, "{near:?}");
    // Beyond it: warm gray.
    set_range(&mut harness, front * 0.2, front * 0.5);
    let far = pixel_at(&mut harness, center);
    assert!(far[0] > far[2] + 15, "{far:?}");

    // Selected splats outside the range stay yellow.
    harness.state_mut().run_menu_item("Select All");
    settle(&mut harness);
    let selected = pixel_at(&mut harness, center);
    assert!(
        selected[0] > selected[2] + 80 && selected[1] > selected[2] + 60,
        "{selected:?}"
    );
    harness.state_mut().run_menu_item("Select None");
    harness.step();

    // Only shown while a selection tool is active.
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    assert!(same(pixel_at(&mut harness, center), plain));
}

/// Flat red splats on a sphere of radius `r` around the origin, facing out.
fn splat_sphere(r: f32, count: usize) -> SplatCloud {
    let mut cloud = SplatCloud::with_capacity(count, 0);
    let spacing = (4.0 * std::f32::consts::PI * r * r / count as f32).sqrt();
    let golden = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    let c0 = 0.282_094_8;
    for i in 0..count {
        let y = 1.0 - 2.0 * (i as f32 + 0.5) / count as f32;
        let ring = (1.0 - y * y).sqrt();
        let phi = golden * i as f32;
        let n = glam::Vec3::new(ring * phi.cos(), y, ring * phi.sin());
        let rot = glam::Quat::from_rotation_arc(glam::Vec3::Z, n);
        cloud.positions.push((n * r).into());
        cloud
            .scales
            .push([spacing * 0.7, spacing * 0.7, spacing * 0.05].map(f32::ln));
        cloud.rotations.push([rot.w, rot.x, rot.y, rot.z]);
        cloud.opacities.push(3.0);
        cloud.sh_dc.push([0.5 / c0, -0.5 / c0, -0.5 / c0]);
    }
    cloud
}

/// Shows the panel `title`: its tab, or its dialog (whose first frame is
/// a sizing pass, so two steps).
fn open_panel(harness: &mut Harness<'_, GausswerkApp>, title: &str) {
    harness.state_mut().show_tab(dock::Tab::Panel(title.into()));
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

/// Closes the dialog `title`, which in the small test window covers the
/// middle of the viewport.
fn close_dialog(harness: &mut Harness<'_, GausswerkApp>, title: &str) {
    harness.state_mut().dialogs.close(title);
    harness.step();
}

/// Drags the dialog `title` by its title bar as far right as it goes (over
/// the dock), off the middle of the viewport in the small test window.
fn move_dialog_aside(harness: &mut Harness<'_, GausswerkApp>, title: &str) {
    // The window's node: its title bar is at the top.
    let window = harness
        .get_by_role_and_label(egui::accesskit::Role::Window, title)
        .rect();
    let bar = egui::pos2(window.center().x, window.top() + 12.0);
    drag(harness, bar, bar + egui::vec2(400.0, 0.0));
}

#[test]
fn splats_convert_to_a_mesh_layer() {
    let Some(mut harness) = harness_with(splat_sphere(0.8, 20_000)) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    open_panel(&mut harness, "Splats to Mesh");
    let center = screen_pos(&harness, glam::Vec3::ZERO);
    shot(&mut harness, "60_splat_sphere");
    harness.get_by_label("Convert to mesh").click();
    harness.step();
    harness.step();
    finish_job(&mut harness);
    harness.step();
    let status = harness.state().status.clone();
    assert!(status.starts_with("Made"), "{status}");

    let d = doc(&harness);
    assert_eq!(d.layers().len(), 2);
    assert!(!d.layers()[0].visible, "the splats are hidden");
    let scene = d.layers()[1].mesh_scene().expect("a mesh layer");
    let stats = scene.stats();
    assert!(stats.triangles > 1000, "{stats:?}");
    // The mesh covers the sphere, in the splats' color.
    close_dialog(&mut harness, "Splats to Mesh");
    shot(&mut harness, "61_mesh_sphere");
    assert!(is_red(pixel_at(&mut harness, center)));

    // One undo brings the splats back.
    harness.state_mut().undo_document();
    harness.step();
    let d = doc(&harness);
    assert_eq!(d.layers().len(), 1);
    assert!(d.layers()[0].visible);
}

/// The faces of the box `min..max`, without its bottom: a scanned house,
/// open underneath.
fn open_box(min: glam::Vec3, max: glam::Vec3) -> gw_core::mesh::Primitive {
    use glam::Vec3;
    let (mut positions, mut indices) = (Vec::new(), Vec::new());
    let s = max - min;
    let (x, y, z) = (Vec3::X * s.x, Vec3::Y * s.y, Vec3::Z * s.z);
    for (p, u, v) in [
        (min + y, x, z),
        (min, x, y),
        (min + z, x, y),
        (min, y, z),
        (min + x, y, z),
    ] {
        let base = positions.len() as u32;
        positions.extend([p, p + u, p + u + v, p + v].map(|c| c.to_array()));
        indices.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
    }
    let material = gw_core::mesh::Material::default();
    gw_core::mesh::Primitive::new(positions, None, indices, std::sync::Arc::new(material))
}

/// Whether a pixel shows the selection's amber over a mesh.
fn is_amber(p: [u8; 4]) -> bool {
    p[0] > 150 && p[0] as i32 > p[1] as i32 + 30 && p[1] as i32 > p[2] as i32 + 30
}

#[test]
fn outer_shell_selects_the_inside() {
    use glam::Vec3;
    use gw_core::mesh::{Mesh, MeshScene};
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // A house with a box inside, both open underneath (10 triangles each).
    let house = open_box(Vec3::new(-1.0, 0.0, -1.0), Vec3::new(1.0, 2.0, 1.0));
    let inside = open_box(Vec3::new(-0.3, 0.7, -0.3), Vec3::new(0.3, 1.3, 0.3));
    let scene = MeshScene::single(Mesh::new("house", vec![house, inside]));
    let layer = harness.state().mesh_layer("house.glb", scene);
    harness
        .state_mut()
        .set_document("house.glb".into(), Document::with_layer(layer));
    harness.step();
    open_panel(&mut harness, "Outer Shell");
    harness.get_by_label("Measure").click();
    harness.step();
    finish_job(&mut harness);
    harness.step();
    harness.get_by_label_contains("10 of 20 faces hidden");

    // The preview shows the hidden faces in red: look up into the house
    // from below, at the box inside.
    let target = doc(&harness).layer_matrix(0).transform_point3(Vec3::Y);
    {
        let camera = &mut harness.state_mut().camera;
        camera.target = target;
        camera.distance = 1.5;
        camera.pitch = 1.3;
        let up = camera.up.to_y_up().inverse() * Vec3::Y;
        if (camera.eye() - target).dot(up) > 0.0 {
            camera.pitch = -1.3;
        }
    }
    harness.step();
    let center = screen_pos(&harness, target);
    // The preview shows while the panel does.
    move_dialog_aside(&mut harness, "Outer Shell");
    shot(&mut harness, "outer_shell_preview");
    assert!(is_red(pixel_at(&mut harness, center)), "the preview shows");
    // The panel is small in the test window: scroll to the checkbox (animated).
    harness.get_by_label("Preview").scroll_to_me();
    for _ in 0..30 {
        harness.step();
    }
    harness.get_by_label("Preview").click();
    harness.step();
    assert!(
        !is_red(pixel_at(&mut harness, center)),
        "the preview is off"
    );
    harness.get_by_label("Preview").click();
    harness.step();

    harness.get_by_label("Select hidden faces").scroll_to_me();
    for _ in 0..30 {
        harness.step();
    }
    harness.get_by_label("Select hidden faces").click();
    harness.step();
    harness.step();
    assert_eq!(doc(&harness).selected_face_count(), 10);
    assert_eq!(harness.state().shared.face_counts.selected, 10);
    // The preview made way for the selection's highlight.
    shot(&mut harness, "outer_shell_selected");
    let p = pixel_at(&mut harness, center);
    assert!(is_amber(p), "the selection shows: {p:?}");

    // Ctrl + click with the box tool takes the face under the cursor away.
    harness.get_by_label("Box Select (Q)").click();
    harness.step();
    set_modifiers(&mut harness, Modifiers::COMMAND);
    drag(&mut harness, center, center);
    set_modifiers(&mut harness, Modifiers::NONE);
    assert_eq!(doc(&harness).selected_face_count(), 9);

    harness
        .get_by_label("Split off selected faces")
        .scroll_to_me();
    for _ in 0..30 {
        harness.step();
    }
    harness.get_by_label("Split off selected faces").click();
    harness.step();
    harness.step();
    let d = doc(&harness);
    assert_eq!(d.layers().len(), 2);
    let triangles = |i: usize| d.layers()[i].mesh_scene().unwrap().stats().triangles;
    assert_eq!((triangles(0), triangles(1)), (11, 9));
    assert_eq!(d.layers()[1].name, "house part");
    assert_eq!(d.layers()[1].transform, d.layers()[0].transform);
    assert_eq!(d.active_layer(), 0, "the shell stays active");
    assert_eq!(d.selected_face_count(), 0);

    // One undo puts the faces back, selected; Delete removes them.
    harness.state_mut().undo_document();
    harness.step();
    let d = doc(&harness);
    assert_eq!(d.layers().len(), 1);
    assert_eq!(d.layers()[0].mesh_scene().unwrap().stats().triangles, 20);
    assert_eq!(d.selected_face_count(), 9);
    key(&mut harness, Key::Delete, Modifiers::NONE);
    let d = doc(&harness);
    assert_eq!(d.layers()[0].mesh_scene().unwrap().stats().triangles, 11);
}

#[test]
fn mesh_faces_hide_and_lock() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // A red square between the camera and the left half of the grid.
    let z = harness.state().camera.eye().z * 0.5;
    let mut layer = harness
        .state()
        .mesh_layer("quad.glb", red_quad(-1.2, 0.0, -1.2, 1.2, z));
    layer.transform = gw_core::Trs::IDENTITY;
    harness
        .state_mut()
        .import_mesh_layer("quad.glb".into(), layer);
    harness.step();
    let behind = screen_pos(&harness, glam::Vec3::new(-0.5, 0.3, 0.0));
    let counts = |harness: &Harness<'_, GausswerkApp>| harness.state().shared.face_counts;

    // Hide: its faces (with the splats) aren't drawn; unhide brings them back.
    key(&mut harness, Key::A, Modifiers::COMMAND);
    assert_eq!(counts(&harness).selected, 2);
    key(&mut harness, Key::H, Modifiers::NONE);
    assert_eq!((counts(&harness).selected, counts(&harness).hidden), (0, 2));
    shot(&mut harness, "faces_hidden");
    assert!(!is_red(pixel_at(&mut harness, behind)));
    key(&mut harness, Key::A, Modifiers::COMMAND);
    assert_eq!(
        counts(&harness).selected,
        0,
        "hidden faces can't be selected"
    );
    key(&mut harness, Key::H, Modifiers::ALT);
    assert_eq!(counts(&harness).hidden, 0);
    key(&mut harness, Key::A, Modifiers::SHIFT | Modifiers::COMMAND);
    assert!(is_red(pixel_at(&mut harness, behind)));

    // Lock: drawn tinted blue, and no longer selectable.
    key(&mut harness, Key::A, Modifiers::COMMAND);
    key(&mut harness, Key::L, Modifiers::NONE);
    assert_eq!((counts(&harness).selected, counts(&harness).locked), (0, 2));
    shot(&mut harness, "faces_locked");
    let p = pixel_at(&mut harness, behind);
    assert!(p[2] > 100 && p[2] > p[0], "grayed, tinted blue: {p:?}");
    key(&mut harness, Key::A, Modifiers::COMMAND);
    assert_eq!(counts(&harness).selected, 0);
    key(&mut harness, Key::L, Modifiers::ALT);
    assert_eq!(counts(&harness).locked, 0);
    key(&mut harness, Key::A, Modifiers::COMMAND);
    assert_eq!(counts(&harness).selected, 2);
    // Undo takes back the selection, then the unlock.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(counts(&harness).locked, 2);
}

/// The faces seen per pixel of `harness`'s view (with `width` pixels, if
/// given), drawn on the GPU and on the CPU, and how long each took. `None`
/// if the GPU can't.
fn face_images(
    harness: &Harness<'_, GausswerkApp>,
    width: Option<f32>,
) -> Option<(Vec<u32>, Vec<u32>, std::time::Duration, std::time::Duration)> {
    let app = harness.state();
    let doc = app.document.as_ref().unwrap();
    let rect = app.viewport_rect;
    let size = match width {
        Some(w) => rect.size() * (w / rect.width()),
        None => rect.size() * harness.ctx.pixels_per_point(),
    };
    let (view, proj) = (
        app.camera.view_matrix(),
        app.camera.projection_matrix(rect.width() / rect.height()),
    );
    let stroke = faces::FaceStroke::new(doc, view, proj, [size.x, size.y], false);
    let (view_proj, size) = stroke.seen_view();
    let start = std::time::Instant::now();
    let gpu = edit::render_face_ids(app.render_state.as_ref(), doc, &stroke)?;
    let gpu_time = start.elapsed();
    let start = std::time::Instant::now();
    let cpu = faces::render_faces(doc, view_proj, size);
    Some((gpu, cpu, gpu_time, start.elapsed()))
}

/// Adds a mesh layer of `shape` (untransformed) with `detail`.
fn add_shape(
    harness: &mut Harness<'_, GausswerkApp>,
    shape: gw_core::primitive::Shape,
    detail: gw_core::primitive::MeshDetail,
) {
    use gw_core::mesh::{Material, Mesh, MeshScene};
    let p = shape.triangles(detail, std::sync::Arc::new(Material::default()));
    let scene = MeshScene::single(Mesh::new("shape", vec![p]));
    let mut layer = harness.state().mesh_layer("shape.glb", scene);
    layer.transform = gw_core::Trs::IDENTITY;
    harness
        .state_mut()
        .import_mesh_layer("shape.glb".into(), layer);
    harness.step();
}

#[test]
fn faces_seen_drawn_on_the_gpu_match_the_cpu() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // A box partly hiding a sphere, both in view.
    let detail = gw_core::primitive::MeshDetail {
        subdivisions: 24,
        segments: 64,
    };
    let sphere = gw_core::primitive::Shape::Sphere { radius: 0.6 };
    add_shape(&mut harness, sphere, detail);
    let cube = gw_core::primitive::Shape::Box {
        size: glam::Vec3::splat(0.5),
    };
    add_shape(&mut harness, cube, detail);
    let Some((gpu, cpu, ..)) = face_images(&harness, None) else {
        eprintln!("no face images on this GPU; skipping");
        return;
    };
    let seen = |image: &[u32]| image.iter().filter(|&&f| f != faces::NO_FACE).count();
    let differing = gpu.iter().zip(&cpu).filter(|(a, b)| a != b).count();
    assert!(
        seen(&cpu) > 10_000,
        "the meshes are in view: {}",
        seen(&cpu)
    );
    // Only where the CPU and GPU part ways on a pixel center right on an
    // edge, or on which of two tiny faces a pixel gets.
    assert!(
        differing * 100 < seen(&cpu),
        "{differing} of {} pixels differ",
        seen(&cpu)
    );
    assert_eq!(gpu.len(), cpu.len());
}

#[test]
#[ignore = "timing: cargo test --release -p gausswerk face_image_timing -- --ignored --nocapture"]
fn face_image_timing() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // About 2M triangles.
    let detail = gw_core::primitive::MeshDetail {
        subdivisions: 400,
        segments: 64,
    };
    let cube = gw_core::primitive::Shape::Box {
        size: glam::Vec3::splat(1.0),
    };
    add_shape(&mut harness, cube, detail);
    for _ in 0..6 {
        let (gpu, cpu, gpu_time, cpu_time) = face_images(&harness, Some(1600.0)).unwrap();
        let pairs = || gpu.iter().zip(&cpu);
        let differing = pairs().filter(|(a, b)| a != b).count();
        let seen = |f: u32| f != faces::NO_FACE;
        let coverage = pairs().filter(|(a, b)| seen(**a) != seen(**b)).count();
        eprintln!(
            "{} px seen: GPU {gpu_time:.1?}, CPU {cpu_time:.1?}; another face at {differing}, seen by one only at {coverage}",
            cpu.iter().filter(|&&f| seen(f)).count(),
        );
    }
}

#[test]
fn primitives_fit_selected_faces() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // Only a mesh: a quad in the z = 0.5 plane.
    let mut layer = harness
        .state()
        .mesh_layer("quad.glb", red_quad(-1.2, 0.0, -1.0, 1.0, 0.5));
    layer.transform = gw_core::Trs::IDENTITY;
    harness
        .state_mut()
        .set_document("quad.glb".into(), Document::with_layer(layer));
    harness.step();
    key(&mut harness, Key::A, Modifiers::COMMAND);
    assert_eq!(harness.state().shared.face_counts.selected, 2);

    open_panel(&mut harness, "Primitives");
    harness.get_by_label("Mesh").click();
    harness.get_by_label("Plane").click();
    harness.step();
    harness.get_by_label("Create Plane").click();
    harness.step();
    harness.step();
    let d = doc(&harness);
    assert_eq!(d.layers().len(), 2);
    // Lying in the quad, covering it, and the faces deselected.
    let normal = d.layers()[1].transform.rotation * glam::Vec3::Y;
    assert!(normal.z.abs() > 0.999, "{normal}");
    let (lo, hi) = d.mesh_bounds(Some(1)).unwrap();
    let expected = (
        glam::Vec3::new(-1.2, -1.0, 0.5),
        glam::Vec3::new(0.0, 1.0, 0.5),
    );
    assert!(lo.abs_diff_eq(expected.0, 0.05), "{lo}");
    assert!(hi.abs_diff_eq(expected.1, 0.05), "{hi}");
    assert_eq!(harness.state().shared.face_counts.selected, 0);
}

#[test]
fn paint_brush_paints_mesh_faces() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let z = harness.state().camera.eye().z * 0.5;
    let mut layer = harness
        .state()
        .mesh_layer("quad.glb", red_quad(-1.2, 0.0, -1.2, 1.2, z));
    layer.transform = gw_core::Trs::IDENTITY;
    harness
        .state_mut()
        .import_mesh_layer("quad.glb".into(), layer);
    harness.step();
    let on_quad = screen_pos(&harness, glam::Vec3::new(-0.6, 0.0, z));
    // Away from the brush cursor drawn there.
    let beside = on_quad + egui::vec2(0.0, 60.0);
    // Toward the paint color (0.25, 0.4, 0.2) from red.
    let is_paint = |p: [u8; 4]| p[0] < 150 && p[1] > 50 && p[1] > p[2];

    // A dab in the middle paints both triangles, which are bigger than the
    // brush, toward the (green) paint color.
    key(&mut harness, Key::P, Modifiers::NONE);
    harness.step();
    drag(&mut harness, on_quad, on_quad);
    settle(&mut harness);
    harness.step();
    shot(&mut harness, "painted_faces");
    let p = pixel_at(&mut harness, beside);
    assert!(is_paint(p), "{p:?}");
    let d = doc(&harness);
    let primitive = &d.layers()[1].mesh_scene().unwrap().nodes[0]
        .mesh
        .as_ref()
        .unwrap()
        .primitives[0];
    assert!(primitive.colors.is_some());
    assert_eq!(primitive.material.base_color, [1.0; 4]);

    // One undo step; Paint Selection paints selected faces whole.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert!(is_red(pixel_at(&mut harness, beside)));
    key(&mut harness, Key::A, Modifiers::COMMAND);
    // The options bar is wider than the test window: scroll to the button.
    harness.get_by_label("Paint Selection").scroll_to_me();
    for _ in 0..30 {
        harness.step();
    }
    harness.get_by_label("Paint Selection").click();
    for _ in 0..3 {
        harness.step();
    }
    let p = pixel_at(&mut harness, beside);
    assert!(is_paint(p), "{p:?}");
    assert_eq!(harness.state().shared.face_counts.selected, 2);
}

#[test]
fn gizmo_moves_selected_faces() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let z = harness.state().camera.eye().z * 0.5;
    let mut layer = harness
        .state()
        .mesh_layer("quad.glb", red_quad(-1.2, 0.0, -1.2, 1.2, z));
    layer.transform = gw_core::Trs::IDENTITY;
    harness
        .state_mut()
        .import_mesh_layer("quad.glb".into(), layer);
    harness.step();
    let corners = |harness: &Harness<'_, GausswerkApp>| {
        let scene = doc(harness).layers()[1].mesh_scene().unwrap().clone();
        scene.nodes[0].mesh.as_ref().unwrap().primitives[0]
            .positions
            .clone()
    };
    let before = corners(&harness);

    // Everything selected: the splats and the quad's faces move together,
    // the quad's layer stays where it is.
    key(&mut harness, Key::A, Modifiers::COMMAND);
    assert_eq!(harness.state().shared.face_counts.selected, 2);
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    let center = screen_pos(&harness, pivot(&harness));
    drag(
        &mut harness,
        center + egui::vec2(-50.0, 0.0),
        center + egui::vec2(-100.0, 0.0),
    );
    shot(&mut harness, "moved_faces");
    let d = doc(&harness);
    assert_eq!(d.layers()[1].transform, gw_core::Trs::IDENTITY);
    let after = corners(&harness);
    let shift = after[0][0] - before[0][0];
    assert!(shift > 0.05, "moved along +X: {shift}");
    for (a, b) in after.iter().zip(&before) {
        assert!((a[0] - b[0] - shift).abs() < 1e-4 && a[1] == b[1] && a[2] == b[2]);
    }
    let splat_shift = d.splats().positions[0][0] - grid_cloud().positions[0][0];
    assert!(
        (splat_shift - shift).abs() < 1e-4,
        "{splat_shift} vs {shift}"
    );
    // Still selected, and the gizmo follows them.
    assert_eq!(harness.state().shared.face_counts.selected, 2);

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(corners(&harness), before);
    assert_eq!(harness.state().shared.face_counts.selected, 2);
}

#[test]
fn soft_move_carries_the_splats_near_the_selection() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // Select the grid's left quarter (x < -0.5), soft selection on.
    let grid = grid_cloud();
    let x = |i: usize| grid.positions[i][0];
    let select = SelectionChange::from_fn("t", doc(&harness), |i, _| x(i % 100) < -0.5).unwrap();
    harness.state_mut().execute(Box::new(select));
    harness.state_mut().shared.transform_settings.soft = true;
    harness.state_mut().shared.transform_settings.soft_radius = 0.5;
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    let center = screen_pos(&harness, pivot(&harness));
    drag(
        &mut harness,
        center + egui::vec2(-50.0, 0.0),
        center + egui::vec2(-100.0, 0.0),
    );
    shot(&mut harness, "soft_move");
    let d = doc(&harness);
    let moved = |i: usize| d.splats().positions[i][0] - x(i);
    let (selected, near, farther, far) = (moved(10), moved(35), moved(45), moved(80));
    assert!(selected > 0.05, "moved along +X: {selected}");
    assert!(
        near < selected && farther < near && farther > 0.0,
        "{selected} {near} {farther}"
    );
    assert_eq!(far, 0.0);
    assert_eq!(harness.state().shared.counts.selected, 25 * 100);

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    let back = &doc(&harness).splats().positions;
    for (a, b) in back.iter().zip(&grid.positions) {
        assert!(
            glam::Vec3::from(*a).abs_diff_eq((*b).into(), 1e-5),
            "{a:?} vs {b:?}"
        );
    }
}

/// Meshes a real splat scene and saves views of the splats and the mesh:
/// Meshes a real splat scene and saves matching views of the splats and the
/// (lit) mesh:
/// `GAUSSWERK_TEST_SPLATS=scene.spz GAUSSWERK_TEST_SHOTS=<dir> cargo test --release -p gausswerk -- --ignored real_splats_to_mesh --nocapture`.
/// Optional: `GAUSSWERK_TEST_RES` (cells, 256), `GAUSSWERK_TEST_MODE` (object / open),
/// `GAUSSWERK_TEST_ZOOM` (camera distance factor, 1), `GAUSSWERK_TEST_PITCH` (radians).
#[test]
#[ignore = "needs GAUSSWERK_TEST_SPLATS"]
fn real_splats_to_mesh() {
    let Ok(path) = std::env::var("GAUSSWERK_TEST_SPLATS") else {
        eprintln!("GAUSSWERK_TEST_SPLATS not set");
        return;
    };
    let env =
        |name: &str, default: f32| std::env::var(name).map_or(default, |v| v.parse().expect(name));
    let imported = gw_io::read_any(&path, &std::fs::read(&path).unwrap()).unwrap();
    let Some(mut harness) = harness_with(imported.cloud) else {
        return;
    };
    {
        let camera = &mut harness.state_mut().camera;
        camera.distance *= env("GAUSSWERK_TEST_ZOOM", 1.0);
        camera.pitch = env("GAUSSWERK_TEST_PITCH", 0.0);
    }
    let views = [0.0f32, 1.6, std::f32::consts::PI];
    let shoot = |harness: &mut Harness<'_, GausswerkApp>, what: &str| {
        for (k, yaw) in views.iter().enumerate() {
            harness.state_mut().camera.yaw = *yaw;
            harness.step();
            shot(harness, &format!("real_{k}_{what}"));
        }
    };
    shoot(&mut harness, "splats");

    let settings = gw_op_meshing::MeshSettings {
        cells: gw_op_meshing::Cells::Count(env("GAUSSWERK_TEST_RES", 256.0) as usize),
        fit: env("GAUSSWERK_TEST_FIT", 0.0) != 0.0,
        simplify: env("GAUSSWERK_TEST_SIMPLIFY", 0.3),
        ..Default::default()
    };
    let empty = match std::env::var("GAUSSWERK_TEST_MODE").as_deref() {
        Ok("open") => gw_op_meshing::EmptySpace::Off,
        _ => gw_op_meshing::EmptySpace::Outside,
    };
    let t = std::time::Instant::now();
    let source = gw_op_meshing::MeshSource::gather(doc(&harness)).unwrap();
    let mesh = source
        .mesh(
            &settings,
            empty,
            gw_core::progress::Progress::default().span(0.0, 1.0),
        )
        .unwrap()
        .unwrap();
    eprintln!(
        "{:.2?}: {} triangles, grid {:?}, cell {:.5}",
        t.elapsed(),
        mesh.indices.len() / 3,
        mesh.grid,
        mesh.cell
    );
    let material = gw_core::mesh::Material {
        roughness: 0.9,
        double_sided: true,
        ..Default::default()
    };
    let mut primitive =
        gw_core::mesh::Primitive::new(mesh.positions, None, mesh.indices, material.into());
    primitive.colors = Some(mesh.colors);
    let scene = gw_core::mesh::MeshScene::single(gw_core::mesh::Mesh::new("m", vec![primitive]));
    let old = doc(&harness).layers()[0].clone();
    let hidden = gw_core::Layer {
        visible: false,
        ..old.clone()
    };
    harness.state_mut().execute(Box::new(gw_core::Batch {
        name: "Mesh".into(),
        commands: vec![
            Box::new(gw_core::AddLayer::mesh(
                "Mesh",
                gw_core::Layer::mesh("Mesh", scene),
            )),
            Box::new(gw_core::SetLayer {
                name: "Hide".into(),
                index: 0,
                old,
                new: hidden,
            }),
        ],
    }));
    harness.state_mut().shared.lighting.sun = true;
    harness.step();
    shoot(&mut harness, "mesh");
}

#[test]
fn decimate_panel_merges_splats_and_undo_restores_them() {
    let Some(mut harness) = harness_with(splat_sphere(0.8, 20_000)) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    open_panel(&mut harness, "Decimate");
    shot(&mut harness, "decimate_dialog");
    move_dialog_aside(&mut harness, "Decimate");
    let center = screen_pos(&harness, glam::Vec3::ZERO);
    harness
        .get_by_role_and_label(egui::accesskit::Role::Button, "Decimate")
        .click();
    harness.step();
    harness.step();
    finish_job(&mut harness);
    harness.step();
    let status = harness.state().status.clone();
    assert!(status.starts_with("Merged"), "{status}");
    // Half the splats by default, and the sphere still covers the middle.
    assert_eq!(doc(&harness).live_count(), 10_000);
    shot(&mut harness, "70_decimated_sphere");
    assert!(is_red(pixel_at(&mut harness, center)));

    harness.state_mut().undo_document();
    harness.step();
    assert_eq!(doc(&harness).live_count(), 20_000);
}

/// Decimates a real splat scene and compares views before and after:
/// `GAUSSWERK_TEST_SPLATS=scene.spz cargo test --release -p gausswerk -- --ignored real_splats_decimate --nocapture`.
/// Optional: `GAUSSWERK_TEST_SHARE` (0.1), `GAUSSWERK_TEST_COLOR` (color detail, 2),
/// `GAUSSWERK_TEST_ZOOM` (camera distance factor, 1),
/// `GAUSSWERK_TEST_SHOTS=<dir>` saves the views.
#[test]
#[ignore = "needs GAUSSWERK_TEST_SPLATS"]
fn real_splats_decimate() {
    let Ok(path) = std::env::var("GAUSSWERK_TEST_SPLATS") else {
        eprintln!("GAUSSWERK_TEST_SPLATS not set");
        return;
    };
    let env =
        |name: &str, default: f32| std::env::var(name).map_or(default, |v| v.parse().expect(name));
    let imported = gw_io::read_any(&path, &std::fs::read(&path).unwrap()).unwrap();
    let Some(mut harness) = harness_with(imported.cloud) else {
        return;
    };
    harness.state_mut().camera.distance *= env("GAUSSWERK_TEST_ZOOM", 1.0);
    let views = [0.0f32, 1.6, std::f32::consts::PI];
    let shoot = |harness: &mut Harness<'_, GausswerkApp>, what: &str| {
        let mut images = Vec::new();
        for (k, yaw) in views.iter().enumerate() {
            harness.state_mut().camera.yaw = *yaw;
            harness.step();
            shot(harness, &format!("decimate_{k}_{what}"));
            images.push(harness.render().expect("render"));
        }
        images
    };
    let before = shoot(&mut harness, "before");

    let share = env("GAUSSWERK_TEST_SHARE", 0.1);
    let settings = gw_op_decimate::DecimateSettings {
        budget: gw_op_decimate::Budget::Share(share),
        color_detail: env("GAUSSWERK_TEST_COLOR", 2.0),
    };
    let t = std::time::Instant::now();
    let source = gw_op_decimate::DecimateSource::gather(doc(&harness)).unwrap();
    let command = source.decimate(&settings, &Default::default()).unwrap();
    eprintln!(
        "{:.2?}: {} → {} splats",
        t.elapsed(),
        command.decimated(),
        command.kept()
    );
    harness.state_mut().execute(Box::new(command));
    let after = shoot(&mut harness, "after");

    // PSNR over the viewport, per view.
    let view = harness.state().viewport_rect * harness.ctx.pixels_per_point();
    for (k, (a, b)) in before.iter().zip(&after).enumerate() {
        let (mut sum, mut n) = (0.0f64, 0usize);
        for (x, y, p) in a.enumerate_pixels() {
            if !view.contains(pos2(x as f32 + 0.5, y as f32 + 0.5)) {
                continue;
            }
            let q = b.get_pixel(x, y);
            for c in 0..3 {
                let d = f64::from(p.0[c]) - f64::from(q.0[c]);
                sum += d * d;
            }
            n += 3;
        }
        let psnr = 10.0 * (255.0f64.powi(2) / (sum / n as f64)).log10();
        eprintln!("view {k}: {psnr:.1} dB");
    }
}

/// Display color (view-independent) of the grid splat nearest (x, y).
fn grid_color(harness: &Harness<'_, GausswerkApp>, x: f32, y: f32) -> glam::Vec3 {
    let index = |v: f32| ((v + 1.0) * 0.5 * 99.0).round() as usize;
    let i = index(y) * 100 + index(x);
    gw_core::primitive::sh_dc_to_rgb(doc(harness).splats().sh_dc[i])
}

/// Viewport pixels clearly greener than they are red.
fn green_pixels(harness: &mut Harness<'_, GausswerkApp>) -> usize {
    let image = harness.render().expect("render");
    let view = harness.state().viewport_rect * harness.ctx.pixels_per_point();
    image
        .enumerate_pixels()
        .filter(|&(x, y, p)| {
            view.contains(pos2(x as f32 + 0.5, y as f32 + 0.5))
                && i32::from(p.0[1]) > i32::from(p.0[0]) + 15
        })
        .count()
}

#[test]
fn paint_brush_recolors_previews_and_picks_up_colors() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let gray = glam::Vec3::splat(0.5);
    let paint = gw_core::paint::Paint::default();
    harness.get_by_label("Paint (P)").click();
    harness.step();
    assert_eq!(green_pixels(&mut harness), 0);

    // While the stroke is drawn, the hit splats are shown painted.
    let a = screen_pos(&harness, glam::Vec3::new(-0.6, 0.0, 0.0));
    let b = screen_pos(&harness, glam::Vec3::new(0.6, 0.0, 0.0));
    press_and_move(&mut harness, a, b);
    assert!(green_pixels(&mut harness) > 100);
    assert_eq!(grid_color(&harness, 0.0, 0.0), gray, "not painted yet");
    release(&mut harness, b);
    settle(&mut harness);
    shot(&mut harness, "paint_1_stroke");

    // On the stroke: at full brush weight; far off it: untouched.
    let expected = gray.lerp(paint.color, paint.strength);
    let center = grid_color(&harness, 0.0, 0.0);
    assert!(center.abs_diff_eq(expected, 1e-3), "{center}");
    assert_eq!(grid_color(&harness, 0.0, 0.8), gray);
    assert_eq!(grid_color(&harness, 0.9, 0.0), gray);
    // The soft edge: some splats painted part way.
    let column: Vec<f32> = (0..20)
        .map(|k| grid_color(&harness, 0.0, k as f32 * 0.01).x)
        .collect();
    assert!(
        column.iter().any(|&r| r > expected.x + 0.01 && r < 0.49),
        "{column:?}"
    );
    assert!(green_pixels(&mut harness) > 100);

    // With a selection, only selected splats get paint. (The box takes the
    // half with x > 0: the camera looks at the grid from behind.)
    harness.get_by_label("Box Select (Q)").click();
    harness.step();
    let view = harness.state().viewport_rect;
    drag(
        &mut harness,
        pos2(view.left() + 5.0, view.top() + 5.0),
        pos2(view.center().x, view.bottom() - 5.0),
    );
    assert!(selected(&harness) > 1000);
    harness.get_by_label("Paint (P)").click();
    harness.step();
    let painted = grid_color(&harness, 0.3, 0.0);
    let unselected = grid_color(&harness, -0.3, 0.0);
    drag(&mut harness, a, b);
    assert!(
        grid_color(&harness, 0.3, 0.0).abs_diff_eq(painted.lerp(paint.color, paint.strength), 1e-3)
    );
    assert_eq!(grid_color(&harness, -0.3, 0.0), unselected);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 0);

    // Ctrl + click picks up the gray far from the stroke; painting with it
    // takes the stroke back toward gray.
    set_modifiers(&mut harness, Modifiers::COMMAND);
    let far = screen_pos(&harness, glam::Vec3::new(0.0, 0.8, 0.0));
    drag(&mut harness, far, far);
    set_modifiers(&mut harness, Modifiers::NONE);
    assert_eq!(
        grid_color(&harness, 0.0, 0.8),
        gray,
        "picking up paints nothing"
    );
    drag(&mut harness, a, b);
    let center = grid_color(&harness, 0.0, 0.0);
    let regrayed = expected.lerp(gray, paint.strength);
    assert!(center.abs_diff_eq(regrayed, 1e-3), "{center}");

    // Undo takes both strokes back exactly.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert!(
        doc(&harness)
            .splats()
            .sh_dc
            .iter()
            .all(|&dc| dc == [0.0; 3])
    );

    // Opacity alone, toward 0: a soft eraser. The preview fades the stroke.
    // The options bar's "Color" checkbox (panels have "Color" labels too).
    let recolor = egui_kittest::kittest::By::new()
        .role(egui::accesskit::Role::CheckBox)
        .label("Color");
    harness.get(recolor).click();
    // Opacity is in the options bar's popup; the button opens and closes it.
    // The test window is narrow: the bar has to be scrolled to the button.
    // Scrolling is animated.
    harness.get_by_label("More options").scroll_to_me();
    for _ in 0..30 {
        harness.step();
    }
    harness.get_by_label("More options").click();
    // A popup's first frame only sizes it.
    harness.step();
    harness.step();
    harness.get_by_label("Change opacity").click();
    harness.step();
    harness.get_by_label("More options").click();
    harness.step();
    let shown = lit_pixels(&mut harness);
    press_and_move(&mut harness, a, b);
    let fading = lit_pixels(&mut harness);
    assert!(fading < shown - 100, "{fading} of {shown}");
    release(&mut harness, b);
    settle(&mut harness);
    shot(&mut harness, "paint_2_fade");
    assert_eq!(harness.state().history.undo_name(), Some("Fade"));
    let opacity = |harness: &Harness<'_, GausswerkApp>, x: f32, y: f32| {
        let index = |v: f32| ((v + 1.0) * 0.5 * 99.0).round() as usize;
        let o = doc(harness).splats().opacities[index(y) * 100 + index(x)];
        1.0 / (1.0 + (-o).exp())
    };
    let full = 1.0 / (1.0 + (-3.0f32).exp());
    assert!((opacity(&harness, 0.0, 0.0) - full * (1.0 - paint.strength)).abs() < 1e-4);
    assert_eq!(opacity(&harness, 0.0, 0.8), full);
    assert_eq!(grid_color(&harness, 0.0, 0.0), gray, "color untouched");
    assert!(lit_pixels(&mut harness) < shown - 100);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert!((opacity(&harness, 0.0, 0.0) - full).abs() < 1e-6);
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

#[test]
fn project_saves_and_reopens_with_layers_states_and_camera() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let path = std::env::temp_dir().join(format!(
        "gausswerk_test_{}.{}",
        std::process::id(),
        gw_io::project::EXTENSION
    ));
    let ctx = harness.ctx.clone();
    let obj = "o Tri\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n";
    let gw_io::Content::Mesh(scene) =
        gw_io::read_file("tri.obj", obj.as_bytes(), &gw_io::mesh::no_files).unwrap()
    else {
        panic!("not a mesh");
    };
    let app = harness.state_mut();
    let mut layer = app.mesh_layer("tri.obj", scene);
    layer.visible = false;
    app.import_mesh_layer("tri.obj".into(), layer);
    let doc = Arc::get_mut(app.document.as_mut().unwrap()).unwrap();
    let states = doc.edit_states(0..5100);
    for s in &mut states[..5000] {
        s.set(gw_core::SplatState::DELETED, true);
    }
    for s in &mut states[5000..5100] {
        s.set(gw_core::SplatState::HIDDEN, true);
    }
    app.camera.distance = 7.5;
    app.camera.yaw = 0.25;
    app.shared.lighting.exposure = 1.5;
    app.project.path = Some(path.clone());
    assert!(app.has_unsaved_changes());
    // A save shares the document: no edits until it has let go of it.
    let held = app.document.clone();
    assert!(app.is_saving() && !app.can_edit() && !app.save_project(&ctx, false));
    drop(held);
    assert!(app.can_edit());
    assert!(app.save_project(&ctx, false));
    finish_files(&mut harness);
    let status = &harness.state().status;
    assert!(status.starts_with("Saved"), "{status}");
    assert!(!harness.state().has_unsaved_changes() && !harness.state().is_saving());

    // Something else, then the project again.
    let app = harness.state_mut();
    app.set_cloud("other".into(), grid_cloud());
    app.camera.distance = 1.0;
    app.shared.lighting.exposure = 0.0;
    app.loader.load_path(&ctx, path.clone(), LoadMode::Open);
    finish_files(&mut harness);
    std::fs::remove_file(&path).ok();

    let app = harness.state();
    let doc = app.document.as_ref().unwrap();
    // The deleted splats are gone for good; the hidden ones are still hidden.
    assert_eq!(doc.splats().len(), 5000);
    assert_eq!(app.shared.counts.hidden, 100);
    assert_eq!(doc.layers().len(), 2);
    assert!(doc.layers()[1].is_mesh() && !doc.layers()[1].visible);
    assert_eq!(doc.active_layer(), 1);
    assert_eq!(app.camera.distance, 7.5);
    assert_eq!(app.camera.yaw, 0.25);
    assert_eq!(app.shared.lighting.exposure, 1.5);
    assert_eq!(app.project.path.as_ref(), Some(&path));
    assert!(app.history.undo_name().is_none());
    // The splats made it to the GPU.
    assert!(lit_pixels(&mut harness) > 1000);
}

/// Writes the grid as a PLY in the temp folder, for opening.
fn grid_file(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("{}_{name}", std::process::id()));
    let mut bytes = Vec::new();
    gw_io::write(gw_io::Format::Ply, &grid_cloud(), false, &mut bytes).unwrap();
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn opening_over_unsaved_changes_asks_first() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let ctx = harness.ctx.clone();
    let other = grid_file("other.ply");
    // Unchanged: opening just replaces.
    assert!(!harness.state().has_unsaved_changes());
    harness
        .state_mut()
        .loader
        .load_path(&ctx, other.clone(), LoadMode::Open);
    finish_files(&mut harness);
    assert!(harness.state().project.file_name.ends_with("other.ply"));
    assert!(harness.state().project.unsaved_prompt.is_none());

    // Changed: the prompt comes up, and the scene stays until it's answered.
    harness.state_mut().run_menu_item("Select All");
    harness.step();
    assert!(harness.state().has_unsaved_changes());
    harness.state_mut().set_cloud("edited".into(), grid_cloud());
    harness.state_mut().run_menu_item("Select All");
    harness.step();
    harness
        .state_mut()
        .loader
        .load_path(&ctx, other.clone(), LoadMode::Open);
    finish_files(&mut harness);
    assert!(harness.state().project.unsaved_prompt.is_some());
    assert_eq!(harness.state().project.file_name, "edited");
    // The title marks the unsaved changes.
    assert_eq!(
        harness.state().project.title,
        format!("edited • — Gausswerk {}", env!("CARGO_PKG_VERSION"))
    );

    harness.get_by_label("Cancel").click();
    harness.step();
    assert!(harness.state().project.unsaved_prompt.is_none());
    assert_eq!(harness.state().project.file_name, "edited");

    harness
        .state_mut()
        .loader
        .load_path(&ctx, other.clone(), LoadMode::Open);
    finish_files(&mut harness);
    harness.get_by_label("Don't save").click();
    harness.step();
    assert!(harness.state().project.unsaved_prompt.is_none());
    assert!(harness.state().project.file_name.ends_with("other.ply"));
    assert!(!harness.state().has_unsaved_changes());

    // Save: the project is written first, then the file opens.
    let project = std::env::temp_dir().join(format!(
        "{}_prompt.{}",
        std::process::id(),
        gw_io::project::EXTENSION
    ));
    let app = harness.state_mut();
    app.run_menu_item("Select All");
    app.project.path = Some(project.clone());
    harness.step();
    harness
        .state_mut()
        .loader
        .load_path(&ctx, other.clone(), LoadMode::Open);
    finish_files(&mut harness);
    harness.get_by_label("Save").click();
    finish_files(&mut harness);
    harness.step();
    let app = harness.state();
    assert!(app.project.unsaved_prompt.is_none(), "{}", app.status);
    assert!(app.project.file_name.ends_with("other.ply"));
    assert!(project.exists());
    std::fs::remove_file(&project).ok();
    std::fs::remove_file(&other).ok();
}

#[test]
fn quitting_with_unsaved_changes_asks_first() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let close = |harness: &mut Harness<'_, GausswerkApp>| {
        harness
            .input_mut()
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        harness.step();
    };
    // Nothing changed: no question.
    close(&mut harness);
    assert!(harness.state().project.unsaved_prompt.is_none());

    harness.state_mut().run_menu_item("Select All");
    harness.step();
    close(&mut harness);
    assert!(harness.state().project.unsaved_prompt.is_some());
    assert!(!harness.state().project.close_confirmed);
    // The dialog is laid out on its first frame and placed on the next.
    harness.step();
    harness.step();
    harness.get_by_label("Don't save").click();
    harness.step();
    let app = harness.state();
    assert!(app.project.close_confirmed && app.project.unsaved_prompt.is_none());
}

#[test]
fn quitting_while_a_file_is_saved_waits_for_it() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let close = |harness: &mut Harness<'_, GausswerkApp>| {
        harness
            .input_mut()
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        harness.step();
    };
    let target = std::env::temp_dir().join(format!("{}_quit_save.ply", std::process::id()));
    std::fs::write(&target, b"good").unwrap();
    let ctx = harness.ctx.clone();
    // A save that waits to be let go.
    let slow_save = |harness: &mut Harness<'_, GausswerkApp>| {
        let (go, wait_for_go) = std::sync::mpsc::channel::<()>();
        let save = move |_: &str, out: &mut dyn gw_plugin_api::WriteSeek| {
            out.write_all(b"partial").map_err(|e| e.to_string())?;
            let _ = wait_for_go.recv();
            out.write_all(b" and the rest").map_err(|e| e.to_string())
        };
        let app = harness.state_mut();
        app.loader
            .write_to(&ctx, target.clone(), JobResult::Saved, save);
        go
    };

    // Waits, then closes by itself.
    let go = slow_save(&mut harness);
    harness.step();
    assert!(harness.state().project.title.contains("Saving "));
    close(&mut harness);
    let app = harness.state();
    assert!(app.project.close_after_saves && !app.project.close_confirmed);
    harness.step();
    harness.step();
    assert!(harness.query_by_label("Close anyway").is_some());
    go.send(()).unwrap();
    finish_files(&mut harness);
    harness.step();
    assert!(harness.state().project.close_confirmed);
    assert_eq!(std::fs::read(&target).unwrap(), b"partial and the rest");

    // Close anyway: the file stays as it was.
    harness.state_mut().project.close_confirmed = false;
    std::fs::write(&target, b"good").unwrap();
    let go = slow_save(&mut harness);
    close(&mut harness);
    harness.step();
    harness.step();
    harness.get_by_label("Close anyway").click();
    harness.step();
    assert!(harness.state().project.close_confirmed);
    drop(go);
    finish_files(&mut harness);
    assert_eq!(std::fs::read(&target).unwrap(), b"good");
    std::fs::remove_file(&target).ok();
}

/// Steps until a selection of `count` splats has been made (some take a
/// pick, then a selection), or panics after a while.
fn wait_for_selection(harness: &mut Harness<'_, GausswerkApp>, what: impl Fn(usize) -> bool) {
    for _ in 0..60 {
        harness.step();
        if harness.state().selecting.pending.is_none() && what(selected(harness)) {
            return;
        }
    }
    panic!("no such selection: {} selected", selected(harness));
}

/// How many selected splats match `test` (by index).
fn selected_where(harness: &Harness<'_, GausswerkApp>, test: impl Fn(usize) -> bool) -> usize {
    let d = doc(harness);
    (0..d.splats().len())
        .filter(|&i| d.is_selected(i) && test(i))
        .count()
}

#[test]
fn select_similar_takes_the_color_clicked_and_adjusts_in_place() {
    use gw_core::attributes::{lab_distance, oklab};
    // The grid's left half in two close reds (bottom and top), the right
    // half green.
    let (red, orange) = (
        glam::Vec3::new(0.8, 0.2, 0.2),
        glam::Vec3::new(0.8, 0.3, 0.2),
    );
    let green = glam::Vec3::new(0.2, 0.7, 0.3);
    let close = lab_distance(oklab(red), oklab(orange), 1.0);
    assert!(close > 0.03 && close < 0.07, "{close}");
    let mut cloud = grid_cloud();
    for (p, dc) in cloud.positions.iter().zip(&mut cloud.sh_dc) {
        let color = match (p[0] < 0.0, p[1] < 0.0) {
            (false, _) => green,
            (true, true) => red,
            (true, false) => orange,
        };
        *dc = gw_core::primitive::rgb_to_sh_dc(color);
    }
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let is_left = |i: usize| i % 100 < 50;
    let is_bottom = |i: usize| i / 100 < 50;

    harness.get_by_label("Select Similar (K)").click();
    harness.step();
    let at = screen_pos(&harness, glam::Vec3::new(-0.5, -0.5, 0.0));
    harness.event(Event::PointerMoved(at));
    harness.step();
    for pressed in [true, false] {
        harness.event(Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        harness.step();
    }
    // The default tolerance takes both reds, and no green.
    wait_for_selection(&mut harness, |n| n > 0);
    shot(&mut harness, "similar_1_reds");
    assert_eq!(selected(&harness), 5000);
    assert_eq!(selected_where(&harness, |i| !is_left(i)), 0);
    assert_eq!(harness.state().history.undo_name(), Some("Select Similar"));
    let steps = |h: &Harness<'_, GausswerkApp>| h.state().history.done_names().count();
    assert_eq!(steps(&harness), 1);

    // A tighter tolerance (dragging the options bar's field left) keeps
    // only the clicked red, replacing the selection rather than adding a step.
    let field = || {
        egui_kittest::kittest::By::new()
            .role(egui::accesskit::Role::SpinButton)
            .label("Color")
    };
    // The test window is narrow: scroll the bar to the field (animated).
    harness.get(field()).scroll_to_me();
    for _ in 0..30 {
        harness.step();
    }
    let at = harness.get(field()).rect().center();
    // 0.5 per 300 points: 36 points take 0.08 to 0.02.
    drag(&mut harness, at, at + egui::vec2(-36.0, 0.0));
    wait_for_selection(&mut harness, |n| n < 5000);
    shot(&mut harness, "similar_2_tighter");
    assert_eq!(selected(&harness), 2500);
    assert_eq!(
        selected_where(&harness, |i| is_left(i) && is_bottom(i)),
        2500
    );
    assert_eq!(steps(&harness), 1, "the selection was replaced");

    // Shift + click adds what's like the green.
    let at = screen_pos(&harness, glam::Vec3::new(0.5, 0.0, 0.0));
    harness.event(Event::PointerMoved(at));
    set_modifiers(&mut harness, Modifiers::SHIFT);
    for pressed in [true, false] {
        harness.event(Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::SHIFT,
        });
        harness.step();
    }
    set_modifiers(&mut harness, Modifiers::NONE);
    wait_for_selection(&mut harness, |n| n > 2500);
    assert_eq!(selected(&harness), 7500);
    assert_eq!(steps(&harness), 2);

    // Each undo takes one selection back.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 2500);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 0);
}

#[test]
fn select_by_attributes_combines_rules_live() {
    // Splats grow from left to right (by column).
    let mut cloud = grid_cloud();
    for (i, s) in cloud.scales.iter_mut().enumerate() {
        let column = (i % 100) as f32 / 99.0;
        *s = [(0.002 + 0.01 * column).ln(); 3];
    }
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let panels = panel_infos(&mut harness.state_mut().registry);
    assert!(dock::is_dialog(&panels, "Select by Attributes"));
    open_panel(&mut harness, "Select by Attributes");
    // The histograms are counted on the GPU and narrowed in a few rounds.
    for _ in 0..20 {
        harness.step();
    }
    assert!(harness.state().shared.histograms.is_some());

    // The "Large splats" preset: the largest 5 %, the rightmost columns.
    harness
        .get_by_label(&format!("{} Presets", icons::FUNNEL))
        .click();
    harness.step();
    harness.step();
    harness.get_by_label("Large splats").click();
    wait_for_selection(&mut harness, |n| n > 0);
    let large = selected(&harness);
    assert!((400..=600).contains(&large), "{large}");
    assert_eq!(selected_where(&harness, |i| i % 100 < 90), 0);
    let steps = |h: &Harness<'_, GausswerkApp>| h.state().history.done_names().count();
    assert_eq!(steps(&harness), 1);
    assert_eq!(
        harness.state().history.undo_name(),
        Some("Select by Attributes")
    );

    // And in the upper half: a Height rule, dragged on its histogram from
    // the middle past the right edge (no upper limit). The panel is small in
    // the test window: widgets are scrolled into view first (it animates).
    let add = format!("{} Add rule", icons::PLUS);
    harness.get_by_label(&add).scroll_to_me();
    for _ in 0..30 {
        harness.step();
    }
    harness.get_by_label(&add).click();
    harness.step();
    harness.step();
    harness.get_by_label("Height").click();
    for _ in 0..5 {
        harness.step();
    }
    harness.get_by_label("Height histogram").scroll_to_me();
    for _ in 0..30 {
        harness.step();
    }
    let histogram = harness.get_by_label("Height histogram").rect();
    drag(
        &mut harness,
        histogram.center(),
        histogram.right_center() + egui::vec2(20.0, 0.0),
    );
    wait_for_selection(&mut harness, |n| n < large);
    shot(&mut harness, "attributes_1_large_and_high");
    let upper = selected(&harness);
    assert!(
        upper.abs_diff(large / 2) <= large / 10,
        "{upper} of {large}"
    );
    // Height is along the scene's up axis, whichever way that is.
    let up = harness.state().camera.up.to_y_up().inverse() * glam::Vec3::Y;
    let height = |i: usize| glam::Vec3::from(doc(&harness).splats().positions[i]).dot(up);
    assert_eq!(selected_where(&harness, |i| height(i) < -0.1), 0);
    assert_eq!(steps(&harness), 1, "each change replaced the selection");

    // One undo takes it all back.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 0);
}

#[test]
fn layers_show_their_sh_bands_and_reduce_them() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // An SH-3 layer pads the SH-0 grid to SH 3; half its splats use band 3.
    let mut sh3 = SplatCloud::with_capacity(100, 45);
    for i in 0..100 {
        sh3.positions.push([i as f32 * 0.01, 0.5, 0.0]);
        sh3.scales.push([0.01f32.ln(); 3]);
        sh3.rotations.push([1.0, 0.0, 0.0, 0.0]);
        sh3.opacities.push(3.0);
        sh3.sh_dc.push([0.0; 3]);
        sh3.sh_rest
            .extend((0..45).map(|_| if i % 2 == 0 { 0.1 } else { 0.0 }));
    }
    harness.state_mut().execute(Box::new(gw_core::AddLayer::new(
        "Paste",
        sh3,
        gw_core::Layer::new("sh3"),
        false,
    )));
    harness.step();
    harness.step();
    assert_eq!(doc(&harness).splats().sh_rest_count, 45);
    let usage = &harness.state().shared.sh_usage;
    assert_eq!(usage.layer(0).map(|b| b.highest()), Some(0));
    let bands = usage.layer(1).expect("counted");
    assert_eq!((bands.highest(), bands.view_dependent()), (3, 50));

    // Layer ⏷ → Reduce SH → Keep SH 0 (menus measure themselves first).
    harness.get_by_label("Layer ⏷").click();
    harness.step();
    harness.step();
    harness.get_by_label("Reduce SH ⏵").click();
    harness.step();
    harness.step();
    harness
        .get_by_label("Keep SH 0 (no view-dependent color)")
        .click();
    harness.step();
    harness.step();
    // No layer uses SH any more, so none is stored (or uploaded).
    assert_eq!(doc(&harness).splats().sh_rest_count, 0);
    assert_eq!(harness.state().sh_degree, 0);
    assert_eq!(
        harness
            .state()
            .shared
            .sh_usage
            .layer(1)
            .map(|b| b.highest()),
        Some(0)
    );

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).splats().sh_rest_count, 45);
    assert_eq!(harness.state().sh_degree, 3);
    assert_eq!(
        harness
            .state()
            .shared
            .sh_usage
            .layer(1)
            .map(|b| b.highest()),
        Some(3)
    );
}

/// A COLMAP model of the grid: 8 pinhole cameras on two rings in front of and
/// behind it, looking at its middle, and sparse points on its splats.
fn write_grid_capture(dir: &std::path::Path) {
    use glam::{DMat3, DQuat, DVec2, DVec3};
    use gw_core::capture::{Lens, Pose, SparsePoints, View};
    let look_at_origin = |c: DVec3| {
        let z = (-c).normalize();
        let x = z.cross(DVec3::Y).normalize();
        let y = z.cross(x);
        // Rows of the world-to-camera rotation are the camera's axes.
        let rotation = DQuat::from_mat3(&DMat3::from_cols(x, y, z).transpose());
        Pose {
            rotation,
            translation: -(rotation * c),
        }
    };
    let views = (0..8)
        .map(|k| {
            let a = k as f64 * std::f64::consts::FRAC_PI_2;
            let side = if k < 4 { 0.6 } else { -0.6 };
            View {
                name: format!("{k}.jpg"),
                lens: 0,
                pose: look_at_origin(DVec3::new(0.8 * a.cos(), 0.8 * a.sin(), side)),
                observed: (0..400).collect(),
                depth: None,
                normal: None,
                anchor: None,
            }
        })
        .collect();
    let positions: Vec<Vec3> = grid_cloud()
        .positions
        .iter()
        .step_by(25)
        .map(|&p| Vec3::from(p))
        .collect();
    let n = positions.len();
    let model = gw_io::colmap::Model {
        lenses: vec![Lens::pinhole(
            64,
            48,
            DVec2::splat(50.0),
            DVec2::new(32.0, 24.0),
        )],
        views,
        points: SparsePoints {
            positions,
            colors: vec![[200; 3]; n],
            errors: vec![0.5; n],
            tracks: vec![4; n],
        },
    };
    let files = gw_io::colmap::write_model_txt(&model);
    let sparse = dir.join("sparse").join("0");
    std::fs::create_dir_all(&sparse).unwrap();
    std::fs::write(sparse.join("cameras.txt"), files.cameras).unwrap();
    std::fs::write(sparse.join("images.txt"), files.images).unwrap();
    std::fs::write(sparse.join("points3D.txt"), files.points).unwrap();
}

/// Attaches the capture in `dir` to the active layer as File → Attach
/// Capture does, answering its folder dialog with `dir`.
fn attach_capture(harness: &mut Harness<'_, GausswerkApp>, dir: &std::path::Path) {
    let dir = dir.to_owned();
    harness.state_mut().pick_folder = Box::new(move |_| Some(dir.clone()));
    harness
        .state_mut()
        .run_menu_item("Attach Capture (COLMAP)…");
    harness.step();
    finish_job(harness);
}

#[test]
fn the_lighting_panel_captures_from_the_splats() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let dock = &mut harness.state_mut().dock;
    let path = dock
        .find_tab(&dock::Tab::Panel("Lighting".into()))
        .expect("Lighting tab");
    dock.set_active_tab(path).expect("tab exists");
    harness.step();
    shot(&mut harness, "lighting_panel");
    harness.get_by_label("Capture from splats").click();
    for _ in 0..60 {
        harness.step();
        if harness.state().environment.capture.is_none() {
            break;
        }
    }
    harness.step();
    let env = harness
        .state()
        .shared
        .environment
        .clone()
        .expect("captured");
    assert_eq!(env.name, "Captured from the splats");
    harness.get_by_label("Captured the environment from the splats.");
    // Back to the default sky, from the panel too.
    harness.get_by_label("Default sky").click();
    harness.run_steps(2);
    assert!(harness.state().shared.environment.is_none());
}

/// Layouts saved before lighting became a panel get the panel where their
/// Lighting tab was.
#[test]
fn an_old_lighting_tab_becomes_the_panel_in_place() {
    let mut registry = plugins::registry();
    let panels = panel_infos(&mut registry);
    let mut old = DockState::new(vec![dock::Tab::Viewport]);
    old.main_surface_mut().split_right(
        egui_dock::NodeIndex::root(),
        0.7,
        vec![dock::Tab::History, dock::Tab::Lighting],
    );
    let dock = dock::with_panels(old, &panels, None);
    assert!(dock.find_tab(&dock::Tab::Lighting).is_none());
    let lighting = dock
        .find_tab(&dock::Tab::Panel("Lighting".into()))
        .expect("panel");
    let history = dock.find_tab(&dock::Tab::History).expect("history");
    assert_eq!(lighting.node_path(), history.node_path());
}

/// Panels that are dialogs stay out of the dock: new layouts, the Window
/// menu's tabs, and layouts saved while they were still tabs.
#[test]
fn dialog_panels_stay_out_of_the_dock() {
    let mut registry = plugins::registry();
    let panels = panel_infos(&mut registry);
    let decimate = dock::Tab::Panel("Decimate".into());
    assert!(dock::is_dialog(&panels, "Decimate"));
    assert!(dock::default_layout(&panels).find_tab(&decimate).is_none());
    assert!(!dock::closable_tabs(&panels).contains(&decimate));
    let mut old = DockState::new(vec![dock::Tab::Viewport]);
    old.main_surface_mut().split_right(
        egui_dock::NodeIndex::root(),
        0.7,
        vec![dock::Tab::History, decimate.clone()],
    );
    let dock = dock::with_panels(old, &panels, None);
    assert!(dock.find_tab(&decimate).is_none());
    assert!(dock.find_tab(&dock::Tab::History).is_some());
}

/// Layouts saved while Transform was a tab get Properties in its place.
#[test]
fn an_old_transform_tab_becomes_properties_in_place() {
    let mut registry = plugins::registry();
    let panels = panel_infos(&mut registry);
    let transform = dock::Tab::Panel("Transform".into());
    assert!(dock::is_section(&panels, "Transform"));
    assert!(!dock::closable_tabs(&panels).contains(&transform));
    let new = dock::default_layout(&panels);
    assert!(new.find_tab(&transform).is_none());
    assert!(new.find_tab(&dock::Tab::Properties).is_some());
    let mut old = DockState::new(vec![dock::Tab::Viewport]);
    old.main_surface_mut().split_right(
        egui_dock::NodeIndex::root(),
        0.7,
        vec![dock::Tab::History, transform.clone()],
    );
    let dock = dock::with_panels(old, &panels, None);
    assert!(dock.find_tab(&transform).is_none());
    let properties = dock.find_tab(&dock::Tab::Properties).expect("properties");
    let history = dock.find_tab(&dock::Tab::History).expect("history");
    assert_eq!(properties.node_path(), history.node_path());
}

/// Pixels in the frustums' amber.
fn amber_pixels(harness: &mut Harness<'_, GausswerkApp>) -> usize {
    let image = harness.render().expect("render");
    image
        .pixels()
        .filter(|p| p[0] > 150 && p[1] > 100 && p[0] as i32 - p[2] as i32 > 80)
        .count()
}

#[test]
fn a_capture_attaches_shows_its_cameras_and_undoes() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let dir = std::env::temp_dir().join(format!("gw_app_capture_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_grid_capture(&dir);
    let before = amber_pixels(&mut harness);

    attach_capture(&mut harness, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    let capture = doc(&harness).layers()[0].capture.clone().expect("attached");
    assert_eq!(capture.views.len(), 8);
    assert!(
        capture.alignment.is_some_and(|a| a.is_good()),
        "{:?}",
        capture.alignment
    );
    assert!(
        harness.state().status.starts_with("8 cameras (PINHOLE)"),
        "{}",
        harness.state().status
    );
    harness.step();
    shot(&mut harness, "capture_cameras");
    let with = amber_pixels(&mut harness);
    assert!(with > before + 100, "{before} → {with}");

    // The splats' depth seen from the capture's views (no priors to
    // compare with), from the Capture panel: a view job, then summed up.
    open_panel(&mut harness, "Capture");
    scroll_into_view(&mut harness, |h| h.get_by_label("Compare depth"));
    harness.get_by_label("Compare depth").click();
    harness.run_steps(2);
    finish_job(&mut harness);
    let report = harness.state().status.clone();
    assert!(report.starts_with("Depth from 8 views"), "{report}");
    assert!(!report.contains("priors"), "{report}");
    harness.step();
    // In the panel, the status bar and a toast.
    let shown = harness.query_all_by_label_contains("Depth from 8 views");
    assert_eq!(shown.count(), 3);

    shot(&mut harness, "capture_panel");
    // Hidden from the panel, then the attach is undone.
    harness.get_by_label("Show cameras").click();
    harness.run_steps(2);
    assert!(amber_pixels(&mut harness) <= before + 10);
    harness.get_by_label("Show cameras").click();
    harness.run_steps(2);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert!(doc(&harness).layers()[0].capture.is_none());
    assert!(amber_pixels(&mut harness) <= before + 10);
}

#[test]
fn view_jobs_render_the_capture_then_run_with_the_maps() {
    use gw_plugin_api::{MapSize, ViewDepthRequest, ViewJob, ViewPick};
    // Opaque splats: the grid with splats as wide as their spacing.
    let mut cloud = grid_cloud();
    for s in &mut cloud.scales {
        *s = [0.02f32.ln(); 3];
    }
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let dir = std::env::temp_dir().join(format!("gw_app_view_job_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_grid_capture(&dir);
    attach_capture(&mut harness, &dir);
    let _ = std::fs::remove_dir_all(&dir);

    let seen = Arc::new(std::sync::Mutex::new(None));
    let record = Arc::clone(&seen);
    let job = ViewJob {
        name: "Views".into(),
        handle: JobHandle::default(),
        request: ViewDepthRequest {
            layer: 0,
            size: MapSize::Cell(0.02),
            views: ViewPick::All,
            only_selected: false,
            alone: false,
            // The capture has none: the maps come without.
            priors: true,
            normals: true,
        },
        work: Box::new(move |maps, progress| {
            progress.set(1.0)?;
            assert!(maps.views.iter().all(|v| v.prior.is_empty()));
            assert!(maps.views.iter().all(|v| v.normals.is_empty()));
            assert_eq!((maps.priors_dropped, maps.normals_dropped), (0, 0));
            let solid: Vec<usize> = maps.views.iter().map(|v| v.solid_pixels()).collect();
            *record.lock().unwrap() = Some(solid);
            Ok(JobOutput {
                command: None,
                message: "rendered".into(),
                ..Default::default()
            })
        }),
    };
    {
        // Split borrows: the job reads the document while `jobs` changes.
        let app = harness.state_mut();
        let doc = app.document.as_ref().unwrap();
        let frame = jobs::depth_frame(edit::layer_params(doc, &[]), false, false);
        app.jobs
            .start_views(app.render_state.as_ref(), doc, job, frame);
    }
    finish_job(&mut harness);
    assert_eq!(harness.state().status, "rendered");
    let solid = seen.lock().unwrap().take().expect("the work ran");
    assert_eq!(solid.len(), 8);
    // Every camera looks at the grid from 0.8 away; it fills much of the view.
    assert!(solid.iter().all(|&n| n > 100), "{solid:?}");
}

#[test]
fn level_scene_turns_a_tilted_floor_level_and_undo_restores_it() {
    // The grid, laid flat (square to −Y, the default up) and then tilted 10°.
    let tilt = glam::Quat::from_rotation_x(10f32.to_radians())
        * glam::Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    let mut cloud = grid_cloud();
    for p in &mut cloud.positions {
        *p = (tilt * glam::Vec3::from(*p)).to_array();
    }
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // World heights of the splats along the up axis, and how much they vary.
    let spread = |harness: &Harness<'_, GausswerkApp>| {
        let d = doc(harness);
        let m = d.layer_matrix(0);
        let heights: Vec<f32> = d
            .splats()
            .positions
            .iter()
            .map(|p| m.transform_point3((*p).into()).y)
            .collect();
        let (lo, hi) = heights
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &h| {
                (lo.min(h), hi.max(h))
            });
        hi - lo
    };
    assert!(spread(&harness) > 0.3);

    open_panel(&mut harness, "Transform");
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    harness.get_by_label("Level Scene").scroll_to_me();
    harness.step();
    harness.get_by_label("Floor at height 0").click();
    harness.step();
    harness.get_by_label("Level Scene").click();
    harness.step();
    harness.step();
    assert!(spread(&harness) < 1e-3, "{}", spread(&harness));
    let t = doc(&harness).layers()[0].transform;
    assert!(t.translation.y.abs() < 1e-4, "{}", t.translation);
    harness.get_by_label("Turned by 10.00°");
    // With the patch still selected, the layer's own transform shows too.
    harness.get_by_label_contains("Layer “test”: position");

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).layers()[0].transform, gw_core::Trs::IDENTITY);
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

/// Steps until no pick is out, then once more for the tool to read it.
fn wait_for_picks(harness: &mut Harness<'_, GausswerkApp>) {
    for _ in 0..200 {
        harness.step();
        let app = harness.state();
        if app.picking.pending.is_none()
            && app.picking.queued.is_none()
            && app.picking.request.is_none()
        {
            // The tool reads the answer in its next frame.
            harness.step();
            return;
        }
    }
    panic!("the pick never finished");
}

/// Clicks the Measure tool's Set length, scrolled into view first: the
/// options bar scrolls when it's too narrow for them all.
fn click_set_length(harness: &mut Harness<'_, GausswerkApp>) {
    harness.get_by_label("Set length").scroll_to_me();
    for _ in 0..4 {
        harness.step();
    }
    harness.get_by_label("Set length").click();
}

#[test]
fn measure_and_set_length_scale_the_scene() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    key(&mut harness, Key::U, Modifiers::NONE);
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Measure")
    );
    // Half a unit across the grid, which the user says is 1 m.
    let a = screen_pos(&harness, glam::Vec3::new(-0.25, 0.0, 0.0));
    let b = screen_pos(&harness, glam::Vec3::new(0.25, 0.0, 0.0));
    click_and_pick(&mut harness, a, Modifiers::NONE);
    click_and_pick(&mut harness, b, Modifiers::NONE);
    // The segment's parts along the axes.
    harness.get_by_label_contains("ΔX 0.5");
    // Ctrl+Z takes back the last point, and the document is left alone.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert!(harness.query_by_label_contains("ΔX 0.5").is_none());
    click_and_pick(&mut harness, b, Modifiers::NONE);
    harness.get_by_label_contains("ΔX 0.5");
    click_set_length(&mut harness);
    harness.step();
    harness.step();

    let d = doc(&harness);
    assert_eq!(d.units_per_meter(), Some(1.0));
    let t = d.layers()[0].transform;
    assert!(
        (t.scale - glam::Vec3::splat(2.0)).abs().max_element() < 0.04,
        "{}",
        t.scale
    );
    // About the measurement's middle, the origin.
    assert!(t.translation.length() < 0.02, "{}", t.translation);
    harness.get_by_label_contains("Scaled the scene by");

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).units_per_meter(), None);
    assert_eq!(doc(&harness).layers()[0].transform, gw_core::Trs::IDENTITY);
}

#[test]
fn measure_from_plane_is_square_to_the_surface() {
    // The grid with its right part raised 0.3 towards the camera: a step.
    let mut cloud = grid_cloud();
    for p in &mut cloud.positions {
        if p[0] > 0.2 {
            p[2] = 0.3;
        }
    }
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    key(&mut harness, Key::U, Modifiers::NONE);
    let mode = egui_kittest::kittest::By::new()
        .role(egui::accesskit::Role::ComboBox)
        .value("Distance");
    harness.get(mode).click();
    harness.run_steps(2);
    harness.get_by_label("From plane").click();
    harness.step();
    // The plane from the lower part, then a point up on the step, off to
    // the side: only the height counts.
    let low = screen_pos(&harness, glam::Vec3::new(-0.5, -0.2, 0.0));
    let high = screen_pos(&harness, glam::Vec3::new(0.6, 0.4, 0.3));
    click_and_pick(&mut harness, low, Modifiers::NONE);
    harness.get_by_label_contains("Plane fitted to");
    click_and_pick(&mut harness, high, Modifiers::NONE);
    harness.step();
    harness.get_by_label_contains("Last distance: 0.3000 units (0.0° off parallel)");
    shot(&mut harness, "measure_from_plane");

    // Set length scales the scene so the height is 1 m.
    click_set_length(&mut harness);
    harness.step();
    harness.step();
    let t = doc(&harness).layers()[0].transform;
    assert!((t.scale.x - 1.0 / 0.3).abs() < 0.01, "{}", t.scale);
    // (The bar shows what the tool worked out the frame before.)
    harness.step();
    harness.get_by_label_contains("Last distance: 1.000 m");
}

#[test]
fn walk_scale_is_recorded_in_the_document() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // As if the wheel had scaled the player during a walk that has ended.
    harness.state_mut().walk_settings.units_per_meter = 0.5;
    harness.state_mut().walk.rescaled = true;
    harness.step();
    assert_eq!(doc(&harness).units_per_meter(), Some(0.5));
    assert!(!harness.state().walk.rescaled);

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).units_per_meter(), None);
}

/// How long the Measure tool's hover pick takes on a real project:
/// `GAUSSWERK_TEST_PROJECT=scene.gwproj cargo test --release -p gausswerk -- --ignored real_project_pick_latency --nocapture`.
#[test]
#[ignore = "needs GAUSSWERK_TEST_PROJECT"]
fn real_project_pick_latency() {
    let Ok(path) = std::env::var("GAUSSWERK_TEST_PROJECT") else {
        eprintln!("GAUSSWERK_TEST_PROJECT not set");
        return;
    };
    let data = std::fs::read(&path).unwrap();
    let project = gwproj().read(&data, &gw_io::mesh::no_files).unwrap();
    let Some(mut harness) = harness() else {
        return;
    };
    harness.set_size(egui::vec2(1600.0, 1000.0));
    harness
        .state_mut()
        .open_project("scene".into(), Some(path.into()), project);
    for _ in 0..20 {
        harness.step();
    }
    let t = std::time::Instant::now();
    for _ in 0..10 {
        harness.step();
    }
    eprintln!("frame: {:.1} ms", t.elapsed().as_secs_f64() * 100.0);

    key(&mut harness, Key::U, Modifiers::NONE);
    let rect = harness.state().viewport_rect;
    let idle = |h: &Harness<'_, GausswerkApp>| {
        let app = h.state();
        app.picking.pending.is_none()
            && app.picking.queued.is_none()
            && app.picking.request.is_none()
    };
    let wait = |h: &mut Harness<'_, GausswerkApp>| {
        let t = std::time::Instant::now();
        let mut frames = 0;
        while !idle(h) && frames < 1000 {
            h.step();
            frames += 1;
        }
        (frames, t.elapsed().as_secs_f64() * 1000.0)
    };
    // One still hover at a time.
    for (fx, fy) in [(0.3, 0.6), (0.5, 0.7), (0.7, 0.5)] {
        let pos = rect.lerp_inside(egui::vec2(fx, fy));
        harness.event(Event::PointerMoved(pos));
        harness.step();
        let (frames, ms) = wait(&mut harness);
        eprintln!("hover at ({fx}, {fy}): {frames} frames, {ms:.0} ms");
    }
    // A sweep, one move per frame, then stop: how long until the last
    // position is picked.
    for k in 0..30 {
        let pos = rect.lerp_inside(egui::vec2(0.2 + 0.02 * k as f32, 0.6));
        harness.event(Event::PointerMoved(pos));
        harness.step();
    }
    let (frames, ms) = wait(&mut harness);
    eprintln!("after a sweep: {frames} frames, {ms:.0} ms");
}

/// A real project's contact shadows, from its saved camera, into
/// `GAUSSWERK_TEST_SHOTS`: with them (`contact_on`), without
/// (`contact_off`), and how much they darken each viewport pixel
/// (`contact_dark`, black = untouched, white = 50 % darker or more):
/// `GAUSSWERK_TEST_PROJECT=scene.gwproj GAUSSWERK_TEST_SHOTS=dir cargo test
/// --release -p gausswerk -- --ignored real_project_contact_shadows --nocapture`.
#[test]
#[ignore = "needs GAUSSWERK_TEST_PROJECT"]
fn real_project_contact_shadows() {
    let Ok(path) = std::env::var("GAUSSWERK_TEST_PROJECT") else {
        eprintln!("GAUSSWERK_TEST_PROJECT not set");
        return;
    };
    let data = std::fs::read(&path).unwrap();
    let project = gwproj().read(&data, &gw_io::mesh::no_files).unwrap();
    drop(data);
    let Some(mut harness) = harness() else {
        return;
    };
    harness.set_size(egui::vec2(1600.0, 1000.0));
    harness
        .state_mut()
        .open_project("scene".into(), Some(path.into()), project);
    let lighting = &harness.state().shared.lighting;
    eprintln!(
        "contact shadows {}, strength {}, reach {}",
        lighting.contact_shadows, lighting.contact_strength, lighting.contact_reach
    );
    harness.state_mut().shared.lighting.contact_shadows = true;
    // A run is 64 directions, 4 a frame.
    for _ in 0..40 {
        harness.step();
    }
    let on = harness.render().expect("render");
    shot(&mut harness, "contact_on");
    harness.state_mut().shared.lighting.contact_shadows = false;
    for _ in 0..3 {
        harness.step();
    }
    let off = harness.render().expect("render");
    shot(&mut harness, "contact_off");

    let rect = harness.state().viewport_rect;
    let ppp = harness.ctx.pixels_per_point();
    let (x0, y0) = ((rect.left() * ppp) as u32, (rect.top() * ppp) as u32);
    let (w, h) = ((rect.width() * ppp) as u32, (rect.height() * ppp) as u32);
    let luma = |p: &image::Rgba<u8>| {
        0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2])
    };
    let dark = image::GrayImage::from_fn(w, h, |x, y| {
        let (a, b) = (on.get_pixel(x0 + x, y0 + y), off.get_pixel(x0 + x, y0 + y));
        let d = 1.0 - luma(a) / luma(b).max(1.0);
        image::Luma([(d.clamp(0.0, 0.5) * 2.0 * 255.0) as u8])
    });
    if let Ok(dir) = std::env::var("GAUSSWERK_TEST_SHOTS") {
        dark.save(std::path::Path::new(&dir).join("contact_dark.png"))
            .unwrap();
    }
}

#[test]
fn measure_hover_keeps_up_with_a_moving_cursor() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    key(&mut harness, Key::U, Modifiers::NONE);
    // One move per frame: the tool asks again only once the last pick has
    // answered, so picks keep finishing during the sweep and none waits
    // (a waiting one would be replaced, and its answer lost).
    let mut started = 0;
    let mut last = None;
    for k in 0..30 {
        let world = glam::Vec3::new(-0.6 + 0.04 * k as f32, 0.1, 0.0);
        harness.event(Event::PointerMoved(screen_pos(&harness, world)));
        harness.step();
        let app = harness.state();
        assert!(
            app.picking.queued.is_none(),
            "frame {k}: a hover pick waits"
        );
        let ndc = app.picking.pending.as_ref().map(|p| p.ndc);
        started += usize::from(ndc.is_some() && ndc != last);
        last = ndc;
    }
    assert!(started >= 5, "{started} picks during the sweep");
}

#[test]
fn level_tool_levels_the_plane_through_clicked_points() {
    // The grid, laid flat (square to −Y, the default up), then tilted 10°.
    let tilt = glam::Quat::from_rotation_x(10f32.to_radians())
        * glam::Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    let mut cloud = grid_cloud();
    for p in &mut cloud.positions {
        *p = (tilt * glam::Vec3::from(*p)).to_array();
    }
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // The strip scrolls when the window is too short for all the tools.
    // (The scroll is animated over a few frames.)
    harness.get_by_label("Level").scroll_to_me();
    for _ in 0..4 {
        harness.step();
    }
    harness.get_by_label("Level").click();
    harness.step();
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Level")
    );
    for (x, z) in [(-0.5, -0.5), (0.5, -0.4), (0.0, 0.5)] {
        let at = screen_pos(&harness, tilt * glam::Vec3::new(x, z, 0.0));
        click_and_pick(&mut harness, at, Modifiers::NONE);
    }
    key(&mut harness, Key::Enter, Modifiers::NONE);
    harness.step();
    // Every splat is now at one height along up (−Y).
    let d = doc(&harness);
    let m = d.layer_matrix(0);
    let heights: Vec<f32> = d
        .splats()
        .positions
        .iter()
        .map(|p| m.transform_point3((*p).into()).y)
        .collect();
    let spread = heights.iter().copied().fold(f32::NEG_INFINITY, f32::max)
        - heights.iter().copied().fold(f32::INFINITY, f32::min);
    assert!(spread < 0.02, "{spread}");
    harness.get_by_label_contains("Turned by 10.");

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).layers()[0].transform, gw_core::Trs::IDENTITY);
}

#[test]
fn level_tool_wall_mode_squares_a_wall_to_an_axis() {
    // The grid stands upright (square to Z; up is −Y), turned 20° about up.
    let turn = glam::Quat::from_rotation_y(20f32.to_radians());
    let mut cloud = grid_cloud();
    for p in &mut cloud.positions {
        *p = (turn * glam::Vec3::from(*p)).to_array();
    }
    let heights_before: Vec<f32> = cloud.positions.iter().map(|p| p[1]).collect();
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.get_by_label("Level").scroll_to_me();
    for _ in 0..4 {
        harness.step();
    }
    harness.get_by_label("Level").click();
    harness.step();
    // The options bar shows the new tool's options from the next frame.
    harness.run_steps(2);
    let mode = egui_kittest::kittest::By::new()
        .role(egui::accesskit::Role::ComboBox)
        .value("Floor");
    harness.get(mode).click();
    harness.run_steps(2);
    harness.get_by_label("Wall").click();
    harness.step();
    for (x, y) in [(-0.5, -0.5), (0.5, -0.4), (0.0, 0.5)] {
        let at = screen_pos(&harness, turn * glam::Vec3::new(x, y, 0.0));
        click_and_pick(&mut harness, at, Modifiers::NONE);
    }
    key(&mut harness, Key::Enter, Modifiers::NONE);
    harness.step();
    // Every splat is now at one depth along Z, the nearest axis, and at the
    // height it had: the scene turned about up only.
    let d = doc(&harness);
    let m = d.layer_matrix(0);
    let moved: Vec<glam::Vec3> = d
        .splats()
        .positions
        .iter()
        .map(|p| m.transform_point3((*p).into()))
        .collect();
    let depths = moved.iter().map(|p| p.z);
    let spread =
        depths.clone().fold(f32::NEG_INFINITY, f32::max) - depths.fold(f32::INFINITY, f32::min);
    assert!(spread < 0.02, "{spread}");
    for (p, h) in moved.iter().zip(&heights_before) {
        assert!((p.y - h).abs() < 1e-3, "{} vs {h}", p.y);
    }
    harness.get_by_label_contains("Turned by 20.");

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).layers()[0].transform, gw_core::Trs::IDENTITY);
}

#[test]
fn align_tool_fits_a_layer_to_point_pairs() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // A copy of the grid, turned, shrunk and moved towards the camera, so
    // it covers the middle of the original (the reference).
    let misplaced = gw_core::Trs {
        translation: glam::Vec3::new(0.1, 0.05, 0.3),
        rotation: glam::Quat::from_rotation_z(20f32.to_radians()),
        scale: glam::Vec3::splat(0.8),
    };
    let app = harness.state_mut();
    app.execute(Box::new(gw_core::AddLayer::new(
        "Add",
        grid_cloud(),
        gw_core::Layer::new("copy"),
        false,
    )));
    let d = doc(&harness);
    assert_eq!(d.active_layer(), 1);
    let mut moved = d.layers()[1].clone();
    moved.transform = misplaced;
    let command = gw_core::SetLayer {
        name: "Move".into(),
        index: 1,
        old: d.layers()[1].clone(),
        new: moved,
    };
    harness.state_mut().execute(Box::new(command));
    harness.step();

    harness.get_by_label("Align").scroll_to_me();
    for _ in 0..4 {
        harness.step();
    }
    harness.get_by_label("Align").click();
    harness.step();
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Align")
    );
    // The copy hides the reference under it: show one side at a time.
    // (The options bar shows the tool from the next frame.)
    harness.step();
    harness.get_by_label("Isolate").click();
    harness.step();
    let world = |p: glam::Vec3| misplaced.matrix().transform_point3(p);
    let local = [(-0.5, -0.5), (0.5, -0.4), (0.0, 0.5), (0.4, 0.4)]
        .map(|(x, y)| glam::Vec3::new(x, y, 0.0));
    // The last reference point misses at first, and is dragged into place.
    let off = glam::Vec3::new(0.15, -0.1, 0.0);
    for (i, p) in local.into_iter().enumerate() {
        let on_subject = screen_pos(&harness, world(p));
        click_and_pick(&mut harness, on_subject, Modifiers::NONE);
        let miss = if i == local.len() - 1 {
            off
        } else {
            glam::Vec3::ZERO
        };
        let on_reference = screen_pos(&harness, p + miss);
        click_and_pick(&mut harness, on_reference, Modifiers::NONE);
    }
    let (from, to) = (
        screen_pos(&harness, local[3] + off),
        screen_pos(&harness, local[3]),
    );
    press_and_move(&mut harness, from, to);
    wait_for_picks(&mut harness);
    release(&mut harness, to);
    wait_for_picks(&mut harness);
    // A pair that doesn't match, taken out again with Ctrl+click.
    let wrong = screen_pos(&harness, glam::Vec3::new(-0.8, 0.8, 0.0));
    let on_subject = screen_pos(&harness, world(glam::Vec3::new(0.2, -0.1, 0.0)));
    click_and_pick(&mut harness, on_subject, Modifiers::NONE);
    click_and_pick(&mut harness, wrong, Modifiers::NONE);
    set_modifiers(&mut harness, Modifiers::COMMAND);
    click_and_pick(&mut harness, wrong, Modifiers::COMMAND);
    set_modifiers(&mut harness, Modifiers::NONE);
    shot(&mut harness, "align_pairs");
    harness.get_by_label("Preview").click();
    harness.step();
    harness.step();
    shot(&mut harness, "align_preview");
    harness.get_by_label("Preview").click();
    harness.step();

    key(&mut harness, Key::Enter, Modifiers::NONE);
    harness.step();
    // The copy is back on the original.
    let t = doc(&harness).layers()[1].transform;
    assert!(t.translation.length() < 0.02, "{}", t.translation);
    assert!(
        t.rotation.angle_between(glam::Quat::IDENTITY) < 1f32.to_radians(),
        "{}",
        t.rotation
    );
    assert!(
        (t.scale - glam::Vec3::ONE).abs().max_element() < 0.02,
        "{}",
        t.scale
    );
    assert_eq!(doc(&harness).layers()[0].transform, gw_core::Trs::IDENTITY);
    harness.get_by_label_contains("Turned by 20.");

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).layers()[1].transform, misplaced);
}

#[test]
fn crop_hides_cut_splats_everywhere_and_apply_deletes_them() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let all_lit = lit_pixels(&mut harness);
    key(&mut harness, Key::C, Modifiers::NONE);
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Crop")
    );
    harness.get_by_label("Add box").click();
    harness.step();
    harness.step();
    let crop = doc(&harness).layers()[0].crop.clone().expect("a crop");
    // Around the whole grid: nothing cut yet.
    assert_eq!(gw_core::layer::flatten(doc(&harness)).len(), 10_000);

    // Drag the +X face to the middle: the half with x > 0 is cut.
    let face = crop.volumes[0]
        .volume
        .matrix()
        .transform_point3(glam::Vec3::X);
    let middle = glam::Vec3::new(0.0, face.y, face.z);
    let (from, to) = (screen_pos(&harness, face), screen_pos(&harness, middle));
    drag(&mut harness, from, to);
    harness.step();
    let crop = doc(&harness).layers()[0]
        .crop
        .clone()
        .expect("still a crop");
    assert!(crop.keeps(glam::Vec3::new(-0.5, 0.0, 0.0)));
    assert!(!crop.keeps(glam::Vec3::new(0.5, 0.0, 0.0)));
    let kept = gw_core::layer::flatten(doc(&harness)).len();
    assert!((4500..=5500).contains(&kept), "export keeps {kept}");

    // Drawn: about half the pixels.
    let lit = lit_pixels(&mut harness);
    assert!(
        lit * 10 > all_lit * 4 && lit * 10 < all_lit * 6,
        "{lit} of {all_lit} lit"
    );
    // Select all (CPU) and a box over the whole view (GPU) both skip the cut.
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    assert_eq!(selected(&harness), kept);
    key(&mut harness, Key::Escape, Modifiers::NONE);
    pick_tool(&mut harness, "Box Select");
    let view = harness.state().viewport_rect;
    drag(
        &mut harness,
        view.left_top() + egui::vec2(5.0, 5.0),
        view.right_bottom() - egui::vec2(5.0, 5.0),
    );
    settle(&mut harness);
    let boxed = selected(&harness);
    assert!(boxed.abs_diff(kept) < 100, "box selected {boxed} of {kept}");
    // Picking (focus) finds nothing on the cut half.
    let cut = screen_pos(&harness, glam::Vec3::new(0.5, 0.2, 0.0));
    click_with(&mut harness, PointerButton::Primary, cut, Modifiers::ALT);
    assert!(
        harness.state().status.contains("Nothing solid"),
        "{}",
        harness.state().status
    );

    // Apply: the cut splats are deleted, the crop is gone; undo restores both.
    key(&mut harness, Key::C, Modifiers::NONE);
    harness.get_by_label("Apply crop").click();
    harness.step();
    harness.step();
    let d = doc(&harness);
    assert!(d.layers()[0].crop.is_none());
    assert_eq!(d.live_count(), kept);
    harness.get_by_label_contains("Deleted");
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    let d = doc(&harness);
    assert!(d.layers()[0].crop.is_some());
    assert_eq!(d.live_count(), 10_000);
    // Enter applies too.
    key(&mut harness, Key::Enter, Modifiers::NONE);
    harness.step();
    assert!(doc(&harness).layers()[0].crop.is_none());
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert!(doc(&harness).layers()[0].crop.is_some());

    // A second volume, with nothing selected: a sphere half the size of the
    // box, in its middle, cutting. The kept half loses about π/16 of itself.
    key(&mut harness, Key::A, Modifiers::COMMAND | Modifiers::SHIFT);
    harness.step();
    harness.get_by_label("Add sphere").click();
    harness.step();
    harness.step();
    let crop = doc(&harness).layers()[0].crop.clone().expect("a crop");
    assert_eq!(crop.volumes.len(), 2);
    assert!(crop.volumes[1].cut && crop.volumes[1].shape == gw_core::crop::CropShape::Sphere);
    let holed = gw_core::layer::flatten(doc(&harness)).len();
    let expected = kept as f32 * (1.0 - std::f32::consts::PI / 16.0);
    assert!(
        (holed as f32 - expected).abs() < 200.0,
        "export keeps {holed}, about {expected} expected"
    );
    // The GPU agrees: drawn pixels and a box selection over the view.
    let lit_holed = lit_pixels(&mut harness);
    let ratio = lit_holed as f32 / lit as f32;
    assert!((0.7..0.9).contains(&ratio), "{lit_holed} of {lit} lit");
    pick_tool(&mut harness, "Box Select");
    drag(
        &mut harness,
        view.left_top() + egui::vec2(5.0, 5.0),
        view.right_bottom() - egui::vec2(5.0, 5.0),
    );
    settle(&mut harness);
    let boxed = selected(&harness);
    assert!(
        boxed.abs_diff(holed) < 100,
        "box selected {boxed} of {holed}"
    );
}

/// Viewport pixels whose color is close to `color` (sRGB).
fn pixels_near(harness: &mut Harness<'_, GausswerkApp>, color: [f32; 3]) -> usize {
    let image = harness.render().expect("render");
    let view = harness.state().viewport_rect * harness.ctx.pixels_per_point();
    let target = color.map(|c| c * 255.0);
    image
        .enumerate_pixels()
        .filter(|&(x, y, p)| {
            view.contains(pos2(x as f32 + 0.5, y as f32 + 0.5))
                && (0..3).all(|i| (f32::from(p.0[i]) - target[i]).abs() < 40.0)
        })
        .count()
}

#[test]
fn grid_and_origin_axes_toggle() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    use gw_render::grid::AXIS_COLORS;
    let [red, _, blue] = AXIS_COLORS;
    // Looking down at the ground from the front, the grid fills the lower half.
    let camera = &mut harness.state_mut().camera;
    camera.pitch = 0.5;
    camera.yaw = 0.3;
    harness.step();
    let plain = (lit_pixels(&mut harness), pixels_near(&mut harness, red));

    harness.state_mut().shared.view_settings.grid = true;
    harness.step();
    shot(&mut harness, "grid");
    let lit = lit_pixels(&mut harness);
    assert!(
        lit > plain.0 + 2000,
        "grid lit {lit} pixels, {} without",
        plain.0
    );
    // The X axis runs along the ground in red.
    let reds = pixels_near(&mut harness, red);
    assert!(
        reds > plain.1 + 50,
        "{reds} red pixels, {} without",
        plain.1
    );

    // The origin axes add Z in blue (the grid shows X and Z, so turn it off).
    harness.state_mut().shared.view_settings.grid = false;
    harness.step();
    let before = pixels_near(&mut harness, blue);
    harness.state_mut().shared.view_settings.origin_axes = true;
    harness.step();
    shot(&mut harness, "origin_axes");
    let blues = pixels_near(&mut harness, blue);
    assert!(blues > before + 40, "{blues} blue pixels, {before} without");
}

#[test]
fn view_cube_click_picks_a_side_and_drag_orbits() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.state_mut().shared.view_settings.view_cube = true;
    let camera = &mut harness.state_mut().camera;
    camera.yaw = 0.3;
    camera.pitch = 0.3;
    harness.step();
    shot(&mut harness, "view_cube");
    let area = orientation::view_cube_area(harness.state().viewport_rect);
    // Seen mostly from the front, the cube's middle is on its Front face.
    let middle = area.center();
    harness.event(Event::PointerMoved(middle));
    harness.step();
    for pressed in [true, false] {
        harness.event(Event::PointerButton {
            pos: middle,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        harness.step();
    }
    let camera = &harness.state().camera;
    assert!(camera.yaw.abs() < 1e-5 && camera.pitch.abs() < 1e-5);

    // Dragging the cube orbits without moving the target (as the viewport
    // would with no tool), and selects nothing.
    let target = camera.target;
    drag(&mut harness, middle, middle + egui::vec2(30.0, 0.0));
    let camera = &harness.state().camera;
    assert!(camera.yaw.abs() > 0.05, "yaw {}", camera.yaw);
    assert_eq!(camera.target, target);
    assert_eq!(selected(&harness), 0);
}

#[test]
fn view_cube_faces_seen_edge_on_stay_inside_it() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // Square to the front but looking down, or level and turned: a side or
    // the top face is a slanted sliver, with corners of nearly 180° that
    // egui's outline (a miter join with no limit) would stretch into lines.
    let views = [0.002, 0.005, 0.01, 0.02, 0.04]
        .into_iter()
        .flat_map(|turn| [(turn, 0.45), (0.6, turn)]);
    for theme in [crate::theme::Theme::Light, crate::theme::Theme::Graphite] {
        theme.apply(&harness.ctx);
        harness.state_mut().theme = theme;
        for (yaw, pitch) in views.clone() {
            let camera = &mut harness.state_mut().camera;
            camera.yaw = yaw;
            camera.pitch = pitch;
            harness.state_mut().shared.view_settings.view_cube = false;
            harness.step();
            let without = harness.render().expect("render");
            harness.state_mut().shared.view_settings.view_cube = true;
            harness.step();
            shot(
                &mut harness,
                &format!("view_cube_edge_on_{}_{yaw}_{pitch}", theme.label()),
            );
            let with = harness.render().expect("render");
            let ppp = harness.ctx.pixels_per_point();
            let view = harness.state().viewport_rect * ppp;
            let cube = orientation::view_cube_area(harness.state().viewport_rect).expand(2.0) * ppp;
            // In the viewport, but not on the cube (the options bar's
            // toggle lights up too).
            let changed = with
                .enumerate_pixels()
                .filter(|&(x, y, p)| {
                    let at = pos2(x as f32 + 0.5, y as f32 + 0.5);
                    view.contains(at) && !cube.contains(at) && *p != *without.get_pixel(x, y)
                })
                .count();
            assert_eq!(
                changed,
                0,
                "{} theme, yaw {yaw}, pitch {pitch}: the cube changed {changed} pixels outside its area",
                theme.label()
            );
        }
    }
}

#[test]
fn view_toggles_sit_in_the_options_bar_for_every_tool() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // Shown while navigating and with a tool that has many options.
    for tool_key in [None, Some(Key::Q)] {
        if let Some(k) = tool_key {
            key(&mut harness, k, Modifiers::NONE);
        }
        let before = harness.state().shared.view_settings.clone();
        let projection = harness.state().camera.projection;
        for label in [
            "Grid",
            "Origin axes",
            "View cube",
            "Mip-Splatting filter (M)",
            "Splat rings (O)",
            "Orthographic (5)",
        ] {
            harness.get_by_label(label).click();
            harness.step();
        }
        let after = &harness.state().shared.view_settings;
        assert_ne!(after.grid, before.grid);
        assert_ne!(after.origin_axes, before.origin_axes);
        assert_ne!(after.view_cube, before.view_cube);
        assert_ne!(after.mip_filter, before.mip_filter);
        assert_ne!(after.rings, before.rings);
        assert_ne!(harness.state().camera.projection, projection);
        let rings = after.rings;
        key(&mut harness, Key::O, Modifiers::NONE);
        assert_ne!(harness.state().shared.view_settings.rings, rings);
    }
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

#[test]
fn clicking_selects_the_splat_seen_then_the_ones_behind() {
    // Three splats on the view axis (the camera looks at the XY plane): a
    // faint one nearest the camera, then two opaque ones.
    let mut cloud = SplatCloud::with_capacity(3, 0);
    for z in [-0.5f32, 0.0, 0.5] {
        cloud.positions.push([0.0, 0.0, z]);
        cloud.scales.push([0.05f32.ln(); 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(6.0);
        cloud.sh_dc.push([0.0; 3]);
    }
    let Some(mut harness) = harness_with(cloud.clone()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // Nearest first.
    let eye_z = harness.state().camera.eye().z;
    let order: Vec<usize> = if eye_z > 0.0 {
        vec![2, 1, 0]
    } else {
        vec![0, 1, 2]
    };
    cloud.opacities[order[0]] = (0.05f32 / 0.95).ln();
    harness.state_mut().set_cloud("test".into(), cloud);
    let camera = &mut harness.state_mut().camera;
    camera.pitch = 0.0;
    camera.yaw = std::f32::consts::PI;
    harness.step();
    assert_eq!(harness.state().camera.eye().z.signum(), eye_z.signum());

    // On Box Select, where the app starts.
    let at = screen_pos(&harness, glam::Vec3::ZERO);
    let only = |harness: &Harness<'_, GausswerkApp>, i: usize| {
        selected(harness) == 1 && doc(harness).is_selected(i)
    };
    // The first opaque splat is what's seen; clicking again goes back.
    click_at(&mut harness, at);
    assert!(only(&harness, order[1]), "{} selected", selected(&harness));
    click_at(&mut harness, at);
    assert!(only(&harness, order[0]));
    click_at(&mut harness, at);
    assert!(only(&harness, order[2]));
    // Somewhere else: nothing there, so Set clears the selection.
    let corner = at + egui::vec2(200.0, 100.0);
    click_at(&mut harness, corner);
    assert_eq!(selected(&harness), 0);
    // With rings, the nearest ring around the click comes first.
    key(&mut harness, Key::O, Modifiers::NONE);
    click_at(&mut harness, at);
    assert!(only(&harness, order[0]));
    // A drag is a box again: all three.
    drag(
        &mut harness,
        at - egui::vec2(20.0, 20.0),
        at + egui::vec2(20.0, 20.0),
    );
    assert_eq!(selected(&harness), 3);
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

/// Steps `frames` frames, each once the sandboxed plugins have answered
/// what the frames before asked: their calls run on threads of their own,
/// and an answer is used in the frame after it comes.
#[cfg(feature = "wasm-plugins")]
fn step_answered(harness: &mut Harness<'_, GausswerkApp>, frames: usize) {
    for _ in 0..frames {
        gw_plugin_wasm::wait_for_calls();
        harness.step();
    }
}

/// A sandboxed plugin's panel in the real app: drawn in the dock (with an
/// image of its own), its preview (colors and a box in the scene)
/// rendered, its selection undone.
#[cfg(feature = "wasm-plugins")]
#[test]
fn a_sandboxed_plugins_panel_previews_and_selects_in_the_app() {
    let Some(component) = wasm_example() else {
        return;
    };
    // The left half of the grid faint (2% opaque).
    let mut cloud = grid_cloud();
    for (p, o) in cloud.positions.iter().zip(&mut cloud.opacities) {
        if p[0] < 0.0 {
            *o = -4.0;
        }
    }
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let host = gw_plugin_wasm::PluginHost::new(Default::default()).expect("the host starts");
    let app = harness.state_mut();
    app.registry
        .register(host.load(component).expect("it loads"));
    let panels = panel_infos(&mut app.registry);
    dock::show_tab(
        &mut app.dock,
        dock::Tab::Panel("Opacity Filter".into()),
        &panels,
    );
    step_answered(&mut harness, 2);
    harness.get_by_label("5,000 of 10,000 splats below");
    // An image the plugin made, uploaded through the app's renderer.
    harness.get_by_label("Where the splats below are");

    // The preview's red: the faint splats hardly show, but the box around
    // them does.
    let red = [1.0, 0.15, 0.1];
    let before = pixels_near(&mut harness, red);
    harness.get_by_label("Show").click();
    step_answered(&mut harness, 3);
    assert!(harness.state().shared.splat_colors.is_some());
    let after = pixels_near(&mut harness, red);
    assert!(after > before + 200, "{before} → {after} red pixels");
    shot(&mut harness, "sandboxed_panel_preview");

    harness.get_by_label("Select").click();
    step_answered(&mut harness, 2);
    assert_eq!(doc(&harness).selected_count(), 5_000);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).selected_count(), 0);

    harness.get_by_label("Show").click();
    step_answered(&mut harness, 3);
    assert!(harness.state().shared.splat_colors.is_none());
    assert!(pixels_near(&mut harness, red) <= before + 20);
}

/// A plugin dropped on the window is installed: copied into the plugins
/// folder and asked about, and once allowed, registered at once.
#[cfg(feature = "wasm-plugins")]
#[test]
fn a_plugin_dropped_on_the_window_is_installed_and_asked_about() {
    let Some(component) = wasm_example() else {
        return;
    };
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/sandboxed-tests/dropped-in-app");
    let _ = std::fs::remove_dir_all(&dir);
    let host = gw_plugin_wasm::PluginHost::new(Default::default()).expect("the host starts");
    let app = harness.state_mut();
    app.sandboxed = super::sandboxed::SandboxedPlugins::load(
        host,
        dir.clone(),
        &mut app.registry,
        &mut app.plugin_approvals,
    );
    let name = "WebAssembly Example";
    let registered = |app: &GausswerkApp| app.registry.plugins().any(|p| p.name == name);
    assert!(!registered(harness.state()));

    let dropped = super::sandboxed::DroppedPath::handle(component);
    harness.input_mut().dropped_files.push(dropped);
    harness.run_steps(2);
    assert!(dir.join("gw_wasm_example.wasm").is_file(), "copied");
    // Not taken for a file to open as well.
    assert_eq!(
        harness.state().status,
        format!("Installed the plugin {name}: it loads once you allow it.")
    );
    harness.get_by_label("Plugins asking for rights");
    assert!(!registered(harness.state()), "not before it's allowed");
    harness.get_by_label("Allow").click();
    step_answered(&mut harness, 2);
    assert!(registered(harness.state()));
    assert!(
        harness
            .query_by_label("Plugins asking for rights")
            .is_none()
    );
}

/// The example sandboxed plugin, registered in the app, with the loader
/// told about its formats (the app does that once at start-up, after
/// loading plugins).
#[cfg(feature = "wasm-plugins")]
fn register_wasm_example(app: &mut GausswerkApp, component: &std::path::Path) {
    let host = gw_plugin_wasm::PluginHost::new(Default::default()).expect("the host starts");
    app.registry
        .register(host.load(component).expect("it loads"));
    app.loader = crate::loader::Loader::new(crate::loader::Formats::of(&app.registry));
}

/// A sandboxed plugin's file format opens a file in the real app: read on
/// the loader's worker thread, in an instance of its own.
#[cfg(feature = "wasm-plugins")]
#[test]
fn a_sandboxed_plugins_format_opens_a_file_in_the_app() {
    let Some(component) = wasm_example() else {
        return;
    };
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    register_wasm_example(harness.state_mut(), component);
    let path = std::env::temp_dir().join(format!("gausswerk_test_{}.xyz", std::process::id()));
    let square = "# a red square\n0 0 0 255 0 0\n1 0 0 255 0 0\n0 1 0 255 0 0\n1 1 0 255 0 0\n";
    std::fs::write(&path, square).unwrap();
    let ctx = harness.ctx.clone();
    harness
        .state_mut()
        .loader
        .load_path(&ctx, path.clone(), LoadMode::Open);
    finish_files(&mut harness);
    std::fs::remove_file(&path).ok();

    let doc = doc(&harness);
    assert_eq!(doc.splats().len(), 4);
    assert_eq!(doc.splats().positions[3], [1.0, 1.0, 0.0]);
    let red = 0.5 + 0.282_094_8 * doc.splats().sh_dc[0][0];
    assert!((red - 1.0).abs() < 1e-5, "{red}");
}

/// A sandboxed plugin's mesh format imports a mesh list in the real app:
/// the STL files it names fetched from the list's folder (the loader hands
/// the format the file's path), but not from the folder above.
#[cfg(feature = "wasm-plugins")]
#[test]
fn a_sandboxed_plugins_mesh_format_imports_a_mesh_with_its_files() {
    let Some(component) = wasm_example() else {
        return;
    };
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    register_wasm_example(harness.state_mut(), component);
    let root = std::env::temp_dir().join(format!("gausswerk_test_mesh_{}", std::process::id()));
    let dir = root.join("model");
    std::fs::create_dir_all(dir.join("parts")).unwrap();
    let triangle = "solid tri\nfacet normal 0 0 1\nouter loop\n\
        vertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid\n";
    std::fs::write(dir.join("parts/tri.stl"), triangle).unwrap();
    std::fs::write(root.join("outside.stl"), triangle).unwrap();
    let list = dir.join("scene.gwlist");
    std::fs::write(
        &list,
        "gwlist\ncolor 0 255 0\nstl parts/tri.stl\nstl parts/tri.stl 2 0 0\n",
    )
    .unwrap();
    let escape = dir.join("escape.gwlist");
    std::fs::write(&escape, "gwlist\nstl ../outside.stl\n").unwrap();
    let ctx = harness.ctx.clone();
    harness
        .state_mut()
        .loader
        .load_path(&ctx, list, LoadMode::Open);
    finish_files(&mut harness);

    let d = doc(&harness);
    let scene = d.layers()[0].mesh_scene().expect("a mesh layer");
    assert_eq!(scene.nodes.len(), 2);
    assert_eq!(scene.stats().triangles, 2);
    let mesh = scene.nodes[0].mesh.as_ref().unwrap();
    assert_eq!(mesh.primitives[0].material.base_color, [0.0, 1.0, 0.0, 1.0]);

    harness
        .state_mut()
        .loader
        .load_path(&ctx, escape, LoadMode::Open);
    finish_files(&mut harness);
    std::fs::remove_dir_all(&root).ok();
    let status = &harness.state().status;
    assert!(
        status.contains("`..` leads out of the file's folder"),
        "{status}"
    );
    assert_eq!(
        doc(&harness).layers()[0].mesh_scene().unwrap().nodes.len(),
        2
    );
}

/// A sandboxed plugin's panel starts a job that the app runs in the
/// background, whose selection is one undoable edit.
#[cfg(feature = "wasm-plugins")]
#[test]
fn a_sandboxed_plugins_job_runs_in_the_background_in_the_app() {
    let Some(component) = wasm_example() else {
        return;
    };
    // The grid's splats are 0.02 apart, within the panel's 0.05, but for
    // the one moved away.
    let mut cloud = grid_cloud();
    cloud.positions[0] = [0.0, 0.0, 5.0];
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let app = harness.state_mut();
    register_wasm_example(app, component);
    let panels = panel_infos(&mut app.registry);
    dock::show_tab(
        &mut app.dock,
        dock::Tab::Panel("Isolated Splats".into()),
        &panels,
    );
    step_answered(&mut harness, 2);
    harness.get_by_label("Select Isolated").click();
    // The click's frame, which sends the call at its end, and the next,
    // which starts the job its answer asks for.
    step_answered(&mut harness, 2);
    assert!(
        harness.state().jobs.running().is_some(),
        "running in the background"
    );
    finish_job(&mut harness);
    harness.step();

    assert_eq!(harness.state().status, "1 isolated splats");
    assert_eq!(doc(&harness).selected_count(), 1);
    assert!(doc(&harness).states()[0].is_selected());
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).selected_count(), 0);
}

/// A sandboxed plugin's job deletes splats in the real app, once it's done,
/// as one undo step.
#[cfg(feature = "wasm-plugins")]
#[test]
fn a_sandboxed_plugins_job_deletes_splats_through_undo_in_the_app() {
    let Some(component) = wasm_example() else {
        return;
    };
    let mut cloud = grid_cloud();
    cloud.positions[0] = [0.0, 0.0, 5.0];
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let app = harness.state_mut();
    register_wasm_example(app, component);
    let panels = panel_infos(&mut app.registry);
    dock::show_tab(
        &mut app.dock,
        dock::Tab::Panel("Isolated Splats".into()),
        &panels,
    );
    harness.run_steps(2);
    harness.get_by_label("Delete Isolated").click();
    harness.step();
    finish_job(&mut harness);
    harness.step();

    assert_eq!(harness.state().status, "1 isolated splats deleted");
    assert!(doc(&harness).states()[0].is_deleted());
    assert_eq!(doc(&harness).state_counts().deleted, 1);
    assert_eq!(
        harness.state().history.undo_name(),
        Some("Delete Isolated Splats")
    );
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).state_counts().deleted, 0);
}

/// A sandboxed plugin's job that asked for the higher SH coefficients
/// reads them and sets them back halved, as one undo step.
#[cfg(feature = "wasm-plugins")]
#[test]
fn a_sandboxed_plugins_job_softens_view_dependent_color_in_the_app() {
    let Some(component) = wasm_example() else {
        return;
    };
    let mut cloud = grid_cloud();
    cloud.set_sh_rest_count(9);
    for (k, v) in cloud.sh_rest.iter_mut().enumerate() {
        *v = (k % 9) as f32 * 0.1;
    }
    let before = cloud.sh_rest.clone();
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    register_wasm_example(harness.state_mut(), component);
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    // The menu, drawn before the toggle of the same name.
    harness.get_all_by_label("Splats").next().unwrap().click();
    harness.run_steps(2);
    harness.get_by_label("Soften View-Dependent Color").click();
    harness.step();
    finish_job(&mut harness);
    harness.step();

    assert_eq!(harness.state().status, "10,000 splats softened");
    let halved: Vec<f32> = before.iter().map(|v| v * 0.5).collect();
    assert_eq!(doc(&harness).splats().sh_rest, halved);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).splats().sh_rest, before);
}

/// A sandboxed plugin's job that ends in GPU work: it finds how bright the
/// brightest tenth of the splats is, and the app selects them with the
/// filter it hands back, once the job's done, as an undo step.
#[cfg(feature = "wasm-plugins")]
#[test]
fn a_sandboxed_plugins_job_ends_in_a_gpu_selection_in_the_app() {
    let Some(component) = wasm_example() else {
        return;
    };
    // Every tenth splat white, the rest grey.
    let mut cloud = grid_cloud();
    for (i, dc) in cloud.sh_dc.iter_mut().enumerate() {
        *dc = [if i % 10 == 1 { 1.8 } else { 0.0 }; 3];
    }
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    register_wasm_example(harness.state_mut(), component);
    harness.step();
    harness.state_mut().run_menu_item("Select Brightest 10%");
    // The frame that sends the call, and the next, which starts the job
    // its answer asks for.
    step_answered(&mut harness, 2);
    assert!(
        harness.state().jobs.running().is_some(),
        "running in the background"
    );
    finish_job(&mut harness);
    settle(&mut harness);

    assert_eq!(doc(&harness).selected_count(), 1_000);
    assert!(doc(&harness).states()[1].is_selected() && !doc(&harness).states()[2].is_selected());
    assert_eq!(
        harness.state().history.undo_name(),
        Some("Select Brightest 10%")
    );
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).selected_count(), 0);
}

/// A sandboxed plugin's tools in the real app: the Erase Brush's strokes
/// are found on the GPU and handed back to the plugin, which deletes what
/// they hit; Band Select's box is selected as the app's own tools' are.
#[cfg(feature = "wasm-plugins")]
#[test]
fn a_sandboxed_plugins_tools_erase_and_select_in_the_app() {
    let Some(component) = wasm_example() else {
        return;
    };
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    register_wasm_example(harness.state_mut(), component);
    harness.step();
    let total = doc(&harness).splats().len();

    // By its shortcut: the strip scrolls, and its button is past the end.
    key(&mut harness, Key::X, Modifiers::NONE);
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Erase Brush")
    );
    let view = harness.state().viewport_rect;
    let y = view.center().y;
    drag(
        &mut harness,
        pos2(view.left() + 5.0, y),
        pos2(view.right() - 5.0, y),
    );
    // The hits go to the plugin, whose answer is made a frame later.
    step_answered(&mut harness, 2);
    let erased = doc(&harness).state_counts().deleted;
    assert!(erased > 100 && erased < total / 2, "{erased} of {total}");
    // With a thousands separator from the plugin.
    let status = harness.state().status.replace(',', "");
    assert_eq!(status, format!("{erased} splats erased"));
    assert_eq!(harness.state().history.undo_name(), Some("Erase"));
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).state_counts().deleted, 0);

    let app = harness.state_mut();
    let tools = app.registry.tools_mut();
    let band = tools.iter().position(|t| t.name() == "Band Select");
    app.set_tool(band);
    harness.step();
    drag(
        &mut harness,
        pos2(view.center().x, y - 20.0),
        pos2(view.center().x, y + 20.0),
    );
    // The release's answer (the stroke's last step) comes a frame later,
    // then the selection is worked out.
    step_answered(&mut harness, 2);
    settle(&mut harness);
    let band = selected(&harness);
    assert!(band > 100 && band < total / 2, "{band} of {total}");
    assert_eq!(harness.state().history.undo_name(), Some("Band Select"));
}

/// A sandboxed plugin's tool settings are saved with the UI state, as the
/// app's own tools' are.
#[cfg(feature = "wasm-plugins")]
#[test]
fn a_sandboxed_plugins_tool_settings_are_saved_with_the_ui_state() {
    let Some(component) = wasm_example() else {
        return;
    };
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let app = harness.state_mut();
    register_wasm_example(app, component);
    let brush = app
        .registry
        .tools_mut()
        .iter_mut()
        .find(|t| t.name() == "Erase Brush")
        .expect("the plugin's brush");
    brush.load_settings("1 50 1");
    // A frame, whose frame hook asks the plugin for its settings once
    // loaded (on its thread), and their answer.
    harness.step();
    gw_plugin_wasm::wait_for_calls();
    let mut storage = MemoryStorage::default();
    eframe::App::save(harness.state_mut(), &mut storage);
    let saved: Persisted = eframe::get_value(&storage, STORAGE_KEY).expect("saved");
    let settings = saved.plugin_settings.0.expect("settings");
    assert_eq!(settings["tool/Erase Brush"], "1 50 1");
}

/// A tool that takes Delete for itself before the app's shortcuts
/// (`Tool::claim_keys`), and counts the presses.
struct DeleteTaker(std::rc::Rc<std::cell::Cell<u32>>);

impl gw_plugin_api::Tool for DeleteTaker {
    fn name(&self) -> &str {
        "Delete Taker"
    }

    fn claim_keys(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete)) {
            self.0.set(self.0.get() + 1);
        }
    }

    fn update(&mut self, _ctx: &mut gw_plugin_api::ToolContext<'_>) {}
}

/// The keys a tool claims are its own while it's active: Delete doesn't
/// delete the selection then, but does again once another tool is picked.
#[test]
fn a_tools_claimed_keys_win_over_the_apps_shortcuts() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let presses = std::rc::Rc::new(std::cell::Cell::new(0));
    let app = harness.state_mut();
    app.registry
        .register_tool(DeleteTaker(std::rc::Rc::clone(&presses)));
    let taker = app.registry.tools_mut().len() - 1;
    app.set_tool(Some(taker));
    harness.step();
    key(&mut harness, Key::A, Modifiers::COMMAND);
    let all = selected(&harness);
    assert!(all > 0);
    key(&mut harness, Key::Delete, Modifiers::NONE);
    harness.step();
    assert_eq!(presses.get(), 1);
    assert_eq!(doc(&harness).state_counts().deleted, 0);

    harness.state_mut().set_tool(None);
    harness.step();
    key(&mut harness, Key::Delete, Modifiers::NONE);
    harness.step();
    assert_eq!(presses.get(), 1);
    assert_eq!(doc(&harness).state_counts().deleted, all);
}

/// A sandboxed tool's keys in the real app: ] grows the Erase Brush, while
/// keys it didn't ask for stay the app's (Delete deletes the selection,
/// Ctrl+Z undoes, Escape cancels, which keeps the tool).
#[cfg(feature = "wasm-plugins")]
#[test]
fn a_sandboxed_tools_keys_reach_it_and_leave_the_apps_alone() {
    let Some(component) = wasm_example() else {
        return;
    };
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    register_wasm_example(harness.state_mut(), component);
    harness.step();
    key(&mut harness, Key::X, Modifiers::NONE);
    let center = harness.state().viewport_rect.center();
    harness.event(Event::PointerMoved(center));
    harness.step();
    let brush = |harness: &mut Harness<'_, GausswerkApp>| {
        let app = harness.state_mut();
        let tools = app.registry.tools_mut();
        let brush = tools.iter().find(|t| t.name() == "Erase Brush").unwrap();
        brush.save_settings()
    };
    key(&mut harness, Key::CloseBracket, Modifiers::NONE);
    assert_eq!(brush(&mut harness).as_deref(), Some("1 25 0"));

    key(&mut harness, Key::A, Modifiers::COMMAND);
    let all = selected(&harness);
    key(&mut harness, Key::Delete, Modifiers::NONE);
    assert_eq!(doc(&harness).state_counts().deleted, all);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).state_counts().deleted, 0);
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Erase Brush")
    );
    // With nothing to cancel, Escape changes nothing: the tool stays
    // active, and it doesn't hear of the key either (Escape can't be one of
    // its keys), so its settings are as they were.
    key(&mut harness, Key::Escape, Modifiers::NONE);
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Erase Brush")
    );
    assert_eq!(brush(&mut harness).as_deref(), Some("1 25 0"));
}

/// A sandboxed tool's picks and previews in the real app: the Tape
/// Measure gets the surface points the GPU finds under the pointer (and
/// measures between two clicks), and the Erase Brush's stroke shows what
/// it hits, red, until it's let go.
#[cfg(feature = "wasm-plugins")]
#[test]
fn a_sandboxed_tool_picks_the_surface_and_previews_its_hits_in_the_app() {
    let Some(component) = wasm_example() else {
        return;
    };
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    register_wasm_example(harness.state_mut(), component);
    harness.step();
    let app = harness.state_mut();
    let tape = app
        .registry
        .tools_mut()
        .iter()
        .position(|t| t.name() == "Tape Measure");
    app.set_tool(tape);
    harness.step();

    // Half a unit across the grid. Each click's pick waits for the hover
    // pick before it, and the tool reads the answer at its next frame, so
    // the steps go on until the plugin has answered.
    let a = screen_pos(&harness, glam::Vec3::new(-0.25, 0.0, 0.0));
    let b = screen_pos(&harness, glam::Vec3::new(0.25, 0.0, 0.0));
    click_and_pick(&mut harness, a, Modifiers::NONE);
    click_and_pick(&mut harness, b, Modifiers::NONE);
    for _ in 0..200 {
        if harness.state().status.starts_with("Distance") {
            break;
        }
        harness.step();
    }
    let status = harness.state().status.clone();
    let distance: f32 = status
        .strip_prefix("Distance: ")
        .and_then(|d| d.parse().ok())
        .unwrap_or_else(|| panic!("a distance, not {status:?}"));
    assert!((distance - 0.5).abs() < 0.02, "{distance}");

    // The paint shown on the hits: red, where the grid is grey.
    let red_pixels = |harness: &mut Harness<'_, GausswerkApp>| {
        let image = harness.render().expect("render");
        let view = harness.state().viewport_rect * harness.ctx.pixels_per_point();
        image
            .enumerate_pixels()
            .filter(|&(x, y, p)| {
                view.contains(pos2(x as f32 + 0.5, y as f32 + 0.5))
                    && i32::from(p.0[0]) > i32::from(p.0[1]) + 80
            })
            .count()
    };
    key(&mut harness, Key::X, Modifiers::NONE);
    let before = red_pixels(&mut harness);
    let a = screen_pos(&harness, glam::Vec3::new(-0.6, 0.0, 0.0));
    let b = screen_pos(&harness, glam::Vec3::new(0.6, 0.0, 0.0));
    press_and_move(&mut harness, a, b);
    let during = red_pixels(&mut harness);
    assert!(during > before + 100, "{before} → {during} red pixels");
    assert_eq!(doc(&harness).state_counts().deleted, 0, "not erased yet");
    shot(&mut harness, "sandboxed_tool_preview");
    release(&mut harness, b);
    settle(&mut harness);
    // The hits' answer, made a frame later.
    step_answered(&mut harness, 2);
    assert!(doc(&harness).state_counts().deleted > 100);
    assert!(
        red_pixels(&mut harness) <= before + 20,
        "gone with the hits"
    );
}
