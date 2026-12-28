//! Plugins get their settings through the API: [`PLUGIN_READS_ENVIRONMENT`].

use clippy_utils::diagnostics::span_lint_and_help;
use dylint_linting::{declare_lint, declare_lint_pass};
use rustc_hir::Expr;
use rustc_lint::{LateContext, LateLintPass, LintStore};

declare_lint! {
    /// ### What it does
    /// Finds reads of environment variables in the plugin API, the kit and the built-in
    /// plugins. Tests and examples may read them (`GAUSSWERK_TEST_*`, for real scenes).
    ///
    /// ### Why
    /// A setting in the environment is one the user can't see or change in the app, and
    /// there is no environment on the web or in the sandbox.
    ///
    /// ### Instead
    /// Keep settings in the plugin, which `save_settings` saves, and get files through
    /// formats and dialogs.
    pub PLUGIN_READS_ENVIRONMENT,
    Warn,
    "a plugin reading an environment variable",
}

declare_lint_pass!(PluginReadsEnvironment => [PLUGIN_READS_ENVIRONMENT]);

pub fn register(store: &mut LintStore) {
    store.register_lints(&[PLUGIN_READS_ENVIRONMENT]);
    if crate::in_folders(&crate::PLUGIN_SIDE) {
        store.register_late_lint_pass(Box::new(|_| Box::new(PluginReadsEnvironment)));
    }
}

const READS: [&str; 4] = ["var", "var_os", "vars", "vars_os"];

impl<'tcx> LateLintPass<'tcx> for PluginReadsEnvironment {
    fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
        let reads = crate::function_named(cx, expr).is_some_and(|called| {
            crate::in_module(cx, called, "std", "env")
                && READS.contains(&cx.tcx.item_name(called).as_str())
        });
        if reads && !crate::in_tests(cx, expr.hir_id, expr.span, &["examples"]) {
            span_lint_and_help(
                cx,
                PLUGIN_READS_ENVIRONMENT,
                expr.span,
                "a plugin's settings don't come from the environment",
                None,
                "keep them in the plugin, saved with `save_settings`, and get files through \
                 formats and dialogs",
            );
        }
    }
}
