# Release runbook

## Scheduled releases

**The release train merges its own version PR.** It does not request or
require a review. People and agents must never approve or merge this PR by hand.
The maintainer can [hold a release](#controls) by requesting changes.

1. About once an hour, [release-train.yml](../.github/workflows/release-train.yml)
   checks out `main`. GitHub can start its schedule hours late, so
   [post-merge.yml](../.github/workflows/post-merge.yml) also starts it after a merge
   when the last run is 50 minutes old. While a release is due or on its way, the train
   starts itself again after ten minutes, for up to twelve
   hours per version PR and per version commit. If main moves during the decision, the job reloads the
   code and tags. After three attempts it reports `WAIT` in the summary.
2. A release is due once 24 hours have passed since the last tag and shipped content
   changed. **No version PR is open before that.** When main is green, the App opens one
   from `release-plz-main`. On a busy main some suite is nearly always running. So after
   six hours the train also accepts suites that run again after a pass. Later steps
   accept that too, because every suite must pass on the version commit in any case.
   The train checks the App's commit and build artifact at the exact PR head. It
   regenerates the release and compares the files with the branch.
3. Other PRs keep merging while the version PR is built and checked. Only if one of them
   makes the version PR stale does the train refresh it once more with the
   `release:landing` label on. The merge queue then stands back until the PR has landed,
   for **at most 90 minutes in any 24 hours**. A label that is taken off and put on again
   does not restart that time. Even on a busy `WAIT` run, the writer
   can recheck these conditions and apply just the label. The time limit
   never waives a check. The label comes off while main is red or after `ci-fast` failed on
   the version PR, so a fix can land. The train reports such a failure in an issue.
4. The train requires a main without a red suite, a passing `ci-fast` on the exact PR head,
   a conflict-free merge and a passing
   [release interval guard](#8d-publish-rate-protections-issues-1135-2552--what-stops-a-runaway-release).
   It rechecks the maintainer's veto, main and the control file just before
   squash-merging that head. The queue then stands back until every suite has started on the
   version commit, because GitHub starts a suite only on the newest commit of a branch. That
   takes a few minutes. Merges go on while the suites run.
5. [post-merge.yml](../.github/workflows/post-merge.yml) starts the full suites.
   [release-plz.yml](../.github/workflows/release-plz.yml) targets the commit
   that last changed the workspace version line. If its first attempt has to wait,
   the train dispatches the guarded tag job again once every suite passes **on
   that commit**. An untagged version blocks the next proposal.
6. A final tag push starts [release.yml](../.github/workflows/release.yml).
   The GitHub Release always carries the CLI and desktop archives. After release
   verification and the image decision below, the last job dispatches
   [publish.yml](../.github/workflows/publish.yml) at the same tag for the three
   public npm packages, PyPI and crate attestations. Optional native Solid packages
   stay off. The crates.io bootstrap and upload policy in §4 are unchanged.

### When main moves

Every later job checks out the decision commit. The build artifact binds that
base, the generated tree including the pin, and the preceding PR head. A proposal
can still open or land on a newer main if the base is its ancestor, every shipped
fingerprint is known and unchanged, and the changelog inputs still match. Changes
to guest inputs, manifests, lock files or the changelog require a refresh.

The train predicts the squash with `git merge-tree --write-tree`. It compares the
entire difference from newer main, including file modes, with a release regenerated
there using the original version and date. The pin must match the verified build
byte for byte. This preserves unrelated edits, including prose in a file updated by
the release. A conflict or mismatch makes the PR stale. When the release is due and
there is no hold, the train refreshes a stale PR immediately.

The first PR for a version opens even if main moved while it was built, because only an open
PR can carry the label. If it is stale, its one refresh happens with the label on, so a busy
main cannot overtake it again.

Writers recheck main before writing. If it moves during verification, the job
waits for the next run. The [GitHub merge API](https://docs.github.com/en/rest/pulls/pulls#merge-a-pull-request)
pins the PR head SHA. It has no base SHA condition, so the last main check and
the merge cannot be atomic.

### Controls

**To hold one PR**, the designated maintainer selects **Request changes**.
The hold survives refreshes and version changes on that PR. It lasts until
the maintainer dismisses the change request or supersedes it with an approval.
Comments and reviews by other people have no effect. If the train cannot
read the reviews, it stops.

**To pause scheduled releases**, set `state = "paused"` in
[`ci/release-train.toml`](../ci/release-train.toml) on main or set the
repository variable `RELEASE_TRAIN` to `paused`. Either control prevents
a new version PR, the landing label and the merge. The writer
reads the file from live main before landing. Only `state = "on"` enables
releases. A missing, unreadable or unrecognized file holds them.

Set these **repository** variables in GitHub. Jobs use the workflow's
[`vars` context](https://docs.github.com/en/actions/reference/workflows-and-actions/contexts#vars-context).
A change counts from the next run.

| Variable | Effect |
|---|---|
| `RELEASE_MAINTAINER` | GitHub login whose change request holds the PR. Unset or empty selects `jeswr`. |
| `RELEASE_TRAIN` | Unset, empty or `on` follows the control file. Every other value pauses scheduled releases. |

For a preview, run the **release-train** workflow on `main` with the default
`dry_run=true`. It can build the patch, with no PR, label, issue, dispatch or merge.
Set `dry_run=false` for a live decision. `now=true` opens or refreshes the PR early and
keeps the minimum interval. An optional `version=X.Y.Z` must exceed the current
workspace version. Leave it empty for normal version selection. See §8e for the
App installation and job permissions.

### One tag, selective publication

`python3 scripts/release_content.py vX.Y.Z HEAD` prints the shipped-content
fingerprints. Each includes the applicable source, normal and build dependencies,
features, resolved external versions, toolchain and build recipe. Tests, benches,
examples, prose, CI orchestration and first-party version bumps do not by
themselves cause a release. Uncertain build inputs count as changed.

The source guard, tag gate, provenance and installation instructions all use
one workspace version and tag. Each package can skip numbers harmlessly. Its
next publication takes that day's shared version. The publisher compares each
package with the tag for **its own latest registry version**. No previous
publication or no matching tag means publish. An unreadable registry stops the
job. A published package that needs an unchanged sibling pins the retained
version in the outgoing manifest. When the server image is unchanged, both the
image build and its provenance job skip, `latest` stays put and the release
notes give the usable image tag.

The committed changelog records the offline package plan and links to the
release. The registry decisions and reasons appear in the workflow summaries.
Entries that a pull request adds under a version after its tag move to the next
version when that one is prepared.
The package changelog in the GitHub Release records the verified published and
retained versions, including corrections from a partial retry. That is the
installation reference if a registry missed an earlier publication. The tagged
source stays immutable.

## Manual version PRs and recovery

**Private security releases stay manual.** The maintainer decides when to
release and whether and when to publish an advisory. Keep preparation private.
Use a hand-written version PR on a separate branch. Reserve `release-plz-main`
for the train. Follow §1 for the version records and guest pin. The maintainer
reviews and merges the manual PR. Once the version reaches main, the same
suite checks, tag guards and publishing flow apply.

If a release stalls, inspect the decision summary and the single open
`[release] Release train needs attention` issue. The train reports an untagged
version with red suites or a wait of 24 hours, a failed release or publication,
and foreign commits on the proposal branch. It refuses to overwrite those commits.

- **Before the tag**, run `python3 scripts/main_health.py --commit <version-commit>`
  and follow its per-suite instructions (§3). Once green, wait for the next tick
  or run `gh workflow run release-plz.yml --ref main`. The same guards run again.
- **After the tag**, inspect the failed jobs and retry only those jobs with
  `gh run rerun <run-id> --failed`. Keep the original tag and commit. A source
  or workflow defect needs a fix-forward version (§3b). A manual `release.yml`
  dispatch uses its own image namespace and does not start registry publication.
- **Partial registry upload**, dispatch `publish.yml` at the original final tag
  with the relevant inputs. A complete retry uses the following command.

```sh
gh workflow run publish.yml --ref vX.Y.Z \
  -f publish_npm=true -f publish_solid_server=true \
  -f publish_eyereasoner_compat=true -f publish_solid_server_native=false \
  -f publish_pypi=true -f attest_crates=true -f publish_unchanged=false
```

Use `publish_unchanged=true` only to force selected packages through the
content comparison. Existing uploads still require provenance. npm checks each
package's integrity digest, repository, publishing workflow, source tag and
commit. PyPI checks every distribution against its
[PEP 740 provenance](https://docs.pypi.org/api/integrity/) and SHA-256.
For a byte-different rebuild it downloads the original, checks its digest and
requires a [GitHub build attestation](https://cli.github.com/manual/gh_attestation_verify)
for those bytes from `publish.yml` at this exact tag and commit. New files are
attested before upload so a later retry can make that check. Only missing files
go to PyPI. Missing or inconsistent evidence stops publication.

## 0. One-time pre-release steps (before the first complete v0.1.4 release)

[GPT-6] **Recovery snapshot, 2026-09-12:** `v0.1.1` is an incomplete bootstrap.
Its immutable tag resolves to `1a63aa7c638bd80da55f1811d5fb97e8d014f631`;
[release run 33723421273](https://github.com/sparq-org/sparq/actions/runs/33723421273)
failed at workflow startup. There is no GitHub Release, all 37 crates remain unpublished,
and PyPI `sparq-rdf` remains unpublished. npm `@sparq-org/sparq@0.1.1` and
`@sparq-org/solid-server@0.1.1` are already published **without `dist.attestations`**.
Those versions cannot be republished to add provenance. Keep that evidence gap explicit.

The next complete-release candidate targets **v0.1.4**. Preserve the public `v0.1.0`,
`v0.1.1`, `v0.1.2`, and `v0.1.3` tags. v0.1.2 published both containers but failed before its
GitHub Release; the Bash 3.2 fix merged in PR #6544 (see §3b). v0.1.3 then failed in
the GitHub Release job because its workflow requested a nonexistent provenance output
(see §3c). Preserve any v0.1.3 containers and artifacts too. The SLSA permission and Cargo bootstrap fixes in
[PR #6488](https://github.com/sparq-org/sparq/pull/6488) landed after `v0.1.1`;
building main and attaching those different bytes to the old tag is not a recovery.
Re-check registry state before any irreversible upload; this snapshot is historical evidence.

These are tracked as beads (`bd list -l area:release`); the procedure is documented
here for the runbook:

- **Root `LICENSE` — done.** The tracked MIT text is included in release archives by
  `release.yml`; Cargo manifests also declare `license = "MIT"` for crates.io.
- See **§0a crate-name availability** below — checked; all crates.io names are clear, the
  npm scope `@sparq-org/sparq` is clear, and the PyPI **distribution** name `sparq` is taken, so
  the Python wheel publishes as **`sparq-rdf`** (owner-approved; the import name stays
  `sparq` — done, see the Python wheels section).
- A crates.io login is configured locally for the one-time bootstrap (`cargo login`).
- The npm organization **`sparq-org`** exists and the publishing identity has rights to
  create public scoped packages.

## 0a. Crate-name availability

The old 2026-06-14 availability snapshot covered only part of the current workspace and
must not be used to authorize a publish. [GPT-5.6] The authoritative Rust set is derived
from the manifests by `scripts/release-interval-guard.py`: **14 crates** (§4 "crates.io
publish set"), plus the `sparq-spargebra` parser fork. Re-run the registry checks
immediately before the bootstrap because names can be claimed at any time.

**Live re-check, 2026-08-31:** all 37 exact crates.io names returned 404;
`@sparq-org/sparq` and `@sparq-org/solid-server` returned 404; and
`@sparq-org/eyereasoner-compat` reported the existing 0.1.0 publication.

For the **PyPI** row, that re-run is one command (`scripts/check-pypi-name.py --check`,
sq-ed5): it reads the distribution name from `crates/sparq-py/pyproject.toml` (`sparq-rdf`)
and queries the PyPI JSON API with the same 404-available / 200-taken convention, exiting 0
(available) / 1 (taken) / 2 (indeterminate). `--expect available|taken` asserts the expected
state for a `&&` chain before `maturin upload`; `--name <n>` checks an explicit name. (Live
mode needs network; the hermetic decision-table + name-reader self-test runs in CI's
`ci-scripts` lane.) crates.io has no separate pre-flight script — `cargo publish` aborts on a
taken name itself.

| Name | Registry | Required preflight |
|---|---|---|
| the 14 names printed by `python3 scripts/release-interval-guard.py --dry-run`, plus `sparq-spargebra` | crates.io | 12 checked on 2026-08-31 (in the old 37-name set), `sparq-codec` not yet, `sparq-shaclc` free on 2026-12-30; re-check all 15 before bootstrap |
| `@sparq-org/sparq` | npm | 0.1.1 exists without provenance; check new-version availability and Trusted Publisher |
| `@sparq-org/solid-server` | npm | 0.1.1 exists without provenance; check new-version availability and Trusted Publisher |
| `@sparq-org/eyereasoner-compat` | npm | already published at 0.1.0; no bootstrap needed |
| `sparq` | PyPI | **taken** — unrelated `shiventi/sparq` (SJSU degree-planning API client, latest 0.2.6) |
| `sparq-rdf` | PyPI | chosen distribution name (owner-approved; `pip install sparq-rdf`, `import sparq`) |

The PyPI **distribution** name `sparq` is taken, so the Python wheel ships as
**`sparq-rdf`** while the import remains `sparq`. The npm decision from #3399 is
**`@sparq-org` for all public packages**; the private `@sparq/client` workspace package is
an internal build dependency and is not a registry surface.

## 0b. Experimental releases precede the external ZK review (issue #2552)

**Decision (maintainer, issue #2552, 2026-07-26): the first complete release goes out without waiting for the
external accredited-cryptographer review of the ZK estate (bead `sq-qhy4`), carrying
experimental warnings instead.** Recorded here because it is a release-scope decision and
nothing in CI encodes it: there is no audit gate in `release.yml`, `release-plz.yml`,
`release-plz.toml` or either release guard, and there never was — the review is a P0 task,
not a release blocker.

What the release ships instead of the review, and what must stay true of every future
release while `sq-qhy4` is open:

- The GitHub Release body carries an **Experimental** paragraph naming `sparq-zk` and
  `sparq-mpc` as research scaffolds, stating that no external accredited cryptographer has
  reviewed them and that the release makes no soundness/security/privacy claim for either,
  and linking `SECURITY.md`. It is pinned by
  `scripts/tests/test_release_publish_guard.py::TestReleaseCarriesTheExperimentalZkCaveat`
  — the release notes are the one surface a downloader who never opens the repo still
  reads, so it is a test, not a convention.
- `SECURITY.md` (§ *Scope and a critical caveat*), `README.md`, `crates/sparq-zk/README.md`,
  `crates/sparq-mpc/README.md`, `skills/zk-query-proofs/SKILL.md` and `skills/mpc/SKILL.md`
  already carry the matching "research scaffold / not externally audited / semi-honest
  only" language, and `scripts/check-privacy-claims.sh` gates against any unqualified
  soundness or privacy claim creeping back in.

The one thing this decision does **not** license: presenting a ZK "verified" result or an
MPC run as a production-grade guarantee anywhere. That stays false until `sq-qhy4` closes.

## 1. Version bump

Rust versions are locked through `[workspace.package] version` and release-plz's single
`version_group`. Every shipped workspace path dependency also has an explicit registry
version. Path-only dev-dependencies are the deliberate exception: Cargo omits them from
published manifests, allowing workspace-only tests without adding a registry edge. The
version PR must update the root version, every shipped path-dependency requirement, and
`Cargo.lock` together; the release guard refuses an incomplete dependency closure.

The train runs `scripts/release_prepare.py` from a full checkout. It compares
the commit with its latest ancestor `vX.Y.Z` and reads first-parent commits.
Below 1.0, a breaking change in a publishable package's own directory bumps the
minor version. Other changes bump the patch. From 1.0, breaking changes bump the
major, features the minor and other changes the patch. A shipping change without
a conventional commit still gets a patch and a changelog entry. The starting
point is the workspace version, including an untagged version.

For a manual PR, keep Cargo path requirements and all affected lock files,
npm manifests and shared workspace records, the desktop configuration and
the Wasmer lock delta aligned. The Python package inherits the workspace version.
The preparer can write these records locally from a clean checkout. It defaults
to the commit date, accepts `--version X.Y.Z` and `--date YYYY-MM-DD` and exits
with status 3 when no shipped content changed. It creates no Git refs.

After the bump, use the toolchain in
[zk-exact-setup](../.github/actions/zk-exact-setup/action.yml) to refresh the
guest pin. This separate step applies to hand-written bumps too.

```sh
export RISC0_BUILD_LOCKED=1
out="$(mktemp -d)"
cargo run --locked --manifest-path zk/sparql-evaluator/Cargo.toml \
  -p sparq-proved-evaluator --features authenticated-rdf \
  --example export_authrdf_guest -- "$out"
python3 scripts/release_prepare.py --pin "$out/pin.json"
```

## 2. Changelog

Keep hand-written notes under `## [Unreleased]`. Preparation moves them intact
under the dated version heading, appends merged changes with breaking entries
first and updates compare links. Manual PRs should preserve the same structure.
The version entries below are historical records.

### v0.2.2

See the [changelog](../CHANGELOG.md) and [changes since v0.2.1](https://github.com/sparq-org/sparq/compare/v0.2.1...v0.2.2).

### v0.2.1

See the [changelog](../CHANGELOG.md) and [changes since v0.2.0](https://github.com/sparq-org/sparq/compare/v0.2.0...v0.2.1).
It replaces v0.2.0, whose tag stays as it is (§3b).

### v0.2.0

See the [changelog](../CHANGELOG.md) and [changes since v0.1.10](https://github.com/sparq-org/sparq/compare/v0.1.10...v0.2.0).
Only its container images were published. The native Solid server did not compile on Windows, so
there is no GitHub Release and nothing on npm or PyPI. The `release packages compile (Windows)`
job in `windows-store.yml` now checks this before a tag.

### v0.1.10

Same pipeline as v0.1.9, outside the 24-hour interval. The Python source package needs the
patched vendored crates, so check that the sdist build is green before dispatching
`publish.yml`. npm has no 0.1.9, so publish all three npm packages again.

### v0.1.9

Same pipeline as v0.1.8, well outside the 24-hour interval, so no cadence exception. Confirm
the `npm ci with the publish npm` step in `js.yml` is green on the version PR's head. After the
tag's `release.yml` run, dispatch `publish.yml` at the tag for the three npm packages and
PyPI; `publish_solid_server_native` stays off.

### v0.1.8

Same pipeline as v0.1.7. Before merging the version PR, confirm the `npm ci with the
publish npm` job in `js.yml` is green on its head. v0.1.8 follows v0.1.7 inside the 24-hour
interval through the one-off exception in PR #7301, so that PR must merge first: the tag job
and `release.yml` run the guard from the version commit. After the tag's `release.yml` run,
dispatch `publish.yml` at the tag for the three npm packages and PyPI;
`publish_solid_server_native` stays off.

### v0.1.7

A routine patch release on the v0.1.6 pipeline: the version PR moves the records that
the v0.1.6 PR (#6823) moved plus those added since, and the native lock pin is
re-recorded with `verify.py`'s `lock_delta()`. After the tag's `release.yml` run,
dispatch `publish.yml` at the tag for the three npm packages and PyPI. The
`solid-server-native-*` npm packages have no registry bootstrap yet, so
`publish_solid_server_native` stays off (the npm solid-server serves the WebAssembly
mode only), and crates.io still waits on the §4 bootstrap.

The v0.1.7 `@sparq-org/sparq` npm publish failed at `npm ci` (solid-server,
eyereasoner-compat and PyPI did publish): npm 11 refused the lock because the solid-server
manifest pinned native packages that were not on npm. v0.1.8 carries the fix (pins are
added at publish time by `native/pin.mjs`) and the `npm ci with the publish npm` step in
`js.yml`, which runs on every version PR; check it is green before merging, since only
`ci-fast` is required.

### v0.1.6

`v0.1.5` (e6b65b63) published its GitHub Release, container image and all three npm packages
with provenance. Its `sparq-rdf` wheel builds failed (maturin rejects `--release` with
`--profile`, fixed in #6817), so nothing reached PyPI, and it attached the repository's
`assets/logo.svg` without provenance (fixed in #6812). A dispatch runs the workflow as tagged,
so both fixes need a new tag: **v0.1.6**, following the same sequence below with 0.1.6 in place
of 0.1.4. It is the first PyPI release, and the crates.io bootstrap targets it.

### v0.1.5 fix-forward

The `v0.1.4` tag (a3871259) ran `release.yml` on 2026-10-08 and stopped at "collect archive
digests": the Windows rows wrote binary-mode `<hex> *<name>` records, fixed in #6717. No
GitHub Release, npm or PyPI package was published for v0.1.4; its container image was
pushed. Per §3b the tag stays fixed and the release fixes forward as **v0.1.5**, following
the same sequence below with 0.1.5 in place of 0.1.4 (the 24-hour cadence guard still
applies). v0.1.5 is also the first crates.io bootstrap target.

### v0.1.4 recovery sequence

> [GPT-5] v0.1.4 is the new candidate after the v0.1.3 provenance-download failure.
> Preserve both earlier tags and their completed artifact/container lanes; do not
> rerun either failed workflow to seek a later source fix. See §§3b–3c. The normal
> 24-hour cadence rule applies to v0.1.4; the v0.1.3-only exception in §8d does not.
> The dated [read-only preflight snapshot](release-preflight-v0.1.4.json) is not a
> reservation or publish authorization; repeat it on the final candidate before merge.

1. Land the reviewed provenance-download workflow fix, then prepare the separate manual
   0.1.4 version PR, including the new changelog and lockfiles. Before its
   merge, complete CI and package-file inspection, re-check version availability and the
   release interval, and confirm registry credentials/Trusted Publishers. **That version
   PR merge authorizes tag creation and the release workflow's artifact/container uploads.**
2. Let the new `v0.1.4` tag run `release.yml`, including provenance verification. Keep the
   tag fixed. If this run needs source changes, fix forward with another version; a
   dispatch at main with `tag=v0.1.4` is refused. For a transient failure before publication,
   retry with `gh workflow run release.yml --ref v0.1.4 -f tag=v0.1.4 -f prerelease=false`
   only after checking no assets/image were already published.
3. From a clean checkout of `v0.1.4`, bootstrap crates.io in §4's dependency-first order.
   Run each dry-run immediately before its publish, once its dependencies exist. Do not
   use main or fill the old 0.1.1 registry gaps with different source.
4. After bootstrap, explicitly dispatch package publication **at the same immutable tag**:

   ```sh
   gh workflow run publish.yml --ref v0.1.4 \
     -f publish_npm=true -f publish_solid_server=true \
     -f publish_eyereasoner_compat=true \
     -f publish_pypi=true -f attest_crates=true
   ```

   `publish.yml` checks source identity and selected package versions before its jobs run.
   All three public npm manifests must match the tag before this combined dispatch can run.
   Check which versions/files already exist before retrying any failed publication; never
   attempt to replace published bytes.
5. Verify all three npm versions' `dist.attestations`, every PyPI distribution's PEP-740
   attestation, and the published GitHub assets. Compare attested `.crate` hashes with
   registry downloads before claiming coverage of the uploaded crate bytes. New-version
   provenance does not retroactively attest either npm 0.1.1 package.

## 3. Tag push → what CI does

Only the dependency-final `sparq-cli` entry in `release-plz.toml` creates
the workspace tag. A main push or a dispatch of `release-plz.yml` on main runs
the same guarded tag job. Use that job for recovery.

Pushing the tag triggers `.github/workflows/release.yml`:

0. **source identity, publish-cadence and green-main guards** — `setup` first runs
   `scripts/check-release-source.py`: the workflow must run at the exact existing release
   tag, the tag must resolve to the workflow/checkout commit, and manifest versions must
   match. A branch dispatch naming an older tag refuses before any build or publication.
   Then the job runs
   `scripts/release-interval-guard.py --enforce --released-tag vX.Y.Z` before anything is
   built. Outside the fixed v0.1.3 recovery exception (§8d), if the previous release
   was less than 24h ago the job fails and **every** job
   below it is blocked (they all depend on `setup`). See §8d — this is the tag-push half
   of the at-most-one-release-per-day policy. Keep the tag immutable. After the window,
   retry at that same tag only if it already contains working release logic and nothing
   was published. A source/workflow fix requires a new version and tag; do not overwrite
   published assets or reuse registry versions. The npm, PyPI, GitHub Release, and GHCR
   paths also re-read the remote tag immediately before their irreversible write and refuse
   if it no longer identifies the workflow commit.

   Before the container comparison, `python3 scripts/main_health.py --commit "$GITHUB_SHA"` requires the full
   post-merge suites to be **green at the release commit**. Only `ci-fast` gates a merge, so
   the heavy suites (`zk-toolchain`, `zk-exact-evaluator`, `gui`, `js`, the site and
   conformance lanes, and the rest of its `SUITES` list) run after it; this is
   the last place they can still be insisted on.

   **The rule is deliberately blunt: each suite needs a passing run whose `head_sha` IS that
   commit** — this repository's own run, started by `push`, `schedule` or `workflow_dispatch`,
   on any branch. There is no ancestry, no path-filter reasoning and no "an earlier run covers
   it". The subtler version could not be satisfied from the outside: when a version commit's
   run was replaced, failed or never started, nothing anyone could do made that commit green,
   because every remedy runs on a later commit. A run can always be put on an exact commit, so
   this rule can always be met, and the script prints the commands that meet it. It **fails
   closed**: red, no run at all, a run still going, a cancelled run and an unreadable listing
   all refuse. When a commit has several runs of a suite, the newest decides.

   A pass is not proof that everything in a suite worked: `site-visual`, `site-e2e-hero`, the
   macOS rows and desktop end-to-end job of `gui`, and the scores of `notation3tests` are
   advisory, so their failures open an issue but do not hold a release.

   **Expect it to refuse the first time, and that is not a fault.** The version commit lands
   on `main` and the tag job starts within seconds, while the suites it asks about take
   far longer; on that first pass nothing is red and several suites simply have no answer
   yet. The gate prints one of four things, and each names its own next step:

   - `NOT READY YET … Still running, or unreadable` — wait for the next train
     decision. An unreadable result cannot authorize a tag.
   - `NOT READY YET … No runner ever took a job of these` — a job nobody picked up (a
     capacity shortage or a runner image the hosted pool no longer offers). GitHub records
     that as `cancelled`, so it is **not** a verdict on the commit and no fix is owed; start
     those jobs again with the `…/rerun-failed-jobs` call printed beside each run, which
     takes `cancelled` jobs too and leaves finished ones alone. This is how the v0.1.10
     release run ended. Never use the whole-run `…/rerun` on a release run: it pushes the
     container image again.
   - `NOT READY YET … No verdict on this commit and none on its way` — the suite never ran
     there, or its waiting run was replaced by a later one. While the version commit is `main`'s
     newest, `post-merge.yml` starts each suite that has not run there (see below), so look at
     its newest run first. Once `main` has moved on, waiting will not help. The gate
     prints the dispatch commands, including, when `main` has moved on, the branch to point at
     the commit and the call that deletes it afterwards. Every suite accepts a
     `workflow_dispatch` and runs in full on it, none can publish or deploy, and the branch
     gets its own concurrency group, so dispatching there disturbs nothing on `main`.
   - `RED AT THIS COMMIT` — a suite genuinely failed. **Land a new version commit carrying
     the fix and release that one.** Re-run the suite instead only when the failure was not
     this commit's fault (an infrastructure failure, a flake, a timeout with no cause in the
     diff); the gate prints that call too.

   The same check runs in `release-plz.yml` **before** the tag is created and before that job
   detaches to the tag target, so the refusal usually happens before a tag exists at all.
   There it carries `--release-plz`, which exits 0 with one line of explanation when
   `v<version>` is already tagged — that job runs on every push to `main`, and between
   versions there is nothing to release. Run `python3 scripts/main_health.py` with no
   arguments to see the current state of `main` and, when a suite is red, the merges since it
   last passed.

   **The suites start by themselves on the version commit.** On other commits a suite waits for
   its interval and runs only when its inputs changed (`ci/post-merge.toml`). But while the
   workspace version has no tag and the version commit is `main`'s newest, `post-merge.yml`
   starts every suite of the release gate that has not run on it: at the merge, and again each
   hour. **Hold other merges until the suites have started.** A run started later is on a later
   commit and does not count for the release; the log of `post-merge.yml` then says so. A suite whose
   run on the version commit was cancelled is started again once. After that, use the command the
   gate prints, or `gh workflow run post-merge.yml --ref main -f all=true` while the version
   commit is still the newest. That leaves out the long daily checks, which no release needs.

   The train waits for a passing run of every suite at that commit. It then
   starts the tag job again. `release.yml` rechecks the same rule at the tag.
1. **package** — builds `sparq-cli` for every hardware tier (same matrix as `dist.yml`:
   arm64/x64 darwin, x86-64 baseline/v2/v3/v4 + arm64 Linux, x64/arm64 Windows) and packages
   each as `sparq-cli-vX.Y.Z-<tier>.tar.gz` (`.zip` on Windows) containing the binary,
   `README.md`, `LICENSE` (if present), and `CHANGELOG.md`.
2. **release** — generates `SHA256SUMS` over all archives and creates the GitHub Release
   with every archive + the checksum manifest attached (plus auto-generated notes linking
   to `CHANGELOG.md`). Verify with `shasum -a 256 -c SHA256SUMS`.
3. **docker** builds and pushes the changed server image to
   `ghcr.io/sparq-org/sparq-server:{X.Y.Z, X.Y, latest}`. The separate
   `provenance-container` job attests the pushed digest.
4. **publish** dispatches the top-level trusted publisher at a final tag only
   after `release` and `verify-provenance` succeed and both image jobs either
   succeed or skip because the image was retained. A failed image job blocks it.

Note: [GPT-5] `dist.yml` is manual-dispatch only; it does not run on `v*` tags. Both
`dist.yml` and `release.yml` call the reusable `build-matrix.yml`, which is the single
source of truth for the hardware-tier matrix and build steps. `dist.yml` selects
`mode: binary` for bare per-tier workflow artifacts, while `release.yml` selects
`mode: archive` for the versioned release archives described above.

## 3a. The LWS / Solid server binary — container only, no `dist`/`release` archive

<!-- [OPUS-5] sq-gg0qq.11 (issue #2741): the bead asks for a decision, recorded here so the
runbook is the single place a releaser looks. Related: research/lws-3-crate-split.md §3
(blast radius) and its §7 Q2 (the published image name is still a maintainer question). -->

**Decision: the Solid/LDP server binary is NOT added to `dist.yml` or to the `release.yml`
archives. It ships only as a container image, and it is labelled EXPERIMENTAL.**

`crates/sparq-lws-core` builds an implicit binary from `src/main.rs` (there is no `[[bin]]`
stanza and the crate is `publish = false`). A **second** workflow fires on a `v*` tag alongside
`release.yml` (`dist.yml` is dispatch-only, per the note above) —
`.github/workflows/lws-container.yml` — which smoke-tests
(`crates/sparq-lws-core/tests/container-smoke.sh`) and Trivy-scans a native amd64 image, then
pushes a multi-arch `linux/amd64,linux/arm64` index to
`ghcr.io/sparq-org/sparq-lws-core:{X.Y.Z, X.Y, latest}` with SBOM and max-mode build
provenance. To publish `main` between two releases, run
`gh workflow run lws-container.yml --ref main -f publish=true`. That moves only `:latest`, the
form the demo and the `deploy/` templates reference. Every other run of the workflow (after a
merge that changes the image, or by hand without `publish`) builds, starts and scans the image and
publishes nothing. Nothing else about the LWS binary is published.

Why not a `dist`/`release` archive:

- **The crate's own description says `EXPERIMENTAL`**, and its whole distribution surface is a
  long-lived server process configured entirely through `SOLID_SERVER_*` / `PSS_*` environment
  variables. A bare `solid-server` archive next to `sparq-cli-vX.Y.Z-<tier>.tar.gz` reads as a
  supported product; a container carries the runtime contract with it and is the honest shape.
- **The crate boundary is still moving.** `sparq-lws` and `sparq-solid-server` do not exist yet
  and the partition that would create them is an open maintainer decision
  (research/lws-3-crate-split.md §5/§7); the container/deploy cutover is deliberately sequenced
  last in that record's §6 phase 4, because it is the only phase that can break a running demo.
  Adding hardware-tiered release archives now would pin a binary NAME (`sparq-lws-core` today,
  `solid-server` after the cutover) that the split is expected to change, and
  `.github/workflows/deploy-lint.yml` already asserts the current image string literally.
- **Cost.** `build-matrix.yml` builds ten hardware tiers. Doubling it for a binary whose
  supported deployment is a container buys nothing a consumer has asked for.

**Revisit when** (any one is enough): the `sq-gg0qq` split lands and the bin has a stable
crate + name; or a consumer needs a non-container deployment. The change is then small — add a
package/bin selector to `build-matrix.yml` — and it should ship as a clearly EXPERIMENTAL-
labelled OPT-IN artifact, not silently alongside the `sparq-cli` archives.

## 3b. Recovering a failed immutable-tag release

[GPT-6] **Retry infrastructure failures at the same tag; fix deterministic source or
workflow failures in a new version.** The existing exact-tag `workflow_dispatch` is
the reusable retry mechanism. It cannot import a workflow fix from a later commit.

For v0.1.2, [run 35540471918](https://github.com/sparq-org/sparq/actions/runs/35540471918)
failed because macOS Bash 3.2 rejects `shopt -s nullglob globstar`. The staging loop
uses only single-directory globs, so `nullglob` alone preserves its file selection.
Both macOS builds reached staging, but neither uploaded installers or their subject
digests. The alias gate correctly refused the missing `sparq-gui-arm64-darwin.dmg`
and `sparq-gui-x64-darwin.dmg`. Successful provenance over the other assets does not
cover those missing installers. Both container publication workflows already succeeded;
the GitHub Release did not exist when checked on 2026-09-21.

Preserve the annotated tag object `05efded769a745d5b0e8d6d076425c171732ab1d`,
which peels to commit `4b37254efe502f8a0aeba36076130ed9b44853ef`.
Direct recovery of this tag is unavailable **under the current source/provenance
contract**, for these independently checkable reasons:

| Attempt | Why it cannot apply this fix safely |
|---|---|
| Rerun all or failed jobs | GitHub retains the original SHA/ref and workflow; the same staging command fails again. A full rerun also repeats completed container publication. |
| Dispatch `release.yml --ref v0.1.2 -f tag=v0.1.2` | Selects the workflow stored at v0.1.2, including the broken command. |
| Dispatch at main, checking out v0.1.2 | Violates the enforced equality of event tag, workflow SHA, tag commit, and checkout HEAD. |
| Build elsewhere and combine old/new artifacts | The pinned generic generator derives source identity from the caller's workflow context; it has no source-commit override. The existing bundle cannot attest new DMG digests. |
| Upload manually, suppress aliases, or relabel newer binaries | Bypasses completeness, source identity, or isolated provenance; not an acceptable recovery. |

GitHub documents [rerun identity](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/re-run-workflows-and-jobs)
and [workflow revision selection](https://docs.github.com/en/actions/concepts/workflows-and-actions/workflows).
The pinned generator's [input contract](https://github.com/slsa-framework/slsa-github-generator/blob/v2.1.0/.github/workflows/generator_generic_slsa3.yml)
and [attestation implementation](https://github.com/slsa-framework/slsa-github-generator/blob/v2.1.0/internal/builders/generic/attest.go)
explain why a new checkout alone cannot preserve the old source identity. `upload-tag-name`
selects a publication destination, not a provenance source. A distinct recovery builder
would need a separately reviewed trust model and verifier policy; it is not a retry switch.

After the staging fix merges, the operator should:

1. Leave v0.1.2 and its existing container images/provenance untouched. Do not rerun
   run 35540471918 or dispatch its release workflow as a way to load this fix.
2. Prepare a separate release version PR for the next unused version (this became 0.1.4,
   because v0.1.3 is also an immutable, failed tag and must not be reused),
   following §§1–2 for manifests, lockfiles, changelog and release notes. Explain that
   v0.1.2 had container publication but no complete GitHub Release. Check registry state
   and the release interval again; do not assume any version is available.
3. Complete the repository's merge gates and deliberate release review before merging
   that version PR. Its new immutable tag must contain this fix and run the normal
   pipeline, rebuilding all artifacts and generating both provenance bundles from that
   same commit. Let both container lanes publish the new version normally.
4. Require all site aliases, checksums, and `verify published provenance` to pass, then
   follow §§4, 7–8 for the selected registry publication and evidence recording using
   the new tag. Do not copy or rename v0.1.2 artifacts into the new release.

For future transient failures, inspect completed publication lanes before choosing a
targeted rerun; do not blindly republish successful lanes. Exact-tag dispatch starts the
whole pipeline, including containers. Retain source verification, cadence, alias checks,
and both isolated provenance dependencies in every recovery path.

## 3c. v0.1.3 provenance-download failure

[GPT-5] [Run 35762634287](https://github.com/sparq-org/sparq/actions/runs/35762634287)
completed its build, container, and isolated provenance jobs, but `create GitHub Release`
failed before publication. Both provenance downloads requested
`needs.<job>.outputs.provenance-download-name`; the pinned SLSA generic generator v2.1.0
exports `provenance-name` instead. With an empty `name` input, `actions/download-artifact`
downloaded all 38 run artifacts into `assets/` as directories. `sha256sum -- *` then
refused those directories. The GitHub Release did not exist when checked on 2026-09-26.

Preserve the v0.1.3 tag and any completed containers/provenance artifacts. A rerun or
exact-tag dispatch uses the same broken workflow and cannot import the later fix;
rerunning all jobs also repeats completed publication lanes. Do not manually upload
the old run's assets or mix them with a new checkout: the release's source identity,
complete asset set, and verifier policy must agree. The workflow fix reads the
generator's actual output and rejects missing or unexpected versioned names before
downloading. Merge that fix separately, then release from the next unused version
after normal review and preflight. The v0.1.3-only cadence exception does not apply.

## 4. crates.io publication

### crates.io publish set

**14 crates plus the parser fork publish.** The set is the focused core: `sparq-core`,
`sparq-codec`, `sparq-substrate`, `sparq-jsonld`, `sparq-engine-serialize`, `sparq-engine-service`,
`sparq-engine`, `sparq-reason`, `sparq-shacl`, `sparq-shaclc`, `sparq-hdt`, `sparq-serve`,
`sparq-server` and `sparq-cli`. Every other workspace crate is `publish = false`. Adding a crate later is
one new name plus one release, so the set grows deliberately rather than by dependency
drift.

- **Research feature edges are stripped at package time.** `sparq-server` and `sparq-cli`
  reach research crates (ZK, trust, policy, Solid authz, terse, EL, geo, http3, text,
  introspect) through optional features. `scripts/publish-strip.py` removes those optional
  dependencies, every feature that needs them, and dev-dependencies on unpublished crates
  from the packaged manifests; the published crates simply lack those features (they stay
  available from a git build). `python3 scripts/publish-strip.py --check` prints exactly
  what is stripped. It refuses a non-optional edge to an unpublished crate, a stripped
  `default` feature, or one published crate enabling a stripped feature of another.
- **The spargebra fork ships as `sparq-spargebra`.** Every sparq crate depends on
  `spargebra = { package = "sparq-spargebra", version = "0.4.8", path = "vendor/spargebra" }`,
  so the published crates keep the SPARQ-PATCHES.md fixes, including §8's recursion-depth
  cap on the unauthenticated `/sparql` endpoint and §10's `MULTIPLICITY()`. (A plain
  `spargebra = "0.4"` would silently resolve unpatched upstream on crates.io.) The library is
  still named `spargebra`, so no source changes. It is versioned independently of the
  workspace, sits outside release-plz's version group, and is published by hand only when
  its own version changes. Publish the fork before the crates that use it. Version
  `0.4.8` fixes variable aliases in GROUP BY. Publish the fork before releasing dependent crates.
  `0.4.7` is the minimum for `resolve_iri_reference`, which `sparq-core` re-exports
  under the `iri-resolution` feature. Third-party crates that name upstream `spargebra` (oxigraph in
  the bench/differential harnesses) are routed to it through the unpublished re-export shim
  `vendor/spargebra-shim` in `[patch.crates-io]`.

### Bootstrap (first publish, from the maintainer's machine)

From a clean checkout of the new tagged **v0.1.4** commit, after the recovery version PR has
merged and the tag's release workflow is green:

```sh
python3 -m pip install --require-hashes -r .github/requirements/publish-strip.txt
python3 scripts/publish-strip.py --with-vendored   # strip + make the fork a member
cargo publish --workspace --dry-run --allow-dirty  # all 15 must package + verify

cargo publish --allow-dirty -p sparq-spargebra
cargo publish --allow-dirty -p sparq-codec
cargo publish --allow-dirty -p sparq-jsonld
cargo publish --allow-dirty -p sparq-shaclc
cargo publish --allow-dirty -p sparq-core
cargo publish --allow-dirty -p sparq-engine-serialize
cargo publish --allow-dirty -p sparq-engine-service
cargo publish --allow-dirty -p sparq-hdt
cargo publish --allow-dirty -p sparq-substrate
cargo publish --allow-dirty -p sparq-engine
cargo publish --allow-dirty -p sparq-reason
cargo publish --allow-dirty -p sparq-serve
cargo publish --allow-dirty -p sparq-shacl
cargo publish --allow-dirty -p sparq-server
cargo publish --allow-dirty -p sparq-cli

git checkout -- .   # never commit the stripped manifests
```

- `--allow-dirty` is required because the stripped tree is dirty. The order is the guard's
  derived order; `scripts/tests/test_release_publish_guard.py` checks this list against it.
- crates.io rate-limits **new** crate names: a short burst, then roughly one new crate every
  10 minutes ([rate limits](https://crates.io/docs/rate-limits)). Fifteen new names take
  about an hour and three quarters. On a 429, wait and re-run the same line; cargo prints the
  retry time.
- Modern cargo waits for index propagation after each publish, so lines run back-to-back.
- After bootstrap, register the Trusted Publisher on each of the 14 version-group crates
  (§8c). `sparq-spargebra` does not need one while it is published by hand.
- Crates still marked `publish = false` are outside the registry closure. In particular,
  `sparq-py` ships through PyPI and `sparq-wasm` ships through npm.
- Publishing is **permanent** (versions can only be yanked, not deleted/reused).

> [OPUS-4.8] **Registry-publish signing (sq-jgt3 / GX-OSSF-2).** Scorecard's `Signed-Releases`
> is satisfied by the Sigstore SLSA build-provenance over the GitHub-Release archives
> (`release.yml`) — but that does **not** sign the bytes a consumer installs from a *package
> registry*. Honest per-registry status:
>
> - **crates.io — no first-party signing/provenance scheme exists upstream** (no equivalent of
>   npm `--provenance` or PyPI PEP-740 attestations). The tractable equivalent we DO ship is an
>   out-of-band attestation: [`publish.yml`](../.github/workflows/publish.yml)'s `crates` job runs
>   `cargo package` and attests the resulting `.crate` bytes (identical to what `cargo publish`
>   uploads) with `actions/attest-build-provenance`. This puts **no** provenance link on the
>   crates.io page — that needs upstream support — but a consumer who downloads the `.crate` can
>   `gh attestation verify <file> --repo sparq-org/sparq`. The crates.io-native sub-gap stays **OPEN**
>   (external — see `compliance/openssf/gap-register.md` GX-OSSF-2 / `compliance/gap-register.md`
>   GX-10). Do **not** describe a crates.io publish as "signed".
> - **npm `@sparq-org/sparq` — native Sigstore provenance** via [`publish.yml`](../.github/workflows/publish.yml)'s
>   `npm` job. [OPUS-4.8] sq-v286.11: the job now authenticates with **OIDC trusted publishing**
>   (no `NPM_TOKEN`) — npm exchanges the GitHub Actions OIDC token for a short-lived publish
>   credential and records the Sigstore-signed provenance automatically; consumers verify with
>   `npm audit signatures`. See §8 for the one-time Trusted-Publisher registration.
> - **PyPI `sparq-rdf` — native PEP-740 attestations** via Trusted Publishing (see the
>   "Python wheels" section below + §8) once the maintainer registers the Trusted Publisher.
>
> [OPUS-4.8] sq-v286.11: **crates.io Trusted Publishing** (GA 2025-07, RFC 3691) is now available
> as an *authentication* mechanism (a short-lived OIDC token via `rust-lang/crates-io-auth-action`,
> in place of a long-lived `CARGO_REGISTRY_TOKEN`). It is **not** a provenance/signing scheme — it
> does **not** put a provenance link on the crates.io page — so the "do not describe a crates.io
> publish as signed" caveat above is unchanged. The CI side of the auth flip is pre-wired (§8).

## 5. Docker (manual / local)

CI does this on tag; to build locally:

```sh
docker build -t sparq-server .                      # add --build-arg CARGO_FLAGS="-j 2" to cap parallelism
docker run --rm -p 3030:3030 -v "$PWD/data:/data:ro" sparq-server --format turtle /data/file.ttl
curl 'http://localhost:3030/sparql?query=SELECT%20*%20WHERE%20%7B%3Fs%20%3Fp%20%3Fo%7D%20LIMIT%201'
```

Image: multi-stage (`rust:1.87-slim-bookworm` builder → distroless `cc-debian13:nonroot`
runtime), `--locked` release build, binds `0.0.0.0:3030` (flags appended as CMD args
override the entrypoint defaults — the server's arg parser is last-wins).

## 6. Homebrew

`packaging/homebrew/sparq.rb` is a **formula template**; Homebrew installs from a tap, which
is a separate repo decision. To ship it:

1. Create the tap repo `sparq-org/homebrew-sparq` (one-time).
2. After the GitHub Release exists, copy the template to `Formula/sparq.rb` in the tap,
   set `version`, and replace each `REPLACE_WITH_SHA256_<tier>` with the matching line from
   the release's `SHA256SUMS` asset (tiers used: `arm64-darwin`, `x64-darwin`,
   `arm64-linux`, `x64-v2`).
3. `brew install sparq-org/sparq/sparq` then `brew test sparq` to verify.

Users get `sparq-cli` plus a `sparq` symlink on PATH.

## 7. Post-release

- Check the release page artifacts + `SHA256SUMS`, the image version named in the release notes,
  and the crates.io pages render the README.
- **Confirm the isolated-builder provenance verified** (issue #4571 / GX-11 / SL-B3-b). After the
  Release is cut, `release.yml`'s `verify-provenance` job calls
  `.github/workflows/release-verify.yml`, which re-downloads every published
  asset and checks, fail-closed, that: both `.intoto.jsonl` bundles are attached and listed in
  `SHA256SUMS`; `SHA256SUMS` matches the published bytes; and `slsa-verifier verify-artifact`
  accepts **every** asset against one of the two bundles (an asset covered by neither reds the
  run). It is part of the release run — look for the `verify published provenance` job on the same
  workflow run that cut the tag; its uploaded `provenance-verification.log` is the evidence record.

  > It is driven from `release.yml` deliberately, and `release-verify.yml`'s `release: published`
  > trigger is only an out-of-band net for a Release published **by hand**. GitHub does not start
  > a workflow run from an event generated by a workflow's own `GITHUB_TOKEN`, and that is the
  > token `release.yml` creates the Release with — so a normal `v*` release emits no
  > run-starting `release` event at all. `scripts/tests/test_verify_release_provenance.sh` pins
  > the caller structurally so this cannot silently regress to trigger-only.

  To run the identical checks by hand — e.g. to re-verify an older tag, or from a consumer's
  machine:

  ```bash
  go install github.com/slsa-framework/slsa-verifier/v2/cli/slsa-verifier@v2.7.1
  scripts/verify-release-provenance.sh --tag vX.Y.Z          # `gh release download` + verify
  scripts/verify-release-provenance.sh --tag vX.Y.Z --dir ./assets   # already-downloaded assets
  ```

  A **red** run means a *published* release does not carry the provenance the compliance estate
  claims for it: treat it as a supply-chain incident and fix forward — never relax the checks and
  never drop `release`'s `needs: [provenance, provenance-artifacts]`, which is what stops a
  Release being cut when a trusted builder fails in the first place.
- **Then, and only then, update the compliance estate.** A green verification run is the evidence
  `compliance/slsa/controls.md` SL-B3-b needs to move from **AR** to **IV** *for the artifacts that
  verified*. Record the run URL in `compliance/slsa/evidence.md` and narrow GX-11 in both gap
  registers. Keep the wording bounded: the verified property is *unforgeable provenance*, not a
  hardened build (the generic generator signs digests our build jobs reported), and the ghcr.io
  container image is still in-band **L2** — so GX-11 narrows, it does not close.
- Check the verified package changelog and the new `## [Unreleased]` section.
  Leave the tagged workspace version in place until the next version PR.

<!-- [OPUS-4.8] release publishing tracked: bead sq-7re (wheels matrix). PyPI name resolved by sq-8slf (was sq-ed5). -->
## Python wheels (PyPI) — wired through Trusted Publishing

`crates/sparq-py` packages the engine as the PyPI distribution **`sparq-rdf`** with the
import name **`sparq`** (`pip install sparq-rdf`, then `import sparq`) — pyo3 + maturin,
`abi3-py39` so one wheel per platform covers CPython ≥ 3.9.

The bare `sparq` distribution name is taken (see §0a), so `[project].name` is `sparq-rdf`.
`[tool.maturin].module-name = "sparq"` deliberately preserves the Python import name.

[`publish.yml`](../.github/workflows/publish.yml) builds manylinux x86_64/aarch64,
macOS arm64/x64, and Windows x64 wheels plus an sdist, then publishes through PyPI OIDC
Trusted Publishing with native PEP-740 attestations. The upload waits for the sdist, so
`python.yml` builds and installs it on pull requests too. The sdist carries `vendor/`
except `vendor/zk-sdk`, so a new `[patch.crates-io]` entry in the root `Cargo.toml` needs
nothing more if its crate lives elsewhere in `vendor/`. See §8b for the trusted publisher settings.

<!-- [OPUS-4.8] sq-v286.11 (maintainer #758): CI publishing via OIDC trusted publishing. -->
## 8. CI publishing — OIDC trusted publishers (the one-time `needs:user` registry-side steps)

[OPUS-4.8] sq-v286.11 (maintainer #758): "publishing via CI with semantic release, using trusted
OIDC publishing for npm, and whatever the best practices are for the python ecosystem." The repo
holds only the **workflows**; each registry's **trust config is a one-time maintainer action** in
that registry's web UI (it cannot live in a repo file — that is the whole point of OIDC: the
registry, not a stored secret, decides which workflow it trusts). All three legs use the GitHub
Actions OIDC token (`id-token: write`); **no long-lived `NPM_TOKEN` / `CARGO_REGISTRY_TOKEN` is
stored**. Honest bootstrap note: **npm and crates.io require the package/crate to already exist**
(register the trusted publisher *after* one manual bootstrap publish); **PyPI supports a *pending*
publisher** so the very first publish can be trusted-publishing too.

### 8a. npm packages under `@sparq-org` — WIRED

The primary `npm` job authenticates entirely via OIDC trusted publishing (no `NODE_AUTH_TOKEN`). It pins
`npm@^11.5.1` (the trusted-publishing CLI floor — Node 22's bundled npm can be older) and keeps
`--provenance --access public`.

All three public packages have been bootstrapped. Never republish an existing
version. Check these settings when maintaining the trust configuration.

1. Confirm the `sparq-org` npm organization and the publisher's package-creation rights.
2. Confirm any bootstrap granular token has been removed.
3. On each package's **Settings → Trusted Publisher → GitHub Actions**, configure:
   - Organization or user: **`sparq-org`**
   - Repository: **`sparq`**
   - Workflow filename: **`publish.yml`** (filename only, with extension — **not** a path)
   - Environment: **leave blank** (the `npm` job uses no GitHub Environment)
   - Allowed actions: **`npm publish`**

The publisher checks registry provenance for each package. Consumers can run
`npm audit signatures`. Trusted Publishing cannot add attestations to earlier
unattested bootstrap versions.

### 8b. PyPI `sparq-rdf` — WIRED (`publish.yml` `pypi-publish` job)

Already implemented to current best practice: `pypa/gh-action-pypi-publish` with `attestations: true`
+ OIDC `id-token: write` + GitHub `environment: pypi`, no API token. Emits native PEP-740 provenance.

**needs:user (pypi.org):** PyPI → (project `sparq-rdf` if it exists, else *Your projects → Publishing*
for a **pending** publisher) → **Add a new publisher** → *GitHub*:
   - PyPI Project Name: **`sparq-rdf`**
   - Owner: **`sparq-org`**, Repository: **`sparq`**
   - Workflow name: **`publish.yml`**
   - Environment: **`pypi`** (matches the `pypi-publish` job's `environment:`)

Because PyPI allows a *pending* publisher, no manual bootstrap upload is required.

### 8c. crates.io (14 crates) — CI side PRE-WIRED, flip follows the bootstrap

crates.io Trusted Publishing (GA 2025-07, RFC 3691) supplies a short-lived OIDC token via
`rust-lang/crates-io-auth-action` — no `CARGO_REGISTRY_TOKEN`. The CI side is pre-wired as a
commented block on `release-plz.yml`'s `release-plz-release` job; `release-plz.toml` keeps
`publish = false` until the trust config exists (so a `publish=true` with no credential can't break
tag-cutting). This is the "config-flip" the design record (§6 item 4) calls "the point of adoption".

**needs:user (crates.io), per the 14 publishable crates (`docs/release.md` §4), leaf-first:**
1. ONE bootstrap `cargo publish` per crate (crates.io requires each crate to already exist; §4 "Bootstrap").
2. For **each** crate: crates.io → crate → **Settings → Trusted Publishing → Add** → *GitHub*:
   - Repository owner: **`sparq-org`**, Repository name: **`sparq`**
   - Workflow filename: **`release-plz.yml`**
   - Environment: **leave blank** (the `release-plz-release` job uses no GitHub Environment)

**Then flip (three coordinated edits):**
- `release-plz.yml`: uncomment `id-token: write`, the `rust-lang/crates-io-auth-action` step
  (SHA-pinned `c6f97d4…` # v1.0.5), and the `CARGO_REGISTRY_TOKEN: ${{ steps.cratesio-auth.outputs.token }}` env.
- `release-plz.toml`: set `publish = true` and `git_only = false` together.
- `release-plz.yml`: before `release-plz release` (and after the interval guard), run
  `python3 -m pip install --require-hashes -r .github/requirements/publish-strip.txt && python3 scripts/publish-strip.py` so
  release-plz packages the stripped manifests (`allow_dirty = true` is already set).
- `publish.yml`'s `crates` job then reverts to attest-only over the `.crate` bytes (release-plz
  becomes the publisher; the out-of-band attestation stays as the verifiable-bytes evidence).

> Provenance honesty: crates.io trusted publishing is an **auth** mechanism only — it does **not**
> put a provenance link on the crates.io page (no upstream scheme exists, unlike npm/PyPI). The
> "do not describe a crates.io publish as signed" caveat in §4 is unchanged.

### 8d. Publish-rate protections (issues #1135, #2552) — what stops a runaway release

**The normal policy: at most one release per day.** `MIN_RELEASE_INTERVAL` in
`scripts/release-interval-guard.py` is the single constant that states it (24h), and it is
enforced at **both** points a release can start — the Release-PR path (`release-plz.yml`)
and the `v*` tag push (`release.yml`). There is no override flag or environment escape.

[GPT-6] **One maintainer-authorized exception, PR #6573:** the complete-release
candidate v0.1.3 may recover the incomplete v0.1.2 attempt inside that interval.
The exception is fixed in code and requires every condition below, re-read on both
the release-plz pre-tag path and `release.yml`'s tag-push path:

- Workspace version is exactly `0.1.3`; an explicit released tag must be `v0.1.3`.
  Before tag creation, that target must be absent locally and remotely. On tag push,
  it must exist locally and remotely with matching object/commit, dated no earlier
  than the predecessor and no later than the current clock.
- Full local history identifies v0.1.2 as the newest predecessor, created at
  `2026-09-20T22:03:11Z`, with annotated tag object
  `05efded769a745d5b0e8d6d076425c171732ab1d` and commit
  `4b37254efe502f8a0aeba36076130ed9b44853ef`.
- The canonical GitHub repository's entire `v*` tag inventory must match the pinned
  four historical tags and their seven object/peeled records, plus only v0.1.3 on
  its tag-push path. Missing, changed, extra or even backdated new tags refuse.
  Local tag names must match that inventory; future timestamps refuse.
- Every publishable crate must return a definitive crates.io **404**. Any registry
  publication, even an old one, or a 200 response with an empty/malformed versions
  list invalidates recovery. Unreadable Git state or indeterminate HTTP reads refuse.

`MIN_RELEASE_INTERVAL` remains 24 hours for v0.1.4 and every other version. The
already-tagged release-plz no-op remains a no-op, not an exception-based publication.
The rationale is to build the corrected source under a new identity without mutating
or rerunning v0.1.2 or its completed containers. No source/provenance/alias check is
relaxed. A partial crates.io bootstrap invalidates this recovery path: inspect any
failed publication before retrying. Do not broaden the predicate to make it pass.

**A crates.io version can never be unpublished.** Four protections stand between an
automated pipeline and the registry. All four are already in place; none of them is what
you flip.

1. **The Release PR can never be armed.** `scripts/release_pr_guard.py` is the single
   predicate the arming path consults — the `check-pr-arm-base.py` PreToolUse hook (which
   is where agent-typed `gh pr merge --auto` goes; the automated arm/merge sweeps were
   removed). It keys on **head branch, author and title —
   never a label**, because anything holding `pull-requests: write` can add or remove a
   label. Adding `review:pass` to the Release PR does not make it armable. It fails closed:
   an unknown head branch refuses rather than admits. Only the dedicated
   release train handles the scheduled PR under the controls above.

   **Read "armed" literally.** The PreToolUse hook recognises `gh pr merge` **with**
   `--auto`. A direct `gh pr merge <n> --squash` (no `--auto`), `--admin`, a
   `gh api graphql … enablePullRequestAutoMerge` mutation, a REST
   `PUT …/pulls/<n>/merge`, a backslash line-continuation, or shell-variable indirection
   all reach `gh` unblocked — verified by executing the hook against a fake `gh`. That is a
   deliberate scope (the hook governs *arming*), not an oversight, and it is why
   protection 2 exists: the interval guard runs inside `release-plz.yml` itself and does
   not care how the merge happened. If the guard script itself cannot run,
   `.claude/settings.json`'s wrapper **denies** any `gh pr merge` rather than allowing it.
2. **A minimum release interval.** `scripts/release-interval-guard.py --enforce` runs in
   `release-plz.yml`'s `release-plz-release` job **before** the tag/publish step.
   `MIN_RELEASE_INTERVAL` is 24 hours, measured from `max(newest v* tag date, newest
   crates.io publication)`. It refuses on any indeterminacy — shallow checkout, unreadable
   tag list, unparseable date, unreachable crates.io, a future-dated last release. A
   definitive crates.io 404 is the only accepted "never published" answer. There is no
   override flag; only the fixed v0.1.3 recovery evidence above can admit a shorter
   interval. Ordinary publication still requires the full 24 hours.
3. **The same interval, on the tag-push path** (issue #2552). Protection 2 only covers
   releases that go through the Release PR. A `vX.Y.Z` tag push fires
   `release.yml` **directly**. Before this guard, a hand-pushed
   tag (or a script pushing one) could cut a release minutes after the last. The guard now
   also runs in `release.yml`'s `setup` job, the job every other job there depends on, so a
   refusal stops the archives, the SBOM/VEX, the GitHub Release and the ghcr image.

   It runs there with `--released-tag vX.Y.Z`, and that flag is load-bearing: on a tag push
   `v<workspace version>` is already in the tag list, so without it the guard takes its
   "already tagged, nothing to release" branch and allows unconditionally. `--released-tag`
   excludes the tag being cut and suppresses that branch, so the interval is measured
   against the *previous* release. It refuses if handed anything that is not a `vX.Y.Z`
   tag.

   It is **unconditional** — `workflow_dispatch` builds are guarded too because they
   publish Release assets and container images. GitHub suppresses the downstream release
   event when these assets are published with `GITHUB_TOKEN`. The last job starts
   the explicit package dispatch on final tag pushes. Both workflows require an exact existing tag,
   matching checkout commit and manifest versions. A `-dev` tag also needs matching
   prerelease manifest versions; untagged experiments belong in local builds.
   `scripts/tests/test_release_publish_guard.py` pins the step's `run:`, that it carries
   no `if:` and no `continue-on-error`, the `fetch-depth: 0` checkout it depends on, and
   that no job in `release.yml` escapes `setup`.
4. **Version-group and registry-closure coverage.** The same guard validates all 14 crates,
   refuses a public crate with a non-optional edge to an unpublished workspace member (optional
   and dev edges are stripped by `scripts/publish-strip.py`) or one lacking a registry
   version requirement, and reports any publishable crate absent from the locked
   `version_group`. Version-group drift is a warning while `publish = false` and a hard
   refusal after the flip; an invalid dependency closure always refuses.

See what would be published, without touching anything:

```sh
python3 scripts/release-interval-guard.py --dry-run
```

It prints the publishable crate list, each version, the dependency-first publish order and
the cadence verdict it *would* return. It only ever runs `git`, never `cargo`.

> **Closure reconciliation:** the publish set was cut from 37 crates to 12 (plus the
> `sparq-spargebra` fork) before the first crates.io publish (§4 "crates.io publish set").
> Re-run the guard on the release commit: it must report the crates of §4, and its printed
> dependency-first order is the exact bootstrap order in §4; any mismatch blocks the
> crates.io flip.

### 8e. Release App and workflow permissions

Install `sparq-orchestrator` on this repository with Contents and Pull requests
write access. Pull requests write also covers
[creating the landing label](https://docs.github.com/en/rest/issues/labels#create-a-label)
on first use. Configure
`ORCHESTRATOR_APP_ID` and `ORCHESTRATOR_APP_PRIVATE_KEY`. The train accepts
`RELEASE_PLZ_TOKEN` only as a fallback App installation token. A personal token
cannot open the version PR. The tag job keeps its existing token chain. Its final
`GITHUB_TOKEN` fallback cannot trigger the downstream tag-push workflow, so keep
the App available.

The decision reads Contents for refs, Actions for runs, jobs and artifacts,
Checks for annotations, and Pull requests for proposals and reviews.
Only the build job runs the guest compiler.
It receives no secrets and uploads one patch from the decision commit. The
proposal job checks the allowed paths, modes and bytes in a private Git index
before updating the branch with an exact lease. PR and merge operations use
the App. The workflow token files the deduplicated issue and starts the guarded
tag retry. Only the final job of `release.yml` has Actions write access to start
`publish.yml`. The top-level publisher remains the trusted OIDC identity.
