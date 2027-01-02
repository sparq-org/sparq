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
| **`ci-fast`** | [`.github/workflows/ci-fast.yml`](../.github/workflows/ci-fast.yml) | Clippy `-D warnings`, the unsafe register check, the out-of-crate-input audit, the selection's own guards, nextest and doctests, the W3C SPARQL conformance ratchet, the frozen SHA Merkle suite, and the native zkRDF tests with the published ASK exchange. It is **ONE job** of that exact name: it plans the change and runs the steps its tier calls for, in one runner and one target directory, with no aggregating job and nothing to wait for. |

**Two files, and why.** `ci-fast.yml` is triggered by `pull_request` and `merge_group`
only, and holds that one job with **no `if:`, no `needs:` and no job-level concurrency**.
A required check must be one that cannot be *satisfied* without running, and there are two
ways to lose that: a skipped check-run reads as satisfied to branch protection, and GitHub
documents that on cancellation it re-evaluates a running job's `if:` and keeps the job whose
condition is still true — so even `if: always()` would hold a runner for every superseded
push. A job with no condition at all has neither property.

The per-job layout that used to share the file — `lint`, `test`, `test-zkrdf`,
`test-reason`, `conformance`, `evaluator-docs` and the storage backings — now lives in
[`.github/workflows/ci-main.yml`](../.github/workflows/ci-main.yml), started by
`post-merge.yml` and by dispatch. It has **no job named `ci-fast`**: two check-runs of the
required name on one commit would let one shadow the other, and branch protection names a
context, not a workflow. The health report and alerts read the workflow result and its
jobs directly. They need no `ci-fast` summary job on `main`.

`strict_required_status_checks_policy` is `false` (PRs need not be rebased onto `main`
before merging).

**Landing reviewed PRs.** From a clone, run
[`scripts/merge/merge-clean.sh <PR> <reviewed-sha> <title> [message-file]`](../scripts/merge/merge-clean.sh)
as soon as the full head SHA has passed review. Run it again when the checks end.
Each call drains the shared queue. Only a confirmed merge of your PR returns zero.
Use `merge_queue.py list` to see who needs to act and `merge_queue.py leave <PR>` to withdraw.
Take the scripts from current `main`. Keep them together in one directory. They run an
adjacent `cancel-stale-runs.py` if there is one.

Every project that merges into `main` shares one state, the branch `claude/merge-queue-state`.
It has the entries, a lease and a hold, and no workflows, so a change starts no checks.
Do not delete or edit it. Each change is one commit on top of the state it was made from. If
another session was faster, GitHub refuses the push and the script tries again from the new state.

- **Lease.** Only its holder can merge, from the last read of `main` until GitHub confirms the
  squash. A drain keeps it for all its merges. If a session dies, its lease ends after at most
  ten minutes. Nobody has to clear it: run the same command again.
- **Hold.** If `main` is broken, run `merge_queue.py hold "<what is broken, and the PR that fixes it>"`.
  Every merge then waits, in every project. The fix merges with `FIXES_MAIN=1`. Afterwards run
  `merge_queue.py resume`. During a hold, a drain checks only the fix and the caller's own entry,
  and no entry expires. `resume` starts each entry's time again but keeps its place.

A session that cannot read or change this state cannot merge.

The local queue waits for `ci-fast` and the newest `docs-quality.yml` run on the
reviewed head. A missing, successful or skipped docs run is fine. Fix a failure,
timeout or cancellation unless a newer run or attempt supersedes it. The queue
checks both workflows again before squashing and stops if it cannot read the results.

If `main` caused a failure of either check and `main` is fixed, re-run the failed
job. The rerun tests the PR on current `main`. The queue's note says so when the
head can do this. If the same docs fault is still on `main` and unrelated to this PR, pass
`SIDE_CHECK_OK="<reason>"`. The queue saves the nonempty reason for that head
alone and prints it at merge, even when someone else drains the queue.
`FIXES_MAIN=1` skips the wait for pending docs checks. A known failure still
needs a reason.

A ready PR can pass an older PR in the same crate while the older PR's first
`ci-fast` check is queued or running. Conflicts still block it. The older PR
holds its crates if the queue cannot read or refresh the run. Once `ci-fast`
passes, that head keeps its hold through reruns. Only a new reviewed head or
an automatic rerun resets the deadline.
Failed checks, drafts, moved heads and conflicts with main release their turns.
Entries expire after 12 hours without a new reviewed head or automatic rerun.

A green check is stale when `main` has since changed one of these:

- A crate that the PR changes too. The queue then repeats `ci-fast` and leaves the
  docs result in place.
