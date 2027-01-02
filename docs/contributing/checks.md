# Checks by change type

## Post-batch re-evaluation checklist

**Run `python3 scripts/preflight.py` first.** It is one diff-scoped command that runs the
new-crate completeness check, the public-API → skill check, the config-documented check,
`check-no-perf-numbers.py`, `check-readme-template.py` and `check-privacy-claims.sh` against
YOUR diff, plus a `guard-untested` check, and prints the two obligations no script can decide
(mutate your headline guard; read your own prose against your own diff).

The base gate is full-workspace `clippy -D warnings` plus `cargo test` (scope to the affected
crates while iterating; the workspace-wide run catches feature-unification regressions). Also
run `cargo doc --workspace --no-deps --all-features` with `RUSTDOCFLAGS="-D warnings"` — a
public doc-comment that links to a private item inside a default-OFF feature module fails
`ci.yml`'s lint job even though `cargo clippy` never surfaces it. Then map change → evaluation:

| If the change touches… | Re-run |
|---|---|
| a parser (turtle/nt/nq/trig, `sparq-core` parse, `spargebra`) | W3C SPARQL + rdf-turtle conformance; the chunked-vs-serial parser oracle; `sparq-bench fuzz` (differential oracle); the `fuzz.yml` cargo-fuzz targets (`parse_rdf_str` / `load_reader_parallel` / `parse_sparql`). Locally: `cd fuzz && cargo +nightly fuzz run <target> corpus/<target> seeds/<target> -- -runs=0` (replay) or `-- -max_total_time=15` (randomized). |
| query execution / operators (`sparq-engine` exec/optimizer) | full conformance ratchet; the operator-coverage bench; per-builtin error table |
| the reasoner (`sparq-reason`, rules, closure) | inference conformance ratchet; incremental==batch property tests; LUBM entailed tier |
| a public API (`pub` item / CLI flag / HTTP route / Py/JS binding) | update the matching `skills/<surface>/SKILL.md` in the same change (*MAINTENANCE RULE*); the surface's tests (`scripts/gate-api-skill.py`) |
| a public config key / CLI flag / env var | document it (value, default, effect) in the matching `SKILL.md` / crate README (`scripts/check-config-documented.py`) |
| `sparq-wasm` / the wasm graph | `scripts/wasm-deps-guard.sh`; `wasm-pack test --node`; the `wasm_bundle_bytes` size gate |
| Cargo dependencies (`Cargo.toml`/`Cargo.lock`) | `cargo deny check` + `cargo vet` + the SBOM (`supply-chain.yml`) |
| the ZK verifier / circuits (`sparq-zk`, `sparq-zk-compose`) | the tests of `sparq-zk` and `sparq-zk-compose` (with `--features successful-results`); the gate-count snapshot (`crates/sparq-zk-compose/tests/gate_count.rs`, see the circuit-member checklist below); the live suites of `zk-toolchain.yml`; re-open the soundness audit. |
| SHACL (`sparq-shacl`) | the W3C SHACL conformance ratchet; `shacl-diff-fuzz.yml` (sparq-shacl vs pySHACL) |
| an outward ZK/MPC claim (README / `SKILL.md` / site copy / compliance text about `sparq-zk*` / `sparq-mpc` privacy or soundness) | keep every assertion hedged: the v1 ZK verifier is pending external cryptographer sign-off and `sparq-mpc` is honest-majority semi-honest only. `bash scripts/check-privacy-claims.sh` must pass; a legitimate line carries `privacy-claims-allow: <why>`. Weakening the regex or excluding a live doc surface is itself an honesty defect. |
| storage/encoding (`sparq-core` store/dict/compress, mmap, dict-spill) | the deterministic perf-gate metrics; byte-identity differentials; coverage with `--features dict-spill`; the `graph_open` fuzz target (corrupt store files must give `Err`, never a panic/OOM/UB) |
| a new `unsafe` block / `unsafe fn` | a lint-required `// SAFETY:` justification and one named row from `python3 scripts/unsafe-gate.py --list` in `compliance/memsafety/unsafe-register.md`. Run `python3 scripts/unsafe-gate.py --check` for site matching and register-derived counts, and exercise the crate in the Miri lane. |
| an opt-in cargo feature, or a test behind a default-OFF feature | wire it into a `feature-matrix.yml` leg (a per-crate fragment in `.github/feature-matrix.d/` **plus** a line in `scripts/tests/feature-matrix-legnames.golden.txt`). `ci.yml`'s nextest archive builds no other default-OFF feature, so such a test otherwise compiles empty and never runs. Prove it is reached: `cargo nextest list -p <crate> --features <set>`. `scripts/check-feature-test-execution.py --check` (every PR) and `scripts/feature-matrix-tiers.py --enforce` fail on a gated test with no executor. The first also fails on a `scripts/` test suite or an npm test script that no gating workflow step runs. |
| a new crate (`crates/<x>/Cargo.toml`) | `crates/*` picks it up automatically. Edit `default-members` only for the focused core. Provide a concise `README.md` (≤120 lines, or ≤30 for a `publish = false` stub marked `<!-- internal-stub -->`), a registered bench in `bench/benchmarks.d/` (or stub), and a `skills/<surface>/SKILL.md` for a public surface (`scripts/gate-new-crate.py`). In `scripts/coverage.sh`, add one line to `PER_COMMIT_CRATES` (sorted into its last block) and one to a shard, then a row in both coverage floor files (`scripts/coverage-gate.py --check-tracked`, `scripts/coverage-presence.py --check`). In `scripts/ci_fast_scope.py`, put a crate that handles access control, keys, stored bytes or the network on the full-tier list, and one without a library in `NO_DOCTESTS`. A leftover `crates/<x>/` without a manifest, such as build output from another branch, stops Cargo: delete it. |
| a new bench suite (`bench/<suite>/`) | register it in a file of its own, `bench/benchmarks.d/<suite>.toml`, and add a `FEATURED_SUITES` row in `bench/dashboard/dashboard.js` (or `featured = false`) (`scripts/check-new-bench-registered.py`) |
| a `research/*.md` design that is now shipped | graduate it into an architecture doc / crate README / `SKILL.md` (*Documents must stay current*) |
| coverage | the per-crate coverage ratchet + test-presence gate (`scripts/coverage-gate.py`, `scripts/coverage-presence.py`). Floors only rise: `coverage-gate.py --check-monotonic` fails on a lowered floor without an explicit, reviewed `--allow-lower`. |
| test quality (a test that runs a line but never asserts on it) | the mutation ratchet (`bench/mutants-baseline.json`, `scripts/mutants-gate.py`; every four weeks at most in `mutants.yml`, advisory while seeding) — and mutate your headline guard by hand |

