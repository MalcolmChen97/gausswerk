//! Files a reader can take in whole: [`LONG_FILE`].

use clippy_utils::diagnostics::span_lint_and_help;
use dylint_linting::{declare_lint, declare_lint_pass};
use rustc_ast::{Crate, Item};
use rustc_lint::{EarlyContext, EarlyLintPass, LintContext, LintStore};
use rustc_span::Span;

declare_lint! {
    /// ### What it does
    /// Finds files of more than [`MAX_LINES`] lines before their test module. Files of
    /// tests may be longer.
    ///
    /// ### Why
    /// A reader takes in a whole file to change one thing in it.
    ///
    /// ### Instead
    /// Split it into modules, a folder beside it. One that has to be this long says why, at
    /// its top: `#![expect(long_file, reason = "..")]`.
    pub LONG_FILE,
    Warn,
    "a file too long to take in whole",
}

declare_lint_pass!(LongFile => [LONG_FILE]);

pub fn register(store: &mut LintStore) {
    store.register_lints(&[LONG_FILE]);
    store.register_early_lint_pass(Box::new(|| Box::new(LongFile)));
}

/// The longest a file may be. Held where the code stands and lowered as the files over it
/// are split, as `clippy.toml`'s thresholds are.
const MAX_LINES: usize = 1000;

/// Stands in for [`MAX_LINES`] in the lint's tests.
const MAX_LINES_IN_TESTS: &str = "GAUSSWERK_LINTS_MAX_LINES";

impl EarlyLintPass for LongFile {
    fn check_crate(&mut self, cx: &EarlyContext<'_>, krate: &Crate) {
        check(cx, krate.spans.inner_span);
    }

    fn check_item(&mut self, cx: &EarlyContext<'_>, item: &Item) {
        if let Some(span) = crate::file_of_module(item) {
            check(cx, span);
        }
    }
}

/// Checks the file whose code is `span`.
fn check(cx: &EarlyContext<'_>, span: Span) {
    let map = cx.sess().source_map();
    let file = map.lookup_source_file(span.lo());
    let max = std::env::var(MAX_LINES_IN_TESTS).map_or(MAX_LINES, |max| max.parse().unwrap());
    let lines = (file.src.as_ref()).map_or(0, |text| lines_before_tests(text));
    if lines > max && !crate::in_folders_of_file(map, span, &["tests"]) {
        span_lint_and_help(
            cx,
            LONG_FILE,
            span.shrink_to_lo(),
            format!("this file has {lines} lines before its tests, over the {max} one may have"),
            None,
            "split it into modules, in a folder beside it",
        );
    }
}

/// How many lines `text` has before the test module written in it, which comes last. Read
/// from the text, as a build without the tests has no such module.
fn lines_before_tests(text: &str) -> usize {
    let lines: Vec<&str> = text.lines().collect();
    let tests = lines.windows(2).position(|pair| {
        pair[0] == "#[cfg(test)]" && pair[1].starts_with("mod ") && pair[1].ends_with('{')
    });
    tests.unwrap_or(lines.len())
}
