# Health check

A pass over the whole codebase after a run of features (before a release, say) for what
CI's checks can't see: how the parts read together, for someone who has to change one of
them. It isn't a review of one change, and it doesn't repeat what `cargo xtask check`,
`app/conventions.rs` and the lints in `lints/` already check.

Fix what's small as you go, a commit per kind of finding. What isn't small goes into the
roadmap, under its area or "Code health". When a finding breaks a rule a check could
enforce, add the check with the fix (AGENTS.md, "Architecture rules").

## Measure

`cargo xtask health` prints these:

- Functions within reach of `clippy.toml`'s thresholds (a lowered copy through
  `CLIPPY_CONF_DIR`): lower a threshold once few are over it.
- The longest files outside tests: a contributor reads a whole file to change one thing in it.
  The lint `long_file` holds them to its `MAX_LINES`: lower it once few are near it.
- `GAUSSWERK_TEST_*` variables that `docs/notes/testing.md` doesn't list.
- Comment lines added since the last release whose words may tell history
  (`cargo xtask history-words`, which the pre-commit hook runs on each commit too).
- Paths in backticks, in the docs and in comments, that name no file.

## Read

**Comments and docs.** The `code-comments` skill (`.claude/skills/code-comments`) has the
rules; these are the ways they slip:

- History: "used to", "now", "no longer", "instead of the old ...", a test retelling its bug.
- Measurements from one run or scene (timings, sizes, "on the house scan").
- Saying what the code says: restating the next line, narrating steps the names tell.
- Length: a paragraph where a sentence does; the same reasoning at each use instead of once
  where the choice is made.
- Out of date: a comment beside code that changed, a module doc that no longer matches what
  the module holds.

**Structure.**

- A feature still lands in a crate of its own: `gw-plugin-example` and `docs/plugins.md`
  show the idioms the built-in plugins use now.
- Code two plugins copy belongs in `gw-plugin-kit`; what the kit or `gw-core` holds for
  one user goes back to it.
- Big files and structs: a file whose parts stand alone is split; a struct's new fields go
  into a group with what they belong to (roadmap, "Code health").
- `gw-plugin-wasm` stays thin: it turns the contract's calls into the native API's and
  back. What it draws or decides that the app or a plugin does too goes into `gw-plugin-kit`,
  and what it keeps for a plugin's tools, panels and menu items goes by their ids,
  not the names they show.
- Dead code: public items nothing uses, tests of what no longer exists.
- One thing, one name: in the UI, the code and the docs.

**Rules no test checks** (AGENTS.md, "Architecture rules"): every edit goes through a
command; tools work on `gw-core` data and the renderer only mirrors it; heavy per-splat
work runs on the GPU; the web's limits (buffer sizes, no blocking on the UI thread); the
UI follows `docs/ux-grammar.md`.

**The docs themselves.** AGENTS.md, CONTRIBUTING.md and the README are true to the repo
(layout, commands, versions). The roadmap holds no finished items, and `docs/design/` no
note whose work is done. CHANGELOG.md's Unreleased section is written for users.
