//! Panels drawn from the widgets a plugin lists: sliders, histograms, images
//! and plots, slow work, drawing in the scene, settings.

use gw_plugin_api::gw_core::Edit;
use gw_plugin_api::{AppliesTo, CommandAction, Panel, PanelKind, RunState, SectionGroup};

use super::*;

#[test]
fn a_panel_is_drawn_from_the_widgets_the_plugin_lists() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let panels: Vec<_> = plugin.panels().map(|(_, title)| title.to_owned()).collect();
    assert_eq!(panels[0], "Opacity Filter");
    let mut harness = harness(App::new(plugin, "Opacity Filter"));
    harness.run();
    // Counted in the plugin: every third splat is faint, but splat 0 is
    // hidden.
    harness.get_by_label("49,999 of 149,999 splats below");
    // Where they are, as an image the plugin made.
    harness.get_by_label("Where the splats below are");
    assert_eq!(textures(&harness, "Opacity Filter").len(), 1);

    harness.get_by_label("Show").click();
    harness.run();
    let colors = harness.state().actions.iter().find_map(|a| match a {
        ToolAction::SetSplatColors { colors, .. } => Some(colors.clone()),
        _ => None,
    });
    let colors = colors.flatten().expect("the preview's colors");
    assert_eq!(colors.params[0][0], 0.1);
}

/// Runs `f` on the Opacity Filter, with the context the app lends it.
fn with_filter<R>(app: &mut App, f: impl FnOnce(&mut dyn Panel, &mut EditorContext<'_>) -> R) -> R {
    let App {
        registry,
        doc,
        actions,
        ..
    } = app;
    let mut panels = registry.panels_mut().iter_mut();
    let filter = panels.find(|p| p.about().name == "Opacity Filter").unwrap();
    with_context(doc, actions, |mut ctx| f(filter.as_mut(), &mut ctx))
}

/// Its main action, as the app asks for it.
fn filter_action(app: &mut App) -> Option<CommandAction> {
    with_filter(app, |filter, ctx| filter.action(ctx))
}

#[test]
fn a_command_says_its_action_and_runs_it() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Opacity Filter"));
    let kind = with_filter(harness.state_mut(), |filter, _| filter.about().kind);
    assert_eq!(kind, PanelKind::Command(Role::Select));
    harness.run();
    let action = filter_action(harness.state_mut()).expect("an action");
    assert_eq!(action.label, "Select");
    assert_eq!(action.outcome, "49,999 splats");
    assert_eq!(action.why_not, None);

    // Its answer comes to the frame hook: the app waits for it.
    let app = harness.state_mut();
    with_filter(app, |filter, ctx| filter.run_action(ctx));
    let state = |app: &mut App| with_filter(app, |filter, _| filter.run_state());
    assert_eq!(state(app), RunState::Working);
    harness.run();
    let app = harness.state_mut();
    assert_eq!(state(app), RunState::Made);
    app.apply_edits();
    assert_eq!(app.doc.selected_count(), 49_999);

    // With none that faint it says why not, but for a document it wasn't
    // drawn with (Update's, its result undone) only running it can tell.
    with_filter(app, |filter, _| {
        filter.load_settings("1 0.001 0 0 1 0 0");
    });
    harness.run();
    let app = harness.state_mut();
    let why_not = filter_action(app).unwrap().why_not;
    assert_eq!(
        why_not.as_deref(),
        Some("No splat is less opaque than this.")
    );
    let other = Edit::SetPluginData {
        key: "test/other".into(),
        layer: None,
        value: Some("changed".into()),
    };
    make(Named::new("Other", other, &app.doc), &mut app.doc);
    assert_eq!(filter_action(app).unwrap().why_not, None);
}

/// Whether `widget` is the Opacity Filter's count.
fn is_count(widget: &Widget) -> bool {
    matches!(widget.kind, WidgetKind::Text)
        && (widget.label.ends_with("splats below") || widget.label == "Not counted")
}

/// Values are lines, as the built-in panels': the label first, a choice's options
/// side by side, and ↺ on a value that isn't its default, which the plugin
/// puts back.
#[test]
fn values_are_lines_with_a_reset() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Opacity Filter"));
    harness.run();
    let label = harness.get_by_label("Selection").rect();
    let options = ["Set", "Add", "Subtract"].map(|o| harness.get_by_label(o).rect());
    assert!(label.right() <= options[0].left(), "{label} {options:?}");
    for (left, right) in [(0, 1), (1, 2)] {
        assert!(options[left].right() <= options[right].left() + 0.5);
        assert_eq!(options[left].top(), options[right].top());
    }
    assert!(harness.query_by_label("Reset Selection").is_none());

    harness.get_by_label("Add").click();
    harness.run();
    harness.get_by_label("Reset Selection").click();
    harness.run();
    assert!(harness.query_by_label("Reset Selection").is_none());
    let saved = harness.state_mut().registry.save_settings();
    let mine = &saved["panel/gausswerk.example/filter"];
    assert!(mine.starts_with("1 0.1 0 0 "), "{mine}");

    // An option says what it does.
    harness.get_by_label("Subtract").hover();
    harness.run_steps(30);
    harness.get_by_label("Takes them out of the selection.");
}

