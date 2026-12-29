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
| **`ci-fast`** | [`.github/workflows/ci-fast.yml`](../.github/workflows/ci-fast.yml) | Clippy `-D warnings`, the unsafe register/count ratchet, the out-of-crate-input audit, the selection's own guards, nextest and doctests, the W3C SPARQL conformance ratchet, the frozen SHA Merkle suite, the native zkRDF tests with the published ASK exchange, and the detached evaluator's rustdoc. It is **ONE job** of that exact name: it plans the change and runs the steps its tier calls for, in one runner and one target directory, with no aggregating job and nothing to wait for. |

**Two files, and why.** `ci-fast.yml` is triggered by `pull_request` and `merge_group`
only, and holds that one job with **no `if:`, no `needs:` and no job-level concurrency**.
A required check must be one that cannot be *satisfied* without running, and there are two
ways to lose that: a skipped check-run reads as satisfied to branch protection, and GitHub
documents that on cancellation it re-evaluates a running job's `if:` and keeps the job whose
condition is still true — so even `if: always()` would hold a runner for every superseded
push. A job with no condition at all has neither property.

The per-job layout that used to share the file — `lint`, `test`, `test-zkrdf`,
`test-reason`, `conformance`, `evaluator-docs` and the storage backings — now lives in
[`.github/workflows/ci-main.yml`](../.github/workflows/ci-main.yml), triggered by the push
to `main` and by dispatch. It has **no job named `ci-fast`**: two check-runs of the
required name on one commit would let one shadow the other, and branch protection names a
context, not a workflow. Nothing reads a `ci-fast` check-run on `main`
(`scripts/main_health.py` and `nightly-alerts.yml` key on the workflow's own conclusion),
so that file produces no such check and needs no summary job.

`strict_required_status_checks_policy` is `false` (PRs need not be rebased onto `main`
before merging).

**Merge queue.** `ci-fast` runs on `merge_group` too, in the same one job, and there the
plan takes the **everything** set unconditionally: the queued commit is what lands, and no
narrowing from a pull request's diff applies to it. Its concurrency group keys on
`github.event.pull_request.number || github.ref`, which in the queue is the queue's own
ref, so a pull-request push can never cancel a queued commit's run.

### The two pull-request tiers

[`scripts/ci_fast_scope.py`](../scripts/ci_fast_scope.py) is the one place that decides,
from the diff of GitHub's test merge against the base. It holds the audited full-tier
path list, each entry with the reason it may never be narrowed.

| Tier | When | What runs |
|---|---|---|
| **none** | The diff has no Rust effect at all — either the change class is one `ci.yml`, `feature-matrix.yml` and `codeql.yml` already skip their whole Rust matrix on, or every path is CI-only (below). Decided from PATHS ONLY, before `cargo metadata` is ever called. | The evaluator's own classification steps, and the unsafe register or the selection's guards where their inputs changed. No toolchain, no cache restore, no cargo. |
| **full** | Any audited full-tier path, **and every uncertainty** — an unattributable path, a stacked pull request, an empty diff, a selector error, a crate manifest, `vendor/**`, the merge queue. | Everything this check tests today, in the one job, ordered cheapest-first so a defect reds early. An uncertainty takes a fixed **everything** set that needs no dependency graph at all: narrowing through the graph is exactly what must not happen when the graph is what changed or could not be read. A full tier with nothing to run is an **error**, not a pass. |
| **quick** | Everything else. | The static checks; clippy `-D warnings` on the affected crates among this check's own set plus every directly changed workspace member; the W3C ratchet when the closure reaches `sparq-conformance`; and the tests of the **directly changed** crates under the `quick` nextest profile. |

The full-tier list is: `crates/sparq-core`, `crates/sparq-substrate`; every
authentication / authorisation / access-control / policy surface (`sparq-lws-authn*`,
`sparq-policy`, `sparq-trust`, `sparq-wac-oracle`, `sparq-secprop-vocab`, and — **whole,
with no carve-out** — `sparq-lws-core`, `sparq-solid`, `sparq-server`, every other
`sparq-lws-*` crate, `sparq-lws-crypt`, `sparq-lws-blob-fs` and `sparq-e2ee-ng`); the
format decoders and network transports that parse untrusted bytes (`sparq-hdt`,
`sparq-parse`, `sparq-jsonld`, `sparq-shaclc`, `sparq-terse`, `sparq-http3`,
`sparq-fedclient`, `sparq-serve`, `sparq-mcp`); the ZK and proof estate
(`sparq-zk*`, `sparq-zkrdf`, `sparq-merkle-suite`, `sparq-vc`, `sparq-canon`,
`sparq-query-protocol`, `sparq-mpc`, `zk/**`); `vendor/**`; any `Cargo.toml`,
`Cargo.lock`, `rust-toolchain*` or `.cargo/**`; and the selection machinery itself
(`ci-fast.yml`, `ci-main.yml`, `ci_fast_scope.py`, `ci_select.py`,
`ci_exact_evaluator_paths.py`,
`ci_audit_inputs.py`, `unsafe-gate.py`, `ci/path-ownership.toml`, `.config/nextest.toml`).
A `Cargo.lock`-only diff is deliberately **full**: a resolved-version change feeds every
build and is attributable to no crate.

Those crates are listed **whole** rather than by their auth modules because a module list
is only as right as the last person to read all of them, and a *new* file in one would
default to the narrow tier. There are no exemptions: every source file of
`sparq-lws-core`, `sparq-solid` and `sparq-server` names at least one of access control,
crypto, keys, sessions, stored bytes or the network, so no module of them could be *shown*
to be free of those roles — `test_ci_fast_scope.py` re-runs that scan and reds if an
exemption is ever added while it still finds nothing clean. **The rule for a new crate:**
anything that touches access control, authentication, crypto or keys, sessions, stored
bytes, or the network goes on this list as a whole-crate entry before it merges.

### CI-only paths

`ci_select.py` treats `.github/**`, `scripts/**`, `deny.toml` and `supply-chain/**` as
unconditional full-run triggers, and every other workflow still reads that table. The
required check keeps a **narrower** view of those four roots, because a workflow- or
script-only pull request is the commonest no-Rust change after prose and almost nothing
under them is read by this job or by any crate. Such a path counts as having **no Rust
effect** unless one of three proofs says otherwise:

- it is on the full-tier list — both workflow files, the local action a step of it runs,
  every script it runs plus what those source, call or import, and `.config/nextest.toml`.
  That part of the list is **re-derived from the workflow** by `test_ci_fast_scope.py`,
  which reds if a step starts running a script no proof covers; or
- it is an input of the selection's own guards (`scripts/tests/**`,
  `check-nextest-slow-list.py`, `ci-main.yml`), which the job runs as a step; or
