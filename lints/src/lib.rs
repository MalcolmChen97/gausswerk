//! Gausswerk's own lint rules, which `cargo xtask lints` runs with dylint, as clippy runs
//! its own. A module each: the doc of its lint says what the rule asks, why, and what to
//! do instead. Code that has to break a rule says why where it does, in an
//! `#[expect(the_lint, reason = "..")]`, which warns once it's not needed.
//!
//! A lint sees one crate at a time, with its types. Rules that compare crates, manifests
//! or docs are tests in `crates/gausswerk/src/app/conventions.rs`.
//!
//! To add one: a module here with its `register`, called below, and a file in `ui_tests/`
//! with code that breaks the rule and code that doesn't, beside a `.stderr` of what the
//! lint says of it (a failing test names the file it saved that to). The compiler's crates
//! a lint is written on change from one nightly to the next: their docs are at
//! <https://doc.rust-lang.org/nightly/nightly-rustc/>.

#![feature(rustc_private)]
// The macros that declare a lint expand to it.
#![feature(default_field_values)]

extern crate rustc_ast;
extern crate rustc_data_structures;
extern crate rustc_errors;
extern crate rustc_hir;
extern crate rustc_lint;
extern crate rustc_middle;
extern crate rustc_session;
extern crate rustc_span;

use rustc_ast::{Inline, Item, ItemKind, ModKind};
use rustc_hir::HirId;
use rustc_hir::def_id::DefId;
use rustc_lint::{LateContext, LintContext, LintStore};
use rustc_span::source_map::SourceMap;
use rustc_span::{FileName, Span};

mod app_names_plugin_crate;
mod calls;
mod description_without_full_stop;
mod incomplete_all;
mod long_file;
mod plugin_draws_own_controls;
mod plugin_global_state;
mod plugin_reads_environment;
mod undocumented_module;

dylint_linting::dylint_library!();

/// What dylint calls, by this name, once it has loaded the library.
#[unsafe(no_mangle)]
pub fn register_lints(sess: &rustc_session::Session, lint_store: &mut LintStore) {
    dylint_linting::init_config(sess);
    app_names_plugin_crate::register(lint_store);
    calls::register(lint_store);
    description_without_full_stop::register(lint_store);
    incomplete_all::register(lint_store);
    long_file::register(lint_store);
    plugin_draws_own_controls::register(lint_store);
    plugin_global_state::register(lint_store);
    plugin_reads_environment::register(lint_store);
    undocumented_module::register(lint_store);
}

/// Stands in for the linted crate's folder in the lints' tests, whose code has none.
const FOLDER_IN_TESTS: &str = "GAUSSWERK_LINTS_FOLDER";

/// The folders of `crates/` with the plugin API, the kit and the built-in plugins.
const PLUGIN_SIDE: [&str; 4] = [
    "plugins",
    "gw-plugin-api",
    "gw-plugin-headless",
    "gw-plugin-kit",
];

/// Whether the crate being linted is in one of `folders` of `crates/`.
fn in_folders(folders: &[&str]) -> bool {
    let folder = std::env::var(FOLDER_IN_TESTS).or_else(|_| std::env::var("CARGO_MANIFEST_DIR"));
    let folder = folder.unwrap_or_default().replace('\\', "/") + "/";
    (folders.iter()).any(|name| folder.contains(&format!("/crates/{name}/")))
}

/// The code of the file `item` is, when it's a module in a file of its own.
fn file_of_module(item: &Item) -> Option<Span> {
    match item.kind {
        ItemKind::Mod(_, _, ModKind::Loaded(_, Inline::No { .. }, ref spans)) => {
            Some(spans.inner_span)
        }
        _ => None,
    }
}

/// Whether the file `span` is in is in a folder named one of `folders`, or is that module's
/// own file (`tests.rs`).
fn in_folders_of_file(map: &SourceMap, span: Span, folders: &[&str]) -> bool {
    let FileName::Real(name) = map.span_to_filename(span) else {
        return false;
    };
    name.local_path().is_some_and(|path| {
        let path = path.with_extension("");
        (path.components()).any(|part| folders.iter().any(|folder| part.as_os_str() == *folder))
    })
}

/// Whether the code at `id` is of tests, or in a file under a folder named one of `besides`.
fn in_tests(cx: &LateContext<'_>, id: HirId, span: Span, besides: &[&str]) -> bool {
    let map = cx.sess().source_map();
    clippy_utils::is_in_test(cx.tcx, id)
        // An integration test's helpers have no `#[cfg(test)]` above them.
        || in_folders_of_file(map, span, &["tests"])
        || in_folders_of_file(map, span, besides)
}

/// Whether `item` is defined in the module `module` at the root of the crate `krate`.
fn in_module(cx: &LateContext<'_>, item: DefId, krate: &str, module: &str) -> bool {
    let path = cx.tcx.def_path(item).data;
    let first = path.first().and_then(|first| first.data.get_opt_name());
    cx.tcx.crate_name(item.krate).as_str() == krate
        && first.is_some_and(|first| first.as_str() == module)
}

/// The function `expr` calls as a method or names by its path, as `.map(Ui::separator)` does.
fn function_named(cx: &LateContext<'_>, expr: &rustc_hir::Expr<'_>) -> Option<DefId> {
    use rustc_hir::ExprKind;
    use rustc_hir::def::DefKind;
    let named = match expr.kind {
        ExprKind::MethodCall(..) => cx.typeck_results().type_dependent_def_id(expr.hir_id),
        ExprKind::Path(ref path) => cx.qpath_res(path, expr.hir_id).opt_def_id(),
        _ => None,
    };
    named.filter(|&named| matches!(cx.tcx.def_kind(named), DefKind::Fn | DefKind::AssocFn))
}

#[test]
fn ui() {
    // SAFETY: the only test of this crate, so no other thread reads the environment.
    unsafe { std::env::set_var(FOLDER_IN_TESTS, "/crates/plugins/tested") };
    // The folder's name is replaced by `$DIR` wherever the output has it: just `ui` would be
    // found in `egui` too.
    dylint_testing::ui_test(env!("CARGO_PKG_NAME"), "ui_tests");
}
