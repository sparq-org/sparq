# Building and testing sparq

- Build: `cargo build --workspace`. Test: `cargo test --workspace`.
- **Default members = the focused core.** The root `Cargo.toml` sets `default-members`,
  so a bare `cargo build` / `cargo test` / `cargo clippy` builds only the core engine/serving/binding/reasoner/SHACL/conformance/bench
  crates plus the LWS/Solid server crates (and their deps). The research and capability
  crates (ZK/MPC/E2EE/CRDT/trust/policy/VC, vectors/NLQ/MCP, federation, extra reasoner
  profiles, `*-wasm` shims, …) are still workspace members: pass `--workspace` (as the
  gate and CI do) or `-p <crate>` to build them. A crate that a default member depends
  on (incl. dev-deps) must itself be a default member, and a default member must never
  pull a research crate except behind a default-OFF feature (no unconditional dev-dep
  on one either — gate the test on the feature and import the crate through that feature's
  optional dep).
- Lint is enforcing (CI gates on it): `cargo clippy --workspace --exclude sparq-py --all-targets -- -D warnings`
  must pass. Run clippy over the **full workspace**, not a single crate — feature unification
  surfaces lints that an isolated-crate check misses. (`sparq-py` is excluded because
  it needs the Python/maturin toolchain.)
- **`cargo fmt --all --check` is NOT a gate — it is informational** (`continue-on-error: true`
  in `ci-fast.yml`, `ci-main.yml` and `ci.yml`). The one-time workspace reformat has never
  been run, so many files are unformatted, and the check fails on code your change did
  not touch: `ci-fast` names the files you changed that are unformatted, the other two
  print the whole workspace. Do not treat that failure as your regression and do not fix
  it by running `cargo fmt --all` (a workspace-wide reformat is its own reviewed change
  — see `rustfmt.toml`). Format the code **you** touched, matching the surrounding committed
  style. The formatter *version* is no longer ambient: `rust-toolchain.toml` pins the
  channel and ships the `rustfmt` component, so CI and a local checkout run the same rustfmt
  (this closes the reproducibility half of issue #2360).

## Dependencies and optional features

- The core crates (`sparq-core`, `sparq-engine`) must stay dependency-free of the opt-in
  capability crates, and the wasm build must not regress — both are enforced in CI.
- **New capabilities are opt-in by default** (a dedicated crate and/or a cargo feature
  that is OFF by default), so `sparq-core`/`sparq-engine` stay lean and the lean wasm
  bundle never grows. **The main maintainer-directed exception (sq-oy1f.4 / sq-oy1f.20,
  user-prioritised epic [sq-oy1f]):** **JSON-LD is DEFAULT-ON in the native binaries +
  the Python wheel** — `sparq-cli` and `sparq-server` carry `jsonld` in their `default`
  feature set (the CLI parses + re-serialises JSON-LD, the server speaks `application/ld+json`
  in both directions), and `sparq-py` does too (`Graph.load(..., format="jsonld")` + a
  `.jsonld` path work out of the box; the wheel has no bundle-size floor). It stays toggleable
  (`--no-default-features` drops the JSON-LD parser in all three), and the lean wasm bundle
  keeps JSON-LD **opt-in** (`sparq-wasm/jsonld`, OFF by default — the `wasm_bundle_bytes`
  floor is unchanged). The `sparq-core`/`sparq-engine` *library* defaults also stay lean
  (the JSON-LD processor enters only via the binaries' `jsonld` feature). What is default-on
  now: **JSON-LD parse + serialise (expanded/flattened/prefix-compacted) + full W3C 1.1
  Compaction/Framing + server content-negotiation**. **RDF/XML input** is default-on in
  `sparq-cli` and `sparq-server` too (`rdfxml`, #3208), toggleable the same way.
- **Frontend optional-code policy (sq-mrrn4):** any net-new site/GUI feature that is uncertain-value
  or rarely used and increases bundle size MUST load through a literal ESM dynamic `import`
  only when the user invokes it; a feature flag or conditional render does not keep a
  static import out of the initial bundle. Use `next/dynamic`/`React.lazy` for components
  and invocation-path `import` for libraries/codecs. Classify new frontend dependencies
  as core/shared or optional in the PR, and extend `site/scripts/check-bundle.mjs` for
  material optional chunks. See `.claude/skills/frontend-design/SKILL.md` for the decision
  rule, exceptions, and audit procedure.

## Conformance and local merge checks

- Conformance: the W3C SPARQL, inference, W3C SHACL (core + SPARQL), OGC GeoSPARQL and
  Solid WAC + ACP suites must stay green and are each **ratcheted** (the committed floor
  only goes up). All of them are indexed in ONE central scoreboard — `cargo run -p sparq-conformance --bin sparq-conformance-scoreboard`
  (registry: `crates/sparq-conformance/src/scoreboard.rs`) — so a single artifact reports
  every suite + its floor + the CI job that gates it. The crate generates per-suite reports.
  Check each destination: the SPARQL report `conformance-report.md` is git-ignored and
  regenerated locally by `cargo run -p sparq-conformance` (the CI job re-runs it and publishes
  it as a build artifact); the inference report is committed at [`inference-conformance-report.md`](../../inference-conformance-report.md),
  and the SHACL/geo/Solid job scoreboards are emitted the same way. Performance is gated
  the same way against a best-ever floor (`bench/perf-baseline.json`).

- **Merge discipline:** locally, the gate for a change is *full-workspace clippy + `cargo test`
  + the conformance/perf ratchets it touches*. When work is done in parallel git worktrees,
  merge **one branch at a time**; never edit `.beads/` files inside a worktree (it conflicts
  at merge — `bd export` regenerates the JSONL).
