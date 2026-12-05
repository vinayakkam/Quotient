#!/usr/bin/env sh
# Reads text on stdin; exits 1 if it contains AI attribution (Claude co-author, "Generated with Claude Code", session links).
pattern='co-authored-by:.*(claude|anthropic)|generated with \[?claude|claude\.ai/code|noreply@anthropic\.com'
if grep -inE "$pattern"; then
  echo "AI attribution found (see lines above). Remove it: see Contributing in README.md." >&2
  exit 1
fi
exit 0
