# Weekly maintenance brief

Follow the requester's scope. If none is specified, a useful starting point
is one crate, tool or workflow on current main, about 30 minutes and up to
three findings. Adjust these defaults to the work. A review can find no action
worth taking.

## Choose the scope

Check previous reports for the five categories below. Start with a category
that has never been reviewed or was reviewed least recently. Within it, favor
recent changes or a gap in earlier evidence. Record which category you covered
even if you found nothing, so the next reviewer can rotate through all five.

From the repository root, read [AGENTS.md](../AGENTS.md) and the relevant [skill](../skills/). Record
`git rev-parse HEAD`. Check `bd ready`, open PRs and existing claims. Use [CODEOWNERS](../CODEOWNERS) where it applies and
`git log -5 -- path/to/file` to find recent context. Flag unclear ownership. Respect holds and `needs:user`.

Keep this pass read-only. Leave generated files, pinned inputs, snapshots and
vendored code intact. Trace them to their generator, pin or upstream owner.
Keep sensitive findings private. Do not change gates, schedule jobs or trigger
runs to fill gaps in the evidence.

## Triage candidates

- **Dead code.** Start with a warning. Search for callers with
  `git grep -n -w 'symbol'` using the actual name. Check re-exports, optional features,
  platform builds, bindings, examples and downstream API promises. Propose
  removal only when you can account for callers and name a test for each
  affected configuration. Record unresolved consumers as unknown.
- **Duplicates.** Search for a distinctive expression with
  `git grep -n -F 'expression'`. Compare two callers, error behavior and edge
  cases. Share a helper only if the contracts and dependency direction agree.
  Preserve independent test oracles and intentional platform differences.
- **Outdated docs.** Compare one documented default, flag or example with its
  implementation, tests and package README. Cite both locations and the
  observed difference. Propose a correction to the source document. If the
  intended behavior is disputed, ask the surface owner before changing either.
- **Old exceptions.** Trace one suppression or allowlist entry with
  `git log -S 'reason text' -- path/to/file`. Check its original reason and
  retirement condition. For [feature-test exceptions](../scripts/check-feature-test-execution.allowlist.json),
  `python3 scripts/check-feature-test-execution.py --check` checks executor
  registration. Confirm the executor actually runs the case before proposing
  retirement. Age alone is insufficient.
- **Long-green checks.** Pick one named step and its failure condition. Read
  [branch protection](branch-protection.md) and the [workflow](../.github/workflows/ci-fast.yml)
  to identify eligible events, paths and tiers. Use the procedure below.

## Verify a quiet check

Divide the last 90 complete UTC days into three consecutive 30-day ranges.
For each range, set `START` and `END` to its inclusive dates (`YYYY-MM-DD`).
Run the first command once per range, substituting the workflow under review.
Pick an eligible run from each range where possible. For the second command,
use its `databaseId` as `RUN_ID` and the attempt number on the run page as
`ATTEMPT`.

```sh
gh run list --workflow ci-fast.yml --created "$START..$END" --limit 10 \
  --json databaseId,createdAt,event,headSha,status,conclusion,url
gh run view "$RUN_ID" --attempt "$ATTEMPT" --json jobs
```

Each list favors the newest runs in its range. Record the dates actually
inspected and flag empty ranges, truncated results and missing eligible events.
A sample cannot establish months of uninterrupted success.

Count actual step passes and failures separately from skips, cancellations,
superseded attempts and missing logs. If no sampled step ran, report zero
observed executions and unknown effectiveness. Inspect earlier attempts for failures
hidden by a successful rerun. A green job can skip a step or tolerate a failure.

If eligible changes missed the check, propose a selector test. If another check
appears to replace it, compare triggers, inputs, blocking status and a known
failure both catch. Keep the check unless the owner confirms equivalent coverage
or an obsolete contract. **Never retire a check just because it stays green.**

## Report and hand off

Send the requester a short summary. Use one row per finding and link existing
tracking work. Follow the repository's bead process for authorized follow-up.

| Scope and SHA | Evidence and gaps | Decision | Owner and next check |
| --- | --- | --- | --- |
| Path or job, dates | Lines, run links, counts | Keep, investigate or propose a fix | Responsible team and verification command |

For an approved change, use a separate focused PR. Run the affected tests and
`python3 scripts/preflight.py`, then report results and remaining uncertainty.
