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
    ("LayerChange", "a function per part, as `set-layer-visible`"),
    ("Trs", "translation, rotation and scale as tuples of `f32`"),
    ("Mat4", "`list<f32>` of 16, as `commit-transform`'s delta"),
    (
        "ColorAdjust",
        "set by name, a part at a time (`sandboxed-plugin-gaps.md`)",
    ),
    ("ContactShadowSettings", "set by name, a part at a time"),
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

/// Every kind of edit, of a layer's parts and of new layer has the `editing`
/// function sandboxed plugins ask for it with, or is listed with what it
/// waits for, so that a kind
/// added to gw-core fails this until sandboxed plugins can make it too, or
/// it says why not.
#[test]
fn every_edit_has_its_wit_function() {
    const MESHES: &str = "plugins can't read the document's meshes yet";
    const VIEWS: &str = "plugins can't read the saved views and camera paths yet \
        (`sandboxed-plugin-gaps.md`, output)";
    const BY_NAME: &str = "settings set by name, a part at a time \
        (`sandboxed-plugin-gaps.md`, \"Settle the shape first\")";
    // A kind, and its `editing` function or what it waits for.
    type Kind = (&'static str, Result<&'static str, &'static str>);
    let kinds: [(&str, &[Kind]); 3] = [
        (
            "Edit",
            &[
                ("Select", Ok("select")),
                ("SelectFaces", Err(MESHES)),
                ("SetStates", Ok("change-states")),
                ("SetFaceStates", Err(MESHES)),
                ("SplitOffFaces", Err(MESHES)),
                ("SetSplats", Ok("set-splats")),
                (
                    "RewriteSplats",
                    Err(
                        "set-splats covers the selectable splats; no plugin has asked \
                     for hidden, locked and cropped ones yet",
                    ),
                ),
                ("MoveSelection", Ok("move-selection")),
                ("AddLayer", Ok("add-layer")),
                ("DuplicateLayer", Ok("duplicate-layer")),
                ("RemoveLayer", Ok("remove-layer")),
                ("MoveLayer", Ok("move-layer")),
                ("MergeLayer", Ok("merge-layer")),
                // Its parts' functions are below.
                ("ChangeLayer", Ok("set-layer-visible")),
                ("MoveScene", Ok("move-scene")),
                ("SetUnits", Ok("set-units")),
                ("SetUpAxis", Ok("set-up-axis")),
                ("AddMeasurement", Ok("add-measurement")),
                ("ChangeMeasurement", Ok("change-measurement")),
                ("RemoveMeasurement", Ok("remove-measurement")),
                ("AddView", Err(VIEWS)),
                ("ChangeView", Err(VIEWS)),
                ("RemoveView", Err(VIEWS)),
                ("AddPath", Err(VIEWS)),
                ("ChangePath", Err(VIEWS)),
                ("RemovePath", Err(VIEWS)),
                ("SetLighting", Ok("set-setting")),
                (
                    "SetEnvironment",
                    Err("plugins can't hand over an environment map's pixels yet \
                     (`sandboxed-plugin-gaps.md`, lighting)"),
                ),
                ("SetPluginData", Ok("set-plugin-data")),
                ("Paint", Ok("paint-splats")),
                ("PaintFaces", Err(MESHES)),
                ("MergeSplats", Ok("merge-splats")),
                ("Deform", Ok("deform")),
                ("ApplyCrop", Ok("apply-crop")),
                ("ReduceSh", Ok("reduce-sh")),
                ("Batch", Ok("open-step")),
            ],
        ),
        (
            "LayerChange",
            &[
                ("Name", Ok("set-layer-name")),
                ("Visible", Ok("set-layer-visible")),
                ("Transform", Ok("set-layer-transform")),
                ("Adjust", Err(BY_NAME)),
                ("ContactShadows", Err(BY_NAME)),
                ("Relit", Ok("set-layer-relit")),
                ("CapturedLight", Err(BY_NAME)),
                ("LightBaked", Err(BY_NAME)),
                ("Crop", Err(BY_NAME)),
                (
                    "Capture",
                    Err("plugins can't read a dataset folder yet \
                     (`sandboxed-plugin-gaps.md`, \"Files\")"),
                ),
                (
                    "LostCapture",
                    Err("only a project that didn't find its capture's folder has one"),
                ),
                ("NodeVisible", Err(MESHES)),
                ("NodeTransform", Err(MESHES)),
            ],
        ),
        (
            "NewLayer",
            &[("Splats", Ok("add-layer")), ("Mesh", Err(MESHES))],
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
    for (name, listed) in kinds {
        let start = code
            .find(&format!("pub enum {name} {{"))
            .unwrap_or_else(|| panic!("gw-core's edits have no `pub enum {name}`"));
        let body = &code[start..];
        let body = &body[..body.find("\n}").unwrap()];
        // The variants start their lines, one indent in.
        let variants: Vec<&str> = body
            .lines()
            .filter_map(|line| line.strip_prefix("    "))
            .filter(|line| line.starts_with(|c: char| c.is_ascii_uppercase()))
            .map(|line| line.split(|c: char| !c.is_alphanumeric()).next().unwrap())
            .collect();
        let names: Vec<&str> = listed.iter().map(|(v, _)| *v).collect();
        assert_eq!(
            variants, names,
            "`{name}`'s kinds, in order, each with its `editing` function or what it waits for"
        );
        for (variant, function) in listed {
            if let Ok(function) = function {
                let declared = format!(" {function}: func(");
                assert!(
                    editing.contains(&declared) || selecting.contains(&declared),
                    "{name}::{variant}: neither `editing` nor `selecting` has `{function}`"
                );
            }
        }
    }
}
