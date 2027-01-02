<!-- sq-puyy: trimmed to the concise internal-stub README template (sq-9jw5). -->
# sparq-zk-compose

The host side of the Noir circuits in [`zk/compose/`](../../zk/compose): it makes their inputs, runs `nargo` and `bb`, and checks what comes back.

- `result` (feature `successful-results`) proves and verifies a whole `SELECT DISTINCT` answer over signed credentials with one circuit. `planner` says what an answer discloses.
- `derivation`, `sameas` and `n3` are the host side of the inference circuits, which [`sparq-zk-inference`](../sparq-zk-inference) fills.
- `issuer`, `holder` and `revocation` make Merkle roots and witnesses. `method_auth` recovers the commitment method that an issuer signed. `nonce` keeps single-use nonces.
- `driver` runs the tools. `CircuitProver::prove_witness_into` takes ACIR and gzip witness paths plus a private output directory. `SPARQ_BB_PROVER` optionally selects a [trusted local prover](../../zk/gpu/README.md). Unset by default. Keys and verification use stock bb.

The older verifier, which joined one proof per query part through a manifest, is in [sparq-zk-compose-archive](https://github.com/sparq-org/sparq-zk-compose-archive). It is not sound. Do not use it for real proofs.

> **Internal crate — not published** to crates.io (`publish = false`). Core and default members do not
> depend on it. The separate [result host adapter](../sparq-zk-result-wasm) opts in; the lean wasm
> package does not.

<!-- separate, distinct blockquotes: the internal-crate note above vs. the audit caveat below (MD028) -->

> **Research code, not externally audited** (sq-qhy4). No soundness, zero-knowledge or privacy property
> is claimed as achieved. Internal review of the hidden-issuer and holder circuits:
> [membership/PoK](../../research/zk-membership-pok-reaudit.md). Not FIPS-approved
> ([fips-posture](../../compliance/cryptoreview/fips-posture.md)).

How-to: [ZK query proofs](../../skills/zk-query-proofs/SKILL.md), [disclosure planning](../../skills/zk-query-proofs/references/disclosure-planner.md), the opt-in [successful-result contract](../../skills/zk-query-proofs/references/successful-results.md), and its separately versioned [canonical signed-integer API](../../skills/zk-query-proofs/references/signed-results.md). Signed native/core checks remain separate from end-to-end proof evidence. Opt-in `result::prepare_result_public_pattern` emits version 4. That version checks the first constant-or-projected pattern against a verifier-derived public triple table, while keeping all credential authentication, status and membership checks. It supports only F0, depth 10 and K1/K2, and rejects everything else without falling back. Default method-bound result dispatch also admits hidden unsigned integer thresholds and a single canonical timezone-free date comparison; the successful-result reference specifies their separate capacities. It is research-grade and not externally audited. Static gate, ACIR and ABI evidence for `result_v4_k{1,2}_n16_p3_r4_f0_d10` is checked in ([`result_public_gates.json`](../../bench/zk-compose/result_public_gates.json)) from one non-canonical work-box run at source `14d426bd`, where its genuine-proof tests also passed. The binding corpus's explicit `noir_public_pattern` backend, which never substitutes version 1 or signed members, was replayed separately on one non-canonical EC2 host ([binding corpus](../../bench/zk-bindings/README.md)). Neither run is a runtime or security audit, and hosted CI replays are still required. See the [ZK query proofs skill](../../skills/zk-query-proofs/SKILL.md).
Benchmarks: [`bench/zk-compose/`](../../bench/zk-compose), including the opt-in [synthetic `result_experiment` contract, opt-in driver timings and limitations](../../bench/zk-compose/experiments/README.md). Testing: [cross-backend binding corpus and replay](../../bench/zk-bindings/README.md), with exact declared finite domains and separate native, constraint and real-proof counts.
Successful-result profiles admit canonical private `u64` values with private decimal length and explicit small/full range-capacity choice; status depths 10/17/20 derive from the complete verifier policy, with no truncation. Witness tags are validated filename labels. Their prove/verify paths (signed and unsigned) and `result_experiment` share one exact toolchain-field check: `nargo --version`'s first line must be `nargo version = 1.0.0-beta.21` (later `noirc`/git lines allowed) and trimmed `bb --version` must be `5.0.0-nightly.20260324`; near matches, a later line rescuing a wrong version, empty or non-UTF-8 output fail. Version text is not attestation: exit status is still required and only the experiment records binary hashes. Contributing: [`AGENTS.md`](../../AGENTS.md).

## License

[MIT](../../LICENSE).
