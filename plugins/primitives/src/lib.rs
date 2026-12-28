//! Primitives, built into the app as a sandboxed plugin: a command that adds
//! planes, discs, boxes, spheres and cylinders made of splats or triangles,
//! each as a new layer. Splats patch holes, such as ground that no photo saw
//! from above; meshes make simple stand-ins, such as blockers over a scan's
//! windows.
//!
//! `settings.rs` is what the user set, `panel.rs` shows and changes it, and
//! `create.rs` makes the layer.
//!
//! `cargo xtask sync` builds it into `crates/gausswerk/plugins/`, where the
//! app embeds it from (the pre-commit hook runs it when its files change).

mod create;
mod panel;
mod settings;

use std::cell::RefCell;

use gausswerk_plugin::prelude::*;

use self::settings::Settings;

gausswerk_plugin::manifest!("gausswerk.json");

/// Its one panel's id.
const ID: &str = "primitives";

thread_local! {
    static SETTINGS: RefCell<Settings> = RefCell::new(Settings::default());
}

struct Primitives;

impl Plugin for Primitives {
    fn register(app: &Registrar) -> Result<(), String> {
        let panel = app.add_panel(ID, "Primitives")?;
        panel.set_command(names::role::CREATE)?;
        panel.set_icon(names::icon::SHAPES)?;
        panel.set_order(0)?;
        panel.set_description("Adds planes, discs, boxes, spheres and cylinders.")?;
        panel.set_help(
            "Adds a plane, disc, box, sphere or cylinder, made of splats or triangles, as a new \
             layer. Splats patch holes, such as ground that no photo saw; meshes make simple \
             stand-ins, such as blockers over windows.",
        )?;
        let keywords = [
            "cube", "box", "sphere", "plane", "cylinder", "shape", "add", "create",
        ];
        panel.set_keywords(&keywords.map(String::from))
    }

    fn view(_panel: String, ui: &Ui, _doc: &Document) -> Result<(), String> {
        SETTINGS.with_borrow_mut(|settings| {
            settings.size_to_view();
            panel::view(settings, ui)
        })
    }

    fn update(_panel: String, event: &Event, _doc: &Document) -> Result<(), String> {
        SETTINGS.with_borrow_mut(|settings| panel::update(settings, event))
    }

    fn action(_command: String, action: &CommandAction, _doc: &Document) -> Result<(), String> {
        SETTINGS.with_borrow(|settings| panel::action(settings, action));
        Ok(())
    }

    fn run_action(_command: String, doc: &Document) -> Result<(), String> {
        SETTINGS.with_borrow_mut(|settings| create::create(settings, doc))
    }
}

gausswerk_plugin::export!(Primitives);
