//! The app's shell: menus, windows, the column, the palette, themes, the
//! welcome screen, shortcuts, toasts, the UI state saved between sessions.

use super::*;
use crate::app::viewport_tab::EDGE_MARGIN;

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
    app.plugins
        .settings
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

/// The context area holds the active layer's sections as rows that can be
/// read closed, one open at a time (the first, until one is picked), each
/// kind of layer keeping its own. Asking for one opens it. The layer's
/// header is under the layer list.
#[test]
fn properties_are_rows_of_the_active_layers_sections() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.run_steps(2);
    assert!(harness.state().dialogs.page().is_none());
    // The header: the layer's name and counts.
    harness.get_by_label(&format!(
        "{} splats",
        gw_plugin_kit::widgets::format_count(10_000)
    ));
    // Placement first, and open; Look and Light after it, closed.
    let row =
        |harness: &Harness<'_, GausswerkApp>, title: &str| harness.get_by_label(title).rect().top();
    assert!(row(&harness, "Placement") < row(&harness, "Look"));
    assert!(row(&harness, "Look") < row(&harness, "Light"));
    assert!(row(&harness, "Light") < row(&harness, "Capture"));
    harness.get_by_label("Uniform scale");
    assert!(harness.query_by_label("Hue").is_none());
    // A closed row can be read: Capture's fact. A click on it opens the
    // section, as anywhere on the row (one at a time: Placement closes).
    let fact = harness.get_by_label("None").rect().center();
    click_with(&mut harness, PointerButton::Primary, fact, Modifiers::NONE);
    harness.run_steps(2);
    assert!(harness.query_by_label("Uniform scale").is_none());

    // Opening Look closes Placement.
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

/// What floats over the viewport keeps one gap from its edges, and the
/// viewport reaches the window's edges and the column's card: the bars sit
/// as far from the top bar and the window's edge as the column does.
#[test]
fn the_bars_keep_the_columns_gap() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.run_steps(2);
    assert!(harness.state().theme.floating());
    let screen = harness.ctx.content_rect();
    let view = harness.state().viewport.rect;
    let area = |name: &str| {
        harness
            .ctx
            .memory(|m| m.area_rect(egui::Id::new(name)))
            .unwrap_or_else(|| panic!("the {name}"))
    };
    let gap = f32::from(Theme::floating_gap());
    assert_eq!(EDGE_MARGIN, gap);
    assert!((view.left() - screen.left()).abs() < 0.5, "{view:?}");
    assert!((view.bottom() - screen.bottom()).abs() < 0.5, "{view:?}");
    assert!((area("rail").left() - view.left() - gap).abs() < 0.5);
    assert!((area("tool options").top() - view.top() - gap).abs() < 0.5);
    assert!((view.right() - area("view bar").right() - gap).abs() < 0.5);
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
    harness.get_by_label("Gausswerk logo");
    harness.get_by_label_contains("What's new");
    // Only what works without a scene: no column, rails, bars or undo.
    assert!(harness.query_by_label("Open a file to edit.").is_none());
    assert!(harness.query_by_label("Grid").is_none());
    assert!(harness.query_by_label_contains("Box Select").is_none());
    assert!(harness.query_by_label_contains("Undo").is_none());
    for area in ["view bar", "tool options", "rail", "commands rail"] {
        let rect = harness.ctx.memory(|m| m.area_rect(egui::Id::new(area)));
        assert!(rect.is_none(), "{area}");
    }
    shot(&mut harness, "welcome");
    harness.get_by_label_contains("scan.ply").click();
    harness.run_steps(2);
    assert!(harness.state().welcome.recent_files.is_empty());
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

    // Why a command can't run: under its button, and only there (no
    // tooltip says it again).
    open_panel(&mut harness, "Fill Holes");
    let why = "Select the area around the holes first.";
    harness.get_by_label(why);
    harness.get_by_label("Fill holes Enter").hover();
    harness.run_steps(2);
    assert_eq!(harness.query_all_by_label(why).count(), 1);
    assert!(harness.query_by_label("Surface depth").is_none());
    harness.get_by_label("Advanced").click();
    harness.run_steps(2);
    harness.get_by_label("Surface depth");
}

