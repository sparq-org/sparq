<!-- sq-inzv: internal-stub README for a publish=false crate; full posture lives in skills/mpc/SKILL.md + PLAN.md. -->
# sparq-mpc

Honest-majority Shamir MPC over federated SPARQL (research question RQ2) provides secret sharing, authenticated
MAC shares, hidden-value joins, robust reconstruction, and transports. The fully oblivious join and hidden-key
DISTINCT accept every canonical field key (`0 <= key < 2^61 - 1`), including every `encode_term` output.
Disclosed-key sorts (`Coordinator::sort`) send each party one `Message::SwapLayer` frame per comparator layer.

`three_party` is a separate engine for sums, counts and thresholds over joins: three parties over TCP, any number of
data holders, no dealer, with an experimental, unreviewed option for checks. `examples/three_party.rs` runs a SPARQL
query, and [`sparq-mpc-wasm`](../sparq-mpc-wasm/README.md) shows a whole run in one browser tab.

> **Internal crate — not published** to crates.io (`publish = false`).
> **No security guarantee — research-grade and externally unaudited (`sq-qhy4`).**
> Honest-majority, **semi-honest only** — NOT malicious security, NOT
> dishonest-majority. <!-- privacy-claims-allow: NEGATIVE/scoped — denies malicious + dishonest-majority security; sq-qhy4 pending -->
> The ZK verifier it composes with is not externally signed off (`sq-qhy4`
> pending), and the collaborative ZK proof is a stub (`NotYetImplemented`). Nothing
> here is a production security claim.

Per-protocol trust-model annotations (opt-in `secprop-annotations`):
[`ontologies/secprop-mpc-methods.ttl`](./ontologies/secprop-mpc-methods.ttl).

Plan: [`PLAN.md`](./PLAN.md). How-to: [`skills/mpc/SKILL.md`](../../skills/mpc/SKILL.md).
Design: [`research/mpc-zkp-research-and-architecture.md`](../../research/mpc-zkp-research-and-architecture.md); three-party engine: [`research/mpc-three-party-engine.md`](../../research/mpc-three-party-engine.md).
Contributing: [`AGENTS.md`](../../AGENTS.md).

## License

[MIT](../../LICENSE).
