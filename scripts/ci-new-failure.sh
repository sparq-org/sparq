#!/usr/bin/env bash
# ci-new-failure.sh <command...>
# Runs a check on a pull request's test merge. When it fails, runs it on the base commit too
# (HEAD^1), and only warns if the base has every fault it reports: the pull request did not
# cause them, and stopping every pull request would also stop the ones that repair them.
# A fault is a line that starts with `::error` or `  - `. Exit code 1 means that the check found
# some. Any other code, on either side, or a failure without such a line leaves the result alone.
set -uo pipefail
temp=$(mktemp -d)
trap 'git worktree remove --force "$temp/tree" >/dev/null 2>&1; rm -rf "$temp"' EXIT
faults() { grep -E '^(::error|  - )' "$1" | LC_ALL=C sort -u; }

"$@" 2>&1 | tee "$temp/merge"
rc=${PIPESTATUS[0]}
[ "$rc" = 0 ] && exit 0
if [ "$rc" = 1 ] && git worktree add --quiet --detach "$temp/tree" 'HEAD^1'; then
  echo "::group::the same check on the base commit"
  # The prefix keeps the base's `::error` lines from becoming errors of this change.
  (cd "$temp/tree" && "$@") >"$temp/base" 2>&1
  base_rc=$?
  sed 's/^/base: /' "$temp/base"
  echo "::endgroup::"
  faults "$temp/merge" >"$temp/merge-faults"
  faults "$temp/base" >"$temp/base-faults"
  if [ "$base_rc" = 1 ] && [ -s "$temp/merge-faults" ] &&
     [ -z "$(LC_ALL=C comm -23 "$temp/merge-faults" "$temp/base-faults")" ]; then
    echo "::warning::the base commit already fails this check in the same way: $*"
    exit 0
  fi
fi
exit "$rc"
