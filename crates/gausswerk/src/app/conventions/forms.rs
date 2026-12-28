//! The built-in plugins' panels and options are written as data
//! (`gw_plugin_kit::form`), not drawn with egui.

use std::collections::BTreeSet;

use super::sources::{code, code_under, names_under, root};

/// The files of the built-in plugins that draw their controls with egui, each
/// with why a form can't.
const DRAWN: &[(&str, &str)] = &[
    (
        "output/src/paths/timeline.rs",
        "a timeline (keys dragged in time, zooming around the pointer) is no widget of a form's",
    ),
    (
        "output/src/paths/bar.rs",
        "the timeline is as wide as the controls on its line leave room for, which a form \
         doesn't tell",
    ),
];

/// What egui draws controls with. Its shapes, painter, colors and keys are for
/// the viewport, which plugins draw on.
const WIDGETS: &[&str] = &[
    "Area",
    "Button",
    "CentralPanel",
    "Checkbox",
    "CollapsingHeader",
    "ComboBox",
    "DragValue",
    "Frame",
    "Grid",
    "Hyperlink",
    "Image",
    "Label",
    "Link",
    "Panel",
    "Popup",
    "ProgressBar",
    "RadioButton",
    "RichText",
    "ScrollArea",
    "Separator",
    "Slider",
    "Spinner",
    "TextEdit",
    "Tooltip",
    "Window",
    "widgets",
];

/// What a panel may ask of the `Ui` it hands to `form::show`: the frame's
/// time and another frame.
const ASKED: &[&str] = &["ctx", "input"];

/// The functions of the kit's `widgets` that draw on a `Ui`.
fn drawing_helpers() -> BTreeSet<String> {
    let widgets = code(&root().join("crates/gw-plugin-kit/src/widgets.rs"));
    let functions = widgets.split("\npub fn ").skip(1);
    functions
        .filter_map(|function| {
            let (signature, _) = function.split_once(" {\n")?;
            let name = signature.split(['(', '<']).next()?;
            signature.contains("Ui").then(|| name.to_owned())
        })
        .collect()
}

/// The methods `code` calls on a `ui`, over line breaks too; not on what
/// a `ui()` returns, the viewport's.
fn called_on_ui(code: &str) -> BTreeSet<String> {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    code.match_indices("ui")
        .filter(|&(at, _)| !code[..at].ends_with(|c| ident(c) || c == '.'))
        .filter_map(|(at, ui)| code[at + ui.len()..].trim_start().strip_prefix('.'))
        .map(|method| method.chars().take_while(|&c| ident(c)).collect())
        .collect()
}

/// A panel written as data looks and behaves as the others do, and can be
/// offered to sandboxed plugins, whose panels the same code draws. What a form
/// has no widget for is a widget to add to it, or a file of [`DRAWN`].
#[test]
fn builtin_plugins_write_their_panels_as_forms() {
    let helpers = drawing_helpers();
    assert!(helpers.contains("add_unless"), "found only {helpers:?}");
    let plugins = root().join("crates/plugins");
    let mut found = Vec::new();
    let mut drawn = BTreeSet::new();
    for (file, code) in code_under(&plugins) {
        let file = file.strip_prefix(&plugins).unwrap();
        let file = file.to_string_lossy().replace('\\', "/");
        let widgets = names_under(&code, "egui::")
            .into_iter()
            .filter(|name| WIDGETS.contains(&name.as_str()))
            .map(|name| format!("egui::{name}"));
        let helpers = names_under(&code, "widgets::")
            .into_iter()
            .filter(|name| helpers.contains(name))
            .map(|name| format!("widgets::{name}"));
        let calls = called_on_ui(&code)
            .into_iter()
            .filter(|name| !ASKED.contains(&name.as_str()))
            .map(|name| format!("ui.{name}"));
        let uses: Vec<String> = widgets.chain(helpers).chain(calls).collect();
        if uses.is_empty() {
            continue;
        }
        if DRAWN.iter().any(|(exception, _)| *exception == file) {
            drawn.insert(file);
        } else {
            found.push(format!("{file}: {}", uses.join(", ")));
        }
    }
    assert!(
        found.is_empty(),
        "controls drawn with egui (write them with `gw_plugin_kit::form`, or list the file \
         with why it can't):\n{}",
        found.join("\n")
    );
    for (exception, _) in DRAWN {
        assert!(
            drawn.contains(*exception),
            "{exception} draws nothing with egui: take it off the list"
        );
    }
}
