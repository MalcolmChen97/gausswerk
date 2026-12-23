//! The document's edits against the sandboxed plugins' contract: each has a
//! function in the WIT file, which can carry what it holds.

use std::collections::BTreeSet;

use super::sources::*;

/// The types edits hold, each with how the WIT carries it or why it can't
/// ([`edits_hold_only_what_the_wit_can_carry`]).
const CARRIED: &[(&str, &str)] = &[
    (
        "Edit",
        "an `editing` function per kind, not a WIT variant, which can't grow",
    ),
    (
        "Splats",
        "the `splat-set` variant `change-states` and `select` take",
    ),
    (
        "Faces",
        "bits per placed primitive, as `surface-pick`'s faces will be named",
    ),
    (
        "FaceHits",
        "a list of (layer, node, primitive) with `list<u32>` bits",
    ),
    (
        "StateChange",
        "the `state-change` enum `change-states` takes",
    ),
    ("SelectionMode", "the `selection-mode` enum `select` takes"),
    (
        "NewLayer",
        "`splats` for splats, a `mesh-builder` for a mesh",
    ),
    (
        "SplatCloud",
        "the `splats` record of value lists `add-layer` takes",
    ),
    (
        "SplatValues",
        "the `splats` record `set-splats` takes, an empty list for what's kept",
    ),
    ("MeshScene", "the `mesh-builder` mesh formats build with"),
    (
        "LayerChange",
        "a function per part, as `set-layer-visible`, or settings by name",
    ),
    ("Trs", "translation, rotation and scale as tuples of `f32`"),
    ("Mat4", "`list<f32>` of 16, as `commit-transform`'s delta"),
    (
        "ColorAdjust",
        "set by name, a value at a time (`set-layer-setting`)",
    ),
    (
        "ContactShadowSettings",
        "set by name, a value at a time (`set-layer-setting`)",
    ),
    (
        "Crop",
        "volumes whose shape is a name, or a `crop` resource",
    ),
    (
        "CaptureRef",
        "none: a capture is read from a dataset folder, which sandboxed plugins \
         can't read yet (`sandboxed-plugin-gaps.md`, \"Files\")",
    ),
    (
        "LostCapture",
        "none: only a project that didn't find its capture's folder has one",
    ),
    (
        "SceneMove",
        "rotation and translation as tuples of `f32`, scale as `f32`",
    ),
    ("UpAxis", "the direction it points in, a tuple of `f32`"),
    ("Paint", "a `paint` resource with a setter per field"),
    (
        "Measurement",
        "the `measurement` record (its kind by name), with `add-measurement` and its kin",
    ),
    (
        "CameraPath",
        "none yet: a record of its name, visibility and keys, with `add-path` and \
         its kin (`sandboxed-plugin-gaps.md`, output)",
    ),
    (
        "SavedView",
        "none yet: a record of its name, visibility, eye, target, field of view \
         and projection, with `add-view` and its kin (`sandboxed-plugin-gaps.md`, output)",
    ),
    (
        "LightingSettings",
        "set by name, a field at a time (`set-setting`)",
    ),
    (
        "HdrImage",
        "none yet: its name, size and `list<f32>` pixels, with `set-environment` \
         (`sandboxed-plugin-gaps.md`, lighting)",
    ),
    (
        "Arc",
        "what it shares, as that's carried: copied into the guest",
    ),
    (
        "FacePaint",
        "a (layer, node, primitive) with `list<f32>` weights and `list<u32>` bits",
    ),
    (
        "Lattice",
        "its box, resolution and points as tuples, `interpolation` by name",
    ),
    ("String", "`string`"),
    ("Vec", "`list`"),
    ("Option", "`option`"),
    ("bool", "`bool`"),
    ("u8", "`u8`"),
    ("u32", "`u32`"),
    ("usize", "`u32`"),
    ("f32", "`f32`"),
];

/// Every type an edit holds can cross to sandboxed plugins: each has a
/// counterpart in the WIT, or gets one with its kind's `editing` function,
/// or is listed with why it can't. A field of a type not listed fails this
/// until it is, so that compiled-in plugins get no kind of edit sandboxed ones can't.
#[test]
fn edits_hold_only_what_the_wit_can_carry() {
    let carried = CARRIED;
    let code = edit_code();
    let mut held = BTreeSet::new();
    for name in [
        "Edit",
        "Splats",
        "Faces",
        "StateChange",
        "NewLayer",
        "LayerChange",
    ] {
        let start = code
            .find(&format!("pub enum {name} {{"))
            .unwrap_or_else(|| panic!("gw-core's edits have no `pub enum {name}`"));
        let body = &code[start..];
        let body = &body[..body.find("\n}").unwrap()];
        for line in body.lines().skip(1) {
            // A field's type follows its colon; a tuple variant's are in
            // parentheses.
            let mut types = String::new();
            for part in line.split(':').skip(1) {
                types += part.split([',', '}']).next().unwrap();
                types.push(' ');
            }
            if let (Some(open), Some(close)) = (line.find('('), line.rfind(')')) {
                types += &line[open + 1..close];
            }
            held.extend(
                types
                    .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .filter(|w| !w.is_empty())
                    .map(str::to_owned),
            );
        }
    }
    let unlisted: Vec<_> = held
        .iter()
        .filter(|t| !carried.iter().any(|(c, _)| c == *t))
        .collect();
    assert!(
        unlisted.is_empty(),
        "types edits hold without a WIT counterpart listed here (add one, \
         with how the WIT carries it or why it can't): {unlisted:?}"
    );
    let stale: Vec<_> = carried
        .iter()
        .filter(|(c, _)| !held.contains(*c))
        .map(|(c, _)| c)
        .collect();
    assert!(
        stale.is_empty(),
        "listed, but no edit holds them: {stale:?}"
    );
}

