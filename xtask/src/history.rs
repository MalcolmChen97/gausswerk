//! Lists the comment lines (and doc lines) a diff adds whose words tell history ("used to",
//! "no longer", "the old ..."), which comments shouldn't (.claude/skills/code-comments). A list
//! for a person to judge, not a check: the same words fit the program's own state at run time
//! ("a tool that's no longer active").

use crate::shell::{Result, Shell};

const WORDS: [&str; 14] = [
    "used to",
    "previously",
    "formerly",
    "an earlier",
    "no longer",
    "anymore",
    "any more",
    "was changed",
    "the old",
    "originally",
    "until now",
    "is now",
    "are now",
    "now that",
];

pub(crate) fn run(shell: &Shell, args: &[&str]) -> Result {
    print!("{}", lines(shell, args)?);
    Ok(())
}

/// The lines, each after its file and number, in what `git diff` with `args` adds:
/// `--cached` for the staged change (the pre-commit hook), a tag for all since that release.
pub(crate) fn lines(shell: &Shell, args: &[&str]) -> Result<String> {
    let files = [
        "*.rs",
        "*.wgsl",
        "*.wit",
        "*.toml",
        "*.md",
        ":!CHANGELOG.md",
    ];
    let diff = [&["diff", "-U0", "--no-color"], args, &["--"], &files].concat();
    Ok(find(&shell.git(&diff)?))
}

fn find(diff: &str) -> String {
    let mut found = String::new();
    let mut file = "";
    let mut number = 0;
    for line in diff.lines() {
        if let Some(path) = line.strip_prefix("+++ ") {
            file = path.strip_prefix("b/").unwrap_or(path);
        } else if line.starts_with("@@") {
            number = first_added(line);
        } else if let Some(text) = line.strip_prefix('+') {
            let start = text.trim_start();
            let comment = ["//", "#", "*"].iter().any(|mark| start.starts_with(mark));
            let lower = text.to_lowercase();
            if (comment || file.ends_with(".md")) && WORDS.iter().any(|word| lower.contains(word)) {
                found.push_str(&format!("{file}:{number}: {text}\n"));
            }
            number += 1;
        }
    }
    found
}

/// The number of the first line a hunk adds, from its `@@ -1,2 +3,4 @@`.
fn first_added(hunk: &str) -> usize {
    let added = hunk.split(' ').nth(2).unwrap_or_default();
    let start = added.trim_start_matches('+').split(',').next();
    start.and_then(|start| start.parse().ok()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_added_comments_that_tell_history() {
        let diff = "+++ b/src/a.rs\n@@ -1 +7,3 @@ fn a()\n-    // It used to loop.\n\
                    +    // It loops.\n+    // The Old way looped.\n+    let s = \"no longer\";\n\
                    +++ b/docs/a.md\n@@ -0,0 +2 @@\n+It no longer loops.\n";
        assert_eq!(
            find(diff),
            "src/a.rs:8:     // The Old way looped.\ndocs/a.md:2: It no longer loops.\n"
        );
    }
}
