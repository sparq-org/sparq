# Packages and skills

- **Rust crates** (crates.io): `sparq-core`, `sparq-engine` (core), `sparq-cli`, `sparq-server`,
  plus opt-in capability crates (`sparq-reason`, `sparq-reason-el`, `sparq-shacl`, `sparq-geo`,
  `sparq-text`, `sparq-rsp`, `sparq-hdt`, `sparq-solid`, `sparq-arrow`, `sparq-mcp`, `sparq-vc`,
  ...). `sparq-reason-el` is a **separate** opt-in crate (depending on it is the opt-in):
  an OWL 2 EL consequence-based classifier that computes the **complete** `rdfs:subClassOf`
  subsumption lattice that OWL 2 RL (`sparq-reason`) is sound but silently incomplete
  for — see [`skills/inference/SKILL.md`](../../skills/inference/SKILL.md).
- **In-workspace, `publish = false` server estate** (NOT on crates.io): `sparq-lws-core`
  — an **EXPERIMENTAL** native Solid/LDP (Linked Web Storage) server core imported from
  [jeswr/solid-server-rs](https://github.com/jeswr/solid-server-rs), SPARQ-authoritative
  for RDF + WAC, with Solid-OIDC/DPoP auth delegated to the pinned [solid-oidc-verifier](https://github.com/jeswr/solid-oidc-verifier).
  It does **not** replace the TypeScript prod-solid-server and its default storage is
  ephemeral. `sparq-lws-wasm` is its opt-in wasm adapter (the local-development host behind
  `@sparq-org/solid-server`), and `sparq-wac-oracle` is the server-independent WAC/ACP
  decision test-vector corpus. Usage: [`skills/solid-lws-server/SKILL.md`](../../skills/solid-lws-server/SKILL.md);
  design decisions: [`research/lws-design-records.md`](../../research/lws-design-records.md).
- **npm**: `@sparq-org/sparq` — RDF/JS-typed API over the wasm build, see `js/package.json`
  for its runtime dependencies;
  `@sparq-org/solid-server` — loopback-only Solid/LDP development host over the separate
  in-memory wasm adapter, with fixed-owner default and opt-in Node-side Solid-OIDC verification.
- **PyPI**: `sparq-rdf` (import name `sparq`) — pyo3/maturin bindings.

## Skills — how to USE sparq from your code

Usage instructions for each public surface are packaged as Agent Skills under [`skills/`](../../skills/)
(the [agentskills.io](https://agentskills.io) open format — `name`/`description` frontmatter
+ Markdown). Read the one that matches the surface you are integrating:

Read [`skills/SKILL.md`](../../skills/SKILL.md) first — it is the router skill that lists
every surface and points you at the right one. The main entry points:

- [`skills/sparql-query/SKILL.md`](../../skills/sparql-query/SKILL.md) — run SPARQL from
  Rust (`sparq-core` + `sparq-engine`).
- [`skills/data-formats/SKILL.md`](../../skills/data-formats/SKILL.md) — parse/load RDF
  (Turtle/N-Triples/N-Quads/TriG, HDT) into a Graph.
- [`skills/rdf-wrapper/SKILL.md`](../../skills/rdf-wrapper/SKILL.md) — traverse RDF as
  Rust-native focus objects with the opt-in `sparq-wrapper` crate.
- [`skills/cli/SKILL.md`](../../skills/cli/SKILL.md) — the `sparq` CLI (query, mmap build/query,
  reason, bench).
- [`skills/http-server/SKILL.md`](../../skills/http-server/SKILL.md) — the SPARQL 1.1
  Protocol HTTP server.
- [`skills/helm-deploy/SKILL.md`](../../skills/helm-deploy/SKILL.md) — deploy either native
  server to Kubernetes with the secure-default Helm chart.
- [`skills/javascript-wasm/SKILL.md`](../../skills/javascript-wasm/SKILL.md) — the `@sparq-org/sparq`
  npm package.
- [`skills/python/SKILL.md`](../../skills/python/SKILL.md) — the `sparq` Python package.
- [`skills/zkrdf/SKILL.md`](../../skills/zkrdf/SKILL.md) — research-grade, unaudited BBS
  selective disclosure for open-world SPARQL answers.
- [`skills/merkle-credentials/SKILL.md`](../../skills/merkle-credentials/SKILL.md) — the
  internal, research-grade Merkle credential suite family and Noir credential-opening
  library; externally unaudited.
- [`skills/zk-result-javascript/SKILL.md`](../../skills/zk-result-javascript/SKILL.md)
  — Node successful-result proofs with bundled artifacts; research grade, not externally
  audited.
- [`skills/zk-answers/SKILL.md`](../../skills/zk-answers/SKILL.md) — Rust proof-method
  comparison and credential disclosures. Research grade and externally unaudited.
- [`skills/zk-query-javascript/SKILL.md`](../../skills/zk-query-javascript/SKILL.md) —
  Node authenticated query proofs with a local native prover; research grade, not externally
  audited.
- [`skills/verifiable-aggregate/SKILL.md`](../../skills/verifiable-aggregate/SKILL.md)
  — detached research-grade signed-commitment joint count, sum and comparison (Rust /
  Node WebAssembly).
- [`skills/vc-api/SKILL.md`](../../skills/vc-api/SKILL.md) — the opt-in credential HTTP
  test endpoint and W3C suite runner. See the [Vercel runbook](../../crates/sparq-vc/vercel/README.md).

The capability surfaces (reasoning — RDFS/OWL-RL/N3 in `sparq-reason` plus the opt-in
OWL 2 EL classifier in `sparq-reason-el`, both covered by [`skills/inference/SKILL.md`](../../skills/inference/SKILL.md)
— SHACL, full-text, vector, GeoSPARQL, streaming RSP-QL, RDFC-1.0 dataset canonicalization,
ZK query proofs, MPC, GenAI retrieval) each have their own `skills/<surface>/SKILL.md`
— the router in [`skills/SKILL.md`](../../skills/SKILL.md) enumerates them.

If your agent runtime supports the Agent Skills standard, these load via progressive disclosure
(name+description first, body on demand). If not, just read the SKILL.md files directly.

> Note: `.claude/skills/` (separate tree) holds INTERNAL skills for agents working *on* the engine's source (parsing perf, ZK circuits, etc.), not usage docs. Do not confuse the two.