/// Every tool and command has a button of its own, on two rails at the
/// viewport's left edge: the tools at the top with the options bar beside
/// them, the commands (commands with handles among them) at the bottom with
/// the open command's panel beside them.
#[test]
fn every_tool_and_command_has_a_button_on_its_rail() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.set_size(egui::vec2(1200.0, 900.0));
    harness.run_steps(3);
    let area = |harness: &Harness<'_, GausswerkApp>, name: &str| {
        harness
            .ctx
            .memory(|m| m.area_rect(egui::Id::new(name)))
            .unwrap_or_else(|| panic!("the {name}"))
    };
    let (tools, commands) = (area(&harness, "rail"), area(&harness, "commands rail"));
    let on = |rail: egui::Rect, label: &str| {
        let button = harness.get_by_label(label).rect();
        assert!(
            rail.contains_rect(button),
            "{label}: {button:?} in {rail:?}"
        );
    };
    for label in [
        "Box Select (Q)",
        "Lasso Select (Q)",
        "Move (W)",
        "Crop (C)",
        "Paint (P)",
        "Save View",
        "New Camera Path",
    ] {
        on(tools, label);
    }
    for label in ["Decimate…", "Fill Holes…", "Primitives…", "Level", "Align"] {
        on(commands, label);
    }
    assert!(tools.bottom() < commands.top(), "{tools:?} {commands:?}");
    let options = area(&harness, "tool options");
    assert!(
        options.left() > tools.right() && (options.top() - tools.top()).abs() < 0.5,
        "{options:?} {tools:?}"
    );

    // A tool picked is the filled one; a command opens beside its rail,
    // the tool staying active.
    harness.get_by_label("Lasso Select (Q)").click();
    harness.run_steps(2);
    harness.get_by_label("Decimate…").click();
    harness.run_steps(2);
    assert!(harness.state().dialogs.is_open("Decimate"));
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Lasso Select")
    );
    let panel = harness.state().viewport.command_panel().expect("the panel");
    assert!(
        panel.left() > commands.right() && (panel.bottom() - commands.bottom()).abs() < 1.0,
        "{panel:?} {commands:?}"
    );
    shot(&mut harness, "two_rails");

    // An action runs: Crop adds a crop volume.
    harness.get_by_label("Crop (C)").click();
    harness.run_steps(2);
    assert!(doc(&harness).layers()[0].crop.is_some());
    // Save View and New Camera Path add a view and a path.
    harness.get_by_label("Save View").click();
    harness.run_steps(2);
    harness.get_by_label("New Camera Path").click();
    harness.run_steps(2);
    assert_eq!(
        (doc(&harness).views().len(), doc(&harness).paths().len()),
        (1, 1)
    );
}

/// An open command's button is as large as the others, hovered or not:
/// the commands rail is placed by its bottom, so a button changing size
/// would move every button above it.
#[test]
fn the_commands_rail_keeps_its_size_with_a_command_open() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.set_size(egui::vec2(1600.0, 1000.0));
    harness.run_steps(3);
    let rail = |h: &Harness<'_, GausswerkApp>| {
        h.ctx
            .memory(|m| m.area_rect(egui::Id::new("commands rail")))
            .expect("commands rail")
    };
    let closed = rail(&harness);
    harness.get_by_label("Decimate…").click();
    harness.run_steps(3);
    assert_eq!(rail(&harness), closed);
    harness
        .get_all_by_label("Decimate…")
        .next()
        .expect("button")
        .hover();
    harness.run_steps(3);
    assert_eq!(rail(&harness), closed);
}

/// A command's reason why it can't run yet stays in its panel, however
/// long: Align's, until three pairs are placed, is longer than the panel
/// is wide.
#[test]
fn a_long_reason_wraps_in_the_command_panel() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.set_size(egui::vec2(1600.0, 1000.0));
    harness.run_steps(3);
    rail_pick(&mut harness, "Align");
    harness.run_steps(2);
    let panel = harness
        .ctx
        .memory(|m| m.area_rect(egui::Id::new("command panel")))
        .expect("command panel");
    let why = harness.get_by_label_contains("Place 3 more pairs").rect();
    assert!(panel.contains_rect(why), "{why:?} in {panel:?}");
    assert!(panel.left() > harness.state().viewport.rail_right);
}

/// The selection bar shares the viewport's bottom edge with the command
/// panel, as near the center as fits right of it; in a window too narrow
/// for that, it's above the panel, lined up with it.
#[test]
fn the_selection_bar_moves_aside_for_the_command_panel() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.set_size(egui::vec2(1400.0, 900.0));
    harness.run_steps(2);
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.get_by_label("Decimate…").click();
    harness.run_steps(3);
    let area = |h: &Harness<'_, GausswerkApp>, id: &str| {
        h.ctx.memory(|m| m.area_rect(egui::Id::new(id))).expect(id)
    };
    let (bar, panel) = (
        area(&harness, "selection_bar"),
        area(&harness, "command panel"),
    );
    let view = harness.state().viewport.rect;
    assert!(
        (bar.bottom() - panel.bottom()).abs() < 1.0
            && bar.left() >= panel.right() + EDGE_MARGIN - 0.5
            && bar.right() <= view.right(),
        "{bar:?} {panel:?} {view:?}"
    );
    harness.set_size(egui::vec2(1000.0, 900.0));
    harness.run_steps(3);
    let (bar, panel) = (
        area(&harness, "selection_bar"),
        area(&harness, "command panel"),
    );
    assert!(
        (bar.bottom() + EDGE_MARGIN - panel.top()).abs() < 1.0
            && (bar.left() - panel.left()).abs() < 1.0,
        "{bar:?} {panel:?}"
    );
}

