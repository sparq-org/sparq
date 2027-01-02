<!-- [OPUS-4.8] Governance: security policy (bead sq-3pq5). -->
# Security Policy

`sparq` is an experimental research RDF triplestore and SPARQL 1.1 engine. We take
security reports seriously and welcome responsible disclosure. This document explains
how to report a vulnerability, what to expect, and — importantly — which parts of the
project carry **no security guarantee** and must not be relied on in production.

## Reporting a vulnerability

**Please report security issues privately. Do not open a public GitHub issue, PR, or
discussion for a suspected vulnerability.**

Two private channels, either is fine:

1. **GitHub Security Advisories (preferred).** Open a private report via the repository's
   **Security → Advisories → "Report a vulnerability"** page
   (<https://github.com/sparq-org/sparq/security/advisories/new>). This keeps the report,
   discussion, and fix coordination private until a coordinated disclosure.
2. **Email.** Write to **jesse@jeswr.org** with a clear subject line (e.g.
   `[sparq security] <short summary>`). If you want to encrypt, say so in a first
   contact email and we will arrange a key.

Please include enough to reproduce: affected crate/surface and version (or commit), a
description of the issue and its impact, and a minimal proof-of-concept or steps where
possible.

## What to expect (response expectation)

`sparq` is maintained on a best-effort basis by a small team. We aim to:

- **Acknowledge** your report within **5 business days**.
- Provide an **initial assessment** (severity, whether we can reproduce, likely
  remediation path) within **10 business days**.
- Keep you updated as we work on a fix and **coordinate a disclosure timeline** with you.

We will credit reporters in the advisory unless you ask us not to. These are targets,
not contractual SLAs — this is a volunteer research project.

## Supported versions

`sparq` is **pre-1.0 and experimental; the API is unstable** (see [`AGENTS.md`](./AGENTS.md)).
We do not maintain long-term support branches. Security fixes are made against the
**`main`** branch and shipped in the **next release** of the affected published artifact
(the `sparq-*` crates on crates.io, `@sparq-org/sparq` on npm, and `sparq` on PyPI).

| Version line | Supported for security fixes |
|---|---|
| `main` (latest) | Yes — fixes land here first |
| Latest published release | Yes — via the next patch/minor release |
| Older releases | No — please upgrade |

If you depend on a specific release and cannot upgrade, say so in your report and we will
discuss options, but the default remediation is "upgrade to the fixed release."

## Scope and a critical caveat: research scaffolds with NO security guarantee

`sparq` includes cryptography-adjacent research crates. **These are research scaffolds.
They do not yet provide the security property they model, and a relying party MUST NOT
depend on them for any production security, privacy, or integrity guarantee.** This is a
deliberate, documented limitation, not an undisclosed weakness — so reports that simply
restate the gaps below are already known (but reports of *new* classes of failure, or of
a gap in a part we claim *is* sound, are very welcome).

<!-- Do NOT relax the no-production-guarantee posture or the external-pending (sq-qhy4) caveat. -->
### `sparq-zk` and `sparq-zk-compose`: research code, NOT externally audited

`sparq-zk`, `sparq-zk-compose`, the crates on top of them (`sparq-zk-inference`,
`sparq-zk-unlinkable`, `sparq-zk-result-wasm`) and the Noir circuits under `zk/` are
research code. Do not depend on them for a production security, privacy or integrity
guarantee, and do not present one of their results as such.

- **External sign-off is still PENDING.** No independent accredited cryptographer has
  audited the circuits or the checks around them. That review (bead `sq-qhy4`, P0) is
  **REQUIRED before any production ZK security claim** and has not happened.
- **Internal reviews do not replace it.** The review of the circuits for hidden issuers
  and holders is [`research/zk-membership-pok-reaudit.md`](./research/zk-membership-pok-reaudit.md).
- **The older manifest verifier was removed.** It joined one proof per query part
  through a manifest (`verify_manifest`). It is not sound and must not be used for real
  proofs. Its code is kept in
  [sparq-zk-compose-archive](https://github.com/sparq-org/sparq-zk-compose-archive), and
  the reviews of it ([first](./research/zk-soundness-audit.md),
  [second](./research/zk-verifier-reaudit.md)) describe that code.

### `sparq-mpc` — cryptography deferred

The multi-party-computation crate (`sparq-mpc`) is an early research scaffold. The MPC
cryptography (secret sharing / garbled circuits / authenticated-input malicious security)
is **deferred and not implemented** to a production standard. It provides **no
confidentiality, correctness, attestation, or malicious-security guarantee** today and
must not be used to protect real data across distrusting parties.

### `sparq-gpu` — excluded, because nothing can reach it

`sparq-gpu` is a parked measurement prototype. It is outside this policy and has **no threat
model**, by decision and not by omission. It is not published, it is in no released artifact, and
no other crate in the workspace depends on it, so no query, document or request can reach its code.
A test in the crate fails when one of these facts changes. The reasons, and what would end the
exclusion, are in
[`research/gpu-threat-model-deferral.md`](./research/gpu-threat-model-deferral.md). This says
nothing about whether the crate is safe to use: do not run it on data that you do not trust.

### Other capability crates

The opt-in capability crates (`sparq-geo`, `sparq-text`, `sparq-vectors`, `sparq-rsp`,
`sparq-shacl`, `sparq-reason`, `sparq-solid`, `sparq-hdt`, …) are functional features, not
security boundaries. As with the whole engine at this stage, run untrusted input through
`sparq` only inside your own sandboxing/resource limits.

<!-- [OPUS-4.8] sq-d7kh / CR-G4 (epic sq-toze) — FIPS posture cross-ref into the
     governance-owned SECURITY.md, mirroring how the ZK posture cross-ref was handled.
     Honest negative only: NO FIPS 140-3/CMVP module, NO FIPS claim, NO CMVP claim.
     Authored by Opus 4.8 while Fable 5 unavailable — re-review when Fable returns. -->
### FIPS / CMVP posture — no validated module, no claim

`sparq` incorporates **no FIPS 140-2 / 140-3 (CMVP-validated) cryptographic module** and
makes **no FIPS claim and no CMVP claim**. Its bespoke, research-only ZK/MPC cryptography is
deliberately built on ZK-friendly, **non-FIPS-approved** primitives (BN254, Poseidon2,
Schnorr over Baby-JubJub) and must be treated as **out of FIPS scope**; computing a
FIPS 180-4 algorithm such as the SHA-256 release digests is *not* the same as running it
inside a validated module. An operator under a FIPS deployment constraint must supply their
own FIPS-validated module. This is an honest negative posture, not a deficiency to be
remediated into a positive claim within this project. The full statement — the per-primitive
breakdown and FIPS-constrained-operator guidance — lives in
[`compliance/cryptoreview/fips-posture.md`](./compliance/cryptoreview/fips-posture.md) (CR-G4).

## Hardened-input expectations for the core engine

The parser, query engine, and HTTP server (`sparq-core`, `sparq-engine`, `sparq-server`)
are the surfaces most likely to process untrusted input. We treat memory-safety issues,
panics reachable from untrusted input that escalate to denial of service, and
authentication/authorization gaps in the server as in-scope security bugs — please report
them through the private channels above.
