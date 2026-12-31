<!-- [OPUS-4.8] sq-toze — Privacy gap register. Honest engine-side gaps + remediation beads.
     Re-review when Fable returns. -->

# Privacy — gap register

**Engine-side** gaps for the privacy framework, open and closed — i.e. technical capabilities the
engine *could* provide to make an operator's GDPR/27701/SOC 2 job easier. Each has a severity, a
remediation, and the `bd` bead that tracks it (created under epic **sq-toze** via the
main checkout — never hand-edited into `.beads/`).

> **Scope discipline.** Most privacy "gaps" are **NOT engine gaps** — they are operator
> deployment responsibilities (lawful basis, RoPA, DPA, consent, breach notification, at-rest
> encryption, TLS). Those are *not* listed here as gaps; they are labelled **OPERATOR** in
> [`controls.md`](./controls.md) and detailed in [`../data-flow.md`](../data-flow.md). Listing
> them here would be papering an operator duty as a sparq defect. Only genuine engine-side
> capability gaps appear below.

## OPEN gaps (engine-side)

None. The gaps that this framework found are closed; the table below says how, and what stays with
the operator.

## Closed gaps (engine-side)

| ID | Gap | Sev | How it was closed | Bead |
|---|---|---|---|---|
| **PR-G1** | **Error bodies echoed caller input**, on the RDF-body path also fragments of the loaded data, to a caller who may be unauthenticated (boundary B3; audit F-1/F-2, P-12). | **Medium** (raised from Low) | PR #241: a parse, validation or execution error returns a generic class, and the detail goes to the server log. There it is a length and a fingerprint unless the operator sets `--log-full-requests`. `crates/sparq-server/src/http.rs` (`sanitized_error`, `content_error`). | **sq-cz89** |
| **PR-G5** | **No regression test covered the no-echo property** (audit F-3). | **Low** | PR #241: the `no_echo_*` tests in `crates/sparq-server/tests/hardening.rs` put a marker into a bad query, update, RDF body and gzip body and check that the response does not contain it. | **sq-zg0u** |
| **PR-G2** | **No structured access/audit log.** GDPR Art. 5(2) accountability + SOC 2 monitoring want a demonstrable access trail. | **Low** | Two opt-in trails, each behind a cargo feature and a flag, both off by default. `--audit-log` (feature `audit-log`) writes one `tracing` event per request: op class, **non-reversible** query and requester **fingerprints**, decision, status, duration. `--access-audit <file\|stderr>` (feature `access-audit`) writes one JSON line per access decision: actor, action, resource (the graph IRI), decision and its basis, status, duration, fingerprint. Neither records query text or a token. The log posture is documented in [`data-minimisation-posture.md`](./data-minimisation-posture.md). **Operator:** the second trail stores identities and graph IRIs, so it needs a retention period of its own. | **sq-toze.32** (doc) · **sq-0bxp** · **sq-gos8** |
| **PR-G3** | **A `DELETE` is not a physical erasure of the `--persist` store.** A removed triple stays in the files until they are rewritten (P-9, Art. 17). | **Medium** | `POST /admin/compact` and `sparq-cli compact <persist-dir>` rewrite the store with only the live triples and a fresh dictionary (`crates/sparq-server/tests/persist.rs`, `admin_compact_physically_erases_deleted_data`). **Operator:** run it after an erasure. It does not reach backups and snapshots, the generations that the running server keeps for pinned reads, or a change-stream log: [`retention-erasure-runbook.md`](./retention-erasure-runbook.md) §7. | **sq-toze.33** (doc) · **sq-x32t** |
| **PR-G4** | **No request-log redaction control.** When an operator enables `--verbose`, `TraceLayer` logs full request lines including SPARQL query text — which can embed personal data (e.g. `FILTER(?email = "alice@…")`). There is no option to redact/hash query bodies in the log. | **Low** | **ADDRESSED ([OPUS-4.8] sq-toze.34):** request-log redaction is now **ON by default**. With `--verbose`, the logged URI keeps the path but replaces the query string (the GET query-text vector) with a `<redacted len=N fp=…>` length + non-reversible FNV-1a fingerprint; verbatim logging is the deliberate opt-out `--log-full-requests` / `SPARQ_LOG_FULL_REQUESTS=1`. POST bodies were never logged by `TraceLayer`. **Honest boundary:** log-content redaction, not anonymity — method/endpoint/status/size/timing metadata remains. `crates/sparq-server/src/redact.rs`; regression test `crates/sparq-server/tests/log_redaction.rs` (query text absent when redaction on, present when opted out). | **sq-toze.34** (landed) |

