//! What a plugin may do, worked out from what it imports rather than from
//! anything it says about itself. A component can only call the functions
//! the host links in, and it lists each interface it uses among its imports
//! (`gausswerk:plugin/editing@0.3.0`), with the functions it calls from it:
//! an import the linker doesn't have by that name fails the link, so there's
//! no other way in. The host reads them before any of the plugin's code
//! runs, and the app asks the user about the rights they add up to.
//!
//! A component imports only the functions it calls (wit-component leaves
//! out the rest of the world), but an interface whose types its exports
//! use is imported for those alone: every mesh format imports `files`, for
//! the `resolver` its `read-mesh` is lent, and every job `job-control`, for
//! `progress` (and with it `files` and `views`, for what a job may be given). So rights go by the functions imported, not the interfaces.
//! A function that both reads and writes, or an interface whose functions
//! can't be told apart by what they do, gets one right covering all of it.

use std::collections::BTreeSet;

/// Something a plugin can do, from the functions it imports.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Right {
    /// Read the open scene, select splats (undoable), color them in the
    /// view, show notices, pick tools, panels and the active layer, move the
    /// camera and put text on the clipboard: what `host`, `tool-control`, `app-control`, `requests` and
    /// the actions a call returns allow. Every plugin has it.
    Scene,
    /// Delete, hide, lock, change, paint, bend and add splats, change and
    /// remove layers, move the scene and what's selected, and keep data in
    /// it (undoable): `editing`.
    Edit,
    /// Run work in the background with no time limit: `job-control`'s
    /// `start-job`, and a command's run (`registry`'s `add-command`, in a
    /// plugin that exports `commands`).
    Jobs,
    /// Read the files next to a file it opens: `files`' `resolve`.
    Files,
    /// Ask the user for files and folders to read and for where to save
    /// files, and read and write those: `requests`' `ask-files`, `ask-folder`
    /// and `ask-save`.
    Dialogs,
}

impl Right {
    pub const ALL: [Right; 5] = [
        Right::Scene,
        Right::Edit,
        Right::Jobs,
        Right::Files,
        Right::Dialogs,
    ];

    /// A name that stays the same between versions, to store approvals by.
    pub fn key(self) -> &'static str {
        match self {
            Right::Scene => "scene",
            Right::Edit => "edit",
            Right::Jobs => "jobs",
            Right::Files => "files",
            Right::Dialogs => "dialogs",
        }
    }

    /// The right [`Self::key`] names.
    pub fn from_key(key: &str) -> Option<Right> {
        Right::ALL.into_iter().find(|r| r.key() == key)
    }

    /// What it lets the plugin do, for the user.
    pub fn description(self) -> &'static str {
        match self {
            Right::Scene => {
                "Read the open scene, select splats (undoable), color them in the view, \
                 show notices, pick tools, panels, the active layer and camera views, and \
                 put text on the clipboard"
            }
            Right::Edit => {
                "Change the scene: select, delete, hide, lock, move, paint, bend or recolor \
                 splats, add, change and remove layers, and keep data in it (undoable)"
            }
            Right::Jobs => {
                "Run work in the background, without a time limit, on a copy of the splats"
            }
            Right::Files => {
                "Read the files next to a file opened with its formats (in that file's folder \
                 and the folders under it)"
            }
            Right::Dialogs => {
                "Ask you for files and folders to read, and where to save files (only what \
                 you pick)"
            }
        }
    }

    /// The right importing `function` of `interface` (one of this
    /// package's, without the version) adds, if any.
    fn of_function(interface: &str, function: &str) -> Option<Right> {
        match (interface, function) {
            ("editing", _) => Some(Right::Edit),
            // A job reporting its progress or handing back its result: it
            // only runs once started.
            (
                "job-control",
                "[method]progress.report"
                | "hand-back"
                | "warn"
                | "given"
                | "given-target"
                | "given-views",
            ) => None,
            ("job-control", _) | ("registry", ADD_COMMAND) => {
                // A command's run is a job.
                Some(Right::Jobs)
            }
            ("files", "[method]resolver.resolve") => Some(Right::Files),
            // What the user picked, or a file to save where they said: only
            // the dialogs give the plugin either.
            ("files", _) => None,
            ("requests", "ask-files" | "ask-folder" | "ask-save") => Some(Right::Dialogs),
            // Views the app drew of the scene, which only `requests` gives the
            // plugin, and requests for them, which do nothing until it has them
            // drawn.
            ("views", _) => None,
            // Reads of the scene (`host`; `tool-control`'s picks of the
            // surface under the pointer, previews and gizmo), and what the
            // user could do as easily and undo or redo (`app-control`'s
            // notices, tools, panels, active layer, camera and copies; a text
            // pasted, which the user hands it), and `requests`' reads
            // of the scene worked out on the GPU, and `selecting`'s
            // selections, undone as one is: every plugin has `Scene`.
            ("host" | "tool-control" | "app-control" | "requests" | "selecting", _) => {
                Some(Right::Scene)
            }
            // `splat-io` and `mesh-io`: the handles a file format is lent
            // for a file the user opens or saves with it, nothing the plugin
            // can reach by itself, and scenes it builds, which do nothing until
            // `editing` adds them. `registry`, `widgets` and `viewport`:
            // what it adds to the app and draws in its own panels, options
            // and marks. `types`: shaders, which do nothing until another
            // interface's function runs them.
            ("splat-io" | "mesh-io" | "types" | "registry" | "widgets" | "viewport", _) => None,
            // Not one of the host's: it can't be linked.
            _ => None,
        }
    }
}

