# Continuous integration

## Choosing checks

The required `ci-fast` job runs on `pull_request` and `merge_group`. Keep it a single
job with no `if` or `needs`. No post-merge job may shadow its name.

Run [the planner](../../scripts/ci_fast_scope.py) with `python3 scripts/ci_fast_scope.py --base origin/main`.
Consult [branch protection](../branch-protection.md) for the exact tier definitions, lockfile
rules, evidence reuse and trade-offs. The input audit (`scripts/ci_audit_inputs.py`) checks
file attribution. Preserve the static checks, unsafe register, Clippy with warnings denied,
W3C ratchet, nextest and doctests.

Before merging, put new crates touching access control, authentication, cryptography,
keys, sessions, stored bytes or the network on the full-tier list as whole crates.

## Additional suites

The heavy suites — `ci.yml` (full workspace, wasm, MSRV, every conformance ratchet, coverage),
`feature-matrix.yml`, `fuzz.yml`, `formal-verification.yml`, `kani.yml` — run **on `main`
once a day at most, when something they read was merged, and on `workflow_dispatch`**;
`supply-chain.yml` also runs after merges. Run a heavy suite on your branch before merging
when your change is in its territory: `gh workflow run ci.yml --ref <branch>` (the cargo-mutants
sweep is `mutants.yml`, weekly at most). A failed run on `main` opens or updates that
lane's one `[nightly]` issue ([`nightly-alerts.yml`](../../.github/workflows/nightly-alerts.yml));
add every new suite in `ci/post-merge.toml` and every new `schedule:` workflow to its
list. Only a check that looks for something outside this repository gets a `schedule:`.
The side lanes (gui, python, site e2e, lws, bench, and most of js and zk) run after merges
or on `workflow_dispatch`. **On `main` a suite runs once for several merges**, and only
when its inputs changed since it last ran: [`post-merge.yml`](../../.github/workflows/post-merge.yml)
starts it from the table [`ci/post-merge.toml`](../../ci/post-merge.toml). A new post-merge
suite goes into that table and gets no `push:` trigger. The few that still run on a PR
are listed in `scripts/tests/test_pr_trigger_policy.py`. **Add the `bench` label to a
PR to run Benchmarks against `main`.** Details: [`docs/branch-protection.md`](../branch-protection.md).

## Monitoring main

Watch the next applicable post-merge and nightly runs. A clean runner may expose
different toolchains, targets and feature combinations. Use `gh run list --branch main`,
`gh run watch <id> --exit-status` and `gh run view <id> --log-failed`.
Fix failures promptly, then watch the next run. Follow [branch protection](../branch-protection.md)
for holds. When ci-main fails, land only the repair. For other failing suites, hold
changes to what those suites cover.

## Quality and browser testing

**Security & quality gating:** new security/quality regressions must not merge. CodeQL
(SAST) + `cargo clippy -D warnings` + `cargo-deny` + the coverage/conformance ratchets
watch for them. Keep the GitHub **code-scanning** alert count at zero — SHA-pin every
action (`uses: owner/action@<full-sha> # vX.Y.Z`), and resolve/triage Scorecard + CodeQL
alerts as they appear.

**Web + GUI E2E gating & flake-quarantine** — the deterministic site (`site/e2e/`) and
GUI (`gui/e2e-playwright/`) Playwright lanes are **advisory-first**: they become hard
checks only after earning it on a probation bar (**50 consecutive green runs on `main`
spanning ≥ 10 distinct PRs, OR two weeks — whichever is LONGER**), and a flaky test is
quarantined (`test.fixme`) same-day with a P2 fix bead — never re-run to green. Promotion
is deleting the lane's entry from `.github/advisory-registry.json` and dropping the `advisory`
token from its name. The checked-in policy + evidence ledger is [`.github/E2E-GATING-POLICY.md`](../../.github/E2E-GATING-POLICY.md);
`tauri-driver` + nightlies never promote (design `research/web-gui-test-program.md` §6.3).

## Workflow permissions and supply chain

**Scorecard supply-chain + token conventions (born-compliant, so future config needs no clean-up):**
- **Pin published-artifact dependencies by digest.** Dockerfile base images are SHA-pinned
  (`FROM image:tag@sha256:… # image:tag`, keeping the readable tag as a trailing comment
  for legible bumps), same as CI action `uses:` pins. This covers everything in the **released**
  supply chain (the `ghcr.io` server image, the action graph).
- **SHA-pinned `taiki-e/install-action` MUST carry `with: tool:`** — `taiki-e/install-action`
  selects which tool to install from its `@<tool>` git ref (`@cargo-llvm-cov`); the SHA-pin
  above **drops that selector**, so without an explicit `with: tool: <name>` the action
  installs **nothing** and the downstream `cargo <tool>` ENOENTs — silently making the
  gate **vacuous** (this is exactly the coverage-gate regression root-caused 2026-06-18).
  `scripts/check-install-action-tool.py` is a stdlib-only lint that scans `.github/workflows/*.yml`
  and **fails** on any SHA-pinned `install-action` step missing `with: tool:`; it runs
  (with a `--self-test`) in `docs-quality.yml`. When adding a SHA-pinned `install-action`,
  always include the `with: tool:` input.
