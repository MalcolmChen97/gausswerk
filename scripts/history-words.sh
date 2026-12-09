#!/usr/bin/env bash
# The comment lines (and doc lines) a diff adds whose words tell history ("used to",
# "no longer", "the old ..."), which comments shouldn't (.claude/skills/code-comments).
# A list for a person to judge, not a check: the same words fit the program's own
# state at run time ("a tool that's no longer active").
#
#   scripts/history-words.sh --cached   # the staged change (the pre-commit hook)
#   scripts/history-words.sh v0.7.0     # since a release (scripts/health.sh)
set -euo pipefail
cd "$(dirname "$0")/.."

words='used to|previously|formerly|an earlier|no longer|any ?more|was changed|the old|originally|until now|(is|are) now|now that'
git diff -U0 --no-color "$@" -- '*.rs' '*.wgsl' '*.wit' '*.sh' '*.toml' '*.md' ':!CHANGELOG.md' |
  awk -v words="$words" '
    /^\+\+\+ / { file = substr($0, 7); next }
    /^@@/ { split($3, at, ","); line = substr(at[1], 2) + 0; next }
    /^\+/ {
      text = substr($0, 2)
      if ((file ~ /\.md$/ || text ~ /^[ \t]*(\/\/|#|\*)/) && tolower(text) ~ words) {
        print file ":" line ": " text
      }
      line++
    }'
