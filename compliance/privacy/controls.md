<!-- [OPUS-4.8] sq-toze — Privacy control table (GDPR + ISO 27701 + SOC 2 Privacy).
     One row per applicable control. Engineer↔auditor loop (epic sq-toze).
     Re-review when Fable returns. -->

# Privacy — control table (GDPR + ISO/IEC 27701 + SOC 2 Privacy)

Each row maps a privacy obligation to **either** an engine-provided technical capability
(with repo evidence) **or** an operator responsibility (labelled). Evidence paths are
repo-relative. See [`evidence.md`](./evidence.md) for the per-cited file/line/test detail and
[`README.md`](./README.md) for the responsibility-split framing.

## Status legend

`IMPL` = implemented & verified · `AUDIT-READY` = control+docs present, certificate needs the
operator's PIMS/an external auditor · `OPERATOR` = property of the deployment, not the source
(engine hook noted) · `GAP` = engine could help but doesn't yet (→ [`gap-register.md`](./gap-register.md)).

---

## A. GDPR principles (Art. 5) + data-subject rights (Art. 12–22)

| # | Obligation | Status | Engine capability / operator note | Evidence |
|---|---|---|---|---|
| P-1 | **Lawfulness, fairness, purpose limitation (Art. 5(1)(a–b))** — process for a stated lawful purpose only. | **OPERATOR** | The engine has no notion of "purpose"; it answers any query over loaded data. The operator decides what to load, the lawful basis, and which queries to expose. **Engine hook:** `sparq-solid` graph-level authz lets the operator scope *who* sees *what* per purpose. | `crates/sparq-solid/README.md`; `../data-flow.md` §responsibility-split |
| P-2 | **Data minimisation (Art. 5(1)(c))** — process only what is necessary; don't accumulate incidental personal data. | **IMPL** (engine-side defaults) | The engine does **not** log request bodies/queries by default — request logging (`TraceLayer`) is OFF unless `--verbose` is passed. **[OPUS-4.8] sq-toze.34: and even with `--verbose`, request-log redaction is ON by default** — the logged URI keeps the *path* but replaces the *query string* (where `GET /sparql?query=…` carries the full SPARQL text, possibly PII) with a `<redacted len=N fp=…>` length+non-reversible-fingerprint placeholder; an operator must explicitly pass `--log-full-requests` / `SPARQ_LOG_FULL_REQUESTS=1` to log query text verbatim. **Boundary (honest):** this is log-*content* redaction, not anonymity — the log still records method, endpoint, status, a size signal and timing. Prometheus metrics are **aggregate counters/histograms only** (per-endpoint/status counts, latency buckets, triple/subscription gauges) — no query text, no result rows, no client identifiers. No analytics/telemetry phones home. | `crates/sparq-server/src/redact.rs` (redaction + `RedactingMakeSpan`, default `redact_logs:true`); `crates/sparq-server/tests/log_redaction.rs` (query text absent from the redacted log); `crates/sparq-server/src/http.rs` (`if config.verbose { …TraceLayer }`, default `verbose:false`); `crates/sparq-server/src/metrics.rs` (counters/histogram only) |
| P-3 | **Storage limitation / retention (Art. 5(1)(e))** — keep personal data no longer than necessary; support erasure. | **OPERATOR** (engine provides the erasure mechanism) | Retention *policy* is the operator's. The engine provides the *means*: in-memory by default (data is gone on restart unless `--persist`); full SPARQL `DELETE DATA` / `DELETE … WHERE` / `CLEAR` / `DROP` for selective erasure. **Caveat:** `--persist DIR` is a replayable write-after-write WAL — see P-9. | `crates/sparq-engine/src/update.rs:429-465` (`DeleteData`/`Clear`/`Drop` route through durable `Graph` methods) |
| P-4 | **Right to erasure / "right to be forgotten" (Art. 17)** — delete a data subject's personal data on request. | **IMPL** (mechanism) / **OPERATOR** (process) | The engine supports SPARQL `DELETE`/`DROP`/`CLEAR` (named-graph or pattern-scoped). `DROP GRAPH <g>` removes a whole document; `DELETE { ?s ?p ?o } WHERE { … }` removes a subject's triples. The operator must *identify* the subject's data and *run* the deletion (and purge any `--persist` WAL — P-9). | `crates/sparq-engine/src/update.rs:451-465`; conformance: SPARQL 1.1 Update is W3C-conformance-gated |
| P-5 | **Right of access / portability (Art. 15, 20)** — export a data subject's data in a structured format. | **IMPL** (mechanism) / **OPERATOR** (process) | A `SELECT`/`CONSTRUCT`/`DESCRIBE` query exports the subject's triples in standard, machine-readable RDF (Turtle/N-Triples/JSON results) — RDF is inherently portable + interoperable. The operator scopes + runs the query. | `crates/sparq-engine/src/lib.rs:39-46` (construct/describe entry points); standard SPARQL result serialisations in `sparq-server` |
| P-6 | **Right to rectification (Art. 16)** — correct inaccurate personal data. | **IMPL** (mechanism) | SPARQL `DELETE { old } INSERT { new } WHERE { … }` performs atomic rectification. Multi-op update bodies are all-or-nothing (no partial apply). | `crates/sparq-engine/src/update.rs:481` (`DeleteInsert`); test `multi_op_one_unauthorized_denies_whole_body_no_partial_apply` (`crates/sparq-solid/tests/update.rs:443`) |
| P-7 | **Accuracy (Art. 5(1)(d))** — query results faithfully reflect the loaded data (no silent wrong answers). | **IMPL** (correctness) | Result integrity is the #1 asset in `research/threat-model.md`; the engine is W3C-SPARQL-1.1-conformance-gated and budget hits surface as explicit errors, never silent truncation. (This is a *correctness* control that supports the accuracy principle, not a PII control per se.) | `research/threat-model.md` §assets; `crates/sparq-engine/src/lib.rs:62` (budget errors are explicit, not silent) |
| P-8 | **Accountability / auditability (Art. 5(2))** — demonstrate processing; an audit trail of access. | **OPERATOR** (engine provides opt-in access trails + access-control verdicts) | The engine emits **no audit log by default** (data-minimisation, P-2). An operator who needs an access trail builds with `audit-log` or `access-audit` and passes `--audit-log` (one event per request, with fingerprints of the query and the requester) or `--access-audit <file\|stderr>` (one JSON line per decision, with actor, action and graph IRI); see [`gap-register.md`](./gap-register.md) PR-G2 (closed). `sparq-solid` produces fail-closed allow/deny verdicts per `(WebID, client)` session that an operator can record. The operator owns the retention of the trail. | `crates/sparq-server/src/audit.rs`; `crates/sparq-server/src/access_audit.rs` + `tests/access_audit.rs`; `crates/sparq-solid/src/update.rs` (allow/deny verdict) |

