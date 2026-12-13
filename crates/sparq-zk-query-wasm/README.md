# sparq-zk-query-wasm

Research grade and not externally audited. This `publish = false` crate adapts the
query compiler and Merkle suite to JSON for the Node package. It shares lowering,
capacity selection, interpretation, code generation, request RDF, public-input
reconstruction, key derivation and issuance with the native crates.

## 🚀 Usage

The package build generates bindings from source; no WebAssembly binary is tracked.
`hostCall` handles JSON preparation operations. `verifyWith` takes JSON plus
synchronous proof, atomic challenge-store and clock callbacks. Rust checks the
stored request, reconstructs the statement, checks the catalogue key, calls the
proof verifier, checks validity again and consumes the original challenge last.
For a stored revealed-mode request, Rust also checks the disclosed issuer
Schnorr signatures before invoking the proof verifier.
The callbacks carry proof-system and storage operations; they do not evaluate queries.

The native reference bridge accepts JSON on standard input:
`cargo run -p sparq-zk-query-wasm --example host_json`.
Witness outputs contain private credential material.

The Node facade defaults to the pinned local native witness/prover backend.
Its optional WebAssembly backend proves admitted small profiles; verification
runs in Node. Native executables use explicit locations, version and digest checks,
private copies and private witness files. Catalogue keys and programs are addressed
by the Rust-derived plan hash and checked against pinned digests. Unknown plans
and mismatched keys refuse.

## ✨ Features

Portable preparation and verification ordering share the native method's host logic.
Default generation and witness rendering follow the canonical envelope consumer.
Holder binding, accepted status snapshots, validity and freshness map onto the
native typed policy and envelope features. The adapter assembles the holder's
private evidence (a holder signature over the request digest and status-list
openings against verifier-accepted snapshots); bearer requests need none.
Verifier-supplied trust members bind issuer IRIs, verification methods and keys.
Request construction, dataset assembly and authorization paths use the native
typed policy APIs. Signed credentials must contain the matching canonical root
and issuer properties and signed verification-method metadata. The default graph
uses the merged credential claims. The method exposes its verified-issuer
assertions through the reserved `vcq:verifiedIssuers` named graph.

For a covered request, the adapter verifies the detached credential against the
configured authority, scope and dataset commitment. Request admission checks the
64 KiB limit on each coverage N-Quads string before normalizing the policy.
It stores the verifier's creation time as `coverageCheckedAt` and rechecks it
when reconstructing the request. Verification reports the basis for query exactness
and includes the signed scope when coverage was validated.

## 📚 Contract

The package's [public-input layout](../../js/zk-query/README.md#public-input-layout)
is generated from the query crate's declarations and audited ABI; its drift test
fails when the documentation diverges.
The `layout` host operation checks the same coverage document limits before
planning. It audits the artifact layout without verifying the credential.

See the [package API](../../js/zk-query/README.md) and
[usage skill](../../skills/zk-query-javascript/SKILL.md).
Completeness is relative to the presented signed roots. The holder chooses those
roots unless a verifier-agreed commitment applies. Replay protection lives in
the caller's store.

## License

MIT.
