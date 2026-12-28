#!/usr/bin/env bash
# Remakes what the repo keeps that's made from other files, so nobody keeps it
# by hand. The tests that make some of them also do when `cargo test` finds one stale, and
# fail that once; here (`GW_SYNC=1`) they don't.
# - Each sandboxed plugin built into the app: a `plugins/<name>` whose
#   Cargo.toml says `built-in = true` under `[package.metadata.gausswerk]`.
#   Its component goes to `crates/gausswerk/plugins/<name>.wasm`, and beside
#   it `<name>.sources`, the git blob hash of each file it's built from (the
#   plugin, the SDK and the gw-maths it builds on, the WIT files). The app's test
#   `built_in_plugins_are_built_from_their_sources` compares that list with
#   the files as they are; the component isn't compared, as its bytes differ
#   from one rustc to the next.
# - `crates/gw-plugin-wasm/wit/names.txt`, the names the sandboxed plugins'
#   contract takes and gives by strings, made from the host's tables by a test of
#   gw-plugin-wasm's (`src/names.rs`).
#   Before the built-in plugins, whose sources include it.
# - While the contract's version is unreleased (the last release's WIT file has another), what's
#   kept of it in `crates/gw-plugin-wasm`: the copies of the WIT file and the names in
#   `wit-released/`, and the guests built for it in `tests/fixtures/`. The Go and TypeScript ones
#   are big, and no two builds of them are the same, so each remake adds megabytes to the
#   repo: only if they have a build of this version there, and either their own files changed
#   since, it doesn't pass its tests on the contract as it is, or a release is being prepared
#   (`Cargo.toml`'s version is past the last tag's) and the contract changed since. That
#   takes componentize-go and npm. A released version's stay as they are
#   (`tests/compat.rs` says what to do with a change then).
# - `crates/gausswerk/Cargo.toml`'s lines for the built-in plugins, a feature each, made from
#   their folders (`crates/plugins/`, and `plugins/` for the sandboxed ones) by a test of the
#   app's (`src/app/feature_list.rs`). After the sandboxed ones are built, as the app embeds
#   each whose feature is on, and before what's read from the plugins.
# - `crates/gausswerk/built_in_ids.txt`, the ids of the built-in tools, panels and menu
#   items, which stay: a test of the app's (`src/app/feature_list.rs`) adds new ones, and
#   fails for one that's gone (a line is taken out by hand when its item is removed). The
#   plugins' SDK makes constants of the tools' ids, but it isn't among a built-in plugin's
#   sources, as a tool more changes none of their components.
# - `docs/features.md`, the list of features, made from what the built-in plugins say of
#   themselves by a test of the app's (`src/app/feature_list.rs`). After the built-in sandboxed plugins, as they're in it.
# - `crates/plugins/clippy.toml`, the root's with all that draws controls banned, made from
#   egui's source and the kit's by a test of the app's (`src/app/conventions/forms.rs`).
# - `crates/gausswerk/THIRD_PARTY_LICENSES.txt`, the dependencies' notices the
#   app shows (cargo about, configured in `about.toml`), when cargo-about is
#   installed.
#
#   scripts/sync.sh                     # all of it
#   scripts/sync.sh --check             # fails while the notices are stale, or at a release
#                                       # the Go and TypeScript guests (check.sh, CI)
#   scripts/sync.sh contract            # the unreleased contract's copies and guests only
#   scripts/sync.sh built-in --staged   # the built-in plugins whose files are staged,
#                                       # built and staged (the pre-commit hook)
set -euo pipefail
cd "$(dirname "$0")/.."

what=all
staged=false
check=false
for arg in "$@"; do
  case "$arg" in
    built-in) what=built-in ;;
    contract) what=contract ;;
    --staged) staged=true ;;
    --check) check=true ;;
    *) echo "usage: scripts/sync.sh [contract | built-in [--staged] | --check]" >&2; exit 2 ;;
  esac
done

# The files a built-in plugin is made from, in bytes' order (the test sorts
# them the same way).
sources() {
  git ls-files -co --exclude-standard -- "plugins/$1" plugins/sdk crates/gw-maths \
    crates/gw-plugin-wasm/wit \
    | LC_ALL=C sort
}

# Flags that leave the builder's folders out of a component, whose panic messages name
# their source files by full path: the home folder (toolchain, crates) reads `~`, the
# repo `.`. rustc takes the last prefix that matches, so the repo's comes after. Split by
# cargo's separator, as a folder's name may have a space.
remap() {
  local home=$HOME repo=$PWD
  if command -v cygpath >/dev/null; then
    home=$(cygpath -w "$home") repo=$(cygpath -w "$repo")
  fi
  printf -- '--remap-path-prefix=%s=~\x1f--remap-path-prefix=%s=.' "$home" "$repo"
}

