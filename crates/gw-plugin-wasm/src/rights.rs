//! What a plugin may do, worked out from what it imports rather than from
//! anything it says about itself. A component can only call the functions
//! the host links in, and it lists each interface it uses among its imports
//! (`gausswerk:plugin/editing@0.1.14`), with the functions it calls from it:
//! an import the linker doesn't have by that name fails the link, so there's
//! no other way in. The host reads them before any of the plugin's code
//! runs, and the app asks the user about the rights they add up to.
//!
//! A component imports only the functions it calls (wit-component leaves
//! out the rest of the world), but an interface whose types its exports
//! use is imported for those alone: every mesh format imports `files`, for
//! the `resolver` its `read-mesh` is lent, and every job `job-control`, for
//! `progress`. So rights go by the functions imported, not the interfaces.
//! A function that both reads and writes, or an interface whose functions
//! can't be told apart by what they do, gets one right covering all of it.

use std::collections::BTreeSet;

/// Something a plugin can do, from the functions it imports.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Right {
    /// Read the open scene's splats, select splats (undoable) and color them
    /// in the view: what `host`, `tool-control` and the actions a call
    /// returns allow. Every plugin has it.
    Scene,
    /// Delete, hide, lock, change and add splats (undoable): `editing`.
    Edit,
    /// Run work in the background with no time limit: `job-control`'s
    /// `start-job` and `start-job-with`.
    Jobs,
    /// Read the files next to a file it opens: `files`' `resolve`.
    Files,
}

impl Right {
    pub const ALL: [Right; 4] = [Right::Scene, Right::Edit, Right::Jobs, Right::Files];

    /// A name that stays the same between versions, to store approvals by.
    pub fn key(self) -> &'static str {
        match self {
            Right::Scene => "scene",
            Right::Edit => "edit",
            Right::Jobs => "jobs",
            Right::Files => "files",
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
                "Read the splats of the open scene, select splats (undoable) and color them \
                 in the view"
            }
            Right::Edit => {
                "Change splats: delete, hide, lock, move or recolor them, and add layers \
                 (undoable)"
            }
            Right::Jobs => {
                "Run work in the background, without a time limit, on a copy of the splats"
            }
            Right::Files => {
                "Read the files next to a file opened with its formats (in that file's folder \
                 and the folders under it)"
            }
        }
    }

    /// The right importing `function` of `interface` (one of this
    /// package's, without the version) adds, if any.
    fn of_function(interface: &str, function: &str) -> Option<Right> {
        match (interface, function) {
            ("editing", _) => Some(Right::Edit),
            // A job reporting its progress: it only runs once started.
            ("job-control", "[method]progress.report") => None,
            ("job-control", _) => Some(Right::Jobs),
            ("files", _) => Some(Right::Files),
            // Reads of the scene (`host`; `tool-control`'s picks of the
            // surface under the pointer, previews and gizmo): every plugin
            // has `Scene`.
            ("host" | "tool-control", _) => Some(Right::Scene),
            // `splat-io` and `mesh-io`: the handles a file format is lent
            // for a file the user opens or saves with it, nothing the plugin
            // can reach by itself. `types` has no functions.
            _ => None,
        }
    }
}

/// The package every one of the host's own interfaces is in.
const PACKAGE: &str = "gausswerk:plugin/";

/// The rights of a component with these imports: each interface's name (as
/// `gausswerk:plugin/editing@0.1.14`) with the functions it imports from it
/// (as the component model names them: `start-job`,
/// `[method]resolver.resolve`). Always [`Right::Scene`], and one for each
/// function that adds one. Other packages' imports (the WASI the host
/// stubs, which grants nothing but stderr) add none.
pub fn rights_of<I, N, F, S>(imports: I) -> BTreeSet<Right>
where
    I: IntoIterator<Item = (N, F)>,
    N: AsRef<str>,
    F: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut rights = BTreeSet::from([Right::Scene]);
    for (name, functions) in imports {
        let Some(interface) = name.as_ref().strip_prefix(PACKAGE) else {
            continue;
        };
        let interface = interface.split_once('@').map_or(interface, |(i, _)| i);
        for function in functions {
            rights.extend(Right::of_function(interface, function.as_ref()));
        }
    }
    rights
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rights of a component importing `functions` from `interface`.
    fn rights(interface: &str, functions: &[&str]) -> BTreeSet<Right> {
        rights_of([(interface, functions.to_vec())])
    }

    fn with(right: Right) -> BTreeSet<Right> {
        BTreeSet::from([Right::Scene, right])
    }

    const SCENE: [Right; 1] = [Right::Scene];

    #[test]
    fn a_plugin_that_only_reads_has_the_scene_right() {
        let imports = [
            ("gausswerk:plugin/types@0.1.0", vec![]),
            (
                "gausswerk:plugin/host@0.1.0",
                vec!["[method]document.opacities", "log"],
            ),
            ("wasi:cli/stderr@0.2.0", vec!["get-stderr"]),
            ("wasi:filesystem/preopens@0.2.0", vec!["get-directories"]),
        ];
        assert_eq!(rights_of(imports), BTreeSet::from(SCENE));
        assert_eq!(
            rights_of::<_, &str, Vec<&str>, &str>([]),
            BTreeSet::from(SCENE)
        );
    }

    #[test]
    fn each_function_that_does_more_adds_its_right() {
        let editing = "gausswerk:plugin/editing@0.1.14";
        assert_eq!(rights(editing, &["add-layer"]), with(Right::Edit));
        let jobs = "gausswerk:plugin/job-control@0.1.4";
        assert_eq!(rights(jobs, &["start-job"]), with(Right::Jobs));
        assert_eq!(rights(jobs, &["start-job-with"]), with(Right::Jobs));
        let files = "gausswerk:plugin/files@0.1.13";
        assert_eq!(
            rights(files, &["[method]resolver.resolve"]),
            with(Right::Files)
        );
        // Without a version too.
        let files = "gausswerk:plugin/files";
        assert_eq!(
            rights(files, &["[method]resolver.resolve"]),
            with(Right::Files)
        );
        let tools = "gausswerk:plugin/tool-control@0.1.14";
        assert_eq!(rights(tools, &["pick-surface"]), BTreeSet::from(SCENE));
    }

    #[test]
    fn an_interface_imported_for_its_types_adds_nothing() {
        // A mesh format's `files`, a job's `job-control`, an edit's
        // `splat-io`.
        for interface in ["files", "job-control", "editing", "splat-io", "mesh-io"] {
            let name = format!("gausswerk:plugin/{interface}@0.1.14");
            assert_eq!(rights(&name, &[]), BTreeSet::from(SCENE), "{interface}");
        }
        let jobs = "gausswerk:plugin/job-control@0.1.14";
        assert_eq!(
            rights(jobs, &["[method]progress.report"]),
            BTreeSet::from(SCENE)
        );
        // A format's handles.
        let splat_io = "gausswerk:plugin/splat-io@0.1.14";
        let functions = ["[method]cloud-builder.add", "[method]output.write"];
        assert_eq!(rights(splat_io, &functions), BTreeSet::from(SCENE));
    }

    #[test]
    fn only_the_hosts_package_counts() {
        let other = "other:plugin/editing@0.1.14";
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