/// The interfaces the host links, each with its right decided in
/// `Right::of_function`: a test checks the WIT file's `full-plugin` world
/// imports no other, so a new one gets a right (or a reason for none) with
/// it.
pub const INTERFACES: [&str; 15] = [
    "types",
    "host",
    "registry",
    "widgets",
    "viewport",
    "selecting",
    "splat-io",
    "mesh-io",
    "files",
    "views",
    "job-control",
    "editing",
    "tool-control",
    "app-control",
    "requests",
];

/// `registry`'s function that adds a command.
const ADD_COMMAND: &str = "[method]registrar.add-command";

/// The package every one of the host's own interfaces is in.
pub(crate) const PACKAGE: &str = "gausswerk:plugin/";

/// The rights of a component with these imports: each interface's name (as
/// `gausswerk:plugin/editing@0.3.0`) with the functions it imports from it
/// (as the component model names them: `start-job`,
/// `[method]resolver.resolve`). Always [`Right::Scene`], and one for each
/// function that adds one. Other packages' imports (the WASI the host
/// stubs, which grants nothing but stderr) add none.
///
/// `add-command` adds its right only with `commands` among the `exports`, as
/// it fails without: the TypeScript compiler imports every method of a
/// resource, so each plugin made with it has `add-command`.
pub(crate) fn rights_of<I, N, F, S>(imports: I, exports: &[String]) -> BTreeSet<Right>
where
    I: IntoIterator<Item = (N, F)>,
    N: AsRef<str>,
    F: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let runs_commands = exports.iter().any(|name| {
        let interface = name.strip_prefix(PACKAGE);
        interface.is_some_and(|i| i == "commands" || i.starts_with("commands@"))
    });
    let mut rights = BTreeSet::from([Right::Scene]);
    for (name, functions) in imports {
        let Some(interface) = name.as_ref().strip_prefix(PACKAGE) else {
            continue;
        };
        let interface = interface.split_once('@').map_or(interface, |(i, _)| i);
        for function in functions {
            let function = function.as_ref();
            if function == ADD_COMMAND && !runs_commands {
                continue;
            }
            rights.extend(Right::of_function(interface, function));
        }
    }
    rights
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rights of a component importing `functions` from `interface`.
    fn rights(interface: &str, functions: &[&str]) -> BTreeSet<Right> {
        rights_of([(interface, functions.to_vec())], &[])
    }

    fn with(right: Right) -> BTreeSet<Right> {
        BTreeSet::from([Right::Scene, right])
    }

    const SCENE: [Right; 1] = [Right::Scene];

    #[test]
    fn a_plugin_that_only_reads_has_the_scene_right() {
        let imports = [
            ("gausswerk:plugin/types@0.3.0", vec![]),
            (
                "gausswerk:plugin/host@0.3.0",
                vec!["[method]document.opacities", "log"],
            ),
            ("wasi:cli/stderr@0.3.0", vec!["get-stderr"]),
            ("wasi:filesystem/preopens@0.3.0", vec!["get-directories"]),
        ];
        assert_eq!(rights_of(imports, &[]), BTreeSet::from(SCENE));
        assert_eq!(
            rights_of::<_, &str, Vec<&str>, &str>([], &[]),
            BTreeSet::from(SCENE)
        );
    }

    #[test]
    fn each_function_that_does_more_adds_its_right() {
        let editing = "gausswerk:plugin/editing@0.3.0";
        assert_eq!(rights(editing, &["add-layer"]), with(Right::Edit));
        let jobs = "gausswerk:plugin/job-control@0.3.0";
        assert_eq!(rights(jobs, &["start-job"]), with(Right::Jobs));
        // A command, where the plugin can have one.
        let registry = "gausswerk:plugin/registry@0.3.0";
        let with_exports = |exports: &[&str]| {
            let exports: Vec<_> = exports.iter().map(|&e| e.to_owned()).collect();
            rights_of([(registry, [ADD_COMMAND])], &exports)
        };
        let commands = "gausswerk:plugin/commands@0.3.0";
        assert_eq!(with_exports(&[commands]), with(Right::Jobs));
        assert_eq!(
            with_exports(&["gausswerk:plugin/menus@0.3.0"]),
            BTreeSet::from(SCENE)
        );
        let files = "gausswerk:plugin/files@0.3.0";
        assert_eq!(
            rights(files, &["[method]resolver.resolve"]),
            with(Right::Files)
        );
        // Dialogs, but not what's read of what they gave.
        let requests = "gausswerk:plugin/requests@0.3.0";
        for function in ["ask-files", "ask-folder", "ask-save"] {
            assert_eq!(
                rights(requests, &[function]),
                with(Right::Dialogs),
                "{function}"
            );
        }
        assert_eq!(rights(requests, &["ask-hits"]), BTreeSet::from(SCENE));
        let picked = ["[method]picked-files.open", "save"];
        assert_eq!(rights(files, &picked), BTreeSet::from(SCENE));
        // Without a version too.
        let files = "gausswerk:plugin/files";
        assert_eq!(
            rights(files, &["[method]resolver.resolve"]),
            with(Right::Files)
        );
        let tools = "gausswerk:plugin/tool-control@0.3.0";
        assert_eq!(rights(tools, &["pick-surface"]), BTreeSet::from(SCENE));
        let app = "gausswerk:plugin/app-control@0.3.0";
        assert_eq!(rights(app, &["move-camera"]), BTreeSet::from(SCENE));
        let editing = "gausswerk:plugin/editing@0.3.0";
        let functions = ["set-layer-visible", "commit-transform", "set-plugin-data"];
        for function in functions {
            assert_eq!(
                rights(editing, &[function]),
                with(Right::Edit),
                "{function}"
            );
        }
    }

    #[test]
    fn an_interface_imported_for_its_types_adds_nothing() {
        // A mesh format's `files`, a job's `job-control`, an edit's
        // `splat-io`.
        for interface in ["files", "job-control", "editing", "splat-io", "mesh-io"] {
            let name = format!("gausswerk:plugin/{interface}@0.3.0");
            assert_eq!(rights(&name, &[]), BTreeSet::from(SCENE), "{interface}");
        }
        let jobs = "gausswerk:plugin/job-control@0.3.0";
        assert_eq!(
            rights(jobs, &["[method]progress.report"]),
            BTreeSet::from(SCENE)
        );
        // A format's handles.
        let splat_io = "gausswerk:plugin/splat-io@0.3.0";
        let functions = ["[method]cloud-builder.add", "[method]output.write"];
        assert_eq!(rights(splat_io, &functions), BTreeSet::from(SCENE));
    }

    #[test]
    fn only_the_hosts_package_counts() {
        let other = "other:plugin/editing@0.3.0";
        assert_eq!(rights(other, &["add-layer"]), BTreeSet::from(SCENE));
        assert_eq!(rights("editing", &["add-layer"]), BTreeSet::from(SCENE));
    }

    #[test]
    fn keys_name_their_right() {
        for right in Right::ALL {
            assert_eq!(Right::from_key(right.key()), Some(right));
        }
        assert_eq!(Right::from_key("network"), None);
    }
}