/// Where the bottom edge is short of room, the selection bar covers the
/// instructions rather than moving away from them: they're only hints.
#[test]
fn the_selection_bar_covers_the_instructions_where_they_meet() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.set_size(egui::vec2(1180.0, 680.0));
    harness.run_steps(2);
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.run_steps(3);
    let area = |id: &str| {
        harness
            .ctx
            .memory(|m| m.area_rect(egui::Id::new(id)))
            .expect(id)
    };
    let (bar, instructions) = (area("selection_bar"), area("instructions"));
    let view = harness.state().viewport.rect;
    assert!(
        bar.intersects(instructions)
            && (bar.center().x - view.center().x).abs() < 1.0
            && (view.bottom() - EDGE_MARGIN - bar.bottom()).abs() < 1.0,
        "{bar:?} {instructions:?} {view:?}"
    );
    let top = harness
        .ctx
        .memory(|m| m.areas().top_layer_id(egui::Order::Middle));
    assert_eq!(top.map(|l| l.id), Some(egui::Id::new("selection_bar")));
    shot(&mut harness, "selection_bar_over_instructions");
}

/// A toggle's tooltip is one card, its name above what it does: egui shows
/// each tooltip a widget adds as a card of its own.
#[test]
fn a_toggles_tooltip_is_one_card() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.run_steps(2);
    harness.get_by_label("Grid").hover();
    // Past the tooltip delay.
    for _ in 0..10 {
        harness.step();
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    assert!(
        harness
            .query_by_label_contains("Lines on the ground plane")
            .is_some()
    );
    let cards = harness.ctx.memory(|m| {
        m.areas()
            .visible_layer_ids()
            .iter()
            .filter(|layer| layer.order == egui::Order::Tooltip)
            .count()
    });
    assert_eq!(cards, 1);
}

/// In a viewport too short for both rails, the commands rail folds into
/// one button whose flyout holds its buttons; Escape closes the flyout
/// before the open command.
#[test]
fn the_commands_rail_folds_in_a_short_window() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.set_size(egui::vec2(1200.0, 460.0));
    harness.run_steps(4);
    harness.get_by_label("Box Select (Q)");
    assert!(harness.query_by_label("Decimate…").is_none());
    harness.get_by_label(rail::COMMANDS).click();
    harness.run_steps(2);
    shot(&mut harness, "commands_folded");
    harness.get_by_label("Decimate…").click();
    harness.run_steps(2);
    assert!(harness.state().dialogs.is_open("Decimate"));
    assert!(harness.query_by_label("Fill Holes…").is_none());
    harness.get_by_label(rail::COMMANDS).click();
    harness.run_steps(2);
    harness.get_by_label("Fill Holes…");
    key(&mut harness, Key::Escape, Modifiers::NONE);
    harness.run_steps(2);
    assert!(harness.query_by_label("Fill Holes…").is_none());
    assert!(harness.state().dialogs.is_open("Decimate"));
}

/// The column's context area shows the sections until a page or a command
/// opens in their place: from a menu, the palette or a plugin.
/// Closing it, or asking for a section, brings the sections back. While the
/// panels are hidden, what's open floats as a window.
#[test]
fn pages_open_in_place_of_the_sections() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.run_steps(2);
    harness.get_by_label("Uniform scale");
    harness.get_by_label("Edit").click();
    harness.run_steps(2);
    harness.get_by_label("History").click();
    harness.run_steps(3);
    assert_eq!(harness.state().dialogs.page(), Some(&column::Page::History));
    harness.get_by_label("Original");
    assert!(harness.query_by_label("Uniform scale").is_none());
    shot(&mut harness, "column_page");
    // × goes back to the sections.
    harness.get_by_label(gw_plugin_api::icons::X).click();
    harness.run_steps(2);
    assert!(harness.state().dialogs.page().is_none());
    harness.get_by_label("Uniform scale");

    // A command opens over the viewport, and the sections stay; a page
    // asked for then opens beside it, a section brings the sections back.
    open_panel(&mut harness, "Decimate");
    assert!(harness.state().dialogs.is_open("Decimate"));
    harness.get_by_label("Uniform scale");
    shot(&mut harness, "command_panel");
    harness.state_mut().show_page(column::Page::History);
    harness.run_steps(2);
    assert!(harness.state().dialogs.is_open("Decimate"));
    run_from_palette(&mut harness, "relit");
    harness.run_steps(2);
    assert!(harness.state().dialogs.page().is_none());
    assert!(harness.state().dialogs.is_open("Decimate"));
    harness.get_by_label("Light baked in");

    // Hidden panels: the page floats.
    harness.state_mut().show_page(column::Page::History);
    key(&mut harness, Key::Space, Modifiers::COMMAND);
    harness.run_steps(2);
    harness.get_by_label("Original");
    key(&mut harness, Key::Space, Modifiers::COMMAND);
    harness.run_steps(2);
}