/// A greyed-out widget shows its tooltip, which may say why it is.
#[test]
fn a_greyed_out_widget_says_why() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Opacity Filter"));
    harness.run();
    // Its line is indented under Show's, whose option it is; its value is
    // where the other lines' are.
    let left = |label| harness.get_by_label(label).rect().left();
    assert!(left("Color") > left("Show") + 5.0);
    let x = left("Set") + 25.0;
    let y = harness.get_by_label("Color").rect().center().y;
    harness.hover_at(egui::pos2(x, y));
    harness.run_steps(30);
    harness.get_by_label("What Show draws them in: turn it on first.");
}

/// While edits can't be made its widgets are greyed out, saying why.
#[test]
fn a_panel_says_why_edits_wait() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Opacity Filter"));
    harness.run();
    harness.state_mut().busy.saving = true;
    harness.run();
    harness.get_by_label("Subtract").hover();
    harness.run_steps(30);
    harness.get_by_label("Wait for the project to be saved.");
    harness.get_by_label("Subtract").click();
    harness.run();
    assert!(harness.query_by_label("Reset Selection").is_none());
}

#[test]
fn items_are_found_by_the_keywords_they_set() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut panels = registry.panels_mut().iter_mut();
    let filter = panels.find(|p| p.about().name == "Opacity Filter").unwrap();
    assert_eq!(filter.about().keywords, ["transparent", "faint"]);
    let mut tools = registry.tools_mut().iter_mut();
    let erase = tools.find(|t| t.about().name == "Erase Brush").unwrap();
    assert_eq!(erase.about().keywords, ["rubber", "remove"]);
    let mut items = registry.menu_items_mut().iter_mut();
    let faint = items.find(|m| m.about().id == "delete-faint").unwrap();
    assert_eq!(faint.about().keywords, ["clean", "transparent"]);
}

#[test]
fn a_slider_previews_while_dragged_and_counts_when_let_go() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let doc = document();
    let drag = |value: f64, done: bool| Event {
        id: "threshold".into(),
        value: Value::Number(value),
        done,
        held: egui::Modifiers::NONE,
    };
    let count = |plugin: &WasmPlugin| {
        let widgets = plugin.view("filter", &doc).unwrap();
        check(&widgets).unwrap();
        let count = widgets.into_iter().find(is_count).unwrap();
        (count.label, count.enabled)
    };
    assert_eq!(count(&plugin).0, "49,999 of 149,999 splats below");

    let show = Event {
        id: "preview".into(),
        value: Value::Toggled(true),
        done: true,
        held: egui::Modifiers::NONE,
    };
    plugin.update("filter", &show, &doc).unwrap();
    // Recolored as the slider moves; the count waits (greyed out).
    let actions = plugin
        .update("filter", &drag(0.001, false), &doc)
        .unwrap()
        .actions;
    assert!(matches!(&actions[..], [Action::SetSplatColors(Some(_))]));
    assert_eq!(
        count(&plugin),
        ("49,999 of 149,999 splats below".into(), false)
    );
    plugin.update("filter", &drag(0.001, true), &doc).unwrap();
    assert_eq!(count(&plugin), ("0 of 149,999 splats below".into(), true));
}

#[test]
fn the_histogram_stays_greyed_out_while_its_count_is_out_of_date() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut doc = document();
    let histogram = |doc: &Document| {
        let widgets = plugin.view("filter", doc).unwrap();
        check(&widgets).unwrap();
        let histogram = widgets.into_iter().find(|w| w.id == "histogram");
        histogram.map(|w| w.enabled)
    };
    assert_eq!(histogram(&doc), Some(true));
    // While the slider is dragged the count waits, and so does the
    // histogram if the document changes meanwhile (as it does for a cloud
    // too large to count in `view`): it's shown greyed out, not dropped.
    let drag = |done| Event {
        id: "threshold".into(),
        value: Value::Number(0.05),
        done,
        held: egui::Modifiers::NONE,
    };
    plugin.update("filter", &drag(false), &doc).unwrap();
    doc.set_flags(&[1], SplatState::SELECTED, true);
    assert_eq!(histogram(&doc), Some(false));
    plugin.update("filter", &drag(true), &doc).unwrap();
    assert_eq!(histogram(&doc), Some(true));
}

