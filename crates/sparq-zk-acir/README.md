# sparq-zk-acir
<!-- internal-stub -->

Opt-in, unpublished Rust backend for authenticated query plans. Research grade and externally unaudited.
Use `sparq_zk_acir::compiler(work, crs)?` with a private working directory and a local CRS cache.
Prepare a fresh key with pinned `bb`. Use `Compiler::verify_with_issuer_decision` for [open issuers](../../skills/zk-query-proofs/references/query-method-contracts.md#issuer-policy) and `Compiler::verify` otherwise. Paired runs also need pinned `nargo`.
Propagate `Unsupported` or `Capacity` for values outside the [direct profile](../../research/zk-direct-acir.md#limits-and-evidence).
`emit` checks subject and predicate IRI byte lengths against the plan's resource limit and applies `EnvelopeWitness::check_slots`. Empty presentations require empty evidence.
Use `xsd:dateTime` for optional creation metadata. Validity needs both signed endpoints. For status, use the signed revocation row, the exact string `"0"` as index and canonical field words. Malformed or nonzero signed indices return `Invalid("ACIR status index")`. Omit `statusSize` and leave status evidence empty when disabled.
Include computed SUM and AVG literals in the [result vocabulary](../../skills/zk-query-proofs/references/query-method-contracts.md#result-vocabulary).

| Noir source or gadget | Direct emitter |
|---|---|
| `ops_core_statement`, public envelope | `Public::new`, `envelope::policy`, `crypto::commitment` |
| `term_bytes`, `ops_core_profile`, `term` | `term::Text`, `resource`, `object`, `method` |
| `term_key`, profiled literal reads | `scalar::Reads::check`, `number`, `calendar` |
| `suite`, `suite_metadata`, `ops_core_suite` | `suite::dataset`, `root`, `term::multikey` |
| `compose_core::issuer`, set membership | `crypto::key`, `verify`, `set_root` |
| `envelope`, `ops_core_envelope` | `envelope::holder`, `Slot::check`, `Slot::status` |
| `table`, core and closed operators, result release | `operators::table`, `Context`, `route`, `evaluate` |
| Grouping and numeric output | `Context::group`, `aggregate`, `scalar::numeric` |
| Hashes and private reads | `Circuit::sponge`, `sha`, `rom`, `read` |

Use exact decimal AVG, canonical SAMPLE and default graph negated sets within the [profile](../../research/zk-direct-acir.md). See [coverage](coverage.json).
Run `cargo test -p sparq-zk-acir` and the pinned live tests with `cargo test -p sparq-zk-acir -- --ignored`.
With msgpack, `CARGO_TARGET_DIR` and the CRS in `/tmp/sparq_noir_query_crs`, run `cargo build --release -p sparq-zk-acir --example campaign` then
`python3 crates/sparq-zk-acir/examples/measure.py /tmp/acir-results` from the repository root.
Use a fresh directory per build. Repeat to resume or select cases with `--cases REGEX`. Add `--attribute` for per-gadget costs.
Admission checks the released RDF answer. Records separate `answer_verify_s` for shared checks and statement reconstruction from `verify_s` for bb.
Use `--admission` for host inventory, `--controls` for altered inputs, `--gates-only` for counts without proving or `--path acir` / `--path noir` for one backend.