/// The Scene is picked instead of splats, as a part is: picking it clears
/// the selection, and selecting lets go of it, making the layer active again.
#[test]
fn picking_the_scene_clears_the_selection() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    key(&mut harness, Key::A, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 10_000);
    harness
        .get_by_label(&format!("{}  Scene", icons::GLOBE_HEMISPHERE_WEST))
        .click();
    harness.run_steps(2);
    assert_eq!(selected(&harness), 0);
    assert_eq!(
        harness.state().shared.active_object,
        Some(gw_plugin_api::ActiveObject::Scene)
    );
    key(&mut harness, Key::A, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 10_000);
    assert_eq!(
        harness.state().shared.active_object,
        Some(gw_plugin_api::ActiveObject::Layer(0))
    );
}

/// The Scene is the tree's first row: picking it shows what it holds and
/// its lighting sections. Asking for one of them from a layer picks the
/// Scene, and a layer's Light leads to it.
#[test]
fn the_scene_holds_the_lighting() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let scene = |h: &Harness<'_, GausswerkApp>| {
        h.state().shared.active_object == Some(gw_plugin_api::ActiveObject::Scene)
    };
    harness
        .get_by_label(&format!("{}  Scene", icons::GLOBE_HEMISPHERE_WEST))
        .click();
    harness.run_steps(2);
    assert!(scene(&harness));
    harness.get_by_label(&format!(
        "1 layer · {} splats",
        gw_plugin_kit::widgets::format_count(10_000)
    ));
    harness.get_by_label("Environment");
    harness.get_by_label("Exposure");
    harness.get_by_label("+0.0 EV");
    assert!(harness.query_by_label("Look").is_none());
    // Units first, in Placement; the scale isn't known.
    harness.get_by_label("Not set");
    harness.get_by_label("Environment").click();
    harness.run_steps(2);
    harness.get_by_label("Capture from splats");
    shot(&mut harness, "scene_sections");

    // From a layer, the palette's Sun picks the Scene, with Sun open.
    harness.state_mut().set_active_layer(0);
    harness.run_steps(2);
    harness.get_by_label("Look");
    run_from_palette(&mut harness, "sun");
    harness.run_steps(2);
    assert!(scene(&harness));
    harness.get_by_label("Azimuth");

    // A layer's Light leads to the Scene's.
    harness.state_mut().set_active_layer(0);
    open_panel(&mut harness, "Light");
    harness
        .get_by_label(&format!("Scene light {}", icons::CARET_RIGHT))
        .click();
    harness.run_steps(2);
    assert!(scene(&harness));
}

/// The divider under the outliner resizes it; double-clicking fits it to the
/// tree again.
#[test]
fn the_divider_resizes_the_outliner() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.run_steps(4);
    let divider = harness.state().column.divider.expect("drawn");
    assert!(harness.state().column.dragged.is_none());
    drag(
        &mut harness,
        divider.center(),
        divider.center() + egui::vec2(0.0, 80.0),
    );
    harness.run_steps(2);
    let moved = harness.state().column.divider.expect("drawn");
    assert!(
        moved.center().y > divider.center().y + 40.0,
        "{moved:?} {divider:?}"
    );
    assert!(harness.state().column.dragged.is_some());
    // Double-click: it fits again. (The test's frames take longer than a
    // double click may.)
    harness
        .ctx
        .options_mut(|o| o.input_options.max_double_click_delay = 3.0);
    let at = moved.center();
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
    harness.run_steps(4);
    assert!(harness.state().column.dragged.is_none());
    let fitted = harness.state().column.divider.expect("drawn");
    assert!(
        (fitted.center().y - divider.center().y).abs() < 2.0,
        "{fitted:?} {divider:?}"
    );
}