- the detached evaluator's own selector
  ([`scripts/ci_exact_evaluator_paths.py`](../scripts/ci_exact_evaluator_paths.py)) counts
  it among its inputs. That leg's steps run unconditionally in the one job, so a
  path it reacts to still sets up toolchains and builds — `ci_fast_scope.py` reads its
  list rather than copying it; or
- a crate reads it, which must be declared in
  [`ci/path-ownership.toml`](../ci/path-ownership.toml). `scripts/ci_audit_inputs.py` no
  longer accepts "it is a full-run trigger" as the proof of coverage for these four
  roots, so an undeclared crate read of one is a **finding**, not a silent skip. Today
  that is `.github/workflows/differential.yml`, read by `sparq-bench`'s shard guard.

A path with either proof is not inert, so the check keeps running everything for it.
`deny.toml` and `supply-chain/**` are cargo-deny and cargo-vet configuration: this check
runs neither, and `supply-chain.yml` keeps its own trigger.

### What the quick tier gives up

Honestly, and only on the quick tier. The **full tier** runs all of it in the one job; the
push to `main` runs the per-job layout over the same core set *plus* the storage backings
and the slow list. Neither is the whole workspace: `cargo test --workspace`,
`clippy --workspace --all-features` and the other ratchets are `ci.yml`, nightly.

- **The reverse-dependency closure.** Quick tests the crates the diff changed, not every
  crate that depends on them. A `sparq-engine` change runs the engine's own tests and the
  1229-test W3C ratchet, but not `sparq-server`'s or `sparq-solid`'s suites.
