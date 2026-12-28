# Branch protection — `main`

This is the **doc-of-record** for the branch-protection ruleset on `main`. The settings
themselves are configured **out-of-repo** by the repository owner (Settings → Rules →
Rulesets); this file records what they should be so the protection is reviewable and
reproducible.

## Protected branch

- **`main`** — the only long-lived branch. Changes land via pull request; direct pushes
  are disallowed for non-administrators. Repository administrators can always bypass the
  ruleset (see "Other settings").

## Required status checks

There is exactly **one** required status check (maintainer decision, 2026-10-05):

| Required check | Workflow | What it covers |
|---|---|---|
| **`ci-fast`** | [`.github/workflows/ci-fast.yml`](../.github/workflows/ci-fast.yml) | Clippy `-D warnings`, nextest and doctests for the core crates and sparq-reason, and the W3C SPARQL conformance ratchet. A parallel job runs the full native zkRDF tests and exchanges ASK proofs with the published verifier. The lint job also checks unsafe register locations and counts on PRs changing `crates/**/*.rs`, the register, snapshot, checker or its workflows, and on every non-PR run. The detached evaluator docs job builds rustdoc with `-D warnings` for `phase-cycles` and all features and checks generated adapter links when evaluator inputs change or the diff is uncertain. The native `test-exact` job runs the default-feature and arkworks `sparq-zk-exact` suites, including proof generation and key validation, with two test threads and a separate 75-minute timeout. On a pull request to `main` each job tests only the crates its diff can reach (`scripts/ci_fast_scope.py`: reverse dependencies plus the audited `ci/path-ownership.toml`); a crate manifest, a shared file or anything not proven unaffected runs it all, and so does every push to `main`. The `ci-fast` job requires success from each of these jobs through `needs`. |

`strict_required_status_checks_policy` is `false` (PRs need not be rebased onto `main`
before merging). `ci-fast` also runs on `merge_group`, so it works with or without the
merge queue.

### Everything else is non-blocking

All other workflows are informational. The heavy suites run **nightly and on demand**,
not on pull requests:

| Workflow | When it runs |
|---|---|
| `ci.yml` (full workspace build/test, wasm, MSRV, all conformance ratchets, coverage, mutants, geiger, container smoke) | nightly + `workflow_dispatch`; the mutants sweep runs on the Saturday tick, or on dispatch with `-f mutation_sweep=true` |
| `feature-matrix.yml` (opt-in feature legs) | nightly + `workflow_dispatch` |
| `fuzz.yml` (cargo-fuzz + differential smoke) | nightly + `workflow_dispatch` |
| `formal-verification.yml` (Kani `pr_gate` suites) | nightly + `workflow_dispatch` |
| `supply-chain.yml` (cargo-deny, cargo-vet, SBOM, VEX) | push to `main` + nightly + `workflow_dispatch` |
| `bench.yml` (benchmarks + regression ratchet) | push to `main` + nightly + `workflow_dispatch` + PRs labelled `bench` |
| `nightly-full-sweep.yml` (site a11y / full-surface visual / cross-browser, tauri smoke) | nightly + `workflow_dispatch` |
| `datalog-souffle.yml` (stratified-Datalog differential against a pinned Soufflé binary, run with `SPARQ_DATALOG_SOUFFLE_REQUIRED=1` so a missing binary fails instead of skipping) | nightly + `workflow_dispatch` |
| `container-scan.yml`, `vectorized-feature-off.yml` | push to `main` (path-filtered) + `workflow_dispatch` (container-scan also nightly) |

When a scheduled run fails on `main`, `nightly-alerts.yml` opens or updates one
`[nightly]` issue for that workflow. The description lists the jobs that failed and have
not passed since; comments report newly failing jobs and each fuzz finding. Close the
issue by hand.

To run a heavy suite on a branch before merging, dispatch it on that branch, e.g.
`gh workflow run ci.yml --ref <branch>`. **Add the `bench` label to a PR to run
Benchmarks against `main`.**

Only `bench.yml` subscribes to PR label events (additions only). An unrelated label
skips its jobs and uses a unique concurrency group so it cannot cancel a benchmark
run. The heavy suites (`ci.yml`, `feature-matrix.yml`, `fuzz.yml` and
`vectorized-feature-off.yml`) have no PR trigger; use dispatch or their scheduled
runs, where configured. None of these jobs is required, so skipped runs cannot
shadow the required `ci-fast` check.

Lightweight path-filtered PR workflows (docs-quality, js, python, gui, actionlint, …)
still run on pull requests where their paths change; they report but do not block.
The heavier ones (js, python, gui, the zk lanes, site e2e/visual, lws, notation3tests,
xpath-differential, vectors-aarch64) skip draft PR heads and run when the PR is marked
ready for review. `ci-fast`, docs-quality, windows-store and site-preview run on drafts, so
marking a pull request ready does not run them again for the same commit.
Jobs whose name carries an `advisory`/`informational` token must be declared in
[`.github/advisory-registry.json`](../.github/advisory-registry.json)
(`scripts/check-advisory-registry.py` keeps names and declarations in sync).

## Required reviews

sparq is a **single-maintainer** repository: GitHub does not let an author approve their
own PR, so a human-approval requirement would deadlock merging. The ruleset therefore sets
`required_approving_review_count: 0` and `require_code_owner_review: false` deliberately,
and relies on automated review instead:

- **Copilot code review on push** (`copilot_code_review`, `review_on_push: true`).
- **CodeQL code-scanning alerts block** (`code_scanning` rule, `alerts_threshold:
  errors_and_warnings`, `security_alerts_threshold: all`).
- **Conversation resolution required** (`required_review_thread_resolution: true`).
- **Code-quality rule** (`code_quality`, `severity: all`).

[`CODEOWNERS`](../CODEOWNERS) records ownership of the high-risk paths so code-owner
review can be switched on if a second trusted reviewer is added.

## History and push rules

- **Linear history** — only the squash merge method is allowed
  (`allowed_merge_methods: ["squash"]`).
- **Block force pushes** (`non_fast_forward`) and **branch deletion** (`deletion`).

## Other settings

- **Repository administrators can always bypass the ruleset** (`RepositoryRole`,
  `actor_id: 5`, `bypass_mode: always`). This is an explicit exception, not a
  compensating control.
- **Merge queue** — optional. If enabled, its required check is the same `ci-fast`.

## Solo-maintainer & the Scorecard Code-Review / Branch-Protection score

OpenSSF Scorecard's `Code-Review` and `Branch-Protection` checks score below 10 here by
construction (gap **GX-OSSF-3**,
[`compliance/openssf/gap-register.md`](../compliance/openssf/gap-register.md)):
Scorecard discounts self-approval and rewards `required_approving_review_count ≥ 1`,
code-owner review and stale-review dismissal, which a one-human repo cannot use. The
compensating controls are the automated reviews above, the required `ci-fast` check,
squash-only history, and the force-push/deletion blocks. Repository administrators retain
the bypass documented above.

## Verifying the live ruleset matches this document

```sh
gh api repos/sparq-org/sparq/rulesets                       # find the `main` ruleset id
gh api repos/sparq-org/sparq/rulesets/<id> | python3 -m json.tool
```

Expected rules: `deletion`, `non_fast_forward`, `pull_request` (0 approvals, thread
resolution, squash only), `required_status_checks` (one context: `ci-fast`, not strict),
`code_quality`, `code_scanning` (CodeQL), `copilot_code_review`, and optionally
`merge_queue`. If the live ruleset drifts, update this file in the same change.
