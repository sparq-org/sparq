# Run one OpenID4VP query on loopback

Research grade and externally unaudited ([audit scope](https://github.com/sparq-org/sparq/issues/8453)).
Use only the generated synthetic fixture in a trusted local process. No account,
credential store, discovery service or public listener is involved.

From the repository root with Node 24.2 or newer, the pinned Rust toolchain
and the wasm-bindgen CLI matching Cargo.lock, run

```sh
export SPARQ_PQ_CROSS="$(mktemp -d)"
demo=crates/sparq-zk-exact-wasm/examples/openid4vp
cargo build --locked --release --target wasm32-unknown-unknown -p sparq-zk-exact-wasm
wasm-bindgen --target nodejs --out-dir "$SPARQ_PQ_CROSS/pkg" \
  "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/sparq_zk_exact_wasm.wasm"
cargo run --locked --release -p sparq-zk-exact-wasm --example cross -- write "$SPARQ_PQ_CROSS"
node "$demo/local.mjs" "$SPARQ_PQ_CROSS"
node "$demo/local.mjs" "$SPARQ_PQ_CROSS" bound-select
node "$demo/local.mjs" "$SPARQ_PQ_CROSS" pair-select
node --test "$demo/profile.test.mjs" "$demo/local.test.mjs"
```

Each invocation prints the synthetic query and consent preview, then the accepted
result and count of consumed challenges. It waits for the wallet's scheduled
release second. A slow machine can miss the slot. The transport tests alone
run with `node --test "$demo/profile.test.mjs"` without building Rust.

## What crosses the socket

The [profile](../../../../site/specs/zksparql-answers-oid4vp.typ) defines
the DCQL mapping. GET /request is a local handoff of form-encoded authorization
parameters. Both roles know the local-shop client ID and ephemeral loopback
callback in advance. The holder restores challenge from nonce and domain from
client_id before HolderRequest.read. The wallet previews the query, issuer,
credential count and result before the scripted consent decision.

- The default ASK uses the first [cross fixture](../cross.rs) and consents only to a true answer.
- The bound-select command uses the second fixture. The verifier retains its
  validity and holder checks and computes the accepted status digest from the
  fixture. The wallet supplies the synthetic holder seed and local revocation
  snapshot through the existing wallet APIs. No status URL is fetched.
  The demo consents to a holder-bound SELECT result. The two UNION branches
  intentionally disclose the synthetic birth date and amount. The test compares
  both typed RDF terms with the fixture and the entire result with the preview.
- The pair-select command uses the public issueCredentials API to generate four
  synthetic licences in one registry. The verifier requests exactly two
  credentials. The wallet selects the first two and retains the registry
  minimum of four. The answer contains the amounts 5 and 7. A single DCQL
  query still returns one presentation because the query runs on the selected
  credentials together.

POST /answer uses direct_post with
state and a single object in vp_token.answer. Only the verifier sees the
session and only its original VerifierRequest can credit that session.

Sorting object names recursively restores the exact method's canonical JSON
subset after nesting. Both senders check byte equality. The verifier applies
the stored request's presentation budget to canonical bytes independently of
the form limit. The wrapper accepts only the field shapes and JSON serialization
emitted here. It handles neither arbitrary OpenID clients nor general JSON-LD.

The in-memory acceptance store lasts one run and the
shared process trusts local traffic. These assumptions exclude deployment,
durable replay handling and external wallets. See the [wallet documentation](../../README.md)
for the method's limitations and application responsibilities.

## Sizing a SELECT result

The checked fixture defaults to one result for ASK. For
`SELECT ?p WHERE { ?s ?p ?v }`, the same document has 15 distinct triples
and therefore 15 result occurrences, including repeated predicates.
With maxResults set to eight, explainTemplate admits the scan and reserves
eight result rows. Admission checks the public plan before the wallet sees
the data. The [exact query rules](../../../../skills/zk-answers/references/exact-queries.md)
require the complete bag and forbid truncation. The test compares the public
plan with the fixture count without asking the wallet to present it.
