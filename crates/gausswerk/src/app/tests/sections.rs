//! The column: properties as rows of the active object's sections, pages,
//! the Scene object, the outliner's divider, the options and view bars.

use super::*;
use crate::app::viewport_area::EDGE_MARGIN;

/// The context area holds the active layer's sections as rows that can be
/// read closed, one open at a time (the first, until one is picked), each
/// kind of layer keeping its own. Asking for one opens it. The layer's
/// header is under the layer list.
#[test]
fn properties_are_rows_of_the_active_layers_sections() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
    harness.run_steps(2);
    assert!(harness.state().command_panel.page().is_none());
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
/// as far from the top bar and the window's edge as the column does. The
/// top bar runs along the window's top, its menus a gap in from its side.
#[test]
fn the_bars_keep_the_columns_gap() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
    harness.run_steps(2);
    assert!(harness.state().appearance.theme.floating());
    let screen = harness.ctx.content_rect();
    let view = harness.state().viewport.rect;
    let gap = f32::from(Theme::floating_gap());
    assert_eq!(EDGE_MARGIN, gap);
    assert!((view.left() - screen.left()).abs() < 0.5, "{view:?}");
    assert!((view.bottom() - screen.bottom()).abs() < 0.5, "{view:?}");
    assert!((area(&harness, "rail").left() - view.left() - gap).abs() < 0.5);
    assert!((area(&harness, "tool options").top() - view.top() - gap).abs() < 0.5);
    assert!((view.right() - area(&harness, "view bar").right() - gap).abs() < 0.5);
    let file = harness.get_by_label("File").rect();
    assert!((file.left() - screen.left() - gap).abs() < 0.5, "{file:?}");
    assert!(file.top() - screen.top() < gap, "{file:?}");
}

/// The column's context area shows the sections until a page or a command
/// opens in their place: from a menu, the palette or a plugin.
/// Closing it, or asking for a section, brings the sections back. While the
/// panels are hidden, what's open floats as a window.
#[test]
fn pages_open_in_place_of_the_sections() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
    harness.run_steps(2);
    harness.get_by_label("Uniform scale");
    harness.get_by_label("Edit").click();
    harness.run_steps(2);
    harness.get_by_label("History").click();
    harness.run_steps(3);
    assert_eq!(
        harness.state().command_panel.page(),
        Some(&column::Page::History)
    );
    harness.get_by_label("Original");
    assert!(harness.query_by_label("Uniform scale").is_none());
    shot(&mut harness, "column_page");
    // × goes back to the sections.
    harness.get_by_label(gw_plugin_api::icons::X).click();
    harness.run_steps(2);
    assert!(harness.state().command_panel.page().is_none());
    harness.get_by_label("Uniform scale");

    // A command opens over the viewport, and the sections stay; a page
    // asked for then opens beside it, a section brings the sections back.
    open_panel(&mut harness, "Decimate");
    assert!(
        harness
            .state()
            .command_panel
            .is_open("gausswerk.decimate/decimate")
    );
    harness.get_by_label("Uniform scale");
    shot(&mut harness, "command_panel");
    harness.state_mut().show_page(column::Page::History);
    harness.run_steps(2);
    assert!(
        harness
            .state()
            .command_panel
            .is_open("gausswerk.decimate/decimate")
    );
    run_from_palette(&mut harness, "relit");
    harness.run_steps(2);
    assert!(harness.state().command_panel.page().is_none());
    assert!(
        harness
            .state()
            .command_panel
            .is_open("gausswerk.decimate/decimate")
    );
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
    let mut harness = or_skip!(harness_with(grid_cloud()));
    key(&mut harness, Key::A, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 10_000);
    harness
        .get_by_label(&format!("{}  Scene", icons::GLOBE_HEMISPHERE_WEST))
        .click();
    harness.run_steps(2);
    assert_eq!(selected(&harness), 0);
    assert_eq!(
        harness.state().session.shared.active_object,
        Some(gw_plugin_api::ActiveObject::Scene)
    );
    key(&mut harness, Key::A, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 10_000);
    assert_eq!(
        harness.state().session.shared.active_object,
        Some(gw_plugin_api::ActiveObject::Layer(0))
    );
}

/// The Scene is the tree's first row: picking it shows what it holds and
/// its lighting sections. Asking for one of them from a layer picks the
/// Scene, and a layer's Light leads to it.
#[test]
fn the_scene_holds_the_lighting() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
    let scene = |h: &Harness<'_, GausswerkApp>| {
        h.state().session.shared.active_object == Some(gw_plugin_api::ActiveObject::Scene)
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
    let mut harness = or_skip!(harness_with(grid_cloud()));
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
    // Double-click: it fits again.
    double_click(&mut harness, moved.center());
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
    assert_eq!(column::outliner(&panels), Some("gausswerk.layers/layers"));
    let pages = column::pages(&panels);
    assert_eq!(pages[0], column::Page::History);
    let has = |id: &str| pages.contains(&column::Page::Panel(id.into()));
    assert!(column::is_command(&panels, "gausswerk.decimate/decimate"));
    assert!(!has("gausswerk.decimate/decimate"));
    assert!(column::is_section(&panels, "gausswerk.transform/placement"));
    assert!(!has("gausswerk.transform/placement"));
    assert!(!has("gausswerk.layers/layers"));
    // The Scene's lighting is sections of the Scene.
    assert!(column::is_section(&panels, "gausswerk.lighting/sun"));
    assert!(!has("gausswerk.lighting/sun"));
}

/// The options bar holds only the active tool's options; the view bar,
/// at the viewport's other corner, the view's toggles (the View menu has
/// them too); the rails only the tools' and commands' buttons.
#[test]
fn the_options_bar_holds_the_tools_options_and_the_view_bar_the_views() {
    let mut harness = or_skip!(harness());
    harness.run_steps(2);
    for gone in ["Camera options", "Frame scene (Home)"] {
        assert!(harness.query_by_label(gone).is_none(), "{gone}");
    }
    let (options, view_bar, view) = (
        area(&harness, "tool options"),
        area(&harness, "view bar"),
        harness.state().viewport.rect,
    );
    // At the viewport's top, right of the tools rail, and in its top right
    // corner, apart.
    let rail = area(&harness, "rail");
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
    let whole = harness
        .state()
        .session
        .shared
        .selection_settings
        .whole_gaussian;
    let toggle = harness.get_by_label("Whole Gaussian");
    assert!(options.contains_rect(toggle.rect()));
    toggle.click();
    harness.step();
    assert_ne!(
        harness
            .state()
            .session
            .shared
            .selection_settings
            .whole_gaussian,
        whole
    );
    // The view bar's toggle, and the View menu's.
    let grid = harness.state().session.shared.view_settings.grid;
    harness.get_by_label("Grid").click();
    harness.step();
    assert_ne!(harness.state().session.shared.view_settings.grid, grid);
    shot(&mut harness, "options_bar");
    harness.get_by_label("View").click();
    harness.run_steps(2);
    // (In the menu, drawn after the view bar.)
    harness.get_all_by_label("Grid").last().unwrap().click();
    harness.step();
    assert_eq!(harness.state().session.shared.view_settings.grid, grid);
}
