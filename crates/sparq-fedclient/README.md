<!-- sq-inzv: internal-stub README for a publish=false crate; full design lives in research/federation-client-design.md. -->
# sparq-fedclient

A streaming federation **client** for SPARQL endpoints, brTPF, TPF and the local engine.
`Federation` (feature `federate`) answers a whole SPARQL query over several endpoints as if
their data were one dataset. `Federation::query_partial` goes on without the sources that fail
and reports them. `Federation::explain` lists the steps and requests without sending any, also in
the [workbench planner](../sparq-fedclient-wasm/README.md). The
[`federate`](examples/federate.rs) example runs one query.

Below it, `select::Select` plans one basic graph pattern with FILTER, ORDER BY and LIMIT for
`sparq-fedplan`, and `Select::stream` sends the requests behind a default-deny SSRF egress guard.

`SignedHttp` sends a bearer token, or header fields such as a DPoP proof, to the private
sources they belong to and to no other URL. `tests/private_pods.rs` queries two Solid pods.

> **Internal crate — not published** to crates.io (`publish = false`). Opt-in and
> OFF by default (`fedclient`, `fedclient-adaptive`, `pattern_probe`, `federate`), native-only
> HTTP transport (never enters the wasm bundle). Early/research: no performance
> claim is asserted here — any "better than Comunica" prediction in the design record must be validated head-to-head before being stated as fact.

Architecture: [`research/federation-client-design.md`](../../research/federation-client-design.md). Planner it reuses: [`skills/federated-planning/SKILL.md`](../../skills/federated-planning/SKILL.md). Contributing: [`AGENTS.md`](../../AGENTS.md).

Correctness suite under `tests/` (gated on the `fedclient` feature; the default build compiles it to nothing) — run on the REAL path, with local `sparq-engine` evaluation as the canonical answer: result-equivalence (planner / streaming / multi-source UNION / adaptive vs. static — incl. the union-arm ADAPTIVE loop with live per-arm latency observations vs. the merged-graph oracle, sq-xw8zz — and end-to-end over a REAL in-process `sparq-server` loopback on `127.0.0.1:0`, not just the in-memory `Transport` seam), fail-closed wire & error paths (SRJ decode, brTPF binary codec, interpreter), discovery + source-adapter error paths (incl. the load-bearing SSRF egress guard: an egress attempt outside the per-endpoint allowlist scope is refused), and the one-way `sparq-core`/`sparq-engine` dependency boundary. Test QUALITY is ratcheted by `cargo-mutants` (nightly, features-on): the suite pins exact rendered sub-queries, error-variant strings, SRJ/SD parse outputs, SSRF boundary tables and native-transport observables so a mutated return value is caught, not just executed. With `pattern_probe`, `PatternProbeSession` caches bounded ASK/capped-SELECT observations per query; only exact ASK `false` prunes, while any timeout/error/budget exhaustion keeps the source and uniform fallback. Full usage is in the federated-planning skill linked above. sq-fx5id.

## License

[MIT](../../LICENSE).
