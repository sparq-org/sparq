<!-- [OPUS-4.8] SLSA gap register (epic sq-toze / bead sq-toze.14, branch cert-slsa). -->
# SLSA gap register (sparq)

Open gaps between sparq's **honest current level (Build L2 for release archives + container)**
and a higher/complete SLSA posture. Every gap carries a severity, a remediation plan, a target,
and the `bd` bead that tracks the fix (epic `sq-toze`). No gap is papered over: the
self-published claim in `controls.md` is bounded to exactly what the evidence backs.

Severity: **P0** blocks the honest L2 claim · **P1** needed for "all release artifacts attested" ·
**P2** raises assurance · **P3** aspirational (L3).

| ID | Gap | Sev | SLSA control | Remediation | Target | Bead |
|---|---|---|---|---|---|---|
| ~~**GX-9**~~ | ~~`dist.yml` builds `sparq-cli` tiered binaries on `v*` tags + dispatch with **no provenance**.~~ **ADDRESSED (sq-toze.23).** Took remediation (a): `dist.yml#build` now carries `permissions: id-token: write` + `attestations: write`, installs `cargo-auditable`, builds with `cargo auditable build --release --locked`, and runs `actions/attest-build-provenance@a2bbfa2… # v4.1.0` over the per-tier binary (`subject-path: dist/sparq-cli-${{ matrix.tier }}${{ matrix.ext }}`) — same mechanism/SHA-pin as `release.yml#package`. Each dist binary now gets a signed in-toto SLSA provenance predicate (Sigstore Fulcio OIDC cert + Rekor). Verify: `gh attestation verify dist/sparq-cli-<tier> --repo sparq-org/sparq`. **Level: SLSA Build L2** (in-band provenance on a hosted runner — same as the release archives; L3 remains GX-11). | P1 | SL-B2-d | DONE — `.github/workflows/dist.yml#build` (attest step + OIDC perms + cargo-auditable). | landed | **sq-toze.23** |
| **GX-10** | Published packages (crates.io / npm / PyPI) carried **no provenance** — only the GitHub-release archives + ghcr image did, because no publish workflow existed. **PARTIALLY ADDRESSED.** [`.github/workflows/publish.yml`](../../.github/workflows/publish.yml) runs on `release: published` + maintainer `workflow_dispatch`. **npm — CLOSED/IV (sq-toze.24):** `npm publish --provenance --access public` in the GitHub-Actions OIDC context; npm records a Sigstore-signed in-toto SLSA provenance statement and a post-publish step (`npm view … dist.attestations`) fails the job if no attestation was recorded. Consumer verify: `npm audit signatures`. **PyPI — CLOSED/IV (sq-toze.37):** `#pypi-publish` uploads the `sparq-rdf` wheels + sdist via PyPI **Trusted Publishing** with native **PEP-740 attestations** (`attestations: true`, `id-token: write`, GitHub `environment: pypi`). The Trusted Publisher is registered; the lane has published since v0.1.6 and PyPI serves the provenance per file. **crates.io — external sub-gap OPEN:** `#crates` `cargo package`s each publishable crate and attests the `.crate` bytes with `attest-build-provenance`, uploaded as `crate-packages` + a Sigstore attestation (`gh attestation verify <file>.crate --repo sparq-org/sparq`). crates.io has **no native provenance-link mechanism upstream** — that part is NOT closable from our side. No sparq crate is on crates.io yet. | P1 | SL-B2-e | npm and PyPI DONE. crates.io: out-of-band attestation DONE (`publish.yml#crates`); native crates.io link awaits upstream (external). | npm + PyPI landed; crates.io partial (external) | **sq-toze.24** (npm/crates) + **sq-toze.37** (PyPI) |
| **GX-8** | **Reproducible-build CHARACTERISED (sq-toze.9), not yet enforced.** A documented double-build diff now exists — [`reproducible-build.md`](./reproducible-build.md): two independent `--release --locked` builds of `sparq-cli` are **identical size + byte-identical apart from 22 bytes**, all traced to **one** non-determinism source (the C-compiled `mimalloc` `__DATE__`/`__TIME__` `.rodata` banner, plus the build-id it perturbs). So the honest claim moved from "no evidence" to "near-reproducible, single named cause". Residual to a *byte-for-byte* claim: pin `SOURCE_DATE_EPOCH` (or drop the opt-in `mimalloc` default) + a CI rebuild-and-diff ratchet. (SLSA L2/L3 do not *require* reproducibility, but CRA integrity + consumer trust want it.) | P2 | (cross-cutting; SL-B3 adjacent) | DONE (doc): [`reproducible-build.md`](./reproducible-build.md) records the measured diff + the single root cause + the scoped remediation. REMAINING (keeps the bead open): the `SOURCE_DATE_EPOCH`/feature-drop fix + a `reproducible-build` CI lane that fails on any non-build-id delta. Shared with the CRA/SBOM/SSDF/OpenSSF frameworks. | doc DONE; CI ratchet remaining | **sq-toze.9** |
| **GX-11** | **Build L3 not met. NARROWED: every artifact has an isolated lane (sq-toze.25 → #4570 → #4635), and the files of a GitHub Release are verified.** Four lanes, each a **separate job** that runs no step of ours (a bare `uses:` of a `slsa-framework/slsa-github-generator` reusable workflow at `@v2.1.0`) and mints its own OIDC identity: `release.yml#provenance` (**archives**), `release.yml#provenance-artifacts` (**GUI bundles, SBOM/VEX, conformance report, native npm packages**), `dist.yml#provenance` (**tiered bare binaries**), all with the **generic** generator over a file-digest list, and `release.yml#provenance-container` (**ghcr.io `sparq-server` image**) with the **container** generator over the OCI index digest that the push reported. How the digests cross the boundary and what fails closed: `controls.md` SL-B3-b. **Discharged:** `release.yml#verify-provenance` accepted every published file of v0.1.6, v0.1.7, v0.1.8 and v0.1.10 against its bundle (`evidence.md` §8). **Four residuals keep it open:** (a) **the image's attestation is not verified** — the lane runs in every release, but the automated sweep reads the Release only, and no result of a check by hand is recorded. (b) **`dist.yml` has never run**, so there is no `sparq-dist.intoto.jsonl`. (c) **the container lane is not fail-closed** — an image has no digest until it is pushed, so publication necessarily precedes attestation. A failure of `provenance-container` reds the run over an image already in the registry. This is a permanent asymmetry, not a wiring bug. (d) **the generators attest, they do not build** — both flavours sign a statement about digests our own jobs reported, so they deliver unforgeable *provenance*, not a hardened build. A compromised build step now yields truthful provenance about a compromised artifact. | P3 | SL-B3-b | (a) Run `slsa-verifier verify-image ghcr.io/sparq-org/sparq-server@<digest> --source-uri github.com/sparq-org/sparq` for the digest that a release pushed (ghcr.io needs `GH_TOKEN` exported) and record the result; automating it next to `verify-provenance` is **not** wired. (b) Dispatch `dist.yml` once and verify its bundle, if these binaries are to be published. All four lane shapes are regression-pinned on every PR by `scripts/tests/test_release_slsa_l3_provenance.py`. | files of a Release verified; image and `dist.yml` open | **sq-toze.25** (archives) + **#4570** (other files) + **#4635** (container) |

## Gaps that are NOT sparq's to close (recorded for honesty, not as failures)

| Item | Why it's external | Where it lives |
|---|---|---|
| **Machine-enforced admission policy** ("only deploy artifacts attested by `sparq-org/sparq`'s release workflow") | This is a *consumer/operator* deployment control (Kyverno/cosign/`gh attestation verify` in their pipeline). sparq ships verifiable provenance + the documented verify command; enforcing it at deploy time is the operator's. | `controls.md` SL-V-b (operator-owned) |
| **crates.io published-package provenance** | crates.io has no provenance-attestation mechanism as of this writing. Cannot be wired from our side until upstream support exists. | folded into GX-10 / sq-toze.24 (external sub-gap) |
| **L3 *certificate* / third-party provenance audit** | A SLSA-level *attestation by an accredited assessor* is an external-body activity (out of agent scope). We make the controls + evidence audit-ready; the certificate is theirs. | this register (external by definition) |

## Dependency note (resolved inputs to the SLSA assessment, bead sq-toze.14)

The SLSA assessment bead `sq-toze.14` depended on three gap-fix beads. Their current state on
this branch (`cert-slsa`, based on `main` at the time of writing):

- **sq-toze.3 (GX-2, per-release SBOM+VEX)** — **DONE** (✓ in `bd`; evidence §3). Inputs the L2
  `release.yml#sbom` attestation.
- **sq-toze.8 (GX-7, cargo-auditable + cargo-vet)** — **DONE / landed on `main`** via PR #210
  (`ci(supply-chain): … cargo-auditable/vet (sq-toze.2/.3/.8)`, merged 2026-06-15): cargo-auditable
  in `release.yml#package`, cargo-vet GATING in `supply-chain.yml#vet`. The bead is being closed
  out as part of that merge. The SLSA claim cites the implemented controls.
- **sq-toze.9 (GX-8, reproducible-build evidence)** — **doc DONE, bead closed, enforcement not built** (GX-8 above):
  the reproducibility *evidence* now exists ([`reproducible-build.md`](./reproducible-build.md) — a
  measured 22-byte, single-root-cause diff), so the "honest non-repro reason" the gap demanded is
  delivered; what is missing is the optional CI rebuild-and-diff ratchet that would flip
  it from *characterised* to *enforced*. Does not block the L2 claim; strengthens the
  higher-assurance/CRA-integrity story.

## What changing these gaps would buy

- Close **GX-9 + GX-10** → "**every** released sparq artifact (archives, container, *and* the
  packages consumers install) carries SLSA provenance" — the honest claim moves from
  "release archives + container are L2" to "all release artifacts are L2".
- Close **GX-11** → **Build L3** (isolated, non-falsifiable provenance) — the headline level rises.
  The provenance exists for every `release.yml` artifact and is verified for the files. What remains is
  a `slsa-verifier verify-image` verdict for the pushed container digest, one `dist` run, and the limit
  that no lane removes: the generators sign digests that our own build jobs reported. The headline
  stays L2 — see the GX-11 row.
- Close **GX-8** → reproducibility evidence strengthens CRA integrity + lets consumers
  independently rebuild and compare. The measured diff is already documented
  ([`reproducible-build.md`](./reproducible-build.md)); the remaining CI ratchet would make
  bit-for-bit reproducibility an enforced, not just demonstrated, property.