- The same file under `scripts/`, `.github/`, `ci/` or `.config/`. Two PRs can be green
  alone, merge without a Git conflict and fail together, for example when one renames
  a workflow step that the test of the other expects. The queue names the files and
  repeats `ci-fast`, and `docs-quality` too if the head has a completed run. Both must
  pass on the refreshed merge. On an older branch whose `docs-quality` cannot refresh,
  only `ci-fast` is repeated, and the note says so.

If only the `docs-quality` run is from before the change of the file, only that run is
repeated. A stale green can trigger up to three repeats on that head, and the reruns of
each check count. Each rerun builds a fresh merge with current main. If you built and
tested the PR locally with main, `BUILT_WITH=<main-sha>` counts changes after that commit.
A successful refresh can supersede an older local build. The queue checks main again
immediately before the squash. The merge API pins only the reviewed head.

**What this gives up.** Files that only depend on each other do not count: a PR that
changes a workflow and another that changes only its test can still break `main` together.
Other shared files, such as `CHANGELOG.md` and `docs/`, do not count either, because
nearly every PR would repeat its checks.

Use `FIXES_MAIN=1` only for the fix of a broken main. It bypasses the queue order,
the red `ci-main` check and the local hold. Release branches starting with `release-plz`
always need a person. Even fixes wait while an open PR carries `release:landing`
or an untagged workspace version is missing suite starts on its version commit.
A release holds the queue this way for at most 90 minutes: the label in any 24 hours, and the
version commit after its merge. After that the queue goes on with a warning.

**Dependabot.** At the start of each drain, the queue adds the Dependabot pull requests that may
merge without a person ([`dependabot.py`](../scripts/merge/dependabot.py)). Nobody has to call it
for them. All of this must hold, and whatever cannot be read counts as a no:

- The author is Dependabot, the branch is a `dependabot/` branch of this repository, the base is
  `main`, it is no draft, and the title is a conventional commit.
- Dependabot made every commit, and each has a verified signature.
- Only existing dependency records change: Cargo and npm manifests and locks, the `pyproject.toml`
  of `crates/sparq-py`, workflows, composite actions and Dockerfiles. In the last three only the
  version of a `uses:` or `FROM` line may differ.
- [`ci/dependabot-hold.toml`](../ci/dependabot-hold.toml) on `main` holds nothing of it. That list
  has the paths, publishing jobs and packages that need a person, each with a reason. The queue
  compares the locks and manifests before and after, so an indirect package counts too.
- It has no conflict with `main`, and `ci-fast` and `docs-quality` both succeeded on that head.
  `SIDE_CHECK_OK` does not help here. For a Cargo update, `docs-quality` must have checked the audit
  records and the licences.
- The checks tested a `main` that is at most a day old. The queue repeats an older check first, once
  per head and day.

Such an entry then passes the same final checks as any other. It waits for every entry of a thread
that conflicts with it or changes the same crate or dependency record, no matter which came first
or whether that entry is stuck. At most one Cargo update lands in a drain, because it makes the lock
of the next one old.

The verdicts are in one file of the shared state, `dependabot.json`, so all projects use the same
ones. The queue remembers the verdict for a head until the rules change, and reads a failed check
again after an hour. If a drain cannot look at a Dependabot pull request, it prints why, leaves that
pull request alone and goes on with the rest of the queue.

`merge_queue.py list` also names the Dependabot pull requests that stay out, each with the reason
that the last drain found. `merge_queue.py leave <PR>` keeps a head out, for every project. A thread
can queue any of them with `merge-clean.sh`, whatever the hold list says. Then the usual rules apply.
`merge_queue.py dependabot [hold list]` prints what a drain would say now. It writes nothing to
GitHub or to the shared state.

The queue never adds an audit record or an exemption. An update that needs one stays open for a
thread, and `list` says so. The held crates and the held actions come in groups of their own, so
they don't hold the others. What this gives up: a held package that moves only in the lock still
holds the whole pull request that moves it.

Dependabot proposes a new version a week after its release, so that a malicious or broken one can be
withdrawn first. Security updates do not wait.

**GitHub merge queue.** `ci-fast` runs on `merge_group` too, in the same one job, and there the
plan takes the constant **everything** set unconditionally: the queued commit is what
lands, its diff is not the first-parent shape the planner reads, and no narrowing from a
pull request's diff applies to it. Its concurrency group keys on
`github.event.pull_request.number || github.ref`, which in the queue is the queue's own
ref, so a pull-request push can never cancel a queued commit's run.

### The two pull-request tiers

[`scripts/ci_fast_scope.py`](../scripts/ci_fast_scope.py) is the one place that decides,
from the diff of the test merge against its first parent. On a PR rerun, the step
`A re-run tests main as it is now` rebuilds that merge from the event head and a
freshly fetched `main`. It fails on conflicts or unverifiable history. `docs-quality.yml`
has the same step, and both call
[`scripts/ci-refresh-merge.sh`](../scripts/ci-refresh-merge.sh).
The planner lists the crates in `_FULL_TIER` and shared inputs in `_EVERYTHING_PATHS`.

