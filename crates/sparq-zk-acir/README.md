# sparq-zk-acir
<!-- internal-stub -->

Opt-in, unpublished Rust backend for authenticated query plans. It serves benchmarks and cross-checks of the Noir circuit. Research grade and externally unaudited.
It is not a configuration of the published circuit method: it refuses plans and values that the method proves, such as a scaled number of 2^112 or more.
Use `sparq_zk_acir::compiler(work, crs)?` with a private directory and a local CRS cache. Optional `SPARQ_BB_PROVER` selects a [trusted local binary](../../zk/gpu/README.md) for proving only. It defaults to unset. Prepare a key and verify with pinned stock `bb`. Use `Compiler::verify_with_issuer_decision` for [open issuers](../../skills/zk-query-proofs/references/query-method-contracts.md#issuer-policy) and `Compiler::verify` otherwise. Paired runs also need pinned `nargo`. `Compiler::with_commitment_hash(CommitmentHash::Poseidon2)` selects the [Poseidon2 dataset commitment](../../skills/zk-query-proofs/references/query-method-contracts.md#direct-acir) in place of SHA-256.
Propagate `Unsupported` and `Capacity` outside the [direct profile](../../research/zk-direct-acir.md#limits-and-evidence). Named refusals cover issuer-scoped holder binding, status `allowMissing`, an explicit `statusSize` of integer `1`, open validity intervals and credential graph label release.
`emit` accepts Merkle openings only. The root needs at least one `cred:credentialSubject` even without holder binding. Omit `vcq:verifiedIssuer` throughout. `emit` preserves holder order and checks every occupied pair for a difference in issuer IRI or canonical quads, regardless of tree salt. It checks subject and predicate IRI length limits and `EnvelopeWitness::check_slots`. Empty presentations require empty evidence.
Well-typed literals from disjoint supported families compare unequal. Ordering a date against a dateTime gives an expression error. Distinct literal terms give an expression error if either is ill-typed or has an unsupported datatype. Direct ACIR refuses ill-typed private literals at admission. Keyless literal variables need an exact public parameter match.
Use `xsd:dateTime` for optional creation metadata. Validity needs both signed endpoints. For status, use the signed revocation row, the exact string `"0"` as index and canonical field words. Malformed or nonzero signed indices return `Invalid("ACIR status index")`. Omit `statusSize` on the checked entry. Leave status evidence empty when disabled.
Include computed SUM and AVG literals in the [result vocabulary](../../skills/zk-query-proofs/references/query-method-contracts.md#result-vocabulary).

| Noir source or gadget | Direct emitter |
|---|---|
| `ops_core_statement`, public envelope | `Public::new`, `envelope::policy`, `crypto::commitment`, `poseidon2_commitment` |
| `term_bytes`, `ops_core_profile`, `term` | `term::Text`, `resource`, `object`, `method` |
| `term_key`, profiled literal reads | `scalar::Reads::check`, `number`, `calendar` |
| `suite`, `suite_metadata`, `ops_core_suite` | `suite::dataset`, `root`, `term::multikey` |
| `compose_core::issuer`, set membership | `crypto::key`, `verify`, `set_root` |
| `envelope`, `ops_core_envelope` | `envelope::holder`, `Slot::check`, `Slot::status` |
| `table`, core and closed operators, result release | `operators::table`, `Context`, `route`, `evaluate` |
| Grouping and numeric output | `Context::group`, `aggregate`, `scalar::numeric` |
| Hashes and private reads | `Circuit::sponge`, `sha`, `rom`, `read` |

Use exact decimal AVG, canonical SAMPLE and default graph negated sets within the [profile](../../research/zk-direct-acir.md). See [coverage](coverage.json).
Run host and pinned live tests with `cargo test -p sparq-zk-acir -- --include-ignored --test-threads=1`.
Build with `cargo build --release -p sparq-zk-acir --example campaign`. Use Python 3.11+, msgpack, cached Nargo dependencies, `CARGO_TARGET_DIR` and the CRS in `/tmp/sparq_noir_query_crs`.
Run `python3 crates/sparq-zk-acir/examples/measure.py /tmp/acir-results` or the adjacent `test_measure.py` from the repository root.
Use one directory per [campaign build](../../research/zk-direct-acir.md#reproducing-a-comparison). Repeat to resume. Filter with `--cases REGEX` or `--path acir|noir`.
Admission checks the released RDF answer. Records separate `answer_verify_s` for shared checks and statement reconstruction from `verify_s` for bb.
Use `--admission` for host inventory, `--controls` for altered inputs, `--gates-only --attribute` for per-gadget counts without proving or `--report` for summaries.
