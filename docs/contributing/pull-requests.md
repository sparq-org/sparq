# Pull requests and integration

## Contribution workflow — PRs, reviews resolved, `ci-fast`

Changes land on `main` via **pull requests**. For every PR:

1. Branch → open a PR (`gh pr create`) and request review, including GitHub Copilot.
2. **Address and RESOLVE every review comment** before merge — make the change or reply with
   the reason it's declined, then mark the conversation resolved.
3. **`ci-fast` must be green** — it is the one required check: ONE job of that name in
   `.github/workflows/ci-fast.yml`, with no `if:` and no `needs:`, so it can be neither
   skipped nor satisfied without running. (The per-job layout runs after the merge, in
   `ci-main.yml`.) Read the tier it chose in that job's log: a *quick* tier tested the
   crates you changed, not everything that depends on them. `python3
   scripts/ci_fast_scope.py --base origin/main` prints the same decision, and the commands,
   before you push. Check docs-quality and the other workflows your change touches.
   Dispatch the heavy suites on your branch when the change is in their
   territory (see [CI selection](ci.md)).
4. Follow [branch protection](../branch-protection.md) for the shared queue, squash merge
   and branch cleanup. Merge one branch at a time.
5. In the PR description, write `Closes #N` for each full fix. GitHub closes it on merge
   into `main`. For partial work, write `Addresses #N` and say what remains. Never close
   an epic, an issue with open sub-issues, or one waiting for a person. The same rule
   applies to commit messages. Close the matching bead when the fix lands.

**Only the release train merges its scheduled version PR.** It needs no review.
People and agents must never approve, merge or arm that PR by hand.
The designated maintainer can request changes to hold it across refreshes.
To pause scheduled releases, set `state = "paused"` in `ci/release-train.toml`
or set `RELEASE_TRAIN` to `paused`. Private security releases stay manual.
The maintainer decides on those releases and their advisories.
See the [release controls](../release.md#controls).

**Never merge a stacked PR by automation.** A stacked PR targets a branch other
than `main`. Retarget it first (`gh pr edit <n> --base main`) and then push to it.
A retarget alone starts no new `ci-fast` run. The old run checked the old base.
The `scripts/check-pr-arm-base.py` hook blocks `gh pr merge … --auto` for both
stacked and release PRs. Verify it with `python3 scripts/check-pr-arm-base.py --self-test`.