/// `SetUpAxis` as the WIT writes it: `set-up-axis`.
fn kebab(camel: &str) -> String {
    let mut name = String::new();
    for c in camel.chars() {
        if c.is_ascii_uppercase() && !name.is_empty() {
            name.push('-');
        }
        name.push(c.to_ascii_lowercase());
    }
    name
}

/// Every kind of edit, of a layer's parts and of new layer has the function
/// sandboxed plugins ask for it with: the one with its name, or one listed
/// here, or it's listed with what it waits for. So a kind added to gw-core
/// fails this until sandboxed plugins can make it too, or it says why not.
#[test]
fn every_edit_has_its_wit_function() {
    const MESHES: &str = "plugins can't read the document's meshes yet";
    const VIEWS: &str = "plugins can't read the saved views and camera paths yet \
        (`sandboxed-plugin-gaps.md`, output)";
    // Each enum, and what its functions' names have before the kind's.
    let enums = [
        ("Edit", ""),
        ("LayerChange", "set-layer-"),
        ("NewLayer", ""),
    ];
    // Kinds whose function has another name.
    let renamed = [
        ("Edit::SetStates", "change-states"),
        // Its parts have a function each.
        ("Edit::ChangeLayer", "set-layer-visible"),
        ("Edit::SetLighting", "set-setting"),
        ("Edit::Paint", "paint-splats"),
        ("Edit::Batch", "open-step"),
        ("NewLayer::Splats", "add-layer"),
        // Settings by name.
        ("LayerChange::Adjust", "set-layer-setting"),
        ("LayerChange::ContactShadows", "set-layer-setting"),
        ("LayerChange::Relit", "set-layer-setting"),
        ("LayerChange::CapturedLight", "set-layer-setting"),
        ("LayerChange::LightBaked", "set-layer-setting"),
    ];
    // Kinds without a function, and what they wait for.
    let waiting = [
        ("Edit::SelectFaces", MESHES),
        ("Edit::SetFaceStates", MESHES),
        ("Edit::SplitOffFaces", MESHES),
        ("Edit::PaintFaces", MESHES),
        ("LayerChange::NodeVisible", MESHES),
        ("LayerChange::NodeTransform", MESHES),
        ("NewLayer::Mesh", MESHES),
        (
            "Edit::RewriteSplats",
            "set-splats covers the selectable splats; no plugin has asked \
             for hidden, locked and cropped ones yet",
        ),
        ("Edit::AddView", VIEWS),
        ("Edit::ChangeView", VIEWS),
        ("Edit::RemoveView", VIEWS),
        ("Edit::AddPath", VIEWS),
        ("Edit::ChangePath", VIEWS),
        ("Edit::RemovePath", VIEWS),
        (
            "Edit::SetEnvironment",
            "plugins can't hand over an environment map's pixels yet \
             (`sandboxed-plugin-gaps.md`, lighting)",
        ),
        (
            "LayerChange::Crop",
            "volumes whose shape is a name, or a `crop` resource \
             (`sandboxed-plugin-gaps.md`, \"Settle the shape first\")",
        ),
        (
            "LayerChange::Capture",
            "plugins can't read a dataset folder yet \
             (`sandboxed-plugin-gaps.md`, \"Files\")",
        ),
        (
            "LayerChange::LostCapture",
            "only a project that didn't find its capture's folder has one",
        ),
    ];
    let code = edit_code();
    let wit =
        std::fs::read_to_string(root().join("crates/gw-plugin-wasm/wit/gausswerk.wit")).unwrap();
    // A selection is made through `selecting`, the rest through `editing`.
    let interface = |name: &str| {
        let start = wit
            .find(&format!("interface {name} {{"))
            .unwrap_or_else(|| panic!("a `{name}` interface"));
        let body = &wit[start..];
        &body[..body.find("\n}").unwrap()]
    };
    let (editing, selecting) = (interface("editing"), interface("selecting"));
    let declared = |function: &str| {
        let function = format!(" {function}: func(");
        editing.contains(&function) || selecting.contains(&function)
    };

    let mut listed: BTreeSet<&str> = renamed.iter().chain(&waiting).map(|(k, _)| *k).collect();
    assert_eq!(
        listed.len(),
        renamed.len() + waiting.len(),
        "a kind is listed twice"
    );
    let mut wrong = Vec::new();
    for (name, prefix) in enums {
        let kinds =
            kinds(&code, name).unwrap_or_else(|| panic!("gw-core's edits have no `enum {name}`"));
        for kind in kinds {
            let function = format!("{prefix}{}", kebab(&kind));
            let kind = format!("{name}::{kind}");
            let is_listed = listed.remove(kind.as_str());
            let other = renamed.iter().find(|(k, _)| *k == kind);
            match (other, is_listed, declared(&function)) {
                (Some((_, other)), ..) if !declared(other) => {
                    wrong.push(format!("{kind}: the WIT has no `{other}`"));
                }
                (_, true, true) => {
                    wrong.push(format!(
                        "{kind}: the WIT has `{function}`: take it off the list"
                    ));
                }
                (_, false, false) => wrong.push(format!(
                    "{kind}: the WIT has no `{function}`: add it, or list the kind with \
                     its function's other name or what it waits for"
                )),
                _ => {}
            }
        }
    }
    wrong.extend(
        listed
            .iter()
            .map(|kind| format!("{kind}: listed, but no such kind")),
    );
    assert!(
        wrong.is_empty(),
        "edits against `editing` and `selecting`:\n{}",
        wrong.join("\n")
    );
}