# Builds the guest in `plugins/$1` into the file `$2`.
component() {
  local crate
  crate=$(sed -n 's/^name = "\(.*\)"/\1/p' "plugins/$1/Cargo.toml" | head -n 1 | tr - _)
  CARGO_ENCODED_RUSTFLAGS=$(remap) cargo build --quiet --release --target wasm32-wasip2 --manifest-path "plugins/$1/Cargo.toml"
  cp "plugins/$1/target/wasm32-wasip2/release/$crate.wasm" "$2"
}

build() {
  local name=$1 out=crates/gausswerk/plugins
  mkdir -p "$out"
  component "$name" "$out/$name.wasm"
  sources "$name" | while read -r f; do echo "$(git hash-object "$f") $f"; done > "$out/$name.sources"
  echo "sync: built $name into $out/$name.wasm"
  if $staged; then
    git add "$out/$name.wasm" "$out/$name.sources"
  fi
}

built_in() {
  local manifest name
  for manifest in plugins/*/Cargo.toml; do
    grep -qx 'built-in = true' "$manifest" || continue
    name=$(basename "$(dirname "$manifest")")
    # One not in git yet stays out of a commit of something else.
    if $staged && ! git ls-files --error-unmatch "$manifest" >/dev/null 2>&1; then
      continue
    fi
    if $staged && ! git diff --cached --name-only \
        | grep -qE "^(plugins/$name/|plugins/sdk/|crates/gw-maths/|crates/gw-plugin-wasm/wit/)"; then
      continue
    fi
    build "$name"
  done
}

names() {
  GW_SYNC=1 cargo test --quiet -p gw-plugin-wasm --lib \
    names::names_txt_is_made_from_the_hosts_tables >/dev/null
  echo "sync: made crates/gw-plugin-wasm/wit/names.txt"
}

# The version in the `package` line of the WIT file on stdin.
wit_version() {
  sed -n 's/^package gausswerk:plugin@\(.*\);.*/\1/p' | tr -d '\r'
}

# Build the examples in other languages, each with the tool `builder` names.
builder() {
  case "$1" in
    go) echo componentize-go ;;
    js) echo npm ;;
  esac
}
build_go() {
  plugins/wasm-go/build.sh >/dev/null
}
build_js() {
  # Only when the lock file isn't the one installed: `npm ci` deletes the packages first, and
  # Windows doesn't let it while an editor runs the TypeScript among them as its language
  # server, which leaves half of them. So the copy that says they're whole is made last.
  local installed=node_modules/.installed-lock.json
  (
    cd plugins/wasm-js || return
    if ! cmp -s package-lock.json "$installed"; then
      rm -f "$installed"
      if ! npm ci --loglevel error >/dev/null; then
        echo "sync: npm ci failed in plugins/wasm-js: if a file is in use (EPERM), close the" \
          "editor whose language server runs from its node_modules, and try again" >&2
        return 1
      fi
      cp package-lock.json "$installed" || return
    fi
    # The compiler prints its errors to stdout.
    npm run --silent build >&2
  )
}

# Whether files of `$2`... changed since the kept build of the Go or TypeScript guest (`$1`,
# its file) was committed.
changed_since() {
  local fixture=$1 built
  shift
  built=$(git log -1 --format=%H -- "$fixture")
  ! git diff --quiet "${built:-HEAD}" -- "$@" \
    || [ -n "$(git ls-files -o --exclude-standard -- "$@")" ]
}

# Whether the kept build of `$1` (go or js; `$2` is its file) is to be remade for the release
# being prepared, whose last one is tagged `$3`. One not committed yet was just made.
stale_at_release() {
  local version
  version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
  [ "v$version" != "$3" ] && [ -z "$(git status --porcelain -- "$2")" ] \
    && changed_since "$2" "plugins/wasm-$1" crates/gw-plugin-wasm/wit/gausswerk.wit
}

# Fails when the release being prepared would keep an older build of the Go or TypeScript guest.
check_guests() {
  local dir=crates/gw-plugin-wasm version tag released guest fixture
  version=$(wit_version <"$dir/wit/gausswerk.wit")
  tag=$(git describe --tags --abbrev=0 --match 'v*' 2>/dev/null) || return 0
  released=$(git show "$tag:$dir/wit/gausswerk.wit" 2>/dev/null | wit_version || true)
  [ "$released" != "$version" ] || return 0
  for guest in go js; do
    fixture=$dir/tests/fixtures/$guest-$version.wasm
    if [ -e "$fixture" ] && stale_at_release "$guest" "$fixture" "$tag"; then
      echo "sync: $fixture is older than the contract to release: run scripts/sync.sh" >&2
      return 1
    fi
  done
}

