# sparq-zk-answers

Research grade and externally unaudited. This unpublished Rust crate compares
proof methods for the [answer specification](../../site/specs/zksparql-answers.typ).
The existing circuit and guest keep their own protocols. The comparison uses a
typed request and a local JSON presentation. JSON-LD and OpenID transport are
outside this profile.

## Run the lender comparison

```sh
cargo run --locked --manifest-path proof-methods/Cargo.toml -p sparq-zk-answers --example answers
cargo test --locked --manifest-path proof-methods/Cargo.toml -p sparq-zk-answers
cargo test --locked --manifest-path proof-methods/Cargo.toml -p sparq-zk-answers --test answers native_ecdsa_lender -- --ignored --exact
```

The last command and the live circuit row require the repository's pinned
`nargo`, `bb` and BN254 CRS. The example accepts a CRS directory as its first
argument, defaulting to `sparq_noir_query_crs` under the system temporary directory.
Unavailable methods print a named refusal. The bank signs the same synthetic record under each suite.
The circuit row uses the [P-256 opening](../../crates/sparq-zk-query/README.md#w3c-ecdsa-rdfc-2019).
Set `Key::EcdsaRdfc2019` to the compressed key, put the complete credential in `Wallet::ecdsa`
and pass both byte limits to `Circuit::prepare_ecdsa`. Revealed mode exposes unsalted hashes.
Q1 asks whether **any** payment was returned. It yields false for June–August 2026.
The bank asserts completeness separately. The numeric ASK yields true and SELECT returns the amount.
The zkRDF row refuses Q1 with `ZkRdf(FalseAsk)` because a disclosed view cannot
establish absence. It accepts the positive ASK with the amount hidden.

Each query has one request. Each row models a separate verifier experiment so
each can accept the same challenge once. The byte column measures the entire
local presentation. In an application all methods and instances must share
one durable, atomic challenge store.

## Methods

All method names below have prefix `urn:sparq:vcq:method:`.

| IRI suffix | Rust adapter | Mode and evidence |
|---|---|---|
| `noir-query:v1` | `Circuit::prepare` or `Circuit::prepare_ecdsa` | Hidden or revealed, pinned plan and key, Poseidon2 Merkle or `ecdsa-rdfc-2019` |
| `risc0-authenticated-rdf:v5` | `ZkVm::new` | Hidden, pinned image and succinct receipt, default graph only |
| `full-disclosure:v1` | `FullDisclosure` | Disclosed, complete `eddsa-rdfc-2022` credentials |
| `selective-disclosure:v1` | `SelectiveDisclosure` | Disclosed, derived `ecdsa-sd-2023` statements |
| `zkrdf:v1` | `ZkRdf` | Disclosed, BBS-authenticated view with hidden terms and range proofs |
| `development-replay:v5` | `ZkVm::development` | Disclosed, native guest relation replay with the entire witness, no receipt |

To enable receipts, build the local helper with the
[guest toolchain](../../zk/sparql-evaluator/README.md). Set `RISC0_SERVER_PATH`
to the local prover for issuance. Verification needs only the trusted helper.

```sh
cargo build --locked --manifest-path zk/sparql-evaluator/Cargo.toml -p sparq-proved-evaluator --features authenticated-rdf --example answer_receipt
```

Pass the helper executable as the second demo argument and an independently
approved `pin.json` from `export_authrdf_guest` as the third. The example uses the
file's `image_id`, defaulting to the published V5 fixture ID. The helper compares
it with its embedded guest. Without an explicit helper the example looks beside
the executable and also runs the separate development row.

## Verification contract

Use [the Rust guide](../../skills/zk-answers/SKILL.md) and the
[shared fixture](examples/answers/scenario.rs) to construct a wallet and request.
Call `prove` and `verify` with a trusted local `ProofMethod`. The latter checks the
encoded size before parsing, the SHA-256 digest of RDFC-1.0 request RDF, validity
window, challenge, audience, method, key and parameters, optional commitment,
mode, result form and row bound. It checks the evidence and time before consuming
the challenge. The circuit checks revealed signatures through its native verifier.
The outer digest serves as the circuit and zkRDF challenge and the guest's nonce.
The circuit uses its compiled verification key and a digest of plan and bounds.
The guest pin contains eight little-endian image ID words. The disclosure
methods use the request's issuer keys directly and an empty method key.

The profile takes issuer keys directly. It supports bearer credentials and
rejects additional required checks. ASK and unordered SELECT use a restricted
SPARQL fragment with basic patterns, joins, unions and comparisons. SELECT cells
are RDF term strings or null. Backend admission and capacity limits also apply.

### Full disclosure and ECDSA selective disclosure

These methods authenticate each credential before local evaluation.
They merge claims into the default graph with separate blank-node scopes and
assign each credential a fresh graph name. Only the method populates
`vcq:verifiedIssuers` with one `vcq:verifiedIssuer` edge per graph. Full disclosure
shares V5's salted commitment. Selective disclosure commits to the sorted hashes
of **disclosed** documents with a fresh salt. The circuit retains its own commitment.

The [W3C selective suite](https://www.w3.org/TR/vc-di-ecdsa/#test-vectors)
implementation operates on expanded RDF, P-256 and the mandatory pointer
`/issuer` (root types, issuer edge and issuer properties). It uses a fresh
proof-scoped signing key, HMAC-SHA-256 blank-node labels and tagged CBOR.
Only the holder receives the base proof. The derived proof authenticates
mandatory statements and claims matching any query triple pattern. Selection
checks constants and repeated variables, ignoring joins and filter selectivity.
A broad pattern may disclose many statements. Patterns confined to the reserved
issuer graph need no optional claims.

Answers hold over the disclosed claims only. The unknown remainder is open
world. A nonempty SELECT can omit other solutions. This method refuses negative
ASK answers, empty SELECT results and absence-sensitive algebra such as MINUS,
OPTIONAL, NOT EXISTS and aggregation with `RequiresCompleteDataset`. Neither
disclosure method supplies zero knowledge or holder authentication.

### zkRDF

Use [`sparq_zkrdf::issue`](../../crates/sparq-zkrdf/README.md) on ground N-Triples
and put the credentials in `Wallet::zkrdf`. Supply trusted `Key::Bbs` keys in
the request. The adapter orders these keys by verification method IRI for the
view's issuer indices. It passes the audience, query and limits to the native
verifier and compares the verified result and view commitment with the envelope.

The method supports positive basic graph patterns over the default graph,
including hidden joins and integer or date bounds. The verifier learns statement
positions, issuer indices, predicates, visible terms, equality patterns and bounds.
SELECT preserves the projected bag over the holder-selected view. Hidden claims
can add solutions. The commitment covers only that view, including its fresh
placeholders. `Options::salt` has no effect on it.
