//! The built-in plugins write their panels as data: [`PLUGIN_DRAWS_OWN_CONTROLS`].

use clippy_utils::diagnostics::span_lint_and_help;
use dylint_linting::{declare_lint, declare_lint_pass};
use rustc_hir::def_id::DefId;
use rustc_hir::{Expr, ExprKind};
use rustc_lint::{LateContext, LateLintPass, LintStore};
use rustc_middle::ty::{self, Ty};

declare_lint! {
    /// ### What it does
    /// Finds calls in the built-in plugins (`crates/plugins/`) that draw on an `egui::Ui`:
    /// egui's own, and those of `gw_plugin_kit::widgets`.
    ///
    /// ### Why
    /// Panels and options written as data, with `gw_plugin_kit::form`, all look and behave
    /// alike, and a change to a control reaches each of them. egui is for the viewport:
    /// drawing over it, handles, keys.
    ///
    /// ### Instead
    /// Write a form, adding the widget it lacks to the kit. A file with controls no form can
    /// express says why, at its top:
    /// `#![expect(plugin_draws_own_controls, reason = "..")]`.
    pub PLUGIN_DRAWS_OWN_CONTROLS,
    Warn,
    "a built-in plugin drawing controls with egui rather than `gw_plugin_kit::form`",
}

declare_lint_pass!(PluginDrawsOwnControls => [PLUGIN_DRAWS_OWN_CONTROLS]);

pub fn register(store: &mut LintStore) {
    store.register_lints(&[PLUGIN_DRAWS_OWN_CONTROLS]);
    if crate::in_folders(&["plugins"]) {
        store.register_late_lint_pass(Box::new(|_| Box::new(PluginDrawsOwnControls)));
    }
}

/// What a panel may ask of the `Ui` it hands to `form::show`: the frame's time and
/// another frame.
const ASKED: [&str; 2] = ["ctx", "input"];

impl<'tcx> LateLintPass<'tcx> for PluginDrawsOwnControls {
    fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
        let Some(called) = crate::function_named(cx, expr).filter(|&called| draws(cx, called))
        else {
            return;
        };
        let span = match expr.kind {
            ExprKind::MethodCall(method, ..) => method.ident.span,
            _ => expr.span,
        };
        span_lint_and_help(
            cx,
            PLUGIN_DRAWS_OWN_CONTROLS,
            span,
            format!(
                "`{}` draws a plugin's own controls",
                cx.tcx.def_path_str(called)
            ),
            None,
            "write panels and options with `gw_plugin_kit::form`, so that all plugins' look \
             and behave alike",
        );
    }
}

/// Whether `called` is a function of egui's, or of the kit's widgets, that takes or makes
/// a `Ui`.
fn draws(cx: &LateContext<'_>, called: DefId) -> bool {
    let egui = cx.tcx.crate_name(called.krate).as_str() == "egui"
        && !ASKED.contains(&cx.tcx.item_name(called).as_str());
    if !egui && !crate::in_module(cx, called, "gw_plugin_kit", "widgets") {
        return false;
    }
    let signature = cx.tcx.fn_sig(called).instantiate_identity().skip_binder();
    (signature.inputs_and_output.iter()).any(|ty| is_ui(cx, ty))
}

fn is_ui(cx: &LateContext<'_>, ty: Ty<'_>) -> bool {
    matches!(ty.peel_refs().kind(), ty::Adt(adt, _)
        if cx.tcx.item_name(adt.did()).as_str() == "Ui"
            && cx.tcx.crate_name(adt.did().krate).as_str() == "egui")
}
