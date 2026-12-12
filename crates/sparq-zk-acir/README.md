# sparq-zk-acir
<!-- internal-stub -->

Opt-in, unpublished Rust backend for authenticated query plans. Research grade and externally unaudited.
Use `sparq_zk_acir::compiler(work, crs)?` with a private working directory and a local CRS cache.
Prepare a fresh key for this backend. Verify the full answer with `Compiler::verify`.
Direct execution requires the pinned `bb`. The paired experiment also requires the pinned `nargo`.
Propagate `Unsupported` or `Capacity` for values outside the [direct profile](../../research/zk-direct-acir.md#limits-and-evidence).
`emit` applies `EnvelopeWitness::check_slots`. When status is enabled, use the signed row and canonical field words. Otherwise omit status evidence.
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
Use a fresh output directory per build. Repeat the same command to resume, or select cases with `--cases REGEX`.
Use `--admission` for host inventory, `--controls` for altered inputs or `--path acir` / `--path noir` for one backend.
Use `--gates-only` to collect deterministic counts without proving. Add `--attribute` for per-gadget costs.