#[test]
fn a_panel_is_asked_for_its_widgets_again_only_after_a_change() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Views"));
    harness.run();
    harness.run_steps(5);
    harness.get_by_label("Viewed 1 times");
    harness.get_by_label("Again").click();
    harness.run();
    harness.get_by_label("Viewed 2 times");
    // An edit, an undo or another file (any change to a layer bumps the
    // revision).
    harness.state_mut().doc.layer_mut(0);
    harness.run();
    harness.get_by_label("Viewed 3 times");
}

#[test]
fn widgets_that_cant_be_drawn_are_turned_away() {
    let widget = |id: &str, kind| Widget {
        id: id.into(),
        label: String::new(),
        hint: None,
        enabled: true,
        reset: None,
        menu: gw_plugin_wasm::WidgetMenu::None,
        kind,
    };
    let (row, end) = (
        || widget("", WidgetKind::Row),
        || widget("", WidgetKind::End),
    );
    let button = |id| widget(id, WidgetKind::Button(None));
    assert!(check(&[row(), button("a"), end()]).is_ok());
    assert!(check(&[row(), button("a")]).is_err(), "not closed");
    assert!(check(&[button("a"), end()]).is_err(), "nothing to close");
    assert!(
        check(&[button("a"), button("a")]).is_err(),
        "the same id twice"
    );
    let slider = |min, max| {
        widget(
            "s",
            WidgetKind::Slider(gw_plugin_wasm::Slider {
                value: 0.5,
                min,
                max,
                logarithmic: false,
                step: None,
                decimals: None,
                suffix: String::new(),
            }),
        )
    };
    assert!(check(&[slider(0.0, 1.0)]).is_ok());
    assert!(check(&[slider(1.0, 0.0)]).is_err());
    assert!(check(&[slider(0.0, f64::NAN)]).is_err());

    // A plugin's: the panel says why instead.
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Unclosed Row"));
    harness.run();
    harness.get_by_label("a row, collapsing group, branch or menu without an `end`");
}

#[test]
#[cfg_attr(wcmp, ignore = "calls can't be stopped on wcmp")]
fn an_endless_view_switches_the_plugin_off() {
    let limits = Limits {
        time: Duration::from_secs(1),
        ..limits()
    };
    let Some(plugin) = load_tests(limits) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Slow View"));
    harness.run();
    // Stopped at its limit, or the frame would never end: "The plugin
    // stopped: … wasm trap: interrupt".
    harness.get_by_label_contains("The plugin stopped");
    harness.get_by_label_contains("interrupt");
    let App { registry, doc, .. } = harness.state_mut();
    assert!(
        run_in_app(registry, "Select Splat 1", doc).is_none(),
        "its menu items are greyed out too"
    );
}

#[test]
fn a_panel_leaves_slow_work_for_update() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    // Past what the example counts in `view` (2M splats).
    let n = 2_000_001;
    let mut cloud = SplatCloud::with_capacity(n, 0);
    cloud.positions.resize(n, [0.0; 3]);
    cloud.scales.resize(n, [-3.0; 3]);
    cloud.rotations.resize(n, [1.0, 0.0, 0.0, 0.0]);
    cloud.opacities.resize(n, -5.0);
    cloud.sh_dc.resize(n, [0.0; 3]);
    let doc = Document::new(cloud, "large");
    let ids = |plugin: &WasmPlugin| -> Vec<(String, String)> {
        let widgets = plugin.view("filter", &doc).unwrap();
        widgets.into_iter().map(|w| (w.id, w.label)).collect()
    };
    // The count is a text, which has no id.
    let count = |label: &str| (String::new(), label.to_owned());
    let before = ids(&plugin);
    assert!(before.contains(&count("Not counted")));
    assert!(before.iter().any(|(id, _)| id == "recount"));
    let click = Event {
        id: "recount".into(),
        value: Value::Clicked,
        done: true,
        held: egui::Modifiers::NONE,
    };
    plugin.update("filter", &click, &doc).unwrap();
    let after = ids(&plugin);
    assert!(after.contains(&count("2,000,001 of 2,000,001 splats below")));
    assert!(!after.iter().any(|(id, _)| id == "recount"));
}

