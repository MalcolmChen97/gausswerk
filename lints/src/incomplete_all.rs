//! A list of all kinds has them all: [`INCOMPLETE_ALL`].

use std::ops::ControlFlow;

use clippy_utils::diagnostics::span_lint_and_help;
use clippy_utils::visitors::for_each_expr;
use dylint_linting::{declare_lint, declare_lint_pass};
use rustc_data_structures::fx::FxHashSet;
use rustc_hir::def::{CtorOf, DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::{ExprKind, ImplItem};
use rustc_lint::{LateContext, LateLintPass, LintStore};
use rustc_middle::mir::ConstValue;
use rustc_middle::mir::interpret::Scalar;
use rustc_middle::ty::{self, AssocKind, Ty};

declare_lint! {
    /// ### What it does
    /// Finds a constant `ALL` of an enum that leaves out one of its kinds, or of a set of
    /// flags that leaves out a flag (a constant of the type with a single bit).
    ///
    /// ### Why
    /// What goes through the kinds (the rails' groups, a panel's choices, the names
    /// sandboxed plugins use) leaves one out without a word, where a `match` wouldn't
    /// compile.
    ///
    /// ### Instead
    /// List it.
    pub INCOMPLETE_ALL,
    Warn,
    "an `ALL` that doesn't list every kind",
}

declare_lint_pass!(IncompleteAll => [INCOMPLETE_ALL]);

pub fn register(store: &mut LintStore) {
    store.register_lints(&[INCOMPLETE_ALL]);
    store.register_late_lint_pass(Box::new(|_| Box::new(IncompleteAll)));
}

impl<'tcx> LateLintPass<'tcx> for IncompleteAll {
    fn check_impl_item(&mut self, cx: &LateContext<'tcx>, item: &'tcx ImplItem<'tcx>) {
        let all = item.owner_id.def_id;
        if item.ident.as_str() != "ALL"
            || !matches!(cx.tcx.def_kind(all), DefKind::AssocConst { .. })
        {
            return;
        }
        let kinds = kinds(cx, cx.tcx.local_parent(all));
        let listed = named_in(cx, all);
        let missing: Vec<_> = (kinds.into_iter())
            .filter(|kind| !listed.contains(kind))
            .map(|kind| format!("`{}`", cx.tcx.item_name(kind)))
            .collect();
        if !missing.is_empty() {
            span_lint_and_help(
                cx,
                INCOMPLETE_ALL,
                item.ident.span,
                format!("this `ALL` leaves out {}", missing.join(", ")),
                None,
                "what goes through `ALL` would leave them out without a word: list them",
            );
        }
    }
}

/// The kinds of the type `implementation` is of: an enum's variants, or the flags among
/// the constants of `implementation`.
fn kinds(cx: &LateContext<'_>, implementation: LocalDefId) -> Vec<DefId> {
    let of = type_of(cx, implementation.to_def_id());
    match of.kind() {
        ty::Adt(adt, _) if adt.is_enum() => adt.variants().iter().map(|kind| kind.def_id).collect(),
        _ => (cx
            .tcx
            .associated_items(implementation)
            .in_definition_order())
        .filter(|item| matches!(item.kind, AssocKind::Const { .. }))
        .map(|item| item.def_id)
        .filter(|&constant| type_of(cx, constant) == of && is_flag(cx, constant))
        .collect(),
    }
}

fn type_of<'tcx>(cx: &LateContext<'tcx>, item: DefId) -> Ty<'tcx> {
    cx.tcx.type_of(item).instantiate_identity().skip_norm_wip()
}

/// Whether `constant` is a number, or a struct of one, with a single bit set.
fn is_flag(cx: &LateContext<'_>, constant: DefId) -> bool {
    matches!(cx.tcx.const_eval_poly(constant), Ok(ConstValue::Scalar(Scalar::Int(value)))
        if value.to_bits_unchecked().count_ones() == 1)
}

/// The variants and associated constants the constant `all` names.
fn named_in(cx: &LateContext<'_>, all: LocalDefId) -> FxHashSet<DefId> {
    let mut named = FxHashSet::default();
    let types = cx.tcx.typeck(all);
    let _: Option<()> = for_each_expr(cx.tcx, cx.tcx.hir_body_owned_by(all).value, |expr| {
        if let ExprKind::Path(path) | ExprKind::Struct(&path, ..) = expr.kind {
            match types.qpath_res(&path, expr.hir_id) {
                Res::Def(DefKind::Ctor(CtorOf::Variant, _), constructor) => {
                    named.insert(cx.tcx.parent(constructor));
                }
                Res::Def(DefKind::Variant | DefKind::AssocConst { .. }, it) => {
                    named.insert(it);
                }
                _ => {}
            }
        }
        ControlFlow::Continue(())
    });
    named
}
