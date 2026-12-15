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
cargo test --locked --manifest-path proof-methods/Cargo.toml -p sparq-zk-answers --test answers -- --ignored --exact native_circuit_comparison native_ecdsa_lender --test-threads=1
```

The last command and the live circuit rows require the repository's pinned
`nargo`, `bb` and BN254 CRS. The example accepts a CRS directory as its first
argument, defaulting to `sparq_noir_query_crs` under the system temporary directory.
Unavailable methods print a named refusal. The bank signs the same synthetic record under each suite.
The circuit rows cover Poseidon2 Merkle and the [P-256 opening](../../crates/sparq-zk-query/README.md#w3c-ecdsa-rdfc-2019).
Set `Key::P256Rdfc` to the compressed key, put the output of `sign_p256` in `Wallet::ecdsa`
and pass both byte limits to `Circuit::prepare_ecdsa`. The adapter resolves the method
and recovers Appendix A signing bytes from the same credential used by full
disclosure and the guest. Revealed mode exposes unsalted hashes.
Q1 asks whether **any** payment was returned. It yields false for June–August 2026.
The bank asserts completeness separately. The numeric ASK yields true and SELECT returns the amount.
The zkRDF row refuses Q1 with `ZkRdf(ResultNotProvable)` because a disclosed view cannot
establish absence. It accepts the positive ASK with the amount hidden.

Each query has one request. The matrix crosses every method IRI with every
issuance suite. A missing pairing prints `UnsupportedCryptosuite`. A supported
pair can still refuse the query or require a configured proof backend.
The decision column shows the verified result kind on acceptance. Each row
uses a separate verifier so each can accept the same challenge once.
The byte column measures the entire
local presentation. In an application all methods and instances must share
one durable, atomic challenge store.

## Methods

All method names below have prefix `urn:sparq:vcq:method:`.

| IRI suffix | Rust adapter | Cryptosuites | Mode and evidence |
|---|---|---|---|
| `noir-query:v1` | `Circuit::prepare`, `Circuit::prepare_ecdsa` | `schnorr-poseidon2-merkle-2026`, `ecdsa-rdfc-2019` (P-256) | Hidden or revealed, pinned query key and plan |
| `risc0-authenticated-rdf:v5` | `ZkVm::new` | `eddsa-rdfc-2022`, `mldsa44-rdfc-2024`, `ecdsa-rdfc-2019` (P-256), `eddsa-sha256-merkle-2026` | Hidden, pinned image and succinct receipt, default graph only |
| `full-disclosure:v1` | `FullDisclosure`, `FullDisclosureMlDsa44`, `FullDisclosureEcdsa` | `eddsa-rdfc-2022`, `mldsa44-rdfc-2024`, `ecdsa-rdfc-2019` (P-256) | Disclosed, complete credentials |
| `selective-disclosure:v1` | `SelectiveDisclosure`, `SelectiveDisclosureBbs` | `ecdsa-sd-2023`, `bbs-2023` (baseline) | Disclosed, authenticated subset |
| `zkrdf:v1` | `ZkRdf` | `zkrdf-bbs-sha256-v1` only | Disclosed, BBS view with hidden terms and range proofs |
| `development-replay:v5` | `ZkVm::development` | Same as the V5 receipt method | Disclosed, native replay with the entire witness, no receipt |
| `disclosed-reevaluation:v1` | `DisclosedReevaluation` | `eddsa-rdfc-2022` | Disclosed, complete credentials and salt, re-evaluated by the verifier |
| `tee-attestation:v1` | `TeeAttestation::nitro`, `TeeAttestation::confidential_space` | `eddsa-rdfc-2022` | Hidden, enclave journal and attestation, default graph only |

`DisclosedReevaluation` and `TeeAttestation` run the V5 relation over a model
request whose nonce is the request digest, as `ZkVm` does. For TEE attestation
that digest is also the attestation nonce: the Nitro document's `nonce`, or the
second `eat_nonce` of a Confidential Space token. Evidence for one request
therefore fails under any other audience, window, query or challenge, and
`verify` accepts each challenge once. The prover needs an `Enclave` (see
`with_enclave`); the verifier needs only the platform policy. The entry's
`verificationKey` is the accepted PCR0, or the accepted image digests on
Confidential Space. Disclosed credentials answer any request, so for that
method single use rests on the challenge alone. The lower-level `verify`
functions of `sparq-vcq-tee` and `sparq-vcq-disclosed` take the model request
and consume nothing; they are building blocks, not entry points.

For ML-DSA-44, use `sign_mldsa44`, `Wallet::mldsa44` and the issuer's
`Key::MlDsa44`. Choose `VmSuite::Mldsa44Rdfc2024` for the authenticated guest.
The guest verifies signatures in hidden mode and journals the suite identifier.
The holder is a bearer. The proof uses a succinct STARK without a wrapper.

Each declaration pins one suite. The declaration's disclosure field determines
whether the method uses open-world admission. The verifier can offer the same IRI for
several suites. The local JSON presentation identifies the selected pair with
`method` and `suite`. The request digest binds the suite to each issuer key and
the result kind to each offer. Regenerate earlier requests and presentations.
Read `result_kind` from the `AnswerPresentation` returned by `verify`. Full
disclosure, circuit and V5 methods return `ResultKind::Exact` for their input
dataset. Selective disclosure and zkRDF return `ResultKind::Contained` for a
positive ASK. The JSON values are `exact` and `contained`.

To enable receipts, build the local helper with the
[guest toolchain](../../zk/sparql-evaluator/README.md). Set `RISC0_SERVER_PATH`
to the local prover for issuance. Verification needs only the trusted helper.

```sh
cargo build --locked --manifest-path zk/sparql-evaluator/Cargo.toml -p sparq-proved-evaluator --features authenticated-rdf --example answer_receipt
```

Pass the helper executable as the second demo argument and an independently
approved `pin.json` from `export_authrdf_guest` as the third. The example uses the
file's `image_id`, defaulting to the local V5 example fixture ID. The pinned
guest checks for one blank proof subject and rejects the reserved issuer
predicate in credential documents. Independently approve the guest pin before
verifying receipts.
The helper compares the pin with its embedded guest. Without an explicit helper the example looks beside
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
The shared answer format has no graph variant. Both `Circuit::prepare` and
`Circuit::prepare_ecdsa` return `Rejection::UnsupportedQuery` for CONSTRUCT
before compiling a key.

### Full and selective disclosure

These methods accept one to four credentials. They check the count before
processing credential contents and apply the V5 canonicalization work limits.
They authenticate each credential before local evaluation.
P-256 issuer and proof-scoped keys must be valid compressed SEC1 points
with prefix `02` or `03`.
They merge claims into the default graph with separate blank-node scopes and
assign each credential a fresh graph name. Only the method populates
`vcq:verifiedIssuers` with one `vcq:verifiedIssuer` edge per graph. Full disclosure
shares V5's salted commitment. All RDFC issuers use Appendix A for signature
input, including literal escapes for U+FFFE and U+FFFF. Commitments keep the
original V5 encoding. Selective disclosure commits to the sorted hashes
of **disclosed** documents with a fresh salt. The circuit retains its own commitment.

The [W3C ECDSA selective suite](https://www.w3.org/TR/vc-di-ecdsa/#test-vectors)
implementation operates on expanded RDF, P-256 and the mandatory pointer
`/issuer` (root types, issuer edge and issuer properties). It uses a fresh
proof-scoped signing key, HMAC-SHA-256 blank-node labels and tagged CBOR.
Both holder and verifier reject repeated proof-scoped keys, including across
different views. They order views by their hash and then by the authenticated
key bytes. Equal views from distinct keys are allowed.
Only the holder receives the base proof. The derived proof authenticates
mandatory statements and claims matching any query triple pattern. Selection
checks constants and repeated variables, ignoring joins and filter selectivity.
A broad pattern may disclose many statements. Patterns confined to the reserved
issuer graph need no optional claims.

The [BBS baseline](https://www.w3.org/TR/vc-di-bbs/) uses the draft-15
BLS12-381 SHA-256 byte API in `sparq-zkrdf`. It signs one message per
non-mandatory statement. The proof configuration and mandatory statements
supply the signed header. The presentation header binds the request digest.
The holder and verifier allow at most one BBS credential per authorized
issuer IRI in each presentation, even when the issuer has several keys.
The holder presents one credential for each issuer IRI in `Wallet::bbs`,
used or not, and each counts toward the limit of four. It cannot drop unused
ones cheaply, since a general SPARQL answer over the disclosed graphs does not
record which credentials it used. From several of one issuer, the holder
tries the choices first by issuer IRI, then by the hash of the canonical base
document. A SELECT takes the first choice. An ASK takes the first under which
it holds, and a failing choice moves to the next. Beyond
`sparq_zkrdf::MAX_SELECTIONS` choices it returns `Rejection::SelectionLimit`.
Variable GRAPH names can identify the resulting credential graphs.
The anonymous holder-binding and pseudonym extensions are outside this profile.

Both selective suites use RDFC-1.0 Appendix A identifiers when assigning
blank-node pseudonyms and building the proof map for the disclosed graph.
Verifiers recompute the identifiers from the disclosed RDF, escaping U+FFFE
and U+FFFF in literals. The disclosed document and its commitment keep their
existing encoding.

Both suites issue and derive with `/issuer`. This includes the issuer's entire
tree of nested blank nodes. Expanded RDF loses the origin of shared properties,
so the issuer and its descendants must have a single incoming edge when they
have properties. Named nodes below the issuer must be leaves. Derived verification
uses the signed indexes and accepts additional mandatory statements.

Both selective suites admit positive ASK queries only. A false ASK or any
SELECT yields `RequiresCompleteDataset`. FILTER expressions may use
only variables bound in every solution of their input. Both suites refuse
absence-sensitive operators such as MINUS, OPTIONAL and NOT EXISTS.
Neither disclosure method supplies zero knowledge or holder authentication.

### zkRDF

This method requires BBS by construction. Its signed term slots and proof
transcript require `zkrdf-bbs-sha256-v1`. A `bbs-2023` credential cannot supply
those slots.

Use [`sparq_zkrdf::issue`](../../crates/sparq-zkrdf/README.md) on ground N-Triples
and put the credentials in `Wallet::zkrdf`. Supply trusted `Key::Bbs` keys in
the request. The adapter orders issuer IRI, verification method IRI and key
entries by verification method IRI. Keys must be unique. Each presentation
contains one to four contributing credentials, at most one per issuer IRI.
Each view shows its credential type and the listed issuer on the same root. The
adapter passes the audience, query and limits to the native verifier and
compares the verified result and view commitment with the envelope.

The method supports positive basic graph patterns over the default graph,
including hidden joins and integer or date bounds. The verifier learns statement
positions, issuer indices, predicates, visible terms, equality patterns and bounds.
Only a true ASK is accepted. Every SELECT is refused. The commitment
covers only the holder-selected view, including its fresh
placeholders. `Options::salt` has no effect on it.