#[test]
fn a_panel_draws_in_the_scene_while_its_plugin_says_so() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut app = App::new(plugin, "Opacity Filter");
    // The layer moved up by 10: overlays are in world space.
    app.doc.layer_mut(0).transform = Trs {
        translation: Vec3::new(0.0, 10.0, 0.0),
        ..Trs::IDENTITY
    };
    let mut harness = harness(app);
    harness.run();
    assert!(harness.state().scene.is_empty(), "nothing until previewing");

    harness.get_by_label("Show").click();
    harness.run();
    let lines = &harness.state().scene.lines;
    // A box around the faint splats: splats 3 to 149,997 along x.
    assert_eq!(lines.len(), 12);
    let xs = lines.iter().flat_map(|l| [l.a.x, l.b.x]);
    let (min, max) = xs.fold((f32::MAX, f32::MIN), |(lo, hi), x| (lo.min(x), hi.max(x)));
    assert_eq!((min, max), (3.0, 149_997.0));
    assert!(lines.iter().all(|l| l.a.y == 10.0 && l.b.y == 10.0));
    assert_eq!(lines[0].color, [255, 38, 26, 255]);

    harness.get_by_label("Show").click();
    harness.run();
    assert!(harness.state().scene.is_empty());
}

#[test]
fn a_panels_settings_are_kept_between_sessions() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut first = harness(App::new(plugin, "Opacity Filter"));
    first.run();
    first.get_by_label("Show").click();
    first.run();
    let saved = first.state().registry.save_settings();
    let mine = &saved["panel/gausswerk.example/filter"];
    assert!(mine.starts_with("1 0.1 0 1 "), "{mine}");

    // The next session: a new instance of the plugin, with the settings.
    let mut registry = Registry::default();
    registry.register(load(limits()).unwrap());
    registry.load_settings(&saved);
    let mut next = harness(App {
        registry,
        ..App::new(load(limits()).unwrap(), "Opacity Filter")
    });
    next.run();
    assert_eq!(next.state().scene.lines.len(), 12, "previewing again");

    // Settings it doesn't understand are left alone.
    let plugin = load(limits()).unwrap();
    let mut registry = Registry::default();
    registry.register(plugin);
    let garbled = [(
        "panel/gausswerk.example/filter".to_owned(),
        "9 x".to_owned(),
    )]
    .into();
    registry.load_settings(&garbled);
    let mut other = harness(App {
        registry,
        ..App::new(load(limits()).unwrap(), "Opacity Filter")
    });
    other.run();
    assert!(other.state().scene.is_empty());
}

#[test]
fn a_panels_view_and_events_go_by_its_id() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let doc = document();
    let widgets = plugin.view("views", &doc).unwrap();
    check(&widgets).unwrap();
    assert!(matches!(widgets[1].kind, WidgetKind::Button(_)));
    let again = Event {
        id: "again".into(),
        value: Value::Clicked,
        done: true,
        held: egui::Modifiers::NONE,
    };
    assert!(
        plugin
            .update("views", &again, &doc)
            .unwrap()
            .actions
            .is_empty()
    );
    // A panel it doesn't have isn't asked about.
    let Err(CallError::Plugin(e)) = plugin.view("nothing", &doc) else {
        panic!("no panel");
    };
    assert_eq!(e, "no panel nothing");
}

/// The ids of the textures of panel `panel`'s pictures (named by its title,
/// `/`, the picture's number).
fn textures<S>(harness: &Harness<'_, S>, panel: &str) -> Vec<egui::TextureId> {
    let manager = harness.ctx.tex_manager();
    let manager = manager.read();
    let prefix = format!("{panel}/");
    let named = manager
        .allocated()
        .filter(|(_, meta)| meta.name.starts_with(&prefix));
    named.map(|(id, _)| *id).collect()
}

#[test]
fn new_widgets_are_drawn_and_send_events() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "New Widgets"));
    harness.run();
    harness.get_by_label("4 by 4 pixels");
    harness.get_by_label("Checkerboard");
    harness.get_by_label("Curve");
    assert_eq!(textures(&harness, "New Widgets").len(), 1);
    // The curve, in its color: one path through its five points.
    let green = egui::Color32::from_rgb(51, 204, 77);
    let curves = harness.output().shapes.iter().filter(|clipped| {
        matches!(&clipped.shape, egui::Shape::Path(path)
            if path.points.len() == 5 && path.stroke.color == egui::epaint::ColorMode::Solid(green))
    });
    assert_eq!(curves.count(), 1);
    let progress = harness.get_by_role(egui::accesskit::Role::ProgressIndicator);
    assert_eq!(progress.accesskit_node().numeric_value(), Some(25.0));

    // A number dragged: events while it moves, a last one when let go.
    // The first of the number and the stepped slider.
    let number = harness
        .get_all_by_role(egui::accesskit::Role::SpinButton)
        .next()
        .unwrap();
    let from = number.rect().center();
    harness.drag_at(from);
    harness.run();
    harness.hover_at(from + egui::vec2(20.0, 0.0));
    harness.run();
    harness.get_by_label_contains(", not done");
    harness.drop_at(from + egui::vec2(20.0, 0.0));
    harness.run();
    harness.get_by_label_contains(", done");
    assert!(
        harness.query_by_label("amount 2.5, done").is_none(),
        "moved"
    );

    // Text typed over several lines: done once the field is left.
    harness
        .get_by_role(egui::accesskit::Role::MultilineTextInput)
        .focus();
    harness.run();
    harness
        .get_by_role(egui::accesskit::Role::MultilineTextInput)
        .type_text("a\nb");
    harness.run();
    harness.get_by_label("notes \"a\\nb\", not done");
    harness.key_press(egui::Key::Escape);
    harness.run();
    harness.get_by_label("notes \"a\\nb\", done");
}

