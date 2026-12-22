//! The app's shell: menus, windows, the palette, themes, the welcome screen,
//! shortcuts, toasts, the top bar, the UI state saved between sessions.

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
    // It opens on the plugins installed, which can be installed from there;
    // the built-in ones are on a tab of their own.
    #[cfg(feature = "wasm-plugins")]
    {
        harness.get_by_label("Install plugin…");
        harness.get_by_label("Built-in").click();
        harness.run_steps(2);
    }
    // Each built-in feature is a plugin of its own, listed by name.
    harness.get_by_label("Selection Tools");
    harness.get_by_label("Edit Menu");
    // A search leaves out the plugins whose names, and the names of what
    // they add, don't hold it.
    harness.state_mut().plugins.window.search = "box SELECT".into();
    harness.run_steps(2);
    harness.get_by_label("Selection Tools");
    assert!(harness.query_by_label("Edit Menu").is_none());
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
        .insert("panel/some.one/elsewhere".into(), "kept".into());
    let brush = app
        .registry
        .tools_mut()
        .iter_mut()
        .find(|t| t.about().name == "Brush Select")
        .expect("brush");
    brush.load_settings("40");
    let mut storage = MemoryStorage::default();
    eframe::App::save(app, &mut storage);
    let saved: Persisted = eframe::get_value(&storage, STORAGE_KEY).expect("saved");
    let settings = saved.item_settings.0.expect("settings");
    assert_eq!(settings["tool/gausswerk.select/brush-select"], "40");
    assert_eq!(settings["panel/some.one/elsewhere"], "kept");
    assert!(settings.contains_key("tool/gausswerk.paint/paint"));
}

/// Before a file is open, the viewport says how to open one and lists the
/// recent files; one that's gone is said so and dropped.
#[test]
fn the_welcome_screen_opens_files() {
    let mut harness = or_skip!(empty_harness());
    let gone = temp_path("gone").join("scan.ply");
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
    let mut harness = or_skip!(harness());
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

#[test]
fn the_command_palette_finds_tools_panels_and_menu_items() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
    // A tool by its initials.
    run_from_palette(&mut harness, "bs");
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Box Select")
    );
    // A page by its name, and a command by a keyword.
    run_from_palette(&mut harness, "history");
    assert_eq!(
        harness.state().command_panel.page(),
        Some(&column::Page::History)
    );
    run_from_palette(&mut harness, "reduce");
    assert!(
        harness
            .state()
            .command_panel
            .is_open("gausswerk.decimate/decimate")
    );
    // A menu item, by words of its name; it's remembered as recent.
    run_from_palette(&mut harness, "select all");
    assert_eq!(selected(&harness), 10_000);
    assert_eq!(
        harness.state().palette.recent[0],
        "menu/gausswerk.edit-menu/select-all"
    );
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
    let mut harness = or_skip!(harness_with(grid_cloud()));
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
        harness.state().session.history().undo_name(),
        Some("Unhide All"),
        "one undo step"
    );
}

#[test]
fn every_theme_renders() {
    let mut harness = or_skip!(harness());
    for theme in crate::theme::Theme::ALL {
        set_theme(&mut harness, theme);
        harness.step();
        shot(&mut harness, &format!("theme_{}", theme.label()));
    }
}

/// The selection shows in the theme's color, or in the user's own, which
/// stays through a change of theme, is remembered, and goes with the reset
/// button in Preferences.
#[test]
fn the_selection_color_is_a_preference() {
    use crate::theme::Theme;
    let mut harness = or_skip!(harness());
    let center = harness.state().viewport.rect.center();
    harness.state_mut().run_menu_item("Select All");
    settle(&mut harness);
    let floating = pixel_at(&mut harness, center);
    set_theme(&mut harness, Theme::Graphite);
    harness.run_steps(2);
    let graphite = pixel_at(&mut harness, center);
    assert!(
        floating[0] > floating[1] + 30 && graphite[1] > graphite[0] + 30,
        "{floating:?}, {graphite:?}"
    );

    let red = egui::Color32::from_rgb(255, 0, 0);
    let appearance = &mut harness.state_mut().appearance;
    appearance.set_own_selection_color(Some(red));
    harness.run_steps(2);
    let own = pixel_at(&mut harness, center);
    assert!(own[0] > own[1] + 50 && own[0] > own[2] + 50, "{own:?}");
    set_theme(&mut harness, Theme::Floating);
    assert_eq!(harness.state().appearance.selection_color(), red);
    let saved = harness.state_mut().persisted();
    assert_eq!(saved.selection_color.0, Some(Some([255, 0, 0])));

    key(&mut harness, Key::Comma, Modifiers::COMMAND);
    harness.run_steps(2);
    shot(&mut harness, "selection_color");
    harness.get_by_label("Reset Selection color").click();
    harness.run_steps(2);
    let theme_s = Theme::Floating.selection_color();
    assert_eq!(harness.state().appearance.selection_color(), theme_s);
    assert!(harness.query_by_label("Reset Selection color").is_none());

    harness.state_mut().restore(saved);
    assert_eq!(harness.state().appearance.selection_color(), red);
}

