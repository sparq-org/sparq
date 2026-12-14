---
name: zk-answers
description: Compare request-bound SPARQL answers in Rust with circuit, zkVM, full disclosure, ECDSA selective disclosure and zkRDF methods.
---

# SPARQL answer methods

Research grade and externally unaudited. Use the detached
[`sparq-zk-answers` crate](../../proof-methods/answers/README.md) for a local
typed comparison. It uses the existing proof backends and a JSON presentation.
The interface does not implement JSON-LD transport or OpenID exchange.

## Run

```sh
cargo run --locked --manifest-path proof-methods/Cargo.toml -p sparq-zk-answers --example answers
```

See [the lender fixture](../../proof-methods/answers/examples/answers/scenario.rs)
for issuer setup, synthetic data, a query-specific circuit key, and a test store.
The example accepts positional paths to the CRS directory, local receipt helper
and approved guest pin in that order. See the crate README for the toolchains.

## Use the common verifier

Construct a trusted `Request` with the original query, issuer keys and verification
method IRIs, modes, and one `ProofMethod::declaration()` per allowed IRI.
Generate a fresh random challenge, set the audience, set the byte and SELECT row
limits and use a half-open validity window in Unix seconds. This bearer profile
rejects a nonempty `required_checks`. Store the request before giving it to a holder.

```rust
use sparq_zk_answers::{Answer, Options, Outcome, ProofMethod, Request, Verifier, Wallet, prove, verify};

fn exchange(
    method: &dyn ProofMethod,
    stored: &Request,
    wallet: &Wallet,
    state: &Verifier<'_>,
) -> Outcome<Answer> {
    let options = Options { now: state.now, salt: None };
    let presentation = prove(method, stored, wallet, &options)?;
    let accepted = verify(method, stored, &presentation.encode(), state)?;
    Ok(accepted.result)
}
```

Resolve the adapter and its verification key or image ID from local policy.
Pass the original presentation bytes to `verify`. Configure the verifier's clock,
its expected audience and one durable atomic `ChallengeStore` shared across methods
and instances. Use `Options::salt` only to reopen an agreed commitment. The
evidence hooks on the trait alone do not implement the protocol checks.

- `FullDisclosure` and `ZkVm::new` read `Wallet::ed25519`. Use `sign_ed25519` on
  RDF triples with a `sparq_vc::SigningKey`. Only the default graph is available
  to the guest. `ZkVm::development()` discloses the full witness for native replay.
- `Circuit::prepare` takes a compiler, query, bounds and hidden or revealed mode.
  Put Poseidon2 Merkle credentials in `Wallet::circuit`. For the research-grade,
  externally unaudited P-256 opening, use `Circuit::prepare_ecdsa` with the same
  arguments plus `EcdsaBounds`. Add `ecdsa::Credential` to `Wallet::ecdsa` and
  pin the compressed SEC1 key as `Key::EcdsaRdfc2019`. The lender example
  signs the complete RDFC document and proof configuration. Revealed mode
  publishes both unsalted hashes, the key and the signature.
- `SelectiveDisclosure` reads `Wallet::selective`. Use `sd::issue` with a P-256 key
  and pin its compressed SEC1 public key. Keep the base proof private. For
  direct bridge use, pass `&sd::EcdsaSd2023` to
  `sparq_zk::vc_bridge_sd::verify_disclosed_proof` with decoded derived CBOR
  bytes, expanded RDF and the independently resolved issuer key.
- `ZkRdf` reads `Wallet::zkrdf`. Use [`sparq_zkrdf::issue`](../zkrdf/SKILL.md)
  for ground N-Triples. Pin each issuer's validated G2 key with `Key::Bbs`,
  offer `ZkRdf.declaration()` and allow `Mode::Disclosed`. Use the same
  `exchange` function with `&ZkRdf`. The adapter passes the request digest as
  the inner challenge. The commitment covers only the selected view, including
  hidden-term placeholders. Leave `Options::salt` unset.

Use positive basic graph patterns and numeric comparisons for comparisons across
methods. `SelectiveDisclosure` releases mandatory issuer information and statements
matching any triple pattern before joins and filters. Results describe only the
disclosed claims. Hidden claims may add solutions. Expect
`Rejection::RequiresCompleteDataset` for a false ASK, empty SELECT or a query
requiring evidence of absence. Never interpret a refusal as a negative answer.

`ZkRdf` accepts a single basic graph pattern with optional integer or date
bounds. The verifier sees the masked statements and tested bounds. The lender
demo's positive ASK hides the amount. Q1 yields
`Rejection::ZkRdf(sparq_zkrdf::Error::FalseAsk)`. Empty SELECT yields
`ZkRdf(NoSolutions)`. Both are open-world refusals. The common verifier also
rejects absence-sensitive algebra with `RequiresCompleteDataset`.