#[test]
fn an_image_hears_the_pointer_and_fills_the_panel() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "New Widgets"));
    harness.run();
    let image = harness.get_by_label("Checkerboard").rect();
    let line = harness.get_by_label("Curve").rect();
    assert!((image.width() - line.width()).abs() < 0.5, "{image} {line}");
    assert!((image.height() - 32.0).abs() < 0.5, "{image}");

    // Pressed, dragged past its right edge and let go.
    let at = |x: f32, y: f32| image.min + egui::vec2(x, y) * image.size();
    harness.drag_at(at(0.25, 0.5));
    harness.run();
    harness.get_by_label("checker 0.25 0.50 from 0.25 0.50, 0 clicks, not done");
    harness.hover_at(at(1.5, 0.5));
    harness.run();
    harness.get_by_label("checker 1.50 0.50 from 0.25 0.50, 0 clicks, not done");
    harness.drop_at(at(1.5, 0.5));
    harness.run();
    harness.get_by_label("checker 1.50 0.50 from 0.25 0.50, 0 clicks, done");

    // Clicked, twice: the second makes a double click, however long the
    // harness's frames take.
    (harness.ctx).options_mut(|o| o.input_options.max_double_click_delay = 60.0);
    for clicks in 1..=2 {
        harness.drag_at(at(0.5, 0.25));
        harness.drop_at(at(0.5, 0.25));
        harness.run();
        harness.get_by_label(&format!(
            "checker 0.50 0.25 from 0.50 0.25, {clicks} clicks, done"
        ));
    }
}

/// The filter's threshold dragged on its histogram, a plot, in the plot's own
/// values.
#[test]
fn a_plot_hears_the_pointer_in_its_axes_values() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let doc = document();
    let drag = |x: f64, done: bool| Event {
        id: "histogram".into(),
        value: Value::Pointed(Pointed {
            at: (x, 0.0),
            pressed_at: (-1.0, 0.0),
            clicks: 0,
        }),
        done,
        held: egui::Modifiers::NONE,
    };
    plugin.update("filter", &drag(-2.0, false), &doc).unwrap();
    let widgets = plugin.view("filter", &doc).unwrap();
    check(&widgets).unwrap();
    let threshold = widgets.iter().find_map(|w| match &w.kind {
        WidgetKind::Slider(slider) => Some(slider.value),
        _ => None,
    });
    assert!((threshold.unwrap() - 0.01).abs() < 1e-9, "{threshold:?}");
    let count = |plugin: &WasmPlugin| {
        let widgets = plugin.view("filter", &doc).unwrap();
        let count = widgets.into_iter().find(is_count).unwrap();
        (count.label, count.enabled)
    };
    // It counts once let go, as the slider does; past the end, at the end.
    assert!(!count(&plugin).1);
    plugin.update("filter", &drag(-9.0, true), &doc).unwrap();
    assert_eq!(count(&plugin), ("0 of 149,999 splats below".into(), true));
}

#[test]
fn an_image_is_uploaded_again_only_when_it_changes() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "New Widgets"));
    harness.run();
    let first = textures(&harness, "New Widgets");
    // Asked for again, with the same pixels: the same texture.
    harness.get_by_label("Again").click();
    harness.run();
    harness.get_by_label("again");
    assert_eq!(textures(&harness, "New Widgets"), first);
    // Other pixels: a new texture, and the old one gone.
    harness.get_by_label("Flip").click();
    harness.run();
    harness.get_by_label("flipped");
    let flipped = textures(&harness, "New Widgets");
    assert_eq!(flipped.len(), 1);
    assert_ne!(flipped, first);
}

