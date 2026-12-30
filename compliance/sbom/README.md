<!-- [OPUS-4.8] SBOM + supply-chain certification slice — epic sq-toze, bead sq-toze.12 (GX-1/2/7/8). -->
# SBOM + supply-chain transparency — certification slice

> 🤖 SPARQ agent. This is the **SBOM-framework** slice of sparq's certification estate
> (epic `sq-toze`, framework `sbom`). It is paired with an adversarial **SBOM auditor**;
> this PR is **draft** and awaits the auditor's zero-findings sign-off.

## What this framework covers

sparq is a Rust **library + binaries (`sparq-cli`, `sparq-server`, `sparq-lws-core`) + container** shipped on
crates.io / npm (WASM) / ghcr.io and consumed as a **dependency in high-security settings**. For a
dependency, the dominant risk surface is **supply-chain integrity and transparency**, so the SBOM
framework is the highest-fit control family. This slice enumerates the SBOM-transparency controls and
maps each to concrete, verifiable repo evidence:

- **NTIA minimum elements** (the 7 baseline data fields a SBOM must carry).
- **CycloneDX completeness** — format, dependency-relationship graph, license data.
- **VEX** (Vulnerability Exploitability eXchange) — why a flagged advisory is not exploitable.
- **Signed / attested SBOM** — SLSA build-provenance over the SBOM artifacts.
- **Per-release publication** — the SBOM + VEX attached to every GitHub Release.
- **Dependency transparency & gating** — cargo-deny, cargo-vet, cargo-auditable.

The control spine is `controls/sbom.md`; the corroborating artifact/command evidence is `evidence.md`;
open gaps + remediation beads are `gap-register.md`.

## Scope — what is in / out for a library + server

| In scope (sparq's responsibility) | Out of scope (operator's responsibility) |
|---|---|
| The component inventory of what sparq **builds and ships** (the dependency tree of `sparq-cli` / `sparq-server` / the container image). | The SBOM of the **deployment environment** (base OS the operator runs the container on beyond the distroless base, sidecars, gateways). |
| Per-release publication + signing of sparq's own SBOM + VEX. | Aggregating sparq's SBOM into the operator's **product-level** SBOM / asset inventory. |
| Dependency-policy gating (advisories, bans, sources, licenses, audits) at PR + release time. | The operator's **own** vulnerability-response SLA against the published SBOM/VEX. |
| The VEX exploitability assessment for advisories in sparq's tree. | Continuous re-scanning of a **deployed** image (operator runs Trivy/Grype against ghcr digests — sparq publishes the digests + provenance to make that possible). |

The WASM/JS client surface (`crates/sparq-wasm`, `js/`) is a build artifact of the same workspace;
its npm-published dependency surface is also covered by the npm/JS Dependabot ecosystem
(`.github/dependabot.yml`). A **dedicated JS-lockfile SBOM** now exists for the published npm client
`@sparq-org/sparq` (`scripts/gen-js-sbom.sh`, CycloneDX 1.5; GS-3 RESOLVED, sq-toze.27); the `site/` demo
(`"private": true`, never published) is intentionally out of the release SBOM.

## Honesty posture (one-paragraph summary)

**Status of the 35 control rows: 33 implemented & verified, 1 partial, 1 gap** (see
`controls/sbom.md §Summary counts`). The SBOM posture is **strong**: `scripts/gen-sbom-vex.sh` writes a
per-release CycloneDX SBOM per binary plus a VEX, and `release.yml` attaches them to every Release with
**SLSA build provenance**; a SBOM artifact is also emitted after merges to `main` + nightly; cargo-deny
checks advisories/bans/sources/licenses and cargo-vet checks per-dependency audit attestations on the
same post-merge/nightly schedule (not on PRs; the only required PR check is `ci-fast`); cargo-auditable
embeds the dependency manifest into the shipped binaries. **The release-gated half is checked on a real
release:** `evidence.md §5` records what the files of v0.1.10 showed. **One release gap was found
there:** the archives contain the Solid server `sparq-lws-core`, which had no SBOM (PUB-1, GS-8). The honest **gap** is: (GS-2) **reproducible-build** is now *characterised, not yet enforced*
(GX-8 — the SBOM-to-binary integrity link is asserted, not yet *bit-identically* reproducible,
but the honest non-determinism statement is documented in
[`../slsa/reproducible-build.md`](../slsa/reproducible-build.md): a 22-byte single-cause diff;
the CI rebuild-and-diff ratchet is the residual). **RESOLVED:** (GS-1 / sq-toze.26) the
per-component **Supplier Name** NTIA slot — `scripts/sbom-normalize.jq` now derives `supplier` per
component honestly (crates.io-published → `crates.io`; first-party workspace crate → the project;
vendored upstream → `crates.io`; otherwise omitted, none today), so `supplier.name` is on **every**
component (166/166, 174/174), schema-valid, CI-gated `supply-chain.yml#sbom-supplier` ([OPUS-4.8]);
(GS-3 / sq-toze.27) the
**npm/JS-lockfile** SBOM for the published WASM client `@sparq-org/sparq` — `scripts/gen-js-sbom.sh`
(CycloneDX 1.5, runtime + full-tree views), schema-validated, wired GATING `supply-chain.yml#js-sbom`
+ per-release `release.yml#sbom` ([OPUS-4.8]); (GS-4 / sq-toze.28) spec
version — the SBOM is now emitted as CycloneDX **1.5** (matching the VEX), with `metadata.lifecycles`
populated, validated against the 1.5 schema ([OPUS-4.8]); (GS-6 / sq-toze.30) the SBOM root
`bom-ref` abs-path leak — sanitised via `scripts/sbom-normalize.jq`; (GS-7 / sq-uujh + GS-6 backstop /
sq-tmyw) **purl-canonicality** — every purl is asserted `^pkg:cargo/[^?#]+@[^?#]+$` by the GATING job
`supply-chain.yml#sbom-purl-canonical` (`scripts/check-sbom-purl-canonical.py` + self-test), so a
future tool bump cannot silently re-decorate purls; and (GS-5 / sq-toze.29) VEX↔deny
drift-check automation — now the GATING CI job `supply-chain.yml#vex-deny-sync`
(`scripts/check-vex-deny-drift.py` + self-test). None of these is papered over —
each carries a severity and a tracking bead. No control here is overclaimed.