At-rest encryption with key destruction ("crypto-erase") was investigated under bead **sq-du24**
but not built, and today stays with the operator's storage layer: see
[`research/crypto-erase-at-rest.md`](../../research/crypto-erase-at-rest.md).

## GATED-on-external (honesty contract — not engine gaps to "fix" here)

| ID | Item | Why it is not closeable in this framework | Bead |
|---|---|---|---|
| **PR-X1** | **ZK/MPC "privacy by cryptography" is remediated but NOT externally audited — no production guarantee yet.** <!-- [OPUS-4.8] reconciled with post-remediation re-audit (sq-gbp4); enforcement detail from sq-toze.35 --> The estate models private query proofs / MPC; the ZK verifier was originally found unsound, the `sq-1s2` binding layer has landed, and the internal re-audit (`sq-gbp4`) found it "sound as landed for the assumed threat model" — **but** external accredited-cryptographer sign-off is still PENDING (`sq-qhy4`, P0), `sparq-mpc` provides **no** guarantee, and `SECURITY.md` directs a relying party not to present a "verified" result as a production-grade guarantee until that sign-off completes (`SECURITY.md`; `research/zk-soundness-audit.md`; `research/zk-verifier-reaudit.md`). Any privacy claim resting on it today would be a high-severity overclaim. | The external sign-off + any remaining soundness/privacy work is **cryptographic work** tracked by the ZK remediation beads (epic sq-1s2) + `sq-qhy4` + the `cryptoreview` framework — **not** this privacy framework. This register only records that privacy claims remain **gated** on the external sign-off; we do **not** mark it "closed" or claim any privacy benefit from it. **A CI gate now enforces this honesty in code** (sq-toze.35, ENFORCED): `scripts/check-privacy-claims.sh` (HARD job `privacy-claims` in `.github/workflows/docs-quality.yml`, runs on PRs; reports but is not a required check) fails the build on any unqualified ZK/MPC privacy/soundness claim across the outward doc/README/SKILL/site/compliance surface unless the line carries an inline `privacy-claims-allow: <justification>` marker. | **sq-toze.35** (gate — **ENFORCED in CI**) + **sq-qhy4** (external audit, P0) + epic **sq-1s2** (the crypto fixes) |
| **PR-X2** | **27701 / SOC 2 Privacy certificate** needs the operator's PIMS + an accredited external auditor. | The engine provides the technical levers (controls.md P-17/P-18); the *attestation* is a deployment property an agent cannot issue. Labelled **AUDIT-READY**, not a gap. | n/a (external) |

## NOT gaps (operator responsibilities, recorded so the auditor does not re-flag)

These are **OPERATOR** rows in `controls.md`, NOT engine defects — listed here only to pre-empt
re-flagging:

- **At-rest encryption** of the `--persist` WAL (P-9) — operator's full-disk/volume encryption.
- **TLS / transport encryption** — operator terminates TLS (gateway / reverse proxy).
- **Lawful basis, purpose limitation, consent, privacy notice, RoPA, DPIA sign-off, DPA chain,
  cross-border transfer, breach notification, DPO** — all controller/operator duties (P-1, P-16,
  P-18).
- **Per-user authentication in the core server** — documented boundary **B3** ("front with a
  gateway / `sparq-solid`"), an explicit architectural decision, not a silent gap. The engine
  *does* provide optional Bearer auth (P-10) + `sparq-solid` graph-level authz.

## Honest overall posture

The privacy framework is **substantively AUDIT-READY** with a **respectable engine-side
capability set**: data-minimisation by default (P-2), full SPARQL erasure/rectification/export
(P-3/4/5/6), fail-closed graph-level access control (P-10/11), default-deny SSRF guard (P-13),
and in-browser client-side processing (P-15). **One control was overclaimed at first:** error/log
hygiene (P-12) was marked clean while several parse/validation error bodies repeated caller input,
on the RDF-body path also *loaded-data fragments* (audit F-1 HIGH / F-2). That was the most
material item of this register; the fix and its tests landed in PR #241 (PR-G1, PR-G5). The other
engine gaps (PR-G2 access log, PR-G3 erasure of the persisted store, PR-G4 log redaction) are
closed too, each with a step that the operator has to take. **The engine *can* support a
GDPR-compliant deployment.** The two non-engine items (PR-X1 ZK/MPC
remediated-but-externally-unaudited, PR-X2 external certificate) are **gated by design** and
explicitly **not** claimed as privacy guarantees. The framework never asserts "sparq is GDPR
compliant" (a deployment property) — only the technical capabilities, each cited; the one
overclaim (P-12) has been corrected in `controls.md` + `evidence.md`.