| Tier | When | What runs |
|---|---|---|
| **none** | **No crate reads anything in the diff** (below). Decided from PATHS ONLY, before `cargo metadata` is ever called. | Paper evidence, and the unsafe register and the selection's guards where their own inputs changed — Python only. No toolchain, no cache restore, no cargo, except that a changed `Cargo.toml` or `Cargo.lock` has Cargo check every lock (in every tier). |
| **full** | A change to an audited full-tier crate or a shared input below, a `Cargo.lock` whose external packages moved, or any uncertainty. This includes an unknown crate, a stacked pull request, an empty diff, a planner error and the merge queue. | The tests of the **directly changed** crates, their `[sparq.slow-tests]` binaries included, and of the witnesses that depend on them (today `sparq-solid`, the access decisions); clippy `-D warnings` on the changed crates and their dependents within the shared suite and the proof crates; the W3C ratchet as below. `sparq-lws-core` builds with its SAML suite. Shared inputs and uncertainties select the fixed **everything** set plus every changed member without relying on the dependency graph. The proof suites follow the rules below. An empty full tier is an **error**. |
| **quick** | Everything else. | The static checks; clippy `-D warnings` on the affected crates among this check's own set plus every directly changed workspace member; the W3C ratchet when the closure reaches `sparq-conformance`; and the tests of the **directly changed** crates under the `quick` nextest profile. |

The full-tier list is: `crates/sparq-core`, `crates/sparq-substrate`; every
authentication / authorisation / access-control / policy surface (`sparq-lws-authn*`,
`sparq-policy`, `sparq-trust`, `sparq-wac-oracle`, `sparq-secprop-vocab`, and — **whole,
with no carve-out** — `sparq-lws-core`, `sparq-solid`, `sparq-server`, every other
`sparq-lws-*` crate, `sparq-lws-crypt`, `sparq-lws-blob-fs`, `sparq-attest` and `sparq-e2ee-ng`); the
format decoders and network transports that parse untrusted bytes (`sparq-hdt`,
`sparq-parse`, `sparq-jsonld`, `sparq-n3-patch`, `sparq-shaclc`, `sparq-terse`, `sparq-http3`,
`sparq-fedclient`, `sparq-serve`, `sparq-mcp`); the ZK and proof estate
(`sparq-zk*`, `sparq-zkrdf`, `sparq-merkle-suite`, `sparq-vc`, `sparq-canon`,
`sparq-query-protocol`, `sparq-mpc`). Every entry is a crate directory, so each one
selects at least the crate it names.

**Repeating a green run.** The table describes the first run. A full plan for listed crates or shared inputs switches
to quick tests only after the planner verifies a successful earlier attempt of the
same PR run, head and workflow. The log and summary name the first success, which
still counts after a failed or cancelled repeat. The new merge keeps the static
checks, full Clippy including proof crates, and the usual W3C ratchet. Failures
confined to dependent, slow or proof tests may first surface after merge.

**Shared inputs and proof suites.** On the full tier, each shared input selects the
whole build and ordinary tests. Its `proofs` flag says whether to run both
`sparq-zk-exact` and `sparq-zkrdf`. A direct change to either runs its own suite.
Uncertainty always runs full with both available suites, even on repeats or alongside
a shared input. This includes unreadable diffs and removed or renamed crates.

**A crate's own `Cargo.toml`** is a change to that crate, in that crate's tier; feature
unification over the whole build is checked after the merge (below). **`Cargo.lock`** is
compared, base against merged, with `tomllib`: if every external package the base resolved
is still resolved with the same version, source, checksum and dependency edges, the diff
only added packages or edited first-party records, and a crate whose resolved dependencies
it moved counts as changed. An external package that differs in any of those, or is *gone*, is
attributable to no crate and takes the whole set, and so does a lock the planner cannot
parse. A lock-only diff that only adds packages or renumbers a first-party record therefore runs **nothing** in the gate:
what `cargo --locked` would reject is caught on `main` after the merge.

The planner lists **whole crates** so new modules get the same checks. Every source
file of `sparq-lws-core`, `sparq-solid` and `sparq-server` names at least one of access
control, crypto, keys, sessions, stored bytes or the network. `test_ci_fast_scope.py`
repeats that scan and checks for exemptions. Add any new crate that touches these
areas or authentication to the list as a whole before it merges.

### Paths no crate reads

