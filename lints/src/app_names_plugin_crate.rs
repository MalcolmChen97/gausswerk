//! The app reaches its plugins through the registry: [`APP_NAMES_PLUGIN_CRATE`].

use clippy_utils::diagnostics::span_lint_and_help;
use dylint_linting::{declare_lint, declare_lint_pass};
use rustc_hir::{HirId, Path};
use rustc_lint::{LateContext, LateLintPass, LintStore};

declare_lint! {
    /// ### What it does
    /// Finds paths in the app (`crates/gausswerk`) into a built-in plugin's crate.
    ///
    /// ### Why
    /// The built-in plugins have a third party's seams, so what the app needs of one is
    /// something any plugin can give it. The app registers them by a list its build script
    /// writes from the features that are on, and builds without any of them.
    ///
    /// ### Instead
    /// Reach plugins through the registry, adding to `gw-plugin-api` what it lacks.
    pub APP_NAMES_PLUGIN_CRATE,
    Warn,
    "the app naming a built-in plugin's crate",
}

declare_lint_pass!(AppNamesPluginCrate => [APP_NAMES_PLUGIN_CRATE]);

pub fn register(store: &mut LintStore) {
    store.register_lints(&[APP_NAMES_PLUGIN_CRATE]);
    if crate::in_folders(&["gausswerk"]) {
        store.register_late_lint_pass(Box::new(|_| Box::new(AppNamesPluginCrate)));
    }
}

/// The crates named as plugins are that aren't built in: what plugins are written on, the
/// sandbox's host, and the example, which the app's tests and example run with.
const NOT_BUILT_IN: [&str; 5] = [
    "gw_plugin_api",
    "gw_plugin_headless",
    "gw_plugin_kit",
    "gw_plugin_wasm",
    "gw_plugin_example",
];

impl<'tcx> LateLintPass<'tcx> for AppNamesPluginCrate {
    fn check_path(&mut self, cx: &LateContext<'tcx>, path: &Path<'tcx>, _: HirId) {
        // Every segment, not what the path ends at alone: that can be an item the plugin
        // re-exports.
        let named = (path.segments.iter()).filter_map(|segment| segment.res.opt_def_id());
        let plugin = (named.chain(path.res.opt_def_id()))
            .map(|named| cx.tcx.crate_name(named.krate))
            .find(|name| {
                name.as_str().starts_with("gw_plugin_") && !NOT_BUILT_IN.contains(&name.as_str())
            });
        if let Some(plugin) = plugin {
            span_lint_and_help(
                cx,
                APP_NAMES_PLUGIN_CRATE,
                path.span,
                format!("the app names the plugin crate `{plugin}`"),
                None,
                "reach plugins through the registry",
            );
        }
    }
}
