#!/usr/bin/env bash
# What the health check measures (docs/notes/health-check.md): numbers to read, not a
# pass or fail, so nothing here belongs in check.sh.
#
#   scripts/health.sh            # all of it; clippy takes a few minutes
#   scripts/health.sh --no-clippy
set -euo pipefail
cd "$(dirname "$0")/.."

section() { echo; echo "== $1"; }

if [ "${1:-}" != --no-clippy ]; then
  section "Functions over 100 lines (clippy.toml's threshold: $(grep -o 'too-many-lines-threshold = [0-9]*' clippy.toml | grep -o '[0-9]*$'))"
  conf=$(mktemp -d)
  sed 's/^too-many-lines-threshold = .*/too-many-lines-threshold = 100/' clippy.toml >"$conf/clippy.toml"
  CLIPPY_CONF_DIR="$conf" cargo clippy --workspace --all-targets --message-format=short \
    2>&1 | grep -o '^[^ ]*: warning: this function has too many lines ([0-9]*' \
    | sed 's/: warning: this function has too many lines (/ /' | sort -k2 -n -r | sort -u -k1,1 \
    | sort -k2 -n -r | awk '{print $2, $1} END {print NR " functions"}'
  rm -r "$conf"
fi

section "The longest files outside tests"
git ls-files 'crates/*.rs' | grep -v -E '(^|/)tests?(/|\.rs$)' | xargs wc -l \
  | grep -v ' total$' | sort -n -r | head -15

section "GAUSSWERK_TEST_ variables docs/notes/testing.md doesn't list"
for var in $(git grep -h -o 'GAUSSWERK_TEST_[A-Z0-9_]*[A-Z0-9]' -- crates | sort -u); do
  grep -q -e "$var" -e "\`_${var#GAUSSWERK_TEST_}\`" docs/notes/testing.md || echo "$var"
done

tag=$(git describe --tags --abbrev=0)
section "Comment lines since $tag that may tell history"
scripts/history-words.sh "$tag"

section "Paths in backticks that name no file"
files=$(git ls-files)
git grep -o -E '`[A-Za-z0-9_./-]+/[A-Za-z0-9_.-]+\.(rs|md|wgsl|wit|toml|sh|yml)`' \
  -- '*.md' '*.rs' '*.wgsl' '*.wit' ':!CHANGELOG.md' | tr -d '`' | while IFS=: read -r in path; do
  echo "$files" | grep -q -E "(^|/)${path//./\\.}$" || echo "$in: $path"
done
