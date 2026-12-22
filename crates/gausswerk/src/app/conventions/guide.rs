//! That the plugin guide covers the plugin API.

use super::sources::*;

/// What the app lends the context it makes: why a `with_` isn't in the guide.
const LENDS: &str = "the app lends it to the context it makes";

/// The app's side of the types plugins see, each with why the guide leaves it
/// out ([`the_plugin_guide_covers_the_api`]).
const APPS: [(&str, &str, &str); 24] = [
    ("Registry", "formats", "the app lists the formats"),
    ("Registry", "mesh_formats", "the app lists the formats"),
    ("Registry", "project_formats", "the app lists the formats"),
    ("Registry", "plugins", "for the Plugins window"),
    ("Registry", "tools_mut", "the app runs the tools"),
    ("Registry", "panels_mut", "the app shows the panels"),
    ("Registry", "menu_items_mut", "the app runs the menu items"),
    (
        "Registry",
        "frame_hooks_mut",
        "the app runs the frame hooks",
    ),
    (
        "Registry",
        "save_settings",
        "the app saves plugins' settings",
    ),
    (
        "Registry",
        "load_settings",
        "the app loads plugins' settings",
    ),
    (
        "Registry",
        "load_last_plugin_settings",
        "the app loads a plugin's settings",
    ),
    (
        "Registry",
        "unregister",
        "the app takes out plugins the user removes",
    ),
    ("EditorContext", "with_tool_preview", LENDS),
    ("EditorContext", "with_lighting_preview", LENDS),
    ("EditorContext", "with_histograms", LENDS),
    ("EditorContext", "with_sh_usage", LENDS),
    ("EditorContext", "with_counts", LENDS),
    ("EditorContext", "with_splat_colors", LENDS),
    ("EditorContext", "with_pasted", LENDS),
    ("EditorContext", "with_active_tool", LENDS),
    ("EditorContext", "with_active_object", LENDS),
    ("EditorContext", "with_selection_color", LENDS),
    ("OverlayContext", "with_open", LENDS),
    ("OverlayContext", "with_selection_color", LENDS),
];

/// `docs/plugins.md` mentions (in code) every method of the traits plugins
/// implement and of the contexts they're handed, and every kind of the enums
/// they build or are handed (`ENUMS`), so a new one gets said what it's for
/// where plugin authors look. Rustdoc says the rest.
#[test]
fn the_plugin_guide_covers_the_api() {
    let root = root();
    let guide = std::fs::read_to_string(root.join("docs/plugins.md")).unwrap();
    // The guide's code: its code blocks and spans.
    let mut code_text = String::new();
    let mut fenced = false;
    for line in guide.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        } else if fenced {
            code_text += line;
        } else {
            for span in line.split('`').skip(1).step_by(2) {
                code_text += span;
                code_text.push(' ');
            }
        }
        code_text.push('\n');
    }
    let contexts = ["EditorContext", "ToolContext", "OverlayContext", "Registry"];
    let ident = |s: &str| -> String {
        s.chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect()
    };
    let mut missing = Vec::new();
    for (_, code) in code_under(&root.join("crates/gw-plugin-api/src")) {
        // Inside a trait (`true`) or a context's `impl` (`false`).
        let mut inside: Option<(String, bool)> = None;
        for line in code.lines() {
            if line == "}" {
                inside = None;
            } else if let Some((ty, is_trait)) = &inside {
                let method = if *is_trait {
                    line.strip_prefix("    fn ")
                } else {
                    line.strip_prefix("    pub fn ")
                };
                let Some(method) = method.map(ident) else {
                    continue;
                };
                if !APPS.iter().any(|(t, m, _)| t == ty && *m == method)
                    && !has_word(&code_text, &method)
                {
                    missing.push(format!("{ty}::{method}"));
                }
            } else if let Some(rest) = line.strip_prefix("pub trait ") {
                if !line.ends_with("{}") {
                    inside = Some((ident(rest), true));
                }
            } else if let Some(rest) = line.strip_prefix("impl")
                && !line.contains(" for ")
            {
                // `impl<'a> EditorContext<'a> {`
                let rest = rest
                    .split_once("> ")
                    .filter(|_| rest.starts_with('<'))
                    .map_or(rest, |(_, r)| r);
                let ty = ident(rest.trim_start());
                if contexts.contains(&ty.as_str()) {
                    inside = Some((ty, false));
                }
            }
        }
    }
    // The enums whose kinds plugins choose among, each in its file. Left out:
    // `ToolAction`, which the contexts' methods make (checked above), and
    // enums of plain values (`StandardView`).
    const ENUMS: [(&str, &str); 9] = [
        ("crates/gw-core/src/edit.rs", "Edit"),
        ("crates/gw-plugin-api/src/tool.rs", "Role"),
        ("crates/gw-plugin-api/src/menu.rs", "Menu"),
        ("crates/gw-plugin-api/src/lib.rs", "AppEvent"),
        ("crates/gw-plugin-api/src/panel.rs", "PanelKind"),
        ("crates/gw-plugin-api/src/request.rs", "Request"),
        ("crates/gw-plugin-api/src/request.rs", "Answer"),
        ("crates/gw-plugin-api/src/context.rs", "Notice"),
        ("crates/gw-plugin-api/src/view.rs", "CameraMove"),
    ];
    for (file, name) in ENUMS {
        let text = code(&root.join(file));
        let head = format!("\npub enum {name} {{\n");
        let at = text
            .find(&head)
            .unwrap_or_else(|| panic!("no `pub enum {name}` in {file}"));
        let body = &text[at + head.len()..];
        let body = &body[..body.find("\n}").unwrap()];
        // Kinds start a line at the enum's indent; their fields are deeper.
        let kinds: Vec<_> = body
            .lines()
            .filter_map(|line| line.strip_prefix("    "))
            .filter(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase()))
            .map(ident)
            .collect();
        assert!(kinds.len() > 1, "no kinds of {name} found in {file}");
        for kind in kinds {
            if !has_word(&code_text, &kind) {
                missing.push(format!("{name}::{kind}"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "docs/plugins.md doesn't mention {missing:?}: say there what each is for (in code)"
    );
}