Outside `crates/`, `vendor/` and the planner's two lists, a path has **no Rust effect** for
this check unless the ownership map gives it to a crate. `ci_select.py` keeps its wider
trigger table — `.github/**`, `scripts/**`, `deny.toml` and `supply-chain/**` are
unconditional full-run triggers there, and every other workflow reads it — but for this
check those roots, and `README.md`, `CHANGELOG.md`, `bench/`, `js/`, `book/`, `formal/`,
`fuzz/`, `.trivyignore` and `zk/**`, are inert by default. A workflow-, script- or
prose-only pull request is the commonest change in the repository, and almost nothing
under those roots is read by any crate.

What makes that sound is [`scripts/ci_audit_inputs.py`](../scripts/ci_audit_inputs.py):
it scans every crate's sources for reads that escape the crate's own directory and
**requires each one to be declared** in [`ci/path-ownership.toml`](../ci/path-ownership.toml),
so an undeclared out-of-crate read is a finding there rather than a silent narrowing here.
It no longer accepts "it is a full-run trigger" as the proof of coverage for those four
roots; today the one declared read of them is `.github/workflows/differential.yml`, read by
`sparq-bench`'s shard guard. It follows **symlinks**: a file that is inside a crate only by
name — a link, or anything under a linked-in directory — is compiled from wherever it
really is, which is the path a diff would name, so that is what has to be declared. The
audit runs in the gate whenever the tier is not `none`, and in `ci-main.yml` after the merge.

A path the map gives to a crate counts for that crate wherever it sits, and a `safe = true`
verdict is the map's own proof that nothing reads it. An attribution naming a crate that is
no longer a workspace member widens the check to everything rather than quietly dropping,
and so does a path under `crates/` that nothing accounts for: a crate whose manifest is
missing or unreadable is not a crate that nothing reads.

### What the quick tier gives up

Honestly, and only on the quick tier unless an entry says otherwise. The **full tier** runs the
changed crates' share of the rest in the one job; `ci-main.yml` runs the per-job layout after the merge over the same core set *plus* the storage backings
and the slow list. Neither is the whole workspace: `cargo test --workspace`,
`clippy --workspace --all-features` and the other ratchets are `ci.yml`, daily.

- **The tests of dependent crates,** on either tier. A `sparq-engine` change runs the
  engine's own tests and the W3C ratchet, but not `sparq-server`'s or `sparq-solid`'s
  suites. The full tier adds one witness, `sparq-solid`: its access decisions rest on the
  limits and orders of the crates below it, and a wrong decision exposes data. So a
  `sparq-core` change that breaks only a test of `sparq-engine` or `sparq-lws-core` is
  found by `ci-main.yml`, which tests the whole set at most an hour after the merge and
  must be green for a release. Clippy still compiles every dependent before the merge.
  Shared inputs and uncertainties still test the whole set, because there the dependents
  aren't known.
- **The `[sparq.slow-tests]` list** in [`.config/nextest.toml`](../.config/nextest.toml) —
  today the `durable_restart`, `backup_restore` and `lockdown` binaries, which fork real
  servers, restart or SIGKILL them and restore backups, and are never retried. Each filter names its exact package
  AND its exact binary (`package(=p) & binary(=b)`), because nextest's bare `binary(x)` is
  a substring match over every crate's test binaries. Each entry carries its reason and the
  `ci-main.yml` step that still runs it after the merge;
  `scripts/check-nextest-slow-list.py` fails if the list, the `quick` profile's filter,
  main's own `-E` exclusions and that step's **command** ever disagree — it checks what the
  step runs, not just that a step of that name exists, so dropping a `--test <binary>` or
  adding a `|| true` to it is caught. Nothing on the list can quietly stop being run
  after a merge.
- **Feature unification over the whole workspace.** Both tiers build only the packages
  they select, so a feature a wider build would unify differently is resolved differently —
  including for a crate manifest's own change, which is that crate's tier. `ci.yml`'s
  daily `clippy --workspace --all-features` and `ci-main.yml` (which builds the whole
  core set in one command) are the backstop.
- **The storage-backing matrix** (`test-backing`, `mapped` and `owned`). It has never
  been part of the required set. Each leg is a different `RUSTFLAGS`, hence a different
  build fingerprint, so it cannot share the one target directory the pull-request job is
  built around — running both legs there would rebuild the dependency graph twice over
  and thrash the shared cache. It runs in `ci-main.yml`, so a backing regression is
  found on `main` rather than before the merge.
- **The LWS server's tests without its SAML suite,** on either tier. The gate lints and
  tests `sparq-lws-core` with `authn-saml` switched on, as the released binary is built, so
  one build runs every test of the crate, and a new SAML test needs no list. Without the
  feature the gate only lints the library and the server. `ci-main.yml` runs the crate's
  whole suite both ways, so a test that fails only without it reds `main`, not the pull
  request.
