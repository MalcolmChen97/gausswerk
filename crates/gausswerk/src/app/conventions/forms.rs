//! `crates/plugins/clippy.toml`, which has clippy keep the built-in plugins'
//! panels and options written as data (`gw_plugin_kit::form`), not drawn with
//! egui: made from the root's, egui's source and the kit's, so no list of
//! widgets is kept by hand. A file that has to draw its controls says why in an
//! `#![expect(clippy::disallowed_methods, reason = "..")]`.

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

use super::sources::{code, root};
use crate::app::feature_list::keep;

const HEADER: &str = "\
# Made by scripts/sync.sh (`app/conventions/forms.rs`): change the root's clippy.toml, whose
# settings are below, as clippy reads the nearest file only. Added to them is all that draws
# on a `Ui`, as the built-in plugins write their panels and options with gw_plugin_kit::form.
# A file with controls a form can't express says why, at its top:
# `#![expect(clippy::disallowed_methods, reason = \"..\")]`.

";

/// What a panel may ask of the `Ui` it hands to `form::show`: the frame's
/// time and another frame.
const ASKED: [&str; 2] = ["ctx", "input"];

/// The folder of egui's source, at the version the workspace is locked to.
fn egui_source() -> std::path::PathBuf {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked"])
        .current_dir(root())
        .output()
        .expect("cargo metadata runs");
    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("cargo metadata's JSON");
    let packages = metadata["packages"].as_array().expect("packages");
    let egui = (packages.iter()).find(|package| package["name"] == "egui");
    let manifest = egui.and_then(|package| package["manifest_path"].as_str());
    let manifest = Path::new(manifest.expect("egui's manifest"));
    manifest.parent().expect("its folder").join("src")
}

/// The public functions in `code` indented by `indent`: each one's name, and
/// its signature.
fn functions<'c>(code: &'c str, indent: &str) -> Vec<(&'c str, &'c str)> {
    let start = format!("\n{indent}pub fn ");
    let functions = code.split(start.as_str()).skip(1);
    functions
        .filter_map(|function| {
            let (signature, _) = function.split_once(" {\n")?;
            Some((signature.split(['(', '<']).next()?, signature))
        })
        .collect()
}

/// The built-in plugins may call nothing that draws on a `Ui`: egui's own
/// methods, a widget's, and the kit's `widgets`. Containers (`ComboBox`,
/// `ScrollArea`) needn't be listed, as nothing could be put in one.
#[test]
fn plugins_clippy_toml_bans_drawing_controls() {
    let ui = code(&egui_source().join("ui.rs"));
    let widgets = code(&root().join("crates/gw-plugin-kit/src/widgets.rs"));
    let methods: Vec<String> = functions(&ui, "    ")
        .into_iter()
        .filter(|(name, _)| !ASKED.contains(name))
        .map(|(name, _)| format!("egui::Ui::{name}"))
        .collect();
    let helpers: Vec<String> = functions(&widgets, "")
        .into_iter()
        .filter(|(_, signature)| signature.contains("Ui"))
        .map(|(name, _)| format!("gw_plugin_kit::widgets::{name}"))
        .collect();
    assert!(methods.len() > 100, "found only {methods:?}");
    assert!(helpers.len() > 10, "found only {helpers:?}");

    let shared = std::fs::read_to_string(root().join("clippy.toml")).unwrap();
    let shared = shared.replace('\r', "");
    let mut banned = String::new();
    let widget = "egui::Widget::ui".to_owned();
    for path in methods.into_iter().chain([widget]).chain(helpers) {
        // One the root bans too has its reason there.
        if !shared.contains(&format!("\"{path}\"")) {
            let reason = "write panels and options with gw_plugin_kit::form";
            writeln!(
                banned,
                "    {{ path = \"{path}\", reason = \"{reason}\" }},"
            )
            .unwrap();
        }
    }
    const LIST: &str = "\ndisallowed-methods = [\n";
    let (before, after) = shared.split_once(LIST).expect("the root's list of methods");
    keep(
        "crates/plugins/clippy.toml",
        &format!("{HEADER}{before}{LIST}{banned}{after}"),
    );
}