---

## B. Confidentiality, access control & security of processing (Art. 32 / 27701 / SOC 2 *Confidentiality* + *Privacy*)

| # | Obligation | Status | Engine capability / operator note | Evidence |
|---|---|---|---|---|
| P-9 | **Confidentiality of stored personal data (Art. 32(1)(a–b))** — protect data at rest. | **OPERATOR** | The engine holds data **in process memory** by default and (with `--persist DIR`) writes a plaintext write-ahead log to the operator's filesystem. **There is no engine-side at-rest encryption** — this is deliberately the operator's responsibility (full-disk/volume encryption, OS permissions on the persist dir). **Erasure caveat:** a deleted triple may still be on disk until the operator compacts the store, so a true Art. 17 erasure is the `DELETE`/`DROP` followed by `POST /admin/compact` or `sparq-cli compact` (bead sq-x32t; [`retention-erasure-runbook.md`](./retention-erasure-runbook.md) §7a). | `crates/sparq-server/src/main.rs` (module docs, "Durable persistence"); `crates/sparq-server/tests/persist.rs` (`admin_compact_physically_erases_deleted_data`) |
| P-10 | **Access control / need-to-know (Art. 32 / 27701 6.6 / SOC 2 CC6)** — restrict who can read/write personal data. | **IMPL** (capability) / **OPERATOR** (must enable) | Two layers: **(a) transport auth** — optional `--auth-token` (Bearer) gates writes; `--auth-token-read` also gates reads; tokens are **constant-time compared** (no timing oracle; identical 401 for missing-vs-wrong). **(b) fine-grained authz** — `sparq-solid` enforces **graph-level WAC/ACP**, **fail-closed**: absence of a grant makes a graph *invisible*, indistinguishable from absent; every query is filtered per `(WebID, client)` session. The core server itself has **no per-user authz** (documented boundary **B3** — front with a gateway / `sparq-solid`). | `crates/sparq-server/src/http.rs:567` (`constant_time_eq`), `:629` (`auth_check`), `:200` (identical-401 note); `crates/sparq-solid/README.md` (fail-closed); tests `crates/sparq-solid/tests/{wac,acp,hardening,update}.rs` |
| P-11 | **No privilege escalation via data (27701 / SOC 2 CC6.1)** — loaded content cannot grant itself access. | **IMPL** | `sparq-solid` feeds the authorisation reasoner **only ACL/ACR + structural facts, never pod content**, so no writable document can grant itself access; the reserved `urn:sparq:` namespace is rejected on input and forged `<urn:sparq:auth>` graphs are stripped at load. | `crates/sparq-solid/README.md` §security-posture; tests `crates/sparq-solid/tests/hardening.rs:13` (forged auth-graph stripped), `:63` (`reserved_session_values_fail_closed`) |
| P-12 | **Error/log hygiene — no personal data leakage in errors/logs (Art. 5(1)(f) / SOC 2 CC6.7)** — error responses and logs must not echo query text, RDF content, or internal paths. | **IMPL** (was PARTIAL until PR #241) | Error bodies are structured JSON that names a generic class, such as `"malformed query"`, `"malformed RDF body"`, `"update failed: invalid SPARQL update"` and `"query execution error"`. The parser or engine message behind them can quote the query or the loaded data, so it goes to the server log only, and there as a length and a fingerprint unless the operator sets `--log-full-requests`. Budget errors name limits, not data. Metrics carry no PII (`metrics.rs`). **History:** audit F-1/F-2 found that five parse and validation bodies repeated caller input, on the RDF path also loaded data; that was gap PR-G1, fixed under bead **sq-cz89**. | `crates/sparq-server/src/http.rs` (`sanitized_error`, `content_error`, `rdf_error`, `engine_error_response`); regression tests `no_echo_*` in `crates/sparq-server/tests/hardening.rs` (audit F-3, bead **sq-zg0u**); `crates/sparq-server/src/metrics.rs` |
| P-13 | **SSRF / data-exfiltration guard on federation (Art. 32 / SOC 2 CC6.6)** — a `SERVICE` clause must not turn attacker query text into outbound requests that exfiltrate or pivot. | **IMPL** | `SERVICE` federation is **deny-all by default**: a `SERVICE <iri>` reaches nothing unless its host is on an explicit `--service-allow` / `SPARQ_SERVICE_ALLOW` allowlist. Documented SSRF guard (threat-model boundary B4). | `crates/sparq-server/src/main.rs:24-29` (deny-all SSRF allowlist); `research/threat-model.md` §B4 |
| P-14 | **Availability under adversarial input (Art. 32(1)(b) / SOC 2 *Availability* for the operator)** — a query cannot exhaust resources and deny the service (which can itself be a privacy-relevant DoS). | **IMPL** (engine-side limits) / **OPERATOR** (SLA) | `QueryBudget` (timeout + max-rows), `--max-body-bytes`, `--max-concurrent` (load-shed), `--max-query-rows`/`--max-results`. Budget hits surface as explicit 413/503, not silent truncation. The *availability SLA* is the operator's. | `crates/sparq-engine/src/lib.rs:56-78` (`QueryBudget`); `crates/sparq-server/src/http.rs:1435` (concurrency load-shed), `:2076` (budget→413) |
| P-15 | **Client-side processing keeps data local (data minimisation / no transfer)** — the WASM port runs the engine in the user's own browser; personal data need not leave the client. | **IMPL** (architecture) | `sparq-wasm` compiles the engine to run **in-browser**; an embedding app can query personal RDF entirely client-side with no server round-trip and no third-party transfer. (The embedding app's own data handling is its responsibility.) | `crates/sparq-wasm/` (`#![forbid(unsafe_code)]` WASM build); `../data-flow.md` §WASM-client-surface |

