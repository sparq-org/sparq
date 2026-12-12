# sparq-zk-acir
<!-- internal-stub -->

Opt-in, unpublished Rust backend for authenticated query plans. Research grade and externally unaudited.
Use `sparq_zk_acir::compiler(work, crs)?` with a private working directory and a local CRS cache.
Then use the query compiler's prepare, request, prove and verify workflow. Prepare a fresh key for this backend.
Direct execution requires the pinned `bb`. The paired experiment also requires the pinned `nargo`.
Propagate `Unsupported` and `Capacity` during witness preparation for values outside the [direct profile](../../research/zk-direct-acir.md#limits-and-evidence).
Named `Unsupported` refusals cover status `allowMissing`, explicit `statusSize` on the checked entry,
issuer-scoped holder binding, credential graph label release and missing signed endpoints under validity checks.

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

See [design and limits](../../research/zk-direct-acir.md) and [coverage](coverage.json).
Run host and pinned live tests with `cargo test -p sparq-zk-acir -- --include-ignored --test-threads=1`.
Build `cargo build --release -p sparq-zk-acir --example campaign` first for paired measurements.
Use Python 3.11+, msgpack, cached Nargo dependencies, `CARGO_TARGET_DIR` and the CRS in `/tmp/sparq_noir_query_crs`.
Run `python3 crates/sparq-zk-acir/examples/measure.py /tmp/acir-results` or the adjacent `test_measure.py`.
Resume per [campaign build](../../research/zk-direct-acir.md#reproducing-a-comparison). Filter with `--cases REGEX` or `--path acir|noir`.
Use `--admission` for fixtures, `--controls` for witness checks, `--gates-only --attribute` for costs or `--report` for summaries.
