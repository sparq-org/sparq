# Worktree lifecycle

Read-only agents may share a checkout. For concurrent changes, isolate each writer. For
example, after fetching main, run `git worktree add -b <kind>-<topic> <path> origin/main`.
Never switch another writer’s branch.

- When the task ends and the branch has merged or the work is safely captured or
  abandoned, remove your worktree in the same step as landing or closing the bead.
  Check for uncommitted work first. `git worktree remove <path>` retains the branch.
  Never discard someone else’s work.
- Reuse a single checkout for serial work. Concurrent writers need separate worktrees.

- **Periodic sweep:** `git worktree prune` + `scripts/worktree-gc.sh` (dry-run by default;
  `--apply` removes only worktrees whose work is merged or gone) and `scripts/disk-guard.sh`;
  if disk is tight this is the first lever (before asking the user). Safe to delete: `target/`
  dirs, and the *git-ignored* benchmark outputs (per `.gitignore`: `bench/native-qlever/`,
  `bench/competitor-results/`) plus generated datasets, which suites write **outside the
  tree** — e.g. `bench/bsbm/gen.sh` defaults its output to `/tmp/bsbm/…` — and are regenerable.
  But **most of `bench/` is tracked**: generators/runners (`gen.sh`/`run.sh`), queries
  (`*.rq`), expected results (`*.tsv`) and baselines like `bench/perf-baseline.json` are
  committed — never delete tracked bench assets, scripts, or `.gitignore`. When in doubt,
  `git ls-files bench/` shows what's tracked.