- **Ephemeral bench/bootstrap scripts are exempt from hash-pinning.** The throwaway self-terminating
  EC2 bench/hardware-run scripts (`scripts/aws-bootstrap.sh`, `hwrun/*.sh`, `bench/**/remote.sh`)
  `curl … | sh` rustup and best-effort `pip3 install` transient tools (e.g. `rapidgzip`);
  they're outside any released artifact, so their Scorecard `PinnedDependencies` alerts
  are **dismissed** (`won't fix`, with a per-file reason) rather than given a brittle
  fake pin. CI helpers that *are* part of the workflow graph (e.g. `python.yml`'s build-tool
  install) are pinned with `==` where it's a small fixed set.
- **Least-privilege workflow tokens.** Every CI workflow declares a top-level `permissions: contents: read`;
  any job that needs to write (push a branch, create a release/deployment, comment on
  a PR, assume an OIDC role) opts into the **narrowest** scope **per-job**, so every other
  job inherits read-only. A job-level `contents: write` that is genuinely required (e.g.
  the release job publishing a GitHub release) is the accepted least-privilege necessity
  — keep it scoped to that one job (dismiss its Scorecard `TokenPermissions` alert with
  that reason rather than removing the needed grant).

**Supply-chain attestation stack (cert epic sq-toze — GX-1/2/7).**
- **`cargo deny check advisories` is a hard check** in `supply-chain.yml` (after merges,
  nightly, dispatch; no `continue-on-error`). The old CVSS-4.0 parse blocker (sq-q8de)
  is resolved; the policy is **fail-closed** (`deny.toml`: `yanked = "deny"`, advisories
  v2 ⇒ every unignored advisory fails). Every `deny.toml [advisories].ignore` entry carries
  a justification + a tracking bead, and the list only ever shrinks by REMOVING the dependency.
  Most recently sq-5ah3p retired `rustls-pemfile` (RUSTSEC-2025-0134) for good: the archived
  crate was the last PEM decoder in `sparq-lws-core/src/tls.rs` + `sparq-server/src/main.rs`,
  and both now call `rustls-pki-types`' `PemObject` through rustls' own `pki_types` re-export,
  so it is absent from Cargo.lock. A real vuln, a yanked crate, or any regression that
  reintroduces an unmaintained dep reds it. Keep `deny.toml [advisories].ignore` and the
  VEX (below) **1:1 in sync**.
- **Per-release CycloneDX SBOM + VEX.** `scripts/gen-sbom-vex.sh` emits a CycloneDX SBOM
  per released binary (`sparq-cli`, `sparq-server`, `sparq-lws-core`, the desktop app)
  + a version-stamped **VEX** (`supply-chain/vex.cdx.json` is the checked-in source of
  truth; it has one statement for every advisory `deny.toml` ignores, with an exploitability
  verdict only where one is established; `scripts/check-vex-deny-drift.py` checks the
  set). The `release.yml` `sbom` job runs it, SLSA-attests the outputs, and attaches them
  to the GitHub Release (covered by `SHA256SUMS`). Editing the ignore set ⇒ update `supply-chain/vex.cdx.json`
  to match. Each shipped SBOM is normalized through `scripts/sbom-normalize.jq` (a deterministic,
  idempotent `jq` transform, also applied in `supply-chain.yml#sbom`) so no host-revealing
  absolute build path leaks into a `bom-ref`/`purl`: `path+file://…#<ver>` refs become
  canonical `pkg:cargo/<name>@<version>` and the dependency graph is rewritten in lock-step
  (gap GS-6 / sq-toze.30).
- **`cargo-auditable`** wraps **every shipped-binary build path** — the `release.yml`
  `package` job, the `dist.yml` matrix, the `Dockerfile` builder, and the local `scripts/build-dist.sh`
  (sq-ytnq) — so the shipped binary/image **embeds its dependency manifest** (`cargo audit bin <file>`
  post-build). **`cargo-vet`** (`supply-chain/{config,audits.toml,imports.lock}`) is a
  hard check (`supply-chain.yml`, `cargo vet --locked`): every crate must be audited,
  covered by an imported trusted audit set (Mozilla/Google/Bytecode-Alliance/ISRG/Embark/Zcash),
  or hold an explicit `[[exemptions.*]]` entry. A new dependency without an audit or
  exemption fails the check. `cargo vet suggest` shows what to audit to shrink exemptions; the
  vendored `spargebra` patch is `audit-as-crates-io`.
- **Screen a NEW crate BEFORE you add it — not only at the post-hoc gate.** The gates
  above (`cargo deny`, `cargo vet`, the SBOM/VEX) run *after* a dependency is in the tree;
  they catch advisories, bans, and unaudited deps, but they do not by themselves stop
  you reaching for a **typosquatted / slopsquatted name** (an LLM-hallucinated or look-alike
  crate), a **suspiciously brand-new or single-release** crate, or a **low-reputation
  / unmaintained** one in the first place. Before adding any new dependency, do a quick
  provenance check — confirm the crate name is the one you mean (not a homoglyph/typo
  of a popular crate), that it has a real release history + repository + non-trivial reverse-dep/download
  footprint, and that it is maintained — and prefer an already-vetted crate or the std/`sparq-core`
  path over pulling a new one. A *new* dependency is a supply-chain decision, so the bar
  is "is this crate trustworthy and necessary," not just "does the gate pass."