/// Preferences sets how opaque the Floating theme's cards are; the other
/// themes' panels stay opaque, and it's remembered.
#[test]
fn the_cards_opacity_is_a_preference() {
    let mut harness = or_skip!(harness());
    let fill = |harness: &Harness<'_, GausswerkApp>| {
        harness
            .ctx
            .global_style()
            .visuals
            .panel_fill
            .to_srgba_unmultiplied()[3]
    };
    let default = fill(&harness);
    assert_eq!(default, 204);
    key(&mut harness, Key::Comma, Modifiers::COMMAND);
    harness.run_steps(2);
    // The slider, focused, steps with the arrow keys.
    let slider = |harness: &Harness<'_, GausswerkApp>| {
        harness
            .get_by_role_and_label(egui::accesskit::Role::Slider, "Panel opacity")
            .rect()
    };
    let at = slider(&harness);
    click_at(&mut harness, at.left_center() + egui::vec2(2.0, 0.0));
    harness.step();
    let least = harness.state().appearance.card_opacity();
    assert!(least < 0.6, "{least}");
    assert!(fill(&harness) < default);
    shot(&mut harness, "cards_opacity");

    // Saved, and kept in range when read back.
    let saved = harness.state_mut().persisted();
    assert_eq!(saved.card_opacity.0, Some(least));
    let odd = persisted::Persisted {
        card_opacity: 7.0.into(),
        ..Default::default()
    };
    harness.state_mut().restore(odd);
    assert_eq!(harness.state().appearance.card_opacity(), 1.0);

    harness.state_mut().restore(saved);
    set_theme(&mut harness, crate::theme::Theme::Graphite);
    assert_eq!(fill(&harness), 255);
    set_theme(&mut harness, crate::theme::Theme::Floating);
    assert!(fill(&harness) < default);
}

/// A file that doesn't open says which and why; its folder and the system's
/// error code are under Details, in the toast and in Help → Messages. A
/// warning stays until it's closed too.
#[test]
fn an_errors_details_are_a_click_away() {
    let mut harness = or_skip!(harness());
    let path = temp_path("not_there.ply");
    let ctx = harness.ctx.clone();
    let loader = &mut harness.state_mut().loader;
    loader.load_path(&ctx, path.clone(), LoadMode::Open);
    finish_files(&mut harness);
    harness.run_steps(2);
    let said = harness.state().toasts.texts().join("\n");
    let name = path.file_name().unwrap().to_string_lossy();
    assert!(
        said.starts_with(&format!("Couldn't open {name}: ")),
        "{said}"
    );
    assert!(!said.contains("os error"), "{said}");

    let folder = path.parent().unwrap().display().to_string();
    assert!(harness.query_by_label_contains(&folder).is_none());
    harness.get_by_label("Details").click();
    harness.run_steps(2);
    harness.get_by_label_contains(&folder);
    harness.get_by_label_contains("os error");
    shot(&mut harness, "toast_details");
    harness.get_by_label("Hide details").click();
    harness.run_steps(2);
    assert!(harness.query_by_label_contains(&folder).is_none());

    let app = harness.state_mut();
    app.notify(gw_plugin_api::Notice::Warning, "Only half of it fits.");
    app.windows.messages = true;
    // Well past a passing notice's time.
    harness.run_steps(400);
    assert_eq!(harness.state().toasts.texts().len(), 2);
    assert_eq!(
        harness.query_all_by_label("Only half of it fits.").count(),
        2
    );
    harness.get_by_label_contains(&folder);
    shot(&mut harness, "messages");
}

/// There's no Navigate tool: the app starts on Box Select, and the camera
/// moves with the other buttons.
#[test]
fn the_app_starts_on_box_select() {
    let mut harness = or_skip!(harness());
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
    let mut harness = or_skip!(harness());
    for theme in [crate::theme::Theme::Graphite, crate::theme::Theme::Floating] {
        set_theme(&mut harness, theme);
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
        // The tools rail stays.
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
    let mut harness = or_skip!(harness_with(holed_surface()));
    // In the Floating theme, which shows the job in the tray.
    let theme = crate::theme::Theme::Floating;
    set_theme(&mut harness, theme);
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

/// The top bar: Undo and Redo, with the history in Undo's dropdown, and the
/// file's name, with a dot while there are unsaved changes. Preferences
/// opens with Ctrl+,. In a narrow window the menus fold into ☰.
#[test]
fn the_top_bar_has_undo_the_history_and_the_file() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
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
    assert_eq!(harness.state().session.history().undo_name(), None);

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