#[test]
fn bad_images_and_plots_are_turned_away_with_a_reason() {
    let widget = |kind| Widget {
        id: "w".into(),
        label: String::new(),
        hint: None,
        enabled: true,
        reset: None,
        menu: gw_plugin_wasm::WidgetMenu::None,
        kind,
    };
    let image = |side: u32, bytes: usize| {
        widget(WidgetKind::Image(Image {
            width: side,
            height: side,
            pixels: vec![0; bytes].into(),
            picture: 0,
            size: (10.0, 10.0),
            full_width: false,
            hears_pointer: false,
        }))
    };
    assert!(check(&[image(2, 16)]).is_ok());
    assert_eq!(
        check(&[image(2, 15)]),
        Err("image w: not as many pixels as it says".into())
    );
    let side = gw_plugin_wasm::MAX_IMAGE_SIDE;
    assert!(check(&[image(side + 1, 0)]).is_err(), "too large a side");
    assert!(check(&[image(0, 0)]).is_err(), "no pixels");
    // Each one fits, but not all of them together.
    let large: Vec<_> = (0..5)
        .map(|k| {
            let mut widget = image(side, (side * side * 4) as usize);
            widget.id = k.to_string();
            if let WidgetKind::Image(image) = &mut widget.kind {
                image.picture = k;
            }
            widget
        })
        .collect();
    assert!(check(&large[..4]).is_ok());
    assert!(check(&large).is_err(), "more than 16 MB of images");

    let plot = |points: Vec<(f64, f64)>| {
        widget(WidgetKind::Plot(Plot {
            series: vec![Series {
                name: String::new(),
                color: (1.0, 1.0, 1.0),
                points,
            }],
            x_label: String::new(),
            y_label: String::new(),
            height: 50.0,
            hears_pointer: false,
        }))
    };
    assert!(check(&[plot(vec![(0.0, 1.0)])]).is_ok());
    assert!(check(&[plot(vec![(0.0, f64::INFINITY)])]).is_err());
    let many = vec![(0.0, 0.0); gw_plugin_wasm::MAX_PLOT_POINTS + 1];
    assert!(check(&[plot(many)]).is_err(), "too many points");

    let number = |min, max, speed| {
        widget(WidgetKind::Number(Number {
            value: 1.0,
            min,
            max,
            speed,
            step: None,
            decimals: None,
            suffix: String::new(),
        }))
    };
    assert!(check(&[number(None, None, 1.0)]).is_ok());
    assert!(check(&[number(Some(0.0), Some(2.0), 0.1)]).is_ok());
    assert!(check(&[number(Some(2.0), Some(0.0), 1.0)]).is_err());
    assert!(check(&[number(Some(f64::NAN), None, 1.0)]).is_err());
    assert!(check(&[number(None, None, 0.0)]).is_err(), "no speed");
    let rows = |rows| {
        widget(WidgetKind::TextArea(TextArea {
            text: String::new(),
            rows,
        }))
    };
    assert!(check(&[rows(3)]).is_ok());
    assert!(check(&[rows(0)]).is_err());
    assert!(check(&[widget(WidgetKind::Progress(f32::NAN))]).is_err());

    // A plugin's: the panel says why instead.
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut bad_image = harness(App::new(plugin, "Bad Image"));
    bad_image.run();
    // Refused as it's made (`make-picture`).
    bad_image.get_by_label_contains("3 bytes for 4×4 pixels (64 expected)");
    let mut bad_plot = harness(App::new(load_tests(limits()).unwrap(), "Bad Plot"));
    bad_plot.run();
    bad_plot.get_by_label("plot plot: a number that isn't one");
}

/// What the Layer Note section's row says, with whether it shows the
/// edited dot and offers Reset.
fn note_row(app: &mut App) -> (Option<String>, bool, bool) {
    let App {
        registry,
        doc,
        actions,
        ..
    } = app;
    let panel = registry.panels_mut().iter_mut();
    let panel = panel
        .into_iter()
        .find(|p| p.about().name == "Layer Note")
        .unwrap();
    with_context(doc, actions, |ctx| {
        let row = panel.row(&ctx);
        (row.summary, row.edited, row.resettable)
    })
}

#[test]
fn a_section_says_what_its_row_shows_and_resets() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Layer Note"));
    let app = harness.state_mut();
    let panel = app
        .registry
        .panels_mut()
        .iter()
        .find(|p| p.about().name == "Layer Note");
    let PanelKind::Section(section) = panel.unwrap().about().kind else {
        panic!("Layer Note is a section");
    };
    assert_eq!(section.group, SectionGroup::Information);
    assert!(section.applies_to.contains(AppliesTo::SPLAT_LAYERS));
    assert!(!section.applies_to.contains(AppliesTo::SCENE));
    harness.run();
    assert_eq!(note_row(harness.state_mut()), (None, false, false));

    // A note longer than the row shows, kept as the section keeps it.
    let app = harness.state_mut();
    let note = Edit::SetPluginData {
        key: "gausswerk.example/note".into(),
        layer: Some(app.doc.active_layer()),
        value: Some("Taken at dusk from the north bank".into()),
    };
    make(Named::new("Layer Note", note, &app.doc), &mut app.doc);
    harness.run();
    let summary = Some("Taken at dusk from the n…".to_owned());
    assert_eq!(note_row(harness.state_mut()), (summary, true, true));

    let App {
        registry,
        doc,
        actions,
        ..
    } = harness.state_mut();
    let panel = registry.panels_mut().iter_mut();
    let panel = panel
        .into_iter()
        .find(|p| p.about().name == "Layer Note")
        .unwrap();
    with_context(doc, actions, |mut ctx| panel.reset(&mut ctx));
    harness.run();
    harness.state_mut().apply_edits();
    harness.run();
    assert_eq!(note_row(harness.state_mut()), (None, false, false));
}