- **A real disk under the tests,** on either tier. The gate's test steps set `TMPDIR` to
  memory, because the journal and durability suites mostly wait for file syncs.
  `ci-main.yml` runs the same suites on the runner's disk, so a test that fails only there
  reds `main`. Neither can lose power, so neither tests that a sync reaches the disk.
- **Clippy outside the workspace.** A changed path that is no workspace member
  (`vendor/**`, `fuzz/`, `gui/src-tauri/`, `zk/**`) cannot be named with `-p`, and the
  non-host feature legs (the wasm32-target clippy runs) stay in `ci.yml`. `vendor/**` selects
  the whole set on the original run. `zk/**` is inert here and its own suites,
  including the detached evaluator's rustdoc, run after the merge.
- **Every combination of the largest differentials.** `SPARQ_FULL_DIFFERENTIALS` is set
  wherever the suites run after a merge and deliberately **not** in the gate, on either
  tier. Without it a few tests of `sparq-engine`, and one of `sparq-solid`, run all of
  their cheap cases and a sample of the expensive ones; each test says which.
- **Proof tests.** A dependency change alone leaves the proof suites to `main` on
  either tier. A verified repeat also skips them for direct changes. Full Clippy
  still compiles each affected proof crate, including both for a shared input.
  `zk-exact-engine.yml` runs the complete exact suites with both provers after
  relevant merges. `ci-main.yml` runs the zkRDF tests and published exchange.
- **The live Noir tests,** on either tier. The gate installs neither `nargo` nor `bb` and
  declares that with `SPARQ_ZK_ALLOW_MISSING_TOOLCHAIN`, so the tests of `sparq-zk*` that
  need them print a named skip. `zk-toolchain.yml` installs both and runs them.
- **The W3C suites it has not fetched.** A crate whose conformance tests need a fetched
  suite reports those cases as skipped when the gate has not fetched one; the ratchet leg
  itself fetches the pinned suites and is unchanged in both shapes.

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

- **The guards run in the gate.** When a diff touches anything under `scripts/`,
  `.github/workflows/` or `.github/actions/`, and on **every full build** including
  repeats, the job runs `test_ci_fast_scope.py`, `test_path_ownership.py`, the wiring
  test for the detached evaluator's own path list, and the slow-list checker
  (including its own self-test). They are Python only and invoke no cargo at all — which is
  why they can run on a tier that installs no toolchain, and why nothing in those suites
  may shell out to cargo. On a prose-only pull request they do not run. They also remain
  in the `docs-quality` lane, which covers the diffs that do not reach the
  gate. A test derived from the workflow itself asserts the property behind this: for
  every script a step of the required job runs, a diff confined to that script still
  reaches the step that runs it.
- **The input audit keys on `rust` alone.** With a pinned `rust-toolchain.toml`, a bare
  `cargo metadata` is itself a toolchain install, so it may not run in the `none` tier.
  Everything the audit reads is a Rust path or on the full-tier list, so `rust` is true
  whenever any of it moves; `ci-main.yml`'s `lint` job runs the audit after the merge.
- **The plan is made by the base commit's copy of the planner.** The job extracts the two
  planner files **by name**, plus `ci/` and `.config/`, from the merge's first parent and
  runs that copy against the merged tree with `python3 -I`, so the rules that decide what a
  pull request must run are not the pull request's own to rewrite, and nothing in the
  working tree is on their import path. A plan missing any output this workflow reads is
  refused whole — an unset output silently skips its step — and then this branch's copy
  emits the **everything** set, which is the only way a pull request that *adds* an output
  can be green. A base copy that cannot plan the change is a failure, not a finding of
  nothing to do: it is rerun with `--everything` and its own tables, for the whole set and the
  crates the change touches, and if that fails too the job fails.
- **Preview the first attempt.** `python3 scripts/ci_fast_scope.py --base origin/main`
  prints the tier, the reason, the selected crates and the commands to run.

### Workflows outside branch protection

[Changed-line mutation advice](../.github/workflows/mutants-diff.yml) runs separately
on pull requests touching Rust sources under `crates/sparq-core/src/` or
`crates/sparq-engine/src/`. One runner has ten minutes including setup. New pushes
cancel older attempts on that PR. This advisory has no queue or branch protection role.

The [selector](../scripts/mutants_diff.py) verifies the checkout and both event parents.
It compares the test merge with its first parent, so line numbers refer to the tree
under test. It skips deletions, moves and, when any path disappears, all new files
to avoid treating rewritten moves as additions. Uncertain input or more than 64
eligible files stops the sample. Only simple Rust paths are eligible. The sample
takes up to four replacements in source order, keeping siblings at a coordinate
together and requiring each whole span to fit inside an added hunk. Before sampling,
it runs the affected packages’ default-feature library tests once. It reads the
rustc dependency file next to each library test executable reported by that Cargo
invocation. Files absent from that build are excluded. Missing or ambiguous
evidence leaves the file unconfirmed and skips it. The mutation tool uses the
same packages and skips its own duplicate baseline.