/// What can open as a page: the history and the panels that are neither
/// sections, commands nor the outliner.
#[test]
fn pages_leave_out_sections_commands_and_the_outliner() {
    let mut registry = plugins::registry();
    let panels = panel_infos(&mut registry);
    assert_eq!(column::outliner(&panels), Some("Layers"));
    let pages = column::pages(&panels);
    assert_eq!(pages[0], column::Page::History);
    let has = |title: &str| pages.contains(&column::Page::Panel(title.into()));
    assert!(column::is_command(&panels, "Decimate"));
    assert!(!has("Decimate"));
    assert!(column::is_section(&panels, "Placement"));
    assert!(!has("Placement"));
    assert!(!has("Layers"));
    // The Scene's lighting is sections of the Scene.
    assert!(column::is_section(&panels, "Sun"));
    assert!(!has("Sun"));
    assert!(!has("Lighting"));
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
    // A page by its name, and a command by a keyword.
    run_from_palette(&mut harness, "history");
    assert_eq!(harness.state().dialogs.page(), Some(&column::Page::History));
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

/// There's no Navigate tool: the app starts on Box Select, and the camera
/// moves with the other buttons.
#[test]
fn the_app_starts_on_box_select() {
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
        // The notice about getting them back goes with them.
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
    harness.get_by_label("Fill holes Enter").click();
    harness.step();
    // Its panel's header would say what it made: with another command
    // open in its place, a toast does.
    open_panel(&mut harness, "Decimate");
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

/// The options bar holds only the active tool's options; the view bar,
/// at the viewport's other corner, the view's toggles (the View menu has
/// them too); the rails only the tools' and commands' buttons.
#[test]
fn the_options_bar_holds_the_tools_options_and_the_view_bar_the_views() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.run_steps(2);
    for gone in ["Camera options", "Frame scene (Home)"] {
        assert!(harness.query_by_label(gone).is_none(), "{gone}");
    }
    let area = |name: &str| {
        harness
            .ctx
            .memory(|m| m.area_rect(egui::Id::new(name)))
            .expect(name)
    };
    let (options, view_bar, view) = (
        area("tool options"),
        area("view bar"),
        harness.state().viewport.rect,
    );
    // At the viewport's top, right of the tools rail, and in its top right
    // corner, apart.
    let rail = area("rail");
    assert!(
        (options.left() - rail.right() - EDGE_MARGIN).abs() < 1.0
            && (options.top() - view.top() - EDGE_MARGIN).abs() < 1.0
            && (view.right() - view_bar.right() - EDGE_MARGIN).abs() < 1.0
            && options.right() < view_bar.left(),
        "{options:?} {view_bar:?} in {view:?}"
    );
    for toggle in ["Grid", "Splat rings (O)", "Orthographic (5)"] {
        let at = harness.get_by_label(toggle).rect();
        assert!(view_bar.contains_rect(at), "{toggle}");
    }
    // Box Select's options, as icons named in their tooltips.
    let whole = harness.state().shared.selection_settings.whole_gaussian;
    let toggle = harness.get_by_label("Whole Gaussian");
    assert!(options.contains_rect(toggle.rect()));
    toggle.click();
    harness.step();
    assert_ne!(
        harness.state().shared.selection_settings.whole_gaussian,
        whole
    );
    // The view bar's toggle, and the View menu's.
    let grid = harness.state().shared.view_settings.grid;
    harness.get_by_label("Grid").click();
    harness.step();
    assert_ne!(harness.state().shared.view_settings.grid, grid);
    shot(&mut harness, "options_bar");
    harness.get_by_label("View").click();
    harness.run_steps(2);
    // (In the menu, drawn after the view bar.)
    harness.get_all_by_label("Grid").last().unwrap().click();
    harness.step();
    assert_eq!(harness.state().shared.view_settings.grid, grid);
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
    assert_eq!(app.tool.active, box_select);
    assert_eq!(app.toasts.status, "Handed off");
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

/// The instructions in the viewport's lower right corner name the active
/// tool, then give its gestures and keys a row each, the key first and at
/// the top of its row, its keys from its `keys`; the Controls
/// window lists them all. The selection bar and toasts stack at the bottom
/// center.
#[test]
fn the_instructions_and_controls_list_the_tools_keys() {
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
    let hint = harness.state_mut().instruction(&ctx);
    // Enter and Escape are on its command panel's buttons, not here.
    assert!(
        hint.contains("Drag a point: bend the selection")
            && hint.contains("Ctrl+Z: step back")
            && !hint.contains("Enter")
            && !hint.contains("Esc"),
        "{hint}"
    );
    let heading = harness
        .get_all_by_label("Lattice")
        .last()
        .expect("heading")
        .rect();
    let drag = harness.get_by_label("Drag a point").rect();
    let bend = harness.get_by_label("bend the selection").rect();
    let undo = harness.get_by_label("Ctrl+Z").rect();
    let step_back = harness.get_by_label("step back").rect();
    let f1 = harness.get_by_label("F1").rect();
    // The name first, then a row a key, the key first, in one column, at the
    // top of its row; F1 last.
    assert!(
        heading.bottom() <= drag.top()
            && drag.right() < bend.left()
            && (drag.top() - bend.top()).abs() < 1.0
            && (drag.left() - undo.left()).abs() < 1.0
            && (bend.left() - step_back.left()).abs() < 1.0
            && undo.bottom() <= f1.top(),
        "{heading:?} {drag:?} {bend:?} {undo:?} {step_back:?} {f1:?}"
    );
    // In the lower right corner.
    let instructions = ctx
        .memory(|m| m.area_rect(egui::Id::new("instructions")))
        .unwrap();
    let view = harness.state().viewport.rect;
    assert!(
        (view.right() - EDGE_MARGIN - instructions.right()).abs() < 1.0
            && (view.bottom() - EDGE_MARGIN - instructions.bottom()).abs() < 1.0,
        "{instructions:?} {view:?}"
    );
    // The selection bar, and above it the toasts. A remark replaces the one
    // before. (With Move: Lattice's command panel would lift them.)
    harness.set_size(egui::vec2(1600.0, 800.0));
    key(&mut harness, Key::W, Modifiers::NONE);
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.state_mut().say("One remark");
    harness.state_mut().say("Another remark");
    harness.run_steps(3);
    assert_eq!(harness.state().toasts.texts(), ["Another remark"]);
    // (The object header says it too.)
    let bar = harness
        .get_all_by_label_contains("splats selected")
        .map(|node| node.rect())
        .max_by(|a, b| a.bottom().total_cmp(&b.bottom()))
        .unwrap();
    let toast = harness.get_by_label("Another remark").rect();
    let view = harness.state().viewport.rect;
    let toasts = ctx
        .memory(|m| m.area_rect(egui::Id::new("toasts")))
        .unwrap();
    let bar_area = ctx
        .memory(|m| m.area_rect(egui::Id::new("selection_bar")))
        .unwrap();
    // On the bottom edge, centered, the toast lined up above it.
    assert!(
        (view.bottom() - EDGE_MARGIN - bar_area.bottom()).abs() < 1.0
            && (bar_area.center().x - view.center().x).abs() < 1.0
            && toast.bottom() <= bar.top()
            && (toasts.center().x - bar_area.center().x).abs() < 1.0,
        "{bar_area:?} {toasts:?} {view:?}"
    );
    shot(&mut harness, "instruction_line");
    key(&mut harness, Key::T, Modifiers::NONE);
    harness.state_mut().windows.controls = true;
    harness.run_steps(3);
    harness.get_by_label("Lattice (the active tool)");
    harness.get_by_label("Step back");
    // Centered, with room around it.
    let ctx = harness.ctx.clone();
    let centered = |harness: &Harness<'_, GausswerkApp>| {
        let screen = ctx.content_rect();
        let id = harness.state().controls_window_id();
        let window = ctx
            .memory(|m| m.area_rect(id))
            .expect("the Controls window");
        assert!(
            screen.shrink(40.0).contains_rect(window)
                && (window.center() - screen.center()).length() < 2.0,
            "{window:?} in {screen:?}"
        );
    };
    centered(&harness);
    shot(&mut harness, "controls");
    // Opened again, centered on the screen as it is now; side by side on a
    // wide one.
    harness.set_size(egui::vec2(1500.0, 900.0));
    harness.state_mut().windows.controls = false;
    harness.step();
    harness.state_mut().windows.controls = true;
    harness.run_steps(3);
    centered(&harness);
    shot(&mut harness, "controls_wide");
}

/// The command panel at the viewport's lower left, right of the rail:
/// `Close  Esc` and the verb's button with `Enter`. After a run it folds
/// to its header, which reads the result in place of a toast; unfolded,
/// `Close  Esc`, and Update (all along for a command that keeps no
/// settings, such as Primitives), which replaces the result. It's set up
/// again when its result is no longer the last step. One command is open
/// at a time.
#[test]
fn the_command_panel_shows_the_result_and_update_replaces_it() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let steps = |harness: &Harness<'_, GausswerkApp>| harness.state().history.done_names().count();
    let applied = format!("{} Primitives", gw_plugin_api::icons::CHECK);
    open_panel(&mut harness, "Primitives");
    let panel = harness.state().viewport.command_panel().expect("the panel");
    let view = harness.state().viewport.rect;
    assert!(panel.left() > harness.state().viewport.rail_right);
    assert!((panel.bottom() - (view.bottom() - EDGE_MARGIN)).abs() < 1.0);
    // Nothing to cancel yet: it closes.
    harness.get_by_label("Close Esc");
    assert!(harness.query_by_label("Update Enter").is_none());
    shot(&mut harness, "command_panel_set_up");
    harness.get_by_label("Create Plane Enter").click();
    harness.run_steps(3);
    assert_eq!(doc(&harness).layers().len(), 2);

    // Folded to its header, which says what it made; no toast does. It
    // holds the footer's Close, which says what Escape does.
    let header = harness.get_by_label(&applied).rect();
    assert!(harness.query_by_label("Create Plane Enter").is_none());
    let close = harness.get_by_label("Close Esc").rect();
    assert!(header.contains_rect(close), "{close:?} in {header:?}");
    let toasts = harness.state().toasts.texts().join(" | ");
    assert!(!toasts.contains("Plane"), "{toasts}");
    let before = (steps(&harness), harness.state().history.last_step());
    shot(&mut harness, "command_applied");

    // Unfolded by a click anywhere else on its header, its arrow at the
    // right end: Close, now in the footer alone, and Update, which replaces
    // the plane: the same number of layers and steps, a new step at the top.
    click_with(
        &mut harness,
        PointerButton::Primary,
        egui::pos2(close.left() - 6.0, header.center().y),
        Modifiers::NONE,
    );
    harness.run_steps(3);
    let header = harness.get_by_label(&applied).rect();
    assert!(harness.get_by_label("Close Esc").rect().top() > header.bottom());
    harness.get_by_label("Update Enter").click();
    harness.run_steps(3);
    assert_eq!(doc(&harness).layers().len(), 2);
    assert_eq!(steps(&harness), before.0);
    assert_ne!(harness.state().history.last_step(), before.1);
    harness.get_by_label(&applied);

    // Undone, its result is gone: it's set up again, its settings showing.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.run_steps(3);
    assert!(harness.state().dialogs.is_open("Primitives"));
    assert_eq!(doc(&harness).layers().len(), 1);
    assert!(harness.query_by_label(&applied).is_none());
    harness.get_by_label("Create Plane Enter");

    // Close closes it: nothing had happened. Folded, its header's does.
    harness.get_by_label_contains(" Primitives").click();
    harness.run_steps(3);
    assert!(harness.query_by_label("Create Plane Enter").is_none());
    harness.get_by_label("Close Esc").click();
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

/// A command whose run fails once `gate` lets it.
struct Failing {
    gate: std::sync::Arc<std::sync::Barrier>,
}

impl gw_plugin_api::Panel for Failing {
    fn title(&self) -> &str {
        "Failing"
    }

    fn kind(&self) -> gw_plugin_api::PanelKind {
        gw_plugin_api::PanelKind::Command(gw_plugin_api::Role::More)
    }

    fn action(
        &self,
        _ctx: &gw_plugin_api::EditorContext<'_>,
    ) -> Option<gw_plugin_api::CommandAction> {
        Some(gw_plugin_api::CommandAction::new("Fail"))
    }

    fn run_action(&mut self, ctx: &mut gw_plugin_api::EditorContext<'_>) {
        let gate = std::sync::Arc::clone(&self.gate);
        ctx.run_job("Fail", move |_| {
            gate.wait();
            Err(gw_plugin_api::JobError::Failed(
                "Out of memory. Lower the count.".into(),
            ))
        });
    }

    fn ui(&mut self, _ui: &mut egui::Ui, _ctx: &mut gw_plugin_api::EditorContext<'_>) {}
}

/// A command's failed run says so in a red toast, which stays, and in its
/// panel, whose button reads Try again; Help → Messages keeps it. Failed
/// once its panel is closed, its toast offers Adjust, which opens it.
#[test]
fn a_failed_run_says_so_in_its_panel_and_a_toast() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
    let failing = Failing {
        gate: std::sync::Arc::clone(&gate),
    };
    harness.state_mut().registry.register_panel(failing);
    let said = "Fail failed; nothing was changed. Out of memory. Lower the count.";
    open_panel(&mut harness, "Failing");
    harness.get_by_label("Fail Enter").click();
    harness.run_steps(2);
    gate.wait();
    finish_job(&mut harness);
    harness.run_steps(2);
    assert_eq!(harness.query_all_by_label(said).count(), 2);
    harness.get_by_label("Try again Enter");
    assert!(harness.query_by_label("Adjust").is_none());
    assert_eq!(harness.state().toasts.messages(), [said]);
    assert_eq!(doc(&harness).layers().len(), 1);
    shot(&mut harness, "command_failed");

    // Run again, and another command opened meanwhile: the toast offers
    // Adjust, which opens it again, set up afresh.
    harness.get_by_label("Try again Enter").click();
    harness.run_steps(2);
    open_panel(&mut harness, "Primitives");
    gate.wait();
    finish_job(&mut harness);
    harness.run_steps(2);
    assert!(harness.state().dialogs.is_open("Primitives"));
    harness.get_by_label("Adjust").click();
    harness.run_steps(2);
    assert!(harness.state().dialogs.is_open("Failing"));
    harness.get_by_label("Fail Enter");
    assert_eq!(harness.state().toasts.messages().len(), 2);

    // Help → Messages lists them.
    harness.state_mut().windows.messages = true;
    harness.run_steps(2);
    harness.get_by_label("Copy messages");
}

/// While a job runs, the instructions say editing is paused, and a key that
/// would change the scene (Select All, Undo) makes them flash, changing
/// nothing.
#[test]
fn the_instructions_flash_at_an_edit_while_a_job_runs() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
    let waits = std::sync::Arc::clone(&gate);
    harness
        .state_mut()
        .frame_actions
        .push(ToolAction::RunJob(Job {
            name: "Test Job".into(),
            handle: JobHandle::default(),
            work: Box::new(move |_: &gw_plugin_api::Progress| {
                waits.wait();
                Ok(JobOutput::default())
            }),
        }));
    harness.run_steps(2);
    let paused = "Editing is paused while Test Job runs.";
    harness.get_by_label(paused);
    assert!(harness.state().viewport.flash_since.is_none());
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    assert!(harness.state().viewport.flash_since.is_some());
    assert_eq!(selected(&harness), 0);
    shot(&mut harness, "instructions_flash");
    harness.state_mut().viewport.flash_since = None;
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert!(harness.state().viewport.flash_since.is_some());
    gate.wait();
    finish_job(&mut harness);
    harness.run_steps(2);
    assert!(harness.query_by_label(paused).is_none());
}