/// A switch on a section's row is a value of the document's, heard as a checkbox
/// is; and a link in the section leads to another panel.
#[test]
fn a_section_has_a_switch_on_its_row_and_a_link() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Layer Note"));
    harness.run();
    const SWITCH: &str = "Show in the scene";
    // There's nothing to show without a note.
    assert!(harness.query_by_label(SWITCH).is_none());
    let app = harness.state_mut();
    let layer = app.doc.active_layer();
    let note = Edit::SetPluginData {
        key: "gausswerk.example/note".into(),
        layer: Some(layer),
        value: Some("North bank".into()),
    };
    make(Named::new("Layer Note", note, &app.doc), &mut app.doc);
    harness.run();

    let hidden = |app: &App| {
        let data = &app.doc.layers()[layer].plugin_data;
        data.contains_key("gausswerk.example/note-hidden")
    };
    for (does, hides) in [("Hide Layer Note", true), ("Show Layer Note", false)] {
        let on = harness.get_by_label(SWITCH).accesskit_node().toggled();
        assert_eq!(on == Some(egui::accesskit::Toggled::True), hides, "{does}");
        harness.get_by_label(SWITCH).click();
        harness.run();
        let edits = harness.state().actions.iter().filter_map(|a| match a {
            ToolAction::Edit(named) => Some(named.name.as_str()),
            _ => None,
        });
        assert_eq!(edits.collect::<Vec<_>>(), [does]);
        harness.state_mut().apply_edits();
        harness.run();
        assert_eq!(hidden(harness.state()), hides);
    }

    harness.get_by_label(SWITCH).hover();
    harness.run_steps(30);
    harness.get_by_label("Draws the note at its pin in the viewport.");

    harness.state_mut().actions.clear();
    harness.get_by_label("All layers").click();
    harness.run();
    let [ToolAction::ShowPanel(id)] = &harness.state().actions[..] else {
        panic!("{} actions", harness.state().actions.len());
    };
    assert_eq!(id, "gausswerk.example/layers");
}

/// The plugin is asked for its view again after each key, and the document has the
/// note only once the field is left.
#[test]
fn a_note_is_kept_once_its_typed() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Layer Note"));
    harness.run();
    let field = egui::accesskit::Role::TextInput;
    harness.get_by_role(field).focus();
    harness.run();
    for (key, typed) in [("N", "N"), ("o", "No"), ("rth", "North")] {
        harness.get_by_role(field).type_text(key);
        harness.run();
        let shown = harness.get_by_role(field).accesskit_node().value();
        assert_eq!(shown.as_deref(), Some(typed));
        assert!(harness.state().actions.is_empty(), "an edit while typing");
    }
    harness.key_press(egui::Key::Enter);
    harness.run();
    harness.state_mut().apply_edits();
    harness.run();
    let shown = harness.get_by_role(field).accesskit_node().value();
    assert_eq!(shown.as_deref(), Some("North"));
    let summary = Some("North".to_owned());
    assert_eq!(note_row(harness.state_mut()), (summary, true, true));
}

/// The Layer Note's overlay and handles over a viewport of their own, as
/// the app draws them while a layer is the active object: the state of an
/// egui_kittest harness.
struct NoteApp {
    app: App,
    /// The viewport, in points.
    viewport: egui::Rect,
    /// The handles had the pointer last frame.
    hot: bool,
}

