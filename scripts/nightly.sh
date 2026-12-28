# The nightly toolchain, for what stable can't do: the imports' formatting (scripts/fmt.sh),
# the web app (crates/gausswerk/web.sh) and Gausswerk's own lints (scripts/lints.sh). Those
# source this file.
#
# One that clippy was synced with (the date in its rust-toolchain.toml at some commit): on
# others dylint's driver can panic at start, on names both the compiler and clippy define.
#
# Pinned, as rust-toolchain.toml pins stable: CI installs what this names on every run, so
# with plain `nightly` a new one's rustfmt or clippy could fail CI on code that passed
# scripts/check.sh. Bump it in a commit of its own, with whatever the new one asks for.
nightly=nightly-2026-12-24