Read the job summary for locations and replacements. File inclusion cannot prove
a particular line was active. A missed mutation may be behind an inactive
`cfg`, equivalent, or evidence that a test needs a stronger assertion. An empty,
timed-out or failed sample gives no assurance. This job neither starts the full sweep nor updates its ceilings.
Run `python3 scripts/tests/test_mutants_diff.py` locally to check selection without Cargo.

The local queue also checks `docs-quality`. When a pull request changes a `Cargo.toml`, a
`Cargo.lock`, `supply-chain/` or `deny.toml`, that job also runs the cargo-vet check and the licence
and source checks of `supply-chain.yml`. A fault that `main` already has does not stop it. New
advisories stay with `supply-chain.yml`, because no pull request causes them. The heavy suites run **on `main` and on demand**,
not on pull requests. "Daily" below means at most once a day, and only when something they read
was merged since their last run. A first failure does not wait for the next day when a path that the
table names changed (see "Suites on `main` run once for several merges"):

| Workflow | When it runs |
|---|---|
| `ci.yml` (full workspace build/test, wasm, MSRV, all conformance ratchets, coverage, geiger, container smoke) | daily + `workflow_dispatch` |
| `mutants.yml` (the cargo-mutants sweep) | at most once in four weeks, after a merge + `workflow_dispatch` |
| `feature-matrix.yml` (opt-in feature legs) | daily + `workflow_dispatch` |
| `feature-docs.yml` (the docs of each feature alone) | at most once a week, after a merge + `workflow_dispatch` |
| `fuzz.yml` (cargo-fuzz + differential smoke), `differential.yml`, `differential-update.yml`, `metamorph.yml` | daily, and once a week without a change, because every run tries new inputs + `workflow_dispatch` |
| `kani.yml`, `asan.yml`, `miri.yml`, `shacl-diff-fuzz.yml` | daily + `workflow_dispatch` |
| `formal-verification.yml` (Kani `pr_gate` suites) | daily + `workflow_dispatch` |
| `supply-chain.yml` (cargo-deny, cargo-vet, SBOM, VEX) | after merges to `main` + nightly + `workflow_dispatch` |
| `bench.yml` (benchmarks + regression ratchet) | after merges to `main` + `workflow_dispatch` + PRs labelled `bench` |
| `nightly-full-sweep.yml` (site a11y / full-surface visual / cross-browser, tauri smoke) | daily + `workflow_dispatch`, which runs a short smoke mode unless you pass `-f mode=full` |
| `datalog-souffle.yml` (stratified-Datalog differential against a pinned Soufflé binary, run with `SPARQ_DATALOG_SOUFFLE_REQUIRED=1` so a missing binary fails instead of skipping) | daily + `workflow_dispatch` |
| `container-scan.yml`, `vectorized-feature-off.yml` | after merges to `main` that touch their inputs + `workflow_dispatch` (container-scan also nightly) |
| `lws-container.yml` (the Solid server's image: build, start, scan) | after merges to `main` that touch it + version tags + `workflow_dispatch`. Only a tag, or a run on `main` with `-f publish=true`, publishes it |

`nightly-alerts.yml` takes a runner only for a watched run on `main` that ends in
`failure`, `timed_out` or `startup_failure`. A failing workflow gets one open
`[nightly]` issue. Its description lists jobs that still need to pass. Comments
report new failures and individual fuzz findings.

After a merge and on the hourly schedule, `nightly_alert.py --catch-up` checks all
watched workflows, including those that sent no alert. It records failed advisory
jobs in green runs and uses annotations to tell timeouts from ordinary cancellations.
**The trade-off** is that a recovery closes the issue at the next pass instead of
immediately. Skipped jobs stay on the list, and fuzz findings still need manual review.

To run a heavy suite on a branch before merging, dispatch it on that branch, e.g.
`gh workflow run ci.yml --ref <branch>`. **Add the `bench` label to a PR to run
Benchmarks against `main`.**

Only `bench.yml` subscribes to PR label events (additions only). An unrelated label
skips its jobs and uses a unique concurrency group so it cannot cancel a benchmark
run. The heavy suites (`ci.yml`, `feature-matrix.yml`, `fuzz.yml` and
`vectorized-feature-off.yml`) have no PR trigger; use dispatch or their runs
on `main`. None of these jobs is required, so skipped runs cannot
shadow the required `ci-fast` check.

On a pull request only `ci-fast`, `docs-quality` and `site-preview` run, plus `bench` when the
pull request carries the `bench` label, `zk-toolchain`'s forge suite for changes to its
configured paths (including ACIR, query and query Wasm), `zk-exact-evaluator`'s harness guards and
receipt verifier tests, `js`'s ZK package tests for a change to those packages, and
`proof-methods` for a change to its own workspace. `docs-quality` is one job. The gates over
the tree run in it on every change; the markdown tools, the suites of the CI scripts and
`actionlint` only when the change has a path they read (`scripts/side_checks.py`). It also checks
the title and which issues the merge would close; `pr-title` repeats these two after an edit of
the pull request. (`codeql` also still carries the trigger: see
`scripts/tests/test_pr_trigger_policy.py`, which holds the complete list with the reason for
each entry and fails if any other workflow gains one.) Every other informational suite runs after
merges to `main` and on `workflow_dispatch`, so an author can run one on a branch before
merging: `gui`, the rest of `js`, `python`, the site suites, `windows-store`, `lws-conformance`,
`lws-flip-drill`, `vectors-aarch64`, `xpath-differential`, `notation3tests`, `docs`, `vc-api-interop`, the Lean
and native-composition lanes, the deploy lints and the proving jobs. None of them is required,
so none can shadow `ci-fast`.

The forge suite uses at most three runners across pull requests. The last digit of the
workflow run number selects one of three queues. Each runs one job at a time with
`queue: max`, so jobs from different pull requests can wait together. There is no single
ordering across the queues. A new push still supersedes the previous run of the same
pull request. Dispatches on `main` keep their post-merge lane.

When the proof rules above select `sparq-zk-exact`, `ci-fast` runs a short nextest suite
with the default prover. It keeps both whole exchanges and defers the long tests listed in
[`check-exact-tests.py`](../scripts/check-exact-tests.py) to the full prover suites.
[`zk-exact-engine`](../.github/workflows/zk-exact-engine.yml) runs those suites on `main` after
relevant merges, including dependency changes, and on manual dispatch. It also checks the
compact index, JSON ordering, the answers adapter and the WebAssembly bindings of the
post-quantum method.

### Suites on `main` run once for several merges

Each merge triggers [`post-merge.yml`](../.github/workflows/post-merge.yml). A newer
push can replace a waiting push because it covers all changes since each suite last
ran. Separate groups by event and by `all` or `due` protect the hourly failure check
and manual requests for every suite. Active runs finish. All groups share a job
queue so starts cannot overlap. One job checks out `main` once, starts
the suites that are due, updates issues, retries jobs that got no runner and starts a late
release train. A failed
step leaves the job red and the remaining steps still run.

`scripts/post_merge_batch.py` starts the suites listed in
[`ci/post-merge.toml`](../ci/post-merge.toml) on the newest commit on `main`.
The table gives each suite the paths it reads and the shortest time between runs.
A suite starts when both conditions hold.

- A matching file changed since the commit of its newest run on `main` that passed,
  failed or is still going.
- Its interval has passed since that run started. A first failure does not wait when a path
  the table names changed, so that a fix is confirmed soon. A suite that failed twice in a row waits.
  While a daily release is due, a red suite that the release needs waits for at most an hour.

A suite whose inputs did not change does not run again, however long ago it last ran and even
when it is red. The exception is a check that tries new random inputs in every run (`idle_hours` in
the table): it also starts about once a week without a change, even when nothing at all was merged.
When the script cannot tell what changed, the suite is due. When it cannot read a suite's runs, it
leaves the suite alone and fails, and the next hourly run tries again. A run that hit its time
limit counts as failed. One that was cancelled or got no runner gives no verdict: the script repeats
it once on that commit, and after that a person has to dispatch it (or re-run it with
`gh run rerun <run id>`, for a suite with `own_runs_only`: see below).

**Jobs that got no runner.** Every run of `post-merge.yml` also checks the last day
of failures and cancellations. It retries only failed jobs and their dependants, up to attempt
four and half an hour after the last attempt ended, when every failed or cancelled job ran no
step and its annotations confirm that no runner took it. A timeout, a real failure
or an outside cancellation stops the retry. Only the newest local run for that
workflow, event and branch qualifies. PRs must still be open on that head and a
release tag must still point at its commit. Alerts track each attempt separately.
Preview the decisions with
`GITHUB_REPOSITORY=sparq-org/sparq python3 scripts/retry_unstarted.py --dry-run`.

**What this gives up.** A fault that the pull-request check misses can stay on `main` until the
suite's next run, and that run covers several merges, so the one at fault has to be narrowed
down: `scripts/main_health.py` lists the merges since the suite last passed. When all suites
are green it names those that have not run on the newest merges yet. A suite whose
result depends on something outside the repository does not notice a change there, so those that
exist for that reason also have a schedule. That list is complete in
`scripts/tests/test_pr_trigger_policy.py`; no other workflow may have a schedule.

- See what is due: `GITHUB_REPOSITORY=sparq-org/sparq python3 scripts/post_merge_batch.py --dry-run`.
- Start every suite that has no verdict on `main`'s newest commit:
  `gh workflow run post-merge.yml --ref main -f all=true`. This leaves out the daily checks that no
  release needs.
- Start a daily check by hand with `gh workflow run <workflow> --ref main`. For `ci.yml`, `fuzz.yml` and
  `nightly-full-sweep.yml` that does other work than the daily run: the per-commit coverage tier as
  well, a shorter fuzzing time, and the smoke mode. The workflows tell the two apart by who started
  the run. The differential checks take inputs. So for these (`own_runs_only` in the table) a
  person's run does not count as the last run and does not change the alert issue. To repeat the
  daily run itself, re-run it: `gh run rerun <run id>`.
- Stop the mutation sweep by switching `mutants.yml` off first and then cancelling its run. A
  cancelled run gives no verdict, so otherwise the next merge or the hourly run starts another.
- A new post-merge suite needs a `workflow_dispatch` trigger, a lane and an entry in the table,
  and no push trigger. `scripts/tests/test_pr_trigger_policy.py` checks this and lists the few
  workflows that still start on each push.

**Runner lanes.** Many suites can start at once, and GitHub gives runners to the
oldest job first. So that a new pull request does not wait behind them, each of those jobs
waits its turn in one of a fixed set of lanes: a job-level concurrency group
`post-merge-lane-<n>` that all workflows share. A lane holds one runner, and `queue: max`
keeps the jobs of a lane from cancelling each other. The Mac jobs have a lane to themselves,
because they can wait long for a machine. The daily checks have two lanes of their own, so however
many are due, two of their jobs run at a time (and one on a Mac), and no other suite waits behind them.
The mutation sweep would hold a lane for days, so it has two runners outside the lanes
instead. A new run of the same workflow still
cancels a waiting job where the workflow itself sets `cancel-in-progress`. A job waiting for
a lane has no verdict yet. `ci-main` does not wait behind the other suites: its `test` job has
its own runner and its short jobs take turns in groups of their own, `ci-main-short-<n>`. A few
other short jobs stay outside. `scripts/tests/test_pr_trigger_policy.py` declares how many of
each group there are, lists the exceptions, and fails when a new post-merge job names no group.

The lanes hold every dispatch on `main`; on other branches and events they add no wait. But most workflows run once at a time per
branch, so a run on `main` waits behind an earlier one of the same workflow, which may be waiting
for a lane, and a later run can replace it while it waits. For a commit
you want to release, dispatch on a branch at that commit: the release gate accepts a run on any
branch. That does not clear a red suite on `main`, because plain `scripts/main_health.py` reads
only runs on `main`: dispatch on `main` and let the run wait its turn.

A pull request therefore no longer shows what only those suites catch: a crate change that
breaks the receipt verifier, `proof-methods` or a JavaScript package it feeds, the Solid
conformance scores, and the Windows, mapped and owned storage backings. Dispatch the suite on
the branch when a change is likely to affect one. The `lint` job of `ci-main.yml` also compiles the
released programs for Windows, on Linux, so that a tag is not the first to do it.

**When main is red.** Branch protection requires only `ci-fast`. The full suites run after merging,
so main can go red after a merge that passed every pre-merge check. The immediate alert and
the catch-up pass share one issue per failing workflow. `scripts/main_health.py` reports
every suite's newest run on main, the commit it ran on, and the merges since that suite
last passed. Run it before merging anything else.

**While `ci-main` is red on main, merge only the fix.** Fix forward if the cause is obvious
and the fix is small. Otherwise revert: take the suspects `main_health.py` names, `git revert
<squash commit>` the one that fits (newest first when more than one fits), and merge that as a
pull request like any other. Reverting is preferred while other work is queued.

**While another suite is red,** hold the pull requests that touch what it tests, and fix or
revert the same way. Other work may go on merging, but nothing can be released: `release-plz.yml`
and `release.yml` both run `main_health.py --commit` and refuse a commit whose suites are not
green. The merged fix starts the red suite at once when it touches the suite's paths. Otherwise
start it on main with `gh api -X POST
repos/sparq-org/sparq/actions/workflows/<workflow>/dispatches -f ref=main`, and confirm that
`scripts/main_health.py` exits 0.

**An unknown is not green.** If a suite has no verdict on the commit, the release gate refuses
and prints the commands that get one, on a branch at that commit when main has moved on. Prefer
those to re-running an old run on main, which can replace the newest commit's waiting run. While a version waits for its tag and its
commit is still `main`'s newest, `post-merge.yml` starts every missing suite there by itself.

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
