# The nightly toolchain, for what stable can't do: the imports' formatting (scripts/fmt.sh)
# and the threaded web build (crates/gausswerk/trunk-threads.sh). Those source this file.
#
# Pinned, as rust-toolchain.toml pins stable: CI installs what this names on every run, so
# with plain `nightly` a new one's rustfmt or clippy could fail CI on code that passed
# scripts/check.sh. Bump it in a commit of its own, with whatever the new one asks for.
nightly=nightly-2026-10-29
