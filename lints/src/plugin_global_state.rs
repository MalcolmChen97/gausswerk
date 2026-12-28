//! Plugins keep their state in themselves: [`PLUGIN_GLOBAL_STATE`].

use clippy_utils::diagnostics::span_lint_and_help;
use clippy_utils::is_in_test;
use dylint_linting::{declare_lint, declare_lint_pass};
use rustc_hir::def_id::DefId;
use rustc_hir::{AmbigArg, Expr, HirId, Item, ItemKind, QPath, Ty, TyKind};
use rustc_lint::{LateContext, LateLintPass, LintStore};
use rustc_middle::ty;
use rustc_span::Span;

declare_lint! {
    /// ### What it does
    /// Finds, in the plugin API, the kit and the built-in plugins, a `static` that can change
    /// (`static mut`, or one holding an atomic, a lock or a cell), a `thread_local!`, a
    /// downcast, and the types of `std::any`. Tests may have them.
    ///
    /// ### Why
    /// Plugins share state only through the document and the API. A global is one for every
    /// instance of a plugin, and for every test at once; a downcast reaches past the API to
    /// the type behind a trait object.
    ///
    /// ### Instead
    /// Keep the state in the plugin's own struct, and share it through the document.
    pub PLUGIN_GLOBAL_STATE,
    Warn,
    "a plugin's state kept or reached outside the plugin and the document",
}

declare_lint_pass!(PluginGlobalState => [PLUGIN_GLOBAL_STATE]);

pub fn register(store: &mut LintStore) {
    store.register_lints(&[PLUGIN_GLOBAL_STATE]);
    let folders = [
        "plugins",
        "gw-plugin-api",
        "gw-plugin-headless",
        "gw-plugin-kit",
    ];
    if crate::in_folders(&folders) {
        store.register_late_lint_pass(Box::new(|_| Box::new(PluginGlobalState)));
    }
}

const GLOBAL: &str = "a global is one for every instance of a plugin, and every test";
const DOWNCAST: &str = "a downcast reaches past the plugin API";

impl<'tcx> LateLintPass<'tcx> for PluginGlobalState {
    fn check_item(&mut self, cx: &LateContext<'tcx>, item: &'tcx Item<'tcx>) {
        let ty = || {
            cx.tcx
                .type_of(item.owner_id)
                .instantiate_identity()
                .skip_norm_wip()
        };
        let global = match item.kind {
            // A `thread_local!` has one inside, and is reported by the constant it makes.
            ItemKind::Static(..) if item.span.from_expansion() => false,
            // Freeze: with nothing in it that changes behind a shared reference.
            ItemKind::Static(mutability, ..) => {
                mutability.is_mut() || !ty().is_freeze(cx.tcx, cx.typing_env())
            }
            ItemKind::Const(..) => matches!(ty().kind(), ty::Adt(adt, _)
                if cx.tcx.item_name(adt.did()).as_str() == "LocalKey"),
            _ => false,
        };
        if global {
            report(cx, item.hir_id(), item.span.source_callsite(), GLOBAL);
        }
    }

    fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
        let downcast = |called: DefId| {
            !called.is_local() && cx.tcx.item_name(called).as_str().starts_with("downcast")
        };
        if crate::function_named(cx, expr).is_some_and(downcast) {
            report(cx, expr.hir_id, expr.span, DOWNCAST);
        }
    }

    fn check_ty(&mut self, cx: &LateContext<'tcx>, ty: &'tcx Ty<'tcx, AmbigArg>) {
        let of_any = |named: Option<DefId>| {
            named.is_some_and(|named| crate::in_module(cx, named, "core", "any"))
        };
        let found = match ty.kind {
            TyKind::Path(QPath::Resolved(_, path)) => of_any(path.res.opt_def_id()),
            TyKind::TraitObject(bounds, _) => {
                (bounds.iter()).any(|bound| of_any(bound.trait_ref.trait_def_id()))
            }
            _ => false,
        };
        if found {
            report(cx, ty.hir_id, ty.span, DOWNCAST);
        }
    }
}

fn report(cx: &LateContext<'_>, at: HirId, span: Span, what: &'static str) {
    if !is_in_test(cx.tcx, at) {
        span_lint_and_help(
            cx,
            PLUGIN_GLOBAL_STATE,
            span,
            what,
            None,
            "keep state in the plugin itself, and share it through the document and the API",
        );
    }
}