Older knowledge graph citations name `forge_gates` and `differential_fuzz`.
Those tests and the public-input probes for the former manifest verifier left
this repository with the archive move (#8504). For current changes, use the
verifier and circuits row above.

## Circuit membership

A `zk/compose/` **member** is a `bin`-type Noir package directory under `zk/compose/`
that uses the shared `compose_core` library (e.g. `derivation_k1_n16_m4`,
`holder_set_once_d10`). It is NOT `compose_core` itself (the shared lib) and NOT `target`.
The membership-and-count gate lives in the **Rust** test suite (`crates/sparq-zk-compose/tests/gate_count.rs`),
not in `nargo`, so `nargo test` passing is not evidence the gate passes. When you **add
or remove** a member:

1. **Update the gate-count snapshot.** Add (or delete) the member's entry in `crates/sparq-zk-compose/tests/gate_count_snapshot.json`
   (`members` map) with its real `circuit_size` from `bb gates -s ultra_honk`. A new row
   can start with any number: `python3 bench/zk-compose/scripts/gate_files.py --measure`
   counts the gates, corrects the snapshot and rebuilds every file that repeats a count,
   on the website too. Without the toolchain, `gate_files.py` alone rebuilds the files
   from the snapshot. `snapshot_covers_every_member` fails if a compiled member has no
   baseline, and `every_file_with_gate_counts_is_current` fails if one of the files is
   out of date. (For a member that is intentionally not gate-count-baselined, add an `exempt_circuits`
   entry instead.)
2. **Run the Rust gate locally:** `cargo nextest run -p sparq-zk-compose` (NOT just `nargo test`).
   `snapshot_covers_every_member` runs WITHOUT the `nargo`/`bb` toolchain — it only reads
   the `zk/compose/` directory names against the snapshot — so this step catches a missing
   baseline even on a box without the ZK toolchain. The `gate_count_regression` bloat
   check additionally needs `nargo`+`bb` (it skips cleanly when absent).

This is **Gate G5** territory for top-level `zk/` `bin` circuits (`snapshot_covers_top_level_circuits`);
the `zk/compose/`-family coverage is enforced by `snapshot_covers_every_member` in the
same test file.

**Externalized Noir dependencies (sq-5reoy / #1599).** The former in-tree `zk/ieee754`
and `zk/xpath` trees were split out to the [`sparq-org/noir_IEEE754`](https://github.com/sparq-org/noir_IEEE754)
and [`sparq-org/noir_XPath`](https://github.com/sparq-org/noir_XPath) face repos and removed
from this repo. Check the actual dependency tags in `zk/compose/compose_core/Nargo.toml`,
the XPath workflow and `zk/xpath/scripts/run_differential_harness.sh`. Independent release
schedules make a “latest” tag unreliable. The constants in `zk/dual-leaf-v2` mirror the
host sentinel. The credential and term library in `zk/noir-query/core` has separate ABI
fixtures. Check manifests before inferring membership from a directory name.

- The pinned `sparq_ieee754` and `poseidon` Git dependencies need a warm `~/.nargo`
  cache on network-restricted runners. A cold compile fetches them from GitHub.
  This includes the forge suite, `bench/zk-compose/scripts/gate_counts.sh` and Rust tests.
- On toolchain changes, compare `NARGO_VERSION` and `BB_VERSION` in `zk-toolchain.yml`
  with the upstream pins. Confirm tag compatibility and rerun the forge suite.
  The upstream repositories run their own Nargo tests and the floating-point oracle.

## New parsers

A hand-written parser (replacing or bypassing a reference implementation) ships only with
**ALL** of (design record: [`research/testing-strategy-assessment-2026-07.md`](../../research/testing-strategy-assessment-2026-07.md),
section 8):

1. **Round-trip property tests** — `parse ∘ serialize ∘ parse` fixpoint over generated
   inputs (proptest), plus `serialize ∘ parse` identity on canonical forms, in the parser's
   crate.
2. **Differential fuzz vs the reference it replaces** — a cargo-fuzz target feeding identical
   bytes to both (e.g. native tokenizer vs `oxttl`), asserting identical triple streams/errors-modulo-documented-divergences;
   wired into the auto-discovered `fuzz/` workspace so per-PR corpus replay + nightly
   randomized runs apply automatically.
3. **Conformance-suite tie** — the relevant W3C ratchet floor (e.g. TurtleTests) unchanged
   or raised in the same PR; byte/count-identical parse on the suite corpus.
4. **Robustness target** — hostile-input fuzz (never panic/OOB), separate from (2), if
   the grammar entry point is new.
5. **Feature/fallback discipline** — a fast-path parser that falls back to the reference
   on unrecognized shapes must differential-test the *dispatch decision* too (fallback
   taken ⇒ results identical).
6. **Honest perf claim** — measured on the canonical bench path, never a work-box number
   in docs (see *No hard-coded performance numbers*).
