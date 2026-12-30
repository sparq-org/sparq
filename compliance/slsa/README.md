<!-- [OPUS-4.8] SLSA framework intro (epic sq-toze / bead sq-toze.14, branch cert-slsa). -->
# SLSA build provenance — sparq certification slice

**Framework:** [SLSA](https://slsa.dev) (Supply-chain Levels for Software Artifacts) v1.0 —
Build track + Source/Provenance/Verification dimensions.
**Bead:** `sq-toze.14` (epic `sq-toze`). **Branch:** `cert-slsa`.

## Honest headline

> **sparq's official release archives (`sparq-cli` tar.gz/zip) and the ghcr.io `sparq-server`
> container image reach SLSA Build Level 2.** They carry signed, hosted-platform-generated
> provenance (`actions/attest-build-provenance` / buildkit `provenance: mode=max`). sparq does
> **not** claim Build L3. The in-band provenance is generated with the build. Provenance from an
> isolated builder also exists, and it verifies for every file of each GitHub Release since v0.1.6, but
> that is only one part of L3 (GX-11). The npm packages and the PyPI `sparq-rdf` files carry native
> provenance (`publish.yml`). The `.crate` files get an out-of-band attestation (`publish.yml#crates`);
> **crates.io has no native provenance-link mechanism upstream**, and no sparq crate is published there
> yet — see `gap-register.md`.

This is a bounded, evidence-backed claim. We never publish "SLSA L3" or "all artifacts attested"
because the provenance does not back it.

## Why SLSA is a high-fit framework for sparq

sparq is consumed as a **dependency** (crates.io / npm-WASM / PyPI / ghcr). For a dependency the
dominant supply-chain question is *"was this artifact built from the source it claims, by a build
I can verify?"* — which is exactly what SLSA's provenance answers. sparq already emits signed
provenance on release; this slice declares the **honest level**, maps each control to concrete
repo evidence, and records the gaps to a higher/complete posture.

## Scope — what's in and out for a library/server

**In scope (sparq's build pipeline):** the `release.yml` archive build + the `release.yml#docker`
container build (where provenance lives); the source-track integrity controls SLSA's provenance
binds to (version control, two-person review, pinned+locked deps, cargo-vet/deny, least-privilege
tokens); consumer-side verification documentation.

**Out of scope / operator-owned:**
- **Deploy-time admission enforcement** — requiring `gh attestation verify` / a cosign policy
  before running an artifact is the *operator's* control. sparq ships verifiable provenance + the
  documented verify command (`controls.md` SL-V-b).
- **The SLSA-level *certificate*** — an accredited-assessor attestation is an external-body
  activity. This slice makes the controls + evidence **audit-ready**; the certificate is external.
- **crates.io published-package provenance (native link)** — crates.io has no upstream
  provenance-link mechanism yet, so a provenance badge on the crates.io page is not closable from
  our side (folded into GX-10 as an external sub-gap). sparq does emit an **out-of-band** SLSA
  attestation over the `.crate` bytes (`publish.yml#crates`); the *registry-native* link is external.

## Files

| File | Contents |
|---|---|
| `controls.md` | The control spine: SLSA Build L1→L3 + Source/Verification controls, each → status (IV/AR/GAP) → evidence (file/CI-job) → owner. The honest per-artifact level table. |
| `evidence.md` | The verifiable evidence pack — exact workflow snippets + the `gh attestation verify` / `cargo audit bin` / `cargo vet` commands an auditor runs, and what the published releases showed. |
| `gap-register.md` | Open gaps (GX-8/9/10/11), severity, remediation, target, the `bd` bead each tracks. |
| `trusted-builder-pin-policy.md` | The review/bump policy for `slsa-github-generator`'s tag pin — the one deliberate exception to the repo's SHA-pin convention (#4572): why the tag *is* the trust anchor, the Dependabot posture that keeps a bot from moving it, the quarterly review cadence + owner, the bump checklist, and the review log. |
| `reproducible-build.md` | The GX-8 reproducible-build evidence (cross-cutting with cra/sbom/ssdf/openssf): the measured double-build diff, the single named non-determinism source, the scoped remediation, the auditor quick-run. |

## Status summary (for `compliance/README.md`)

| Posture | Detail |
|---|---|
| **Implemented & verified** | Build L2 for release archives + container **+ the npm packages** (native Sigstore `npm publish --provenance`, `publish.yml#npm`, GX-10/sq-toze.24) **+ the PyPI `sparq-rdf` files** (PEP-740 attestations, sq-toze.37) (signed provenance, hosted runner, cargo-auditable, attested SBOM/VEX); isolated-builder provenance for every file of a GitHub Release, verified after publication (`evidence.md` §8); source-track integrity (pinned+locked deps, cargo-vet + cargo-deny GATING, least-privilege tokens, security.txt). |
| **Audit-ready** | Two-person review + protected-branch ruleset (configured out-of-repo, recorded in `docs/branch-protection.md`); consumer verification policy (operator-enforced); the SLSA-level certificate (external assessor). |
| **Gap** | published-package provenance PARTIAL (GX-10): npm and PyPI are CLOSED, **crates.io** has an out-of-band `.crate` attestation but the **registry-native link is external/OPEN**; reproducible-build CHARACTERISED not enforced (GX-8/sq-toze.9 — `reproducible-build.md`: 22-byte single-cause diff documented, CI rebuild-and-diff ratchet remaining); Build L3 not met (GX-11): the image's attestation is not verified, `dist.yml` has never run, and the isolated builders attest digests that our own jobs reported, so the published level stays **L2**. *(GX-9: `dist.yml` attests its binaries, sq-toze.23.)* |

## Do-not-re-propose (already in the posture — cite, don't re-add)

`actions/attest-build-provenance` + buildkit `provenance: mode=max` (release.yml), cargo-auditable
(release.yml), cargo-vet (supply-chain.yml, post-merge/nightly), cargo-deny sources/advisories (post-merge/nightly), SHA-pinned
actions + base images, Cargo.lock + `--locked`, `ci-fast` required gate (core crates), CODEOWNERS +
branch-protection doc, `.well-known/security.txt`, per-release SBOM+VEX. These are evidence, not
new work.