/// The top bar: Undo and Redo, with the history in Undo's dropdown, and the
/// file's name, with a dot while there are unsaved changes. Preferences
/// opens with Ctrl+,. In a narrow window the menus fold into ☰.
#[test]
fn the_top_bar_has_undo_the_history_and_the_file() {
    let Some(mut harness) = harness_with(grid_cloud()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.run_steps(2);
    let name = harness.state().project.file_name.clone();
    assert!(harness.query_by_label(&format!("{name} •")).is_none());
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    key(&mut harness, Key::H, Modifiers::NONE);
    harness.run_steps(2);
    assert_eq!(hidden(&harness), 10_000);
    harness.get_by_label(&format!("{name} •"));

    // The top bar's dropdown comes before any other.
    harness
        .get_all_by_label(gw_plugin_api::icons::CARET_DOWN)
        .next()
        .unwrap()
        .click();
    harness.run_steps(2);
    shot(&mut harness, "top_bar_history");
    harness.get_by_label("Original").click();
    harness.run_steps(2);
    assert_eq!(hidden(&harness), 0);
    assert_eq!(harness.state().history.undo_name(), None);

    key(&mut harness, Key::Comma, Modifiers::COMMAND);
    harness.run_steps(2);
    assert!(harness.state().windows.preferences);
    assert!(
        harness
            .query_all_by_label("Look smoothing")
            .next()
            .is_some()
    );
    shot(&mut harness, "preferences");
    key(&mut harness, Key::Comma, Modifiers::COMMAND);
    harness.run_steps(2);

    harness.set_size(egui::vec2(600.0, 700.0));
    harness.run_steps(3);
    assert!(harness.query_by_label("File").is_none());
    harness.get_by_label(gw_plugin_api::icons::LIST).click();
    harness.run_steps(2);
    harness.get_by_label_contains("Help");
    shot(&mut harness, "top_bar_narrow");
}

/// A command's setting off its default has ↺, which sets it back; one the
/// panel holds to the scene (Decimate's count, to the splats there are) is
/// at its default when it's as close to it as it can be.
#[test]
fn a_command_setting_resets_to_its_default() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    open_panel(&mut harness, "Decimate");
    assert!(harness.query_by_label("Reset Keep").is_none());
    harness.get_by_label("Count").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Reset Count").is_none());
    harness.get_by_label("Reset Keep").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Reset Keep").is_none());
    assert!(harness.query_by_label("Share").is_some(), "back to a share");
}

/// Checkboxes on lines of their own name their ↺ for themselves, so two
/// changed on one panel can be told apart.
#[test]
fn a_command_checkbox_resets_by_its_own_name() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    open_panel(&mut harness, "Splats to Mesh");
    harness.get_by_label("Unlit").click();
    harness.get_by_label("Hide the splats").click();
    harness.run_steps(2);
    harness.get_by_label("Reset Unlit").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Reset Unlit").is_none());
    assert!(harness.query_by_label("Reset Hide the splats").is_some());
}

/// A mesh primitive can't take its splats' default color (Texture): its own
/// default is what it falls back to, so the color has no ↺ for it, and back
/// to splats the choice is still Texture.
#[test]
fn a_mesh_primitive_color_is_at_its_default() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    open_panel(&mut harness, "Primitives");
    harness.get_by_label("Mesh").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Reset Color").is_none());
    harness.get_by_label("Reset Make").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Reset Make").is_none());
    assert!(harness.query_by_label("Reset Color").is_none());
}