- **The `[sparq.slow-tests]` list** in [`.config/nextest.toml`](../.config/nextest.toml) —
  today the `durable_restart` and `backup_restore` binaries, which fork real servers,
  SIGKILL them and restore backups single-threaded. Each filter names its exact package
  AND its exact binary (`package(=p) & binary(=b)`), because nextest's bare `binary(x)` is
  a substring match over every crate's test binaries. Each entry carries its reason and the
  `ci-main.yml` step that still runs it after the merge;
  `scripts/check-nextest-slow-list.py` fails if the list, the `quick` profile's filter,
  main's own `-E` exclusions and that step's **command** ever disagree — it checks what the
  step runs, not just that a step of that name exists, so dropping a `--test <binary>` or
  adding a `|| true` to it is caught. Nothing on the list can quietly stop being run
  before a merge.
- **Feature unification over the whole workspace.** Quick builds only the changed
  packages, so a feature a wider build would unify differently is resolved differently;
  the full tier always builds the complete core package set for exactly that reason, and
  `ci.yml`'s nightly `clippy --workspace --all-features` is the backstop.
- **The storage-backing matrix** (`test-backing`, `mapped` and `owned`). It has never
  been part of the required set. Each leg is a different `RUSTFLAGS`, hence a different
  build fingerprint, so it cannot share the one target directory the pull-request job is
  built around — running both legs there would rebuild the dependency graph twice over
  and thrash the shared cache. It runs on every push to `main`, so a backing regression is
  attributed to the commit that introduced it rather than caught before it.
