//! Every module says what it's for: [`UNDOCUMENTED_MODULE`].

use clippy_utils::diagnostics::span_lint_and_help;
use dylint_linting::{declare_lint, declare_lint_pass};
use rustc_ast::{AttrStyle, Attribute, Crate, Item};
use rustc_lint::{EarlyContext, EarlyLintPass, LintContext, LintStore};
use rustc_span::Span;

declare_lint! {
    /// ### What it does
    /// Finds files without a module doc (`//!`). Files of tests need none, as the module
    /// they belong to says what they test.
    ///
    /// ### Why
    /// What a module is for is the first thing a reader of its file looks for, and the code
    /// can't say it (AGENTS.md, "Docs").
    ///
    /// ### Instead
    /// Open the file with a line or two on what it's for.
    pub UNDOCUMENTED_MODULE,
    Warn,
    "a file that doesn't open with what it's for",
}

declare_lint_pass!(UndocumentedModule => [UNDOCUMENTED_MODULE]);

pub fn register(store: &mut LintStore) {
    store.register_lints(&[UNDOCUMENTED_MODULE]);
    store.register_early_lint_pass(Box::new(|| Box::new(UndocumentedModule)));
}

impl EarlyLintPass for UndocumentedModule {
    fn check_crate(&mut self, cx: &EarlyContext<'_>, krate: &Crate) {
        check(cx, &krate.attrs, krate.spans.inner_span);
    }

    fn check_item(&mut self, cx: &EarlyContext<'_>, item: &Item) {
        if let Some(span) = crate::file_of_module(item) {
            check(cx, &item.attrs, span);
        }
    }
}

/// Checks the file whose code is `span`, of a module with `attributes`.
fn check(cx: &EarlyContext<'_>, attributes: &[Attribute], span: Span) {
    // Not a `///` above its `mod`, which a reader of the file doesn't see.
    let documented = (attributes.iter())
        .any(|attribute| attribute.is_doc_comment() && attribute.style == AttrStyle::Inner);
    if !documented && !crate::in_folders_of_file(cx.sess().source_map(), span, &["tests"]) {
        span_lint_and_help(
            cx,
            UNDOCUMENTED_MODULE,
            span.shrink_to_lo(),
            "this file doesn't say what it's for",
            None,
            "open it with a module doc (`//!`)",
        );
    }
}
