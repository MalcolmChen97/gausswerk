//! Descriptions are sentences: [`DESCRIPTION_WITHOUT_FULL_STOP`].

use clippy_utils::diagnostics::span_lint_and_help;
use dylint_linting::{declare_lint, declare_lint_pass};
use rustc_ast::LitKind;
use rustc_hir::def::DefKind;
use rustc_hir::{Expr, ExprKind, ImplItem, ImplItemKind};
use rustc_lint::{LateContext, LateLintPass, LintStore};

declare_lint! {
    /// ### What it does
    /// Finds descriptions that don't end with a full stop, where they're written out:
    /// tooltips (`on_hover_text`, `on_disabled_hover_text`, a form's `hint`), and what a
    /// trait's `hint`, `description` or `disabled_hint` returns.
    ///
    /// ### Why
    /// The interface reads as one (`docs/ux-grammar.md`, "Interaction grammar", rule 8):
    /// descriptions are sentences, and names, which text of one or two words is taken for,
    /// aren't.
    ///
    /// ### Instead
    /// End it with a full stop.
    pub DESCRIPTION_WITHOUT_FULL_STOP,
    Warn,
    "a description that doesn't end with a full stop",
}

declare_lint_pass!(DescriptionWithoutFullStop => [DESCRIPTION_WITHOUT_FULL_STOP]);

pub fn register(store: &mut LintStore) {
    store.register_lints(&[DESCRIPTION_WITHOUT_FULL_STOP]);
    store.register_late_lint_pass(Box::new(|_| Box::new(DescriptionWithoutFullStop)));
}

/// The methods that take a description, first: egui's, and a form's.
const TAKE: [&str; 3] = ["on_hover_text", "on_disabled_hover_text", "hint"];

/// The methods of the plugin API's traits that return one.
const RETURN: [&str; 3] = ["hint", "description", "disabled_hint"];

impl<'tcx> LateLintPass<'tcx> for DescriptionWithoutFullStop {
    fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
        if let ExprKind::MethodCall(method, _, [text, ..], _) = expr.kind
            && TAKE.contains(&method.ident.as_str())
        {
            check(cx, text);
        }
    }

    fn check_impl_item(&mut self, cx: &LateContext<'tcx>, item: &'tcx ImplItem<'tcx>) {
        if let ImplItemKind::Fn(_, body) = item.kind
            && RETURN.contains(&item.ident.as_str())
            && matches!(
                cx.tcx.def_kind(cx.tcx.local_parent(item.owner_id.def_id)),
                DefKind::Impl { of_trait: true }
            )
        {
            check(cx, cx.tcx.hir_body(body).value);
        }
    }
}

/// Checks the texts `expr` can come to that are written in it: in each branch, and in a
/// `Some`.
fn check(cx: &LateContext<'_>, expr: &Expr<'_>) {
    match expr.kind {
        ExprKind::Lit(literal) => {
            if let LitKind::Str(text, _) = literal.node
                && !ends_well(text.as_str())
                && !crate::in_tests(cx, expr.hir_id, expr.span, &[])
            {
                span_lint_and_help(
                    cx,
                    DESCRIPTION_WITHOUT_FULL_STOP,
                    expr.span,
                    "this description doesn't end with a full stop",
                    None,
                    "descriptions are sentences (`docs/ux-grammar.md`, \"Interaction grammar\")",
                );
            }
        }
        ExprKind::Block(block, _) => {
            if let Some(last) = block.expr {
                check(cx, last);
            }
        }
        ExprKind::If(_, then, otherwise) => {
            check(cx, then);
            if let Some(otherwise) = otherwise {
                check(cx, otherwise);
            }
        }
        ExprKind::Match(_, arms, _) => {
            for arm in arms {
                check(cx, arm.body);
            }
        }
        // `Some(text)`: a call of a kind's constructor, not of a function that makes a text.
        ExprKind::Call(made, [text]) if crate::function_named(cx, made).is_none() => {
            check(cx, text);
        }
        _ => {}
    }
}

/// Whether `text` ends as a sentence does, or is short enough to be a name.
fn ends_well(text: &str) -> bool {
    text.split_whitespace().count() <= 2 || text.ends_with(['.', '?', '!', ')', '…'])
}
