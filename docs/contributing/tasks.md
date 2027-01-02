# Task tracking with beads

This repo tracks work in **beads** (`bd`, a git-native dependency-graph issue tracker;
the committed source-of-record is `.beads/issues.jsonl`). Rules for any agent working
here:

- **Do NOT write TODO/FIXME into markdown or leave them in `TODO.md` files.** Capture
  future work as a bead instead.
- **When you identify follow-up/future work, create a bead for it** (from the repo root,
  with `bd` on your PATH):
  ```sh
  bd create "Describe the follow-up" -t task -p 2 -l area:crate -d "What, why and where"
  ```
  Use an imperative title, type (`task`, `bug`, `feature`, `chore` or `spike`), priority
  from 0 to 4 and comma-separated labels. This writes the shared Dolt DB (exclusive-lock-serialized — safe across parallel agents).
  For the rationale behind a *deferred* task, put it in the bead's `-d` description or
  `--design` field so the bead is self-contained. **Never edit `.beads/issues.jsonl` (or
  any `.beads/` file) by hand** — it causes merge conflicts; `bd export` regenerates it.
- Run `bd ready` to see unblocked work; close with `bd close <id>`.

**Beads session-context hook.** `.claude/settings.json` registers a `SessionStart` hook
(`scripts/bd-session-context.sh`) that injects a concise bead snapshot — the `bd ready`
list + open count — at the start of every Claude Code session, so a new or post-compaction
session recovers the task state automatically. It's a graceful no-op when `bd` isn't installed
or `.beads/` is absent. We deliberately do **not** use beads' own `bd setup claude` /
`bd prime` injection: that path ships generic rules ("do not use TaskCreate / MEMORY.md")
that conflict with this harness's task tracker and auto-memory, and it duplicates the
beads guidance already in this file. The hook ships only the useful, non-conflicting part.
(A committed `.claude/settings.json` hook takes effect on the *next* session start / `/hooks`
reload, not the current session.)

## User input

Anything blocked on a human decision, credential, or out-of-repo action (re-auth SSO, a
ruleset change, approving a destructive step, a product decision) is a **bead labelled
`needs:user`** with the exact ask in the description (`bd list -l needs:user`). Surface the open
ones at the end of a work session. Everything else: make the best-judgment call, document it
(PR body / bead), and proceed — except never label an unaudited ZK/MPC capability sound.

## Helper scripts

Check each helper’s usage. Preview mutations before using `--apply`.

- `scripts/bd-session-context.sh` — the `SessionStart` hook: a `bd ready` snapshot.
- `scripts/push-frontier.sh` — the launchable-bead frontier (ready beads minus in-flight ones,
  at most one per crate/surface).
- `scripts/reconcile-merged-beads.sh` — open beads whose fix already merged (close candidates).
- `scripts/bead-close-on-merge.sh <pr>` — close the beads a merged PR resolves.
- `scripts/refill-candidates.sh` — read-only list of candidate work.
- `scripts/worktree-gc.sh` / `scripts/disk-guard.sh` — remove merged/abandoned worktrees;
  check free disk and escalate.
- `scripts/orphan-check-bench.sh` — find orphaned EC2 bench instances.
