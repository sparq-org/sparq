#!/usr/bin/env bash
# ci-new-failure.sh <command...>
# Runs a check on a pull request's test merge. When it fails, runs it on the base commit too
# (HEAD^1), and only warns if the base fails in the same way: the pull request did not cause
# that, and stopping every pull request would also stop the ones that repair it.
# "Fails" is exit code 1. Any other failure on the base says nothing, so the result stands.
set -uo pipefail
"$@" && exit 0
rc=$?
base=$(mktemp -d)
trap 'git worktree remove --force "$base/tree" >/dev/null 2>&1; rm -rf "$base"' EXIT
if git worktree add --quiet --detach "$base/tree" 'HEAD^1'; then
  echo "::group::the same check on the base commit"
  (cd "$base/tree" && "$@")
  base_rc=$?
  echo "::endgroup::"
  if [ "$rc" = 1 ] && [ "$base_rc" = 1 ]; then
    echo "::warning::this check already fails on the base commit: $*"
    exit 0
  fi
fi
exit "$rc"
