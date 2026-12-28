//! Gausswerk's own lint rules, which `scripts/lints.sh` runs with dylint, as clippy runs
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

extern crate rustc_errors;
extern crate rustc_hir;
extern crate rustc_lint;
extern crate rustc_middle;
extern crate rustc_session;
extern crate rustc_span;

use rustc_hir::def_id::DefId;
use rustc_lint::{LateContext, LintStore};

mod plugin_draws_own_controls;
mod plugin_global_state;

dylint_linting::dylint_library!();

/// What dylint calls, by this name, once it has loaded the library.
#[unsafe(no_mangle)]
pub fn register_lints(sess: &rustc_session::Session, lint_store: &mut LintStore) {
    dylint_linting::init_config(sess);
    plugin_draws_own_controls::register(lint_store);
    plugin_global_state::register(lint_store);
}

/// Stands in for the linted crate's folder in the lints' tests, whose code has none.
const FOLDER_IN_TESTS: &str = "GAUSSWERK_LINTS_FOLDER";

/// Whether the crate being linted is in one of `folders` of `crates/`.
fn in_folders(folders: &[&str]) -> bool {
    let folder = std::env::var(FOLDER_IN_TESTS).or_else(|_| std::env::var("CARGO_MANIFEST_DIR"));
    let folder = folder.unwrap_or_default().replace('\\', "/") + "/";
    (folders.iter()).any(|name| folder.contains(&format!("/crates/{name}/")))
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
