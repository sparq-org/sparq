#!/usr/bin/env bash
# ci-refresh-merge.sh: check out the pull request merged into main as it is now.
#
# GitHub gives a repeated run the original merge again, and the pull ref can lag main too. The
# step "A re-run tests main as it is now" of ci-fast.yml and docs-quality.yml calls this in a
# checkout of that original merge. The merge queue (scripts/merge/) knows a run that can refresh
# by the name of the step.
#
# PR_HEAD must be the head of the event. The new merge has exactly the parents main and PR_HEAD.
# A conflict, another head or a history that cannot be read fails and writes no output.
# The commit goes to $GITHUB_OUTPUT as `merge`. The fetches need no credentials here, because
# the repository is public.

# A function, so that bash has read all of it before the checkout replaces this file.
refresh() {
  set -euo pipefail
  [[ "$PR_HEAD" =~ ^[0-9a-f]{40}$ ]]
  test "$(git rev-parse --verify HEAD^2)" = "$PR_HEAD"
  git fetch --no-tags --depth=1 origin +refs/heads/main:refs/remotes/origin/main
  local main ready depth base roots tree merge
  main=$(git rev-parse --verify 'refs/remotes/origin/main^{commit}')
  # Fetch just enough history to merge the two commits, even on an old branch. Both
  # are named by their hash: git does not deepen a branch whose tip it already has.
  ready=false
  for depth in 32 128 512 2048; do
    git fetch --no-tags --depth="$depth" origin "$main" "$PR_HEAD"
    if base=$(git merge-base "$main" "$PR_HEAD"); then
      # A shallow side branch can hide a closer common ancestor.
      roots=$(git rev-list --max-parents=0 "$main" "$PR_HEAD" --not "$base")
      if [ -z "$roots" ]; then ready=true; break; fi
    fi
  done
  if ! "$ready"; then echo "Cannot verify the merge base on main" >&2; exit 1; fi
  tree=$(git merge-tree --write-tree "$main" "$PR_HEAD")
  merge=$(git -c user.name=ci-refresh -c user.email=ci-refresh@invalid \
    commit-tree "$tree" -p "$main" -p "$PR_HEAD" -m "Test the pull request on current main")
  git checkout --quiet --detach "$merge"
  test "$(git show -s --format=%P HEAD)" = "$main $PR_HEAD"
  git diff --quiet HEAD --
  echo "merge=$merge" >> "$GITHUB_OUTPUT"
}

refresh
exit
