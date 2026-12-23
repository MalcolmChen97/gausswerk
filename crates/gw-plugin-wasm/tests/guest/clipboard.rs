//! What a menu item copies and pastes as text, and opening a panel by id.

use gw_plugin_api::ClipboardCommand;
use gw_plugin_api::gw_core::{Edit, NewLayer};

use super::menus::menu_item;
use super::*;

/// What Paste Points asks for, run for a paste of `pasted` or, without one,
/// from its menu.
fn paste(registry: &mut Registry, doc: &Document, pasted: Option<&str>) -> Vec<ToolAction> {
    let mut actions = Vec::new();
    with_context(doc, &mut actions, |ctx| {
        menu_item(registry, "Paste Points").run(&mut ctx.with_pasted(pasted));
    });
    for _ in 0..2 {
        with_context(doc, &mut actions, |mut ctx| {
            frame_hooks_alone(registry, &mut ctx)
        });
    }
    actions
}

#[test]
fn splats_are_copied_and_pasted_as_text() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let about = menu_item(&mut registry, "Paste Points").about();
    assert_eq!(about.clipboard, Some(ClipboardCommand::Paste));
    let about = menu_item(&mut registry, "Copy as Points").about();
    assert_eq!(about.clipboard, None);

    let mut doc = document();
    let copy = |registry: &mut _, doc: &_| run_in_app(registry, "Copy as Points", doc);
    assert!(copy(&mut registry, &doc).is_none(), "nothing selected");
    doc.set_flags(&[2, 4], SplatState::SELECTED, true);
    let actions = copy(&mut registry, &doc).unwrap();
    let copied: Vec<&str> = (actions.iter())
        .filter_map(|a| match a {
            ToolAction::CopyText(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(copied, ["2 0 0 128 128 128\n4 0 0 128 128 128\n"]);

    let added = the_edit(paste(&mut registry, &doc, Some(copied[0])));
    assert_eq!(added.name, "Paste Points");
    let Edit::AddLayer {
        content: NewLayer::Splats(cloud),
        ..
    } = added.edit
    else {
        panic!("a layer of splats");
    };
    assert_eq!(cloud.positions, [[2.0, 0.0, 0.0], [4.0, 0.0, 0.0]]);

    // The app's own copy, which its own Paste answers.
    let others = paste(&mut registry, &doc, Some("Gausswerk selection (2 splats)"));
    assert!(others.is_empty());
    // Clicked, right after a paste: that one's text is gone.
    let clicked = paste(&mut registry, &doc, None);
    assert!(matches!(&clicked[..], [ToolAction::Say(s)] if s.contains("Ctrl+V")));
}

#[test]
fn a_menu_item_opens_the_plugins_panel() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let actions = run_in_app(&mut registry, "Filter by Opacity…", &document()).unwrap();
    let [ToolAction::ShowPanel(id)] = &actions[..] else {
        panic!("{} actions", actions.len());
    };
    assert!(registry.panel_with_id(id).is_some(), "{id}");
}