contract() {
  local dir=crates/gw-plugin-wasm version tag released guest fixture fit=true
  version=$(wit_version <"$dir/wit/gausswerk.wit")
  if [ -z "$version" ]; then
    echo "sync: no version in $dir/wit/gausswerk.wit" >&2
    return 1
  fi
  if ! tag=$(git describe --tags --abbrev=0 --match 'v*' 2>/dev/null); then
    echo "sync: no release's tag here, so the contract's copies aren't remade" >&2
    return
  fi
  released=$(git show "$tag:$dir/wit/gausswerk.wit" 2>/dev/null | wit_version || true)
  if [ "$released" = "$version" ]; then
    echo "sync: contract $version is released: its copies stay"
    return
  fi
  for guest in example minimal; do
    component "wasm-$guest" "$dir/tests/fixtures/$guest-$version.wasm"
  done
  # Both guests run the same tests, so one that fails has both remade.
  if ! cargo test --quiet -p gw-plugin-wasm --test languages >/dev/null 2>&1; then
    fit=false
  fi
  for guest in go js; do
    fixture=$dir/tests/fixtures/$guest-$version.wasm
    [ -e "$fixture" ] || continue
    if ! $fit || changed_since "$fixture" "plugins/wasm-$guest" \
      || stale_at_release "$guest" "$fixture" "$tag"; then
      if ! command -v "$(builder "$guest")" >/dev/null; then
        echo "sync: $(builder "$guest") not installed, so $guest-$version.wasm isn't remade" >&2
      elif "build_$guest"; then
        cp "plugins/wasm-$guest/gw_wasm_$guest.wasm" "$fixture"
        echo "sync: remade $guest-$version.wasm"
      else
        echo "sync: plugins/wasm-$guest doesn't build, so $guest-$version.wasm isn't remade" >&2
        return 1
      fi
    fi
  done
  # Last: they say the guests above are built.
  cp "$dir/wit/gausswerk.wit" "$dir/wit-released/$version.wit"
  cp "$dir/wit/names.txt" "$dir/wit-released/names-$version.txt"
  echo "sync: made the copies and guests of contract $version, not released yet"
}

plugins() {
  GW_SYNC=1 cargo test --quiet -p gausswerk --lib \
    feature_list::every_built_in_plugin_is_a_feature >/dev/null
  echo "sync: made crates/gausswerk/Cargo.toml's list of plugins"
}

lints() {
  GW_SYNC=1 cargo test --quiet -p gausswerk --lib \
    conventions::forms::plugins_clippy_toml_bans_drawing_controls >/dev/null
  echo "sync: made crates/plugins/clippy.toml"
}

features() {
  GW_SYNC=1 cargo test --quiet -p gausswerk --lib \
    feature_list::features_md_is_made_from_the_plugins >/dev/null
  echo "sync: made docs/features.md"
}

ids() {
  GW_SYNC=1 cargo test --quiet -p gausswerk --lib feature_list::built_in_ids_stay >/dev/null
  echo "sync: made crates/gausswerk/built_in_ids.txt"
}

licenses() {
  local file=crates/gausswerk/THIRD_PARTY_LICENSES.txt made
  if ! command -v cargo-about >/dev/null; then
    echo "sync: cargo-about not installed, so the license notices aren't remade" >&2
    return
  fi
  made=$(mktemp)
  cargo about generate about.hbs -o "$made" 2>/dev/null
  # Line endings aside: cargo about writes the platform's, git keeps LF.
  if cmp -s <(tr -d '\r' <"$made") <(tr -d '\r' <"$file"); then
    rm "$made"
  elif $check; then
    rm "$made"
    echo "sync: $file is stale (the dependencies changed): run scripts/sync.sh" >&2
    return 1
  else
    mv "$made" "$file"
    echo "sync: remade $file"
  fi
}

if $check; then
  check_guests
  licenses
elif [ "$what" = built-in ]; then
  built_in
elif [ "$what" = contract ]; then
  names
  contract
else
  # After the names, which the components are built from, and before what's read from the
  # built components.
  names
  contract
  built_in
  plugins
  ids
  features
  lints
  licenses
fi
