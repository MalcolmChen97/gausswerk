//! The app's shell: menus, windows, the dock and workspaces, the palette, themes, the
//! welcome screen, shortcuts, toasts, the UI state saved between sessions.

use super::*;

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

/// The Properties tab holds the active layer's sections as rows that can be
/// read closed, one open at a time (the first, until one is picked), each
/// kind of layer keeping its own. Asking for one opens it. The layer's
/// header is under the layer list.
#[test]
fn properties_are_rows_of_the_active_layers_sections() {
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
    run_from_palette(&mut harness, "properties");
    harness.run_steps(2);
    assert_eq!(active_tab(&mut harness), Some(dock::Tab::Properties));
    // The header: the layer's name and counts.
    harness.get_by_label(&format!(
        "{} splats",
        gw_plugin_kit::widgets::format_count(10_000)
    ));
    // Placement first, and open; Look and Light after it, closed.
    let row =
        |harness: &Harness<'_, GausswerkApp>, title: &str| harness.get_by_label(title).rect().top();
    assert!(row(&harness, "Transform") < row(&harness, "Look"));
    assert!(row(&harness, "Look") < row(&harness, "Light"));
    assert!(row(&harness, "Light") < row(&harness, "Capture"));
    harness.get_by_label("Uniform scale");
    assert!(harness.query_by_label("Hue").is_none());
    // A closed row can be read: Capture's fact.
    harness.get_by_label("None");

    // Opening Look closes Transform.
    harness.get_by_label("Look").click();
    harness.run_steps(2);
    harness.get_by_label("Hue");
    assert!(harness.query_by_label("Uniform scale").is_none());

    // Light's toggles work from its closed row.
    let casts = |h: &Harness<'_, GausswerkApp>| doc(h).layers()[0].contact_shadows.casts;
    let before = casts(&harness);
    harness.get_by_label("Casts shadows").click();
    harness.run_steps(2);
    assert_ne!(casts(&harness), before);
    harness.get_by_label("Hue");
    shot(&mut harness, "properties_rows");

    // The palette opens a section.
    run_from_palette(&mut harness, "relit");
    harness.run_steps(2);
    harness.get_by_label("Light baked in");
    assert!(harness.query_by_label("Hue").is_none());

    // A mesh layer has no Capture, and its own open section: the first.
    let triangle = gw_core::mesh::Primitive::new(
        vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        None,
        vec![0, 1, 2],
        Default::default(),
    );
    let scene = gw_core::mesh::MeshScene::single(gw_core::mesh::Mesh::new("m", vec![triangle]));
    let add = Edit::AddLayer {
        name: "Mesh".into(),
        content: NewLayer::Mesh(scene),
        settings: Vec::new(),
        select: false,
    };
    make_edit(&mut harness, "Import", add);
    harness.run_steps(2);
    assert_eq!(doc(&harness).active_layer(), 1);
    harness.get_by_label("1 triangle");
    assert!(harness.query_by_label("Capture").is_none());
    harness.get_by_label("Uniform scale");
    // Back on the splats, Light is still open.
    harness.state_mut().set_active_layer(0);
    harness.run_steps(2);
    harness.get_by_label("Light baked in");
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
    let center = harness.state().viewport.rect.center();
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
    let view = harness.state().viewport.rect;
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
        let docked = harness.state().viewport.rect;
        assert!(harness.query_by_label("File").is_some());
        key(&mut harness, Key::Space, Modifiers::COMMAND);
        harness.step();
        assert!(harness.state().panels_hidden);
        // No menu bar or panels; the viewport has their room.
        assert!(harness.query_by_label("File").is_none());
        let alone = harness.state().viewport.rect;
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
        assert_eq!(harness.state().viewport.rect, docked, "{theme:?}");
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

/// A tool that takes Delete for itself before the app's shortcuts
/// (`Tool::claim_keys`), and counts the presses; with `listed` false, it
/// doesn't say so in its `keys`.
struct DeleteTaker {
    presses: std::rc::Rc<std::cell::Cell<u32>>,
    listed: bool,
}

impl gw_plugin_api::Tool for DeleteTaker {
    fn name(&self) -> &str {
        "Delete Taker"
    }

    fn keys(&self) -> Vec<gw_plugin_api::ToolKey> {
        let delete = gw_plugin_api::ToolKey::new(Key::Delete, "count").claimed();
        if self.listed {
            vec![delete]
        } else {
            Vec::new()
        }
    }

    fn claim_keys(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete)) {
            self.presses.set(self.presses.get() + 1);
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
    app.registry.register_tool(DeleteTaker {
        presses: std::rc::Rc::clone(&presses),
        listed: true,
    });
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

/// A tool whose options bar has a button that hands off to Box Select,
/// with a notice; it records the active tool its context names.
#[derive(Default)]
struct HandOff {
    seen: std::rc::Rc<std::cell::RefCell<Option<String>>>,
}

impl gw_plugin_api::Tool for HandOff {
    fn name(&self) -> &str {
        "Hand Off"
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, ctx: &mut gw_plugin_api::EditorContext<'_>) {
        *self.seen.borrow_mut() = ctx.active_tool().map(str::to_owned);
        if ui.button("Hand off").clicked() {
            ctx.notify(gw_plugin_api::Notice::Info, "Handed off");
            ctx.set_tool(Some("Box Select"));
        }
    }

    fn update(&mut self, _ctx: &mut gw_plugin_api::ToolContext<'_>) {}
}

/// A button in a tool's options bar can act through its context: here it
/// shows a notice and picks another tool by name, at the end of the frame.
#[test]
fn the_options_bar_can_notify_and_pick_another_tool() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let tool = HandOff::default();
    let seen = std::rc::Rc::clone(&tool.seen);
    let app = harness.state_mut();
    app.registry.register_tool(tool);
    let hand_off = app.registry.tools_mut().len() - 1;
    app.set_tool(Some(hand_off));
    harness.step();
    assert_eq!(seen.borrow().as_deref(), Some("Hand Off"));
    harness.get_by_label("Hand off").click();
    harness.step();
    harness.step();
    let app = harness.state_mut();
    let box_select = app
        .registry
        .tools_mut()
        .iter()
        .position(|t| t.name() == "Box Select");
    assert_eq!(app.active_tool, box_select);
    assert_eq!(app.status, "Handed off");
    assert!(app.toasts.texts().contains(&"Handed off"));
}

/// A panel that's never shown, recording the events it's told of.
#[derive(Default)]
struct Listener {
    heard: std::rc::Rc<std::cell::RefCell<Vec<gw_plugin_api::AppEvent>>>,
}

impl gw_plugin_api::Panel for Listener {
    fn title(&self) -> &str {
        "Listener"
    }

    fn ui(&mut self, _ui: &mut egui::Ui, _ctx: &mut gw_plugin_api::EditorContext<'_>) {}

    fn on_events(&mut self, events: &[gw_plugin_api::AppEvent]) {
        self.heard.borrow_mut().extend_from_slice(events);
    }
}

/// Every plugin component hears what happened, shown or not: an edit, its
/// undo and redo by name, a tool picked, the scene closed and another opened.
#[test]
fn plugins_hear_what_happens_shown_or_not() {
    use gw_plugin_api::AppEvent;
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let listener = Listener::default();
    let heard = std::rc::Rc::clone(&listener.heard);
    harness.state_mut().registry.register_panel(listener);
    harness.step();
    heard.borrow_mut().clear();

    key(&mut harness, Key::A, Modifiers::COMMAND);
    let name = harness
        .state_mut()
        .history
        .undo_name()
        .expect("Select All is an edit")
        .to_owned();
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    key(&mut harness, Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    pick_tool(&mut harness, "Lattice");
    harness.state_mut().clear_scene();
    harness.step();
    harness
        .state_mut()
        .set_document("grid.ply".into(), Document::new(grid_cloud(), "grid"));
    harness.step();
    harness.step();

    let heard = heard.borrow();
    let edits: Vec<&AppEvent> = heard
        .iter()
        .filter(|e| e.changes_document() || e.replaces_document())
        .collect();
    assert_eq!(
        edits,
        [
            &AppEvent::Edited { name: name.clone() },
            &AppEvent::Undone { name: name.clone() },
            &AppEvent::Redone { name },
            &AppEvent::Closed,
            &AppEvent::Opened {
                name: "grid.ply".into()
            },
        ]
    );
    assert!(heard.contains(&AppEvent::ToolChanged {
        tool: Some("Lattice".into())
    }));
}

/// A key a tool takes without listing it as claimed in its `keys` stays the
/// app's: Delete still deletes the selection.
#[test]
fn a_key_taken_without_being_listed_stays_the_apps() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let presses = std::rc::Rc::new(std::cell::Cell::new(0));
    let app = harness.state_mut();
    app.registry.register_tool(DeleteTaker {
        presses: std::rc::Rc::clone(&presses),
        listed: false,
    });
    let taker = app.registry.tools_mut().len() - 1;
    app.set_tool(Some(taker));
    harness.step();
    key(&mut harness, Key::A, Modifiers::COMMAND);
    let all = selected(&harness);
    assert!(all > 0);
    key(&mut harness, Key::Delete, Modifiers::NONE);
    harness.step();
    assert_eq!(doc(&harness).state_counts().deleted, all);
}

/// The status bar names the active tool's keys after its hint, from its
/// `keys`, and the Controls window lists them.
#[test]
fn the_status_bar_and_controls_list_the_tools_keys() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let app = harness.state_mut();
    let lattice = app
        .registry
        .tools_mut()
        .iter()
        .position(|t| t.name() == "Lattice")
        .expect("the Lattice tool");
    app.set_tool(Some(lattice));
    harness.step();
    let ctx = harness.ctx.clone();
    let hint = harness.state_mut().usage_hint(&ctx);
    assert!(
        hint.contains("Drag points to bend the selection") && hint.contains("Enter: apply"),
        "{hint}"
    );
    harness.state_mut().windows.controls = true;
    harness.step();
    harness.get_by_label("Lattice (the active tool)");
    harness.get_by_label("Step back");
}

/// A command's card: Cancel before a run; after one, "Applied", Done, and
/// Re-run, which replaces the result while it's the last step; the action
/// itself runs anew. One command is open at a time.
#[test]
fn a_command_stays_open_after_a_run_and_re_run_replaces_its_result() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let steps = |harness: &Harness<'_, GausswerkApp>| harness.state().history.done_names().count();
    open_panel(&mut harness, "Primitives");
    assert!(harness.query_by_label("Cancel").is_some());
    assert!(harness.query_by_label("Re-run").is_none());
    harness.get_by_label("Create Plane").click();
    harness.run_steps(2);
    assert_eq!(doc(&harness).layers().len(), 2);
    assert!(harness.query_by_label("Applied").is_some());
    assert!(harness.query_by_label("Cancel").is_none());
    let before = (steps(&harness), harness.state().history.last_step());
    // The window takes its new height (the "Applied" line) a frame later.
    harness.step();
    shot(&mut harness, "command_applied");

    // Re-run replaces the plane: the same number of layers and steps, a new
    // step at the top.
    harness.get_by_label("Re-run").click();
    harness.run_steps(2);
    assert_eq!(doc(&harness).layers().len(), 2);
    assert_eq!(steps(&harness), before.0);
    assert_ne!(harness.state().history.last_step(), before.1);
    assert!(harness.query_by_label("Applied").is_some());

    // The action adds another.
    harness.get_by_label("Create Plane").click();
    harness.run_steps(2);
    assert_eq!(doc(&harness).layers().len(), 3);
    assert!(harness.query_by_label("Re-run").is_some());

    // After another edit, nothing to replace.
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.run_steps(2);
    assert!(harness.query_by_label("Re-run").is_none());
    assert!(harness.query_by_label("Applied").is_none());
    harness.get_by_label("Done").click();
    harness.run_steps(2);
    assert!(!harness.state().dialogs.is_open("Primitives"));

    // Opening another command closes the open one.
    open_panel(&mut harness, "Primitives");
    open_panel(&mut harness, "Decimate");
    assert!(!harness.state().dialogs.is_open("Primitives"));
    assert!(harness.state().dialogs.is_open("Decimate"));

    // Escape closes it (the tool has nothing to cancel), F4 opens it again,
    // and the palette offers it first, then the commands opened last.
    key(&mut harness, Key::Escape, Modifiers::NONE);
    harness.run_steps(2);
    assert!(!harness.state().dialogs.is_open("Decimate"));
    key(&mut harness, Key::F4, Modifiers::NONE);
    harness.run_steps(2);
    assert!(harness.state().dialogs.is_open("Decimate"));
    assert_eq!(harness.state().dialogs.recent, ["Decimate", "Primitives"]);
    key(&mut harness, Key::K, Modifiers::COMMAND);
    harness.run_steps(3);
    harness.get_by_label("Repeat Decimate");
    harness.get_by_label("Recent");
    shot(&mut harness, "palette_repeat_recent");
    // Escape closes the palette, not the command under it.
    key(&mut harness, Key::Escape, Modifiers::NONE);
    harness.run_steps(2);
    assert!(!harness.state().palette.is_open());
    assert!(harness.state().dialogs.is_open("Decimate"));
}
