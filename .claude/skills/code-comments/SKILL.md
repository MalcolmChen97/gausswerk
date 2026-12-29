---
name: code-comments
description: Use when writing, editing, reviewing or cleaning up comments and doc comments in Gausswerk (Rust, WGSL, WIT, scripts), or docs that describe the code.
---

# Comments in Gausswerk

The code is the reference for how a feature works (AGENTS.md, "Docs"): module docs say what
a module is for, and comments say why where the code can't. A comment earns its place by
telling the reader something the code doesn't: why it exists, why it looks this way, what
breaks if it changes, or what was tried and doesn't work.

## What gets one

- Every module opens with a module doc (`//!`) saying what it's for (the lint
  `undocumented_module` checks it; test modules are left out).
- Public items get a doc comment (`///`) unless the name and signature say it all. In
  `gw-plugin-api` and `gw-plugin-kit` every public item should have one: plugin authors
  read them in rustdoc and on hover.
- Inside a function, comment only:
  - code that's there for a reason that isn't obvious, so nobody removes or simplifies it;
  - an alternative that doesn't work, and why, so nobody tries it again;
  - a workaround for a library, driver or browser limit, naming the limit (FXC's `X3500`,
    WebGPU's eight storage buffers);
  - a contract that isn't obvious: edge cases, what a return value means, side effects;
  - another place that must change with this one.
- A Rust feature the reader may not know (a lifetime, a trait object, a borrow-checker
  workaround), briefly: not everyone who reads this code knows Rust well.

## What doesn't

- What the next line does, or steps the names already tell. A better name, a smaller
  function or a type beats a comment; when reviewing, suggest that instead.
- History: the change, the bug it fixed, a previous value, "fixed", "as requested". That goes
  in the commit message. A regression test says what it checks, not the story of its bug.
- Commented-out code you wrote: delete it. Point out anyone else's.
- TODOs: open work goes in `docs/notes/roadmap.md`.
- The same reasoning at several places: give it once, where the choice is made, and point
  there from the others ("see `surface_cut`").

## Where reasons go

A design choice is explained next to the code it shapes, not in a separate document:
`docs/design/` holds notes for work still open, and each is deleted once its work is done.
Docs maintained in the repo can be pointed at by name and section (`docs/ux-grammar.md`,
"Two rails"). Don't point at what will rot or can't be reached: a design note about to go,
issue numbers, conversations, files outside the repo, line numbers.

## Wording

- Describe the code as it is, for a reader who never saw it otherwise. "Now", "still", "new",
  "no longer", "anymore", "already", "previously", "used to", "an earlier version" assume an
  earlier state: write the reason as a fact about the design instead ("unprojecting the far
  plane loses `w` to rounding"). They're fine about the program's own state at run time
  ("a tool that's no longer active").
- Lead with the reason, then stop.
- Terse, plain English, without "we", "our" or "I". The field's terms (splat, SH, covariance,
  layer) are fine.
- A colon that introduces a reason or a list is the house style ("Floats, so faint splats add
  up: ..."). Avoid fragments joined by a dash ("batch here — avoids N+1").
- No numbers from a particular run or scene (timings, sizes, PSNR, "on the house scan")
  unless the code depends on them; a test or example that measures them is better. Name
  constants instead of restating their values ("two [`SUN_MAP_SIZE`]² depth maps", not
  "128 MB").
- One name per thing, the UI's (`docs/ux-grammar.md`: tool, command, section, rail), in the
  UI, the code and the docs.
- Wrap like the comments around it; rustfmt doesn't rewrap comments.

## Syntax

- Rust: `//!` at the top of a module, `///` above items, `//` inside bodies. Link items in
  brackets (`[`Document::snapshot`]`) rather than plain backticks, so the docs' build
  (`cargo xtask check`, CI) fails when one is renamed. An item that only some builds have
  (`#[cfg(test)]`, the web's) goes in plain backticks. A doc comment belongs to the item right below it: when adding an item
  between a doc and its item, move the doc.
- WGSL: `//`. A shader file opens with what it holds and which files it's prepended to.
- WIT: the `///` docs are the contract guests read; changes to them follow the WIT file's
  header on versions.
- Shell and TOML: `#`. An exception in `clippy.toml` or `Cargo.toml` says why, next to it.

## When code changes

Update or delete the comments the change makes wrong: those next to it, its module doc, and
the lists elsewhere that name every kind of something (`docs/plugins.md`, the API's docs,
error messages saying what's allowed when). When moving code, keep its comments unless the
move makes them wrong.

## Reviewing comments

Check each against the rules above and give a recommendation: what a kept comment protects,
or what already covers a removed one. `docs/notes/health-check.md` is the pass over the
whole codebase.
