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
node --test "$demo/profile.test.mjs" "$demo/local.test.mjs"
```

The example prints the synthetic query and consent preview, then the accepted
answer and count of consumed challenges. It waits for the wallet's scheduled
release second. A slow machine can miss the slot. The transport tests alone
run with `node --test "$demo/profile.test.mjs"` without building Rust.

## What crosses the socket

The [profile](../../../../site/specs/zksparql-answers-oid4vp.typ) defines
the DCQL mapping. GET /request is a local handoff of form-encoded authorization
parameters. Both roles know the local-shop client ID and ephemeral loopback
callback in advance. The holder restores challenge from nonce and domain from
client_id before HolderRequest.read. The wallet imports the first synthetic
licence from the [cross example](../cross.rs) and previews the ASK answer.
The demo consents only to a true answer. POST /answer uses direct_post with
state and a single object in vp_token.answer. Only the verifier sees the
session and only its original VerifierRequest can credit that session.

Sorting object names recursively restores the exact method's canonical JSON
subset after nesting. Both senders check byte equality. The verifier applies
the stored request's presentation budget to canonical bytes independently of
the form limit. The wrapper accepts only the field shapes and JSON serialization
emitted here. It handles neither arbitrary OpenID clients nor general JSON-LD.

The HTTP test covers one unbound ASK. The transport tests also cover the
holderBinding flag. The in-memory acceptance store lasts one run and the
shared process trusts local traffic. These assumptions exclude deployment,
durable replay handling and external wallets. See the [wallet documentation](../../README.md)
for the method's limitations and application responsibilities.