impl NoteApp {
    fn draw(&mut self, ui: &mut egui::Ui) {
        let App {
            registry,
            doc,
            actions,
            ..
        } = &mut self.app;
        let sense = egui::Sense::click_and_drag();
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), sense);
        self.viewport = rect;
        let painter = ui.painter_at(rect);
        let scene = ScenePainter::new(1.0);
        let view = ViewInfo {
            view: Mat4::IDENTITY,
            proj: Mat4::IDENTITY,
        };
        let camera = CameraFocus {
            target: Vec3::ZERO,
            distance: 1.0,
            up_frame: Quat::IDENTITY,
            eye: Vec3::Z,
            orthographic: true,
            fov_y: 1.0,
        };
        let overlay = OverlayContext::new(doc, &painter, &scene, rect, (view, camera));
        for panel in registry.panels_mut() {
            panel.viewport_overlay(&overlay);
        }
        let mut panels = registry.panels_mut().iter_mut();
        let note = panels.find(|p| p.about().name == "Layer Note").unwrap();
        with_context(doc, actions, |mut editor| {
            editor.set_asker(Some(Asker::Panel(0)));
            let mut ctx = ToolContext::new(ui, &response, &painter, &scene, view, editor);
            self.hot = note.handles(&mut ctx);
        });
        with_context(doc, actions, |mut ctx| {
            frame_hooks(registry, ui.ctx(), &mut ctx)
        });
    }
}

#[test]
fn a_sections_handle_is_dragged_and_the_plugin_hears_where_to() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut app = App::new(plugin, "Layer Note");
    let note = Edit::SetPluginData {
        key: "gausswerk.example/note".into(),
        layer: Some(app.doc.active_layer()),
        value: Some("North bank".into()),
    };
    make(Named::new("Layer Note", note, &app.doc), &mut app.doc);
    let app = NoteApp {
        app,
        viewport: egui::Rect::NOTHING,
        hot: false,
    };
    let mut harness = Harness::new_ui_state(|ui, app: &mut NoteApp| app.draw(ui), app);
    harness.run();

    // The pin starts at the origin, which the identity view puts in the
    // middle: the handles have the pointer there, not away from it.
    let center = harness.state().viewport.center();
    harness.hover_at(center + egui::vec2(40.0, 0.0));
    harness.run();
    assert!(!harness.state().hot);
    harness.hover_at(center);
    harness.run();
    assert!(harness.state().hot);

    // Dragged off the surface (no pick is answered): across the plane
    // facing the camera through the pin. Let go, the note is pinned there,
    // in one edit.
    let to = center + egui::vec2(20.0, 0.0);
    harness.drag_at(center);
    harness.run();
    harness.hover_at(center + egui::vec2(10.0, 0.0));
    harness.run();
    harness.hover_at(to);
    harness.run();
    harness.drop_at(to);
    harness.run();
    let state = harness.state_mut();
    let edits = state.app.actions.iter().filter_map(|a| match a {
        ToolAction::Edit(named) => Some(named.name.as_str()),
        _ => None,
    });
    assert_eq!(edits.collect::<Vec<_>>(), ["Move Layer Note"]);
    state.app.apply_edits();
    let layer = &state.app.doc.layers()[state.app.doc.active_layer()];
    let pinned = &layer.plugin_data["gausswerk.example/note-at"];
    let xyz: Vec<f32> = pinned.split(' ').map(|v| v.parse().unwrap()).collect();
    let x = 2.0 * 20.0 / state.viewport.width();
    assert!(
        (xyz[0] - x).abs() < 1e-3 && xyz[1].abs() < 1e-3,
        "pinned at {pinned}"
    );
}

#[test]
fn an_event_has_the_keys_held_with_it() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "New Widgets"));
    harness.run();
    let shift = egui::Modifiers::SHIFT;
    let ctrl = egui::Modifiers {
        ctrl: true,
        command: true,
        ..egui::Modifiers::NONE
    };
    for (keys, heard) in [
        (egui::Modifiers::NONE, "again"),
        (shift, "again with shift: SelectionMode::Add"),
        (ctrl, "again with ctrl command: SelectionMode::Subtract"),
        (
            ctrl | shift,
            "again with shift ctrl command: SelectionMode::Intersect",
        ),
        (egui::Modifiers::ALT, "again with alt: SelectionMode::Set"),
    ] {
        harness.get_by_label("Again").click_modifiers(keys);
        harness.run();
        harness.get_by_label(heard);
    }
}

#[test]
fn a_command_is_suggested_while_splats_are_selected() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let doc = document();
    let mut bar = |title: &str, selected: usize| {
        let mut looking = Looking::default();
        looking.target.selected = selected;
        let panels = registry.panels_mut();
        let panel = panels.iter().find(|p| p.about().name == title).unwrap();
        let (mut view, mut actions) = (ViewSettings::default(), Vec::new());
        with_view_context(&doc, looking, &mut view, &mut actions, |ctx| {
            let button = panel.selection_bar(&ctx)?;
            Some((
                button.icon.to_owned(),
                button.label.to_owned(),
                button.order,
            ))
        })
    };
    let button = (icons::FUNNEL.to_owned(), "Opacity".to_owned(), 1000);
    assert_eq!(bar("Opacity Filter", 1), Some(button));
    assert_eq!(bar("Opacity Filter", 0), None);
    assert_eq!(bar("Brightness", 1), None);
}