- **The SAML suite's second test pass.** `cargo nextest run -p sparq-lws-core --features
  authn-saml` recompiles that crate under a second feature set and repeats its whole
  suite; every path the SAML suite is about — authentication, authorisation, access
  control, policy — is on the full-tier list, so a quick-tier diff cannot reach one. The
  quick tier therefore keeps only the **clippy** pass over that feature set, which still
  catches a non-auth change that fails to build under `authn-saml`; it gives up that
  feature set's *test* outcome, which the full tier and every push to `main` still run.
- **Clippy outside the workspace.** A changed path that is no workspace member
  (`vendor/**`, `fuzz/`, `gui/src-tauri/`, `zk/**`) cannot be named with `-p`, and the
  non-host feature legs (the wasm32-target clippy runs) stay in `ci.yml`. `vendor/**` and
  `zk/**` are full-tier paths, so their tests still run; their *lint* is nightly.

The required job restores a `rust-cache` entry under the explicit `shared-key`
`ci-fast-gate`, which `ci-main.yml`'s `test` job saves. Without a shared key the entry
would carry the job id, so only a job called `ci-fast` could ever have written it — and
there is no such job on `main`. `shared-key` *replaces* the job-id component of the key and
the workflow's file name is not a component of it, which is why the two still meet across
the split — the repository already relies on that: `ci.yml`'s `lint` and `conformance` jobs
carry `shared-key: lint` / `conformance` precisely to meet the same-named jobs in the other
file, and those jobs (now in `ci-main.yml`) still derive those keys from their job ids. That `test`
job's last step builds (without running) the conformance, zkRDF and sparq-reason legs and
runs the `lint` job's clippy command lines verbatim, so the saved entry covers every leg
a pull request can reach, not just the core tests. The clippy lines are there because
clippy's workspace-member artefacts come from `clippy-driver` and are not the ones a test
build leaves behind. They must pass the same flags as `lint`'s or the fingerprints would
not match, so a test asserts the command lines themselves are the same.

The test runner's version is **pinned** (`tool: nextest@<version>`) in every job of the
workflow that installs it: `.config/nextest.toml` carries a `[sparq.slow-tests]` table
that nextest itself does not define and tolerates, and the `quick` profile's
`default-filter` must keep intersecting an `-E` expression — both are properties of the
runner version, so it does not float to whatever is newest on the day.

### The selection checks itself, inside the gate

Three things the required job does with its own machinery, rather than leaving them to a
non-blocking lane:

- **The guards run in the gate.** When a diff touches `scripts/tests/**`,
  `check-nextest-slow-list.py` or `ci-main.yml`, and on **every full tier**, the job runs
  `test_ci_fast_scope.py`, `test_path_ownership.py` and the slow-list checker (including
  its own self-test) before anything else. They are seconds of python and invoke no cargo
  at all, and on a docs-only pull request they do not run. (A diff that edits the
  selection machinery is a *full* tier anyway — `ci_select`'s trigger table treats every
  `scripts/**` path as a full run and this check does not narrow that — so such a pull
  request gets the guards and the whole suite.) They also remain in the non-blocking
  `docs-quality` lane, which covers the diffs that do not reach the gate.
- **The input audit keys on `rust` alone.** With a pinned `rust-toolchain.toml`, a bare
  `cargo metadata` is itself a toolchain install, so it may not run in the `none` tier.
  Everything the audit reads is a Rust path or on the full-tier list, so `rust` is true
  whenever any of it moves; `ci-main.yml`'s `lint` job runs the audit after every merge.
- **The planner that decides is the base commit's copy.** The job extracts `scripts/` and
  `ci/path-ownership.toml` from the merge's first parent and runs that copy with
  `python3 -I`, so neither the selector's own rules nor its import path come from the
  change being judged. If the base copy cannot be extracted, or has no selector, the
  **everything** set runs.
- **An author can get the same answer.** `python3 scripts/ci_fast_scope.py --base
  origin/main` prints the tier, the reason for it, the crates it selected, and the exact
  commands the job would run.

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

On a pull request only `ci-fast`, `docs-quality`, `actionlint`, `pr-title` and `site-preview`
run, plus `bench` when the pull request carries the `bench` label, `zk-toolchain`'s forge
suite for a change to the ZK verifier or circuits, `zk-exact-evaluator`'s harness guards and
receipt verifier tests, `js`'s ZK package tests for a change to those packages, and
`proof-methods` for a change to its own workspace. (`codeql` and `lws-container` also still carry the trigger: see
`scripts/tests/test_pr_trigger_policy.py`, which holds the complete list with the reason for
each entry and fails if any other workflow gains one.) Every other informational suite runs on
the push to `main` and on `workflow_dispatch`, so an author can run one on a branch before
merging: `gui`, `js`, `python`, the site suites, `windows-store`, `lws-conformance`,
`vectors-aarch64`, `xpath-differential`, `notation3tests`, `docs`, `vc-api-interop`, the Lean
and native-composition lanes, the deploy lints and the proving jobs. None of them is required,
so none can shadow `ci-fast`.

A pull request therefore no longer shows what only those suites catch: a crate change that
breaks the receipt verifier, `proof-methods` or a JavaScript package it feeds, the Solid
conformance scores, and the Windows, mapped and owned storage backings. Dispatch the suite on
the branch when a change is likely to affect one.

**When main is red.** Only `ci-fast` gates a merge; the full suites run on the push to main,
so main can go red after a merge that passed every pre-merge check. `nightly-alerts` opens one
issue per failing workflow, and `scripts/main_health.py` reports every suite's newest run on
main, the commit it ran on, and the merges since that suite last passed. Run it before
merging anything else.

**While `ci-fast` is red on main, merge only the fix.** Fix forward if the cause is obvious
and the fix is small. Otherwise revert: take the suspects `main_health.py` names, `git revert
<squash commit>` the one that fits (newest first when more than one fits), and merge that as a
pull request like any other. Reverting is preferred while other work is queued.

**While another suite is red,** hold the pull requests that touch what it tests, and fix or
revert the same way. Other work may go on merging, but nothing can be released: `release-plz.yml`
and `release.yml` both run `main_health.py --commit` and refuse a commit whose suites are not
green. Re-run a suite on main with `gh api -X POST
repos/sparq-org/sparq/actions/workflows/<workflow>/dispatches -f ref=main`, and confirm that
`scripts/main_health.py` exits 0.

**An unknown is not green.** If a suite has no verdict on the commit, the release gate refuses
and prints the commands that get one, on a branch at that commit when main has moved on. Prefer
those to re-running an old run on main, which can replace the newest commit's waiting run.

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