---

## C. PII-controller/processor obligations (ISO/IEC 27701) + SOC 2 *Privacy* criteria

| # | Obligation | Status | Engine capability / operator note | Evidence |
|---|---|---|---|---|
| P-16 | **27701 7.x — PII *controller* obligations** (notice, consent, purpose, RoPA, DPIA, data-subject request handling). | **OPERATOR** | These are **controller** duties. sparq is not the controller. None of notice/consent/purpose/RoPA live in the engine; the operator's PIMS owns them. | `README.md` §responsibility-split; `../dpia.md` |
| P-17 | **27701 8.x — PII *processor* obligations** (process only on instruction, assist the controller with subject rights, sub-processor transparency, return/delete at end of processing). | **AUDIT-READY** (engine provides the levers; operator's DPA governs) | If an operator runs sparq as a *processor* for a controller, the engine gives the levers: query-on-instruction (it only answers asked queries), erasure/rectification/access via SPARQL (P-4/5/6), and "delete at end" via `DROP`/`CLEAR` + WAL purge. The **DPA, sub-processor list, and instruction discipline are the operator's** — a certificate needs the operator's PIMS + an external auditor. | `crates/sparq-engine/src/update.rs`; this control table P-4/5/6 |
| P-18 | **SOC 2 *Privacy* P1–P8 (notice, choice/consent, collection, use/retention/disposal, access, disclosure, quality, monitoring/enforcement)** | **OPERATOR** (mostly) / **IMPL** (the *disposal* + *access* + *quality* mechanisms) | Notice/choice/collection/disclosure/monitoring are entity-level (operator). The engine *mechanically supports* **P4 retention/disposal** (SPARQL erasure, P-3/4), **P5 access** (export query, P-5), and **P8 quality** (conformance-gated accuracy, P-7). | This table P-3/4/5/7; SOC 2 attestation is external by definition. |
| P-19 | **Sub-processor / supply-chain transparency (27701 8.5.6 / SOC 2 CC9.2)** — disclose components that could process PII. | **IMPL** (mechanism) / cross-ref | A CycloneDX SBOM enumerates every dependency (the `sbom` framework owns this); an operator's RoPA can cite it. No dependency phones home with data (data-minimisation, P-2). | cross-ref `compliance/sbom/` (SBOM framework); `research/production-certification-plan.md` §sbom |

---

<!-- [OPUS-4.8] reconciled with post-remediation re-audit (sq-gbp4); see ZK-verdict cross-ref sweep -->
## ZK/MPC privacy story — EXPLICIT carve-out (honesty contract)

> **No privacy capability claimed in this table rests on the ZK or MPC estate.**
>
> sparq ships `sparq-zk`, `sparq-zk-compose`, and `sparq-mpc`, which *model* privacy-preserving <!-- privacy-claims-allow: hedged ("*model*", "If sound, these would be", "not yet sound"); sq-toze.35 -->
> query proofs (zero-knowledge: prove a result without revealing the data) and multi-party
> computation (compute over data split across distrusting parties without pooling it). **If
> production-grade, these would be powerful privacy-by-cryptography controls.** They are
> **remediated but NOT externally audited — no production guarantee yet**:
>
> - The **v1 ZK verifier (`verify_manifest`)** was originally found unsound; the `sq-1s2`
>   binding layer has since landed and the internal re-audit (`research/zk-verifier-reaudit.md`,
>   `sq-gbp4`) found it "sound as landed for the assumed threat model" — **but** that re-audit is
>   internal/single-model only, external accredited-cryptographer sign-off is still PENDING
>   (`sq-qhy4`, P0), and `SECURITY.md` directs a relying party **not** to present a "verified"
>   result as a production-grade guarantee until that sign-off completes
>   (`SECURITY.md` §"`sparq-zk` and `sparq-zk-compose` — ZK verifier: remediated, but NOT
>   externally audited"; original audit `research/zk-soundness-audit.md`, 12 findings / 5 CRITICAL).
> - **`sparq-mpc` provides no confidentiality/correctness/attestation/malicious-security
>   guarantee** — the MPC cryptography is deferred and not implemented (`SECURITY.md`).
>
> Therefore: **the ZK/MPC estate is presented as a research scaffold with NO production privacy
> guarantee**, and any future "privacy by cryptography" claim is **GATED on the external
> cryptographer sign-off** (`sq-qhy4`; tracked via bead **sq-toze.35**). A control table or
> maturity score that implied these provide a working privacy guarantee would be an automatic
> high-severity overclaim. They are **out of scope** for every IMPL/AUDIT-READY label above and
> appear here only to be explicitly excluded. [OPUS-4.8]

---

## Owner

All rows: **Privacy compliance engineer** (this framework), branch `cert-privacy`, epic
`sq-toze`. Operator-responsibility rows transfer to the **deploying operator's DPO/ISMS** at
deployment; AUDIT-READY rows additionally require an **accredited external auditor** for the
27701/SOC 2 certificate.
