---
name: zk-answers
description: Compare request-bound SPARQL answers in Rust with circuit, zkVM, full disclosure, ECDSA and BBS selective disclosure and zkRDF methods.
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

Run `proof-methods/bench-issuance.sh` for the
[licence comparison](../../proof-methods/README.md#one-driving-licence-across-issuance-methods).
The zkVM comparison has executor checks for all seven shared V5 suites.
No receipt has been produced for this comparison. The host selects a larger
session limit for BBS pairing checks with `authenticated_rdf::session_limit`.
Set `SPARQ_RECEIPT_HELPER` for real receipts (unset by default) and
`SPARQ_GUEST_PIN` for a reviewed pin (default local fixture). `SPARQ_CRS`
defaults to the temporary directory's `sparq_noir_query_crs`. `SKIP_CIRCUIT=1`
disables circuit runs. Each marker carries JSON including any refusal.
Accepted rows include the verified method IRI in `method` and the verified
`result_kind`. The driver shares one challenge store across the run.

See [the lender fixture](../../proof-methods/answers/examples/answers/scenario.rs)
for issuer setup, synthetic data, a query-specific circuit key, and a test store.
The example accepts positional paths to the CRS directory, local receipt helper
and approved guest pin in that order. Check the [demo pin](../../zk/sparql-evaluator/fixtures/answers-authrdf-pin.json)
against the approved V5 export after changes to the shared graph encoder,
including Appendix A escaping. Earlier receipts remain tied to their original
images. See the crate README for the toolchains.

## Use the common verifier

Construct a trusted `Request` with the original query, issuer keys and verification
method IRIs, modes and the allowed `ProofMethod::declaration()` entries.
[VCQ-REQ-14](../../site/specs/zksparql-answers.typ) permits each method IRI
only once per request, and `Request::digest` refuses a repeated IRI with
`Rejection::InvalidRequest`. Offer `FullDisclosure` and
`FullDisclosureEcdsa` in separate requests because both use `full-disclosure:v4`.
A request with an agreed `commitment` may offer only `ResultKind::Exact`
methods and is refused the same way otherwise.

Choose the trusted adapter matching both `method` and `suite` in the local presentation.

Write the query in SPARQL 1.2. A `VERSION` other than `"1.2"`, or
`MINUS` inside `EXISTS` or `NOT EXISTS`, returns `Rejection::UnsupportedQuery`.
So does `EXISTS` together with `GRAPH` in the zkVM, re-evaluation and TEE methods;
`MINUS` or full disclosure covers such a query.

Generate a fresh random challenge, set the audience, set the byte and SELECT row
limits and use a validity window in Unix seconds, both ends included. This bearer profile
rejects a nonempty `required_checks`. Store the request before giving it to a holder.

```rust
use sparq_zk_answers::{Answer, Options, Outcome, ProofMethod, Request, ResultKind, Verifier, Wallet, prove, verify};

fn exchange(
    method: &dyn ProofMethod,
    stored: &Request,
    wallet: &Wallet,
    state: &Verifier<'_>,
) -> Outcome<(ResultKind, Answer)> {
    let options = Options { now: state.now, salt: None };
    let presentation = prove(method, stored, wallet, &options)?;
    let accepted = verify(method, stored, &presentation.encode(), state)?;
    Ok((accepted.result_kind, accepted.result))
}
```

The request digest binds each offer's `result_kind`. Regenerate earlier requests
and presentations. Full disclosure, circuit and V5 methods return
`ResultKind::Exact` for the chosen dataset except under ECDSA SD. All
ECDSA SD methods, selective disclosure, `ZkRdf` and `ZkRdfAskV3` return
`ResultKind::Contained` for true ASK only. Use `ZkRdfMatches` or `ZkRdfTypedMatches` for
`ResultKind::AuthenticatedMatches` on nonempty SELECT or CONSTRUCT.

Resolve the adapter and its verification key or image ID from local policy.
Pass the original presentation bytes to `verify`. Configure the verifier's clock,
its expected audience and one durable atomic `ChallengeStore` shared across methods
and instances. Use `Options::salt` only to reopen an agreed commitment. The
evidence hooks on the trait alone do not implement the protocol checks.

Full disclosure, disclosed re-evaluation, TEE and zkVM share
[canonical SELECT answers](../zk-query-proofs/references/authenticated-rdf-model.md#select-results).
An absent time zone means UTC. Bags sort by projected terms and use bounded
RDFC-1.0 only for blank-node ties. Read `_:b0`, `_:b1`, … as first occurrences
in final row and column order. With `ORDER BY` in the underlying evaluator,
rows tied on every key and differing only in blank nodes reveal the order of
the credential's own labels. `verify` rejects malformed tables with
`Rejection::ResultForm`. The circuit keeps its own blank numbering and both
zkRDF matches profiles keep their N-Triples string order.

- `FullDisclosure` and `ZkVm::new` read `Wallet::ed25519`. Use `sign_ed25519` on
   RDF triples with a `sparq_vc::SigningKey`. Full disclosure needs at least one
   `cred:credentialSubject` on the credential root for every suite. `GRAPH`
   reads the credential graphs, whose names are blank nodes, and
   `vcq:verifiedIssuers`. `ZkVm::development()` uses public evidence for replay.
- `DisclosedReevaluation` (`disclosed-reevaluation:v2`) and `TeeAttestation`
  (`tee-attestation:v2`) default to `Wallet::ed25519`. Like `ZkVm`, both
  support all seven V5 suites and use `request.digest()?` as the V5 nonce.
  Use `DisclosedReevaluation.with_suite(suite)` for public evidence and
  `TeeAttestation::confidential_space(policy)?.with_suite(suite)` or
  `TeeAttestation::nitro(root, pcr0, max_age_ms)?.with_suite(suite)` for
  private evaluation. Both constructors return `Err(Rejection::InvalidRequest)`
  for a `maxAge` outside `MAX_AGE_RANGE_MS` (1 to 600000 ms). On Confidential
  Space, a launch that overrides the command or the environment is refused. The prover also
  needs `.with_enclave(Box::new(enclave))`, an `Enclave` that runs one
  `EnclaveRequest` and returns its `EnclaveResponse`. Without one, `prove`
  returns `Rejection::BackendUnavailable`. Use the common `verify` above
  for audience, window and single-use challenge checks. The lower-level TEE
  and disclosed verifiers only see the V5 request.
- For the draft `mldsa44-rdfc-2024`, issue with
  `sign_mldsa44(&triples, method, &key)?` using a `sparq_vc::MlDsa44SigningKey`.
  Store the split credential in `Wallet::mldsa44`. Authorize its issuer and
  method with `Key::MlDsa44(Box::new(key.verifying_key()))`. Offer
  `FullDisclosureMlDsa44` or use `.with_suite(VmSuite::Mldsa44Rdfc2024)`
  for receipts and replay. The V5 journal names the suite. Approve a new guest
  pin for this journal format. These methods use bearer credentials.
- For P-256 `ecdsa-rdfc-2019`, put `sign_p256(&triples, method, &key)?` in
  `Wallet::ecdsa` and pin the compressed SEC1 bytes with `Key::P256Rdfc`.
  Offer `FullDisclosureEcdsa` or configure the receipt or replay adapter with
  `.with_suite(VmSuite::EcdsaRdfc2019)`. The verifier pins the suite per key.
- For compact ES256 use `Key::Es256` with a compressed P-256 key. Import
  `verify_vc_jwt(compact, &request.issuer_policy(VmSuite::VcJwtEs256))`
  or issue with `sign_vc_jwt(payload, method, &key)` into `Wallet::vc_jwt`.
  Offer `FullDisclosureVcJwt`. Use an array with only the VC v2 context and
  absolute IRIs for custom properties. The protected header carries `typ`
  equal to `vc+jwt`, `alg` equal to `ES256` and an authorized IRI `kid`.
  The profile rejects `typ: application/vc+jwt`, `aud` and `nbf`. It type-checks
  `iat` without mapping it to RDF. A signed integer `exp` in Unix seconds
  yields a UTC `xsd:dateTime` on the credential's `validUntil` predicate.
  An existing `validUntil` must denote that same instant. Use a FILTER to
  test expiry against a chosen instant. V5 performs no clock check.
- Offer `FullDisclosureEcdsaSd` or `FullDisclosureBbs` with the same base
  credentials as the selective adapters. Select `VmSuite::EcdsaSd2023` or
  `VmSuite::Bbs2023` for V5. The TEE and receipt adapters read private base
  proofs. Disclosed re-evaluation and development replay derive public proofs
  selecting all statements. The verifier checks zero hidden BBS messages and
  the request digest in the presentation header. ECDSA SD leaves the optional
  statement count unsigned.
- For direct V5 tests, use `wallet.private_credentials(suite)?` inside the
  private evaluator and `wallet.disclosed_credentials(suite, &request.digest()?)?`
  for public evidence. Keep base proofs private.
- All RDFC signers apply Appendix A for blank-node hashing and signature input.
  Reissue credentials signed with unescaped U+FFFE or U+FFFF literals. The salted
  commitment covers the signed hashes.
- For `FullDisclosureMerkle` and the V5 Merkle suite, use `VmSuite::EddsaSha256Merkle2026`,
  `Key::Ed25519Merkle` and `Wallet::merkle`. Issue with
  `sparq_proved_evaluator_model::merkle_suite::issue` and a fresh tree salt.
- `Circuit::prepare` takes a compiler, query, bounds and hidden or revealed mode.
  Use SELECT or ASK. This adapter returns `Rejection::UnsupportedQuery` for
  CONSTRUCT before compiling a key.
  Put Poseidon2 Merkle credentials in `Wallet::circuit`. For the research-grade,
  externally unaudited P-256 opening, use `Circuit::prepare_ecdsa` with the same
  arguments plus `EcdsaBounds`. Use the same `Wallet::ecdsa` credentials and
  `Key::P256Rdfc` entries as full disclosure and the V5 guest. The lender example
  signs the complete RDFC document and proof configuration. Revealed mode
  publishes both unsalted hashes, the key and the signature.
  Keep credentials in presentation order. Each root needs an issuer IRI and
  at least one `cred:credentialSubject`. Omit `vcq:verifiedIssuer` throughout.
  Repeating the issuer IRI and canonical document yields `Rejection::Credential`
  even with a fresh Merkle salt or a different ECDSA proof creation time.
- `SelectiveDisclosure` reads `Wallet::selective`. Use `sd::issue` with a P-256 key
  and pin its compressed SEC1 public key as `Key::P256`. Keep the base proof private. For
  each base proof, present at most one view. The holder and verifier check the
  proof-scoped key and order views by hash, then by key bytes. For direct
  bridge use, pass `&sd::EcdsaSd2023` to
  `sparq_zk::vc_bridge_sd::verify_disclosed_proof` with decoded derived CBOR
  bytes, expanded RDF and the independently resolved issuer key.
- `SelectiveDisclosureBbs` reads `Wallet::bbs`. Use
  `sd::issue_bbs(&triples, method, None, &secret)?` with a
  `sparq_zkrdf::bbs::SecretKey` and trust `Key::Bbs2023(secret.public_key())`.
  For direct use, call
  `base.derive_bbs(&digest, select)` and verify with
  `sd::Bbs2023 { presentation_header: &digest }` and the independently
  authorized compressed G2 key. Obtain the digest from the stored request.
  Present at most one BBS credential per authorized issuer IRI, even across
  different keys. The holder presents one for each issuer IRI in
  `Wallet::bbs`, used or not, and each counts toward four: the SPARQL answer
  does not record which credentials it used. From several of one issuer, it
  tries the choices first by issuer IRI, then by the hash of the canonical base
  document. A SELECT takes the first choice. An ASK takes the first under which
  it holds, and a failing choice moves to the next. Beyond
  `sparq_zkrdf::MAX_SELECTIONS` choices it returns `Rejection::SelectionLimit`.
  Both selective suites allow variable GRAPH names.
- Full and selective disclosure accept one to four credentials. Both selective
  adapters use bounded RDFC-1.0 for documents and proof configurations.
- Both adapters compute the proof map using Appendix A identifiers for the
  disclosed graph. Pass the disclosed triples directly to the verifier. It
  recomputes the identifiers independently of the document's blank-node labels.
- Both selective suites require `mandatoryPointers == ["/issuer"]` for issuance,
  derivation and private base proof verification. Nested issuer blank
  nodes are mandatory. Use a tree with no shared property-bearing nodes and
  only leaf IRIs below the issuer. Public verification uses the issuer-authenticated
  mandatory indexes, which can include other statements.
- `ZkRdf` requires its own BBS term slots by construction and reads `Wallet::zkrdf`. Use [`sparq_zkrdf::issue`](../zkrdf/SKILL.md)
  for ground N-Triples. Pin each issuer's validated G2 key with `Key::Bbs`,
  offer `ZkRdf.declaration()` and allow `Mode::Disclosed`. Use the same
  `exchange` function with `&ZkRdf`. The adapter passes the request digest as
  the inner challenge. Use distinct keys. Present one to four contributing
  credentials, at most one per issuer IRI. Unused wallet entries do not count.
  For ASK v3 and matches the holder checks each credential's profile, key and
  mandatory issuer statements against the offer. Each issuer choice
  must satisfy the requested holder policy. A failed search within
  `sparq_zkrdf::MAX_SELECTIONS` issuer choices returns
  `Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable)`.
  Each contributing view must show the
  credential type and the authorized issuer IRI on one root. The commitment
  covers only the selected view, including hidden-term placeholders.
  Leave `Options::salt` unset.

Use a positive ASK over a basic graph pattern with integer comparisons for
cross-method comparisons. Both selective adapters release mandatory issuer
information and statements matching any triple pattern before joins and filters.
In a selective FILTER, use only variables bound in every input solution.
For a UNION, both branches must bind each variable used by an outer FILTER.
A false ASK yields `Rejection::RequiresCompleteDataset` for selective disclosure
and `Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable)` for zkRDF, the
specification's `RESULT_NOT_PROVABLE_ERROR`. Treat each refusal as a failure
to establish the answer.

Offer `ZkRdf.declaration()` for true ASK and check `ResultKind::Contained`.
Both ASK profiles require a basic graph pattern with optional integer or
date comparisons and no modifiers. For nonempty SELECT or CONSTRUCT sign
the ground N-Triples with `sparq_zkrdf::Profile::Matches.issue(&issuer, triples)?`,
store the credential in `Wallet::zkrdf`, authorize
`Key::BbsMatches(issuer.public_key())` and offer `ZkRdfMatches.declaration()`.
Pass `&ZkRdfMatches` at both ends and check `ResultKind::AuthenticatedMatches`.
Each returned match is authenticated. Added facts can change the overall answer.
Use bound variables or `*` for SELECT. Only SELECT supports DISTINCT and GROUP BY.
Read `Answer::Select { variables, rows }` as projected RDF terms. CONSTRUCT
reveals all named bindings and returns sorted default-graph triples in
`Answer::Construct { nquads }`. The holder slices in lexical N-Triples
projection order, using all named bindings for CONSTRUCT. Only matches add
unsigned integers and zoned timestamps to the two ASK comparison domains.
See [the native profile](../zkrdf/SKILL.md) for accepted
terms, positive patterns and limits.

For typed FILTER constants such as
`xsd:integer("18"^^xsd:unsignedByte)`, bind the `xsd:` prefix and use
`sparq_zkrdf::Profile::TypedMatches.issue(&issuer, triples)?`.
Authorize `Key::BbsTypedMatches(issuer.public_key())`, offer
`ZkRdfTypedMatches.declaration()` with `Mode::Hidden` and pass
`&ZkRdfTypedMatches` at both ends. Check `ResultKind::AuthenticatedMatches`. The holder can also use
`ZkRdfTypedMatches.available()` or `ZkRdfTypedMatches.separate_masks()`.
Keep the verifier and offer fixed. This method accepts integer widening
and whole-second zoned timestamp casts that preserve the instant.
Typed bounds and query-only VALUES or static BIND inputs accept end-of-day
midnight. The request keeps the original spelling. A variable in a signed
triple in the active arm still requires a timestamp that round-trips.
Query-only integer inputs use the constant rules, including subtype
checks. The result retains each original RDF spelling.
Its credentials, key entries and proofs are separate from `ZkRdfMatches`.
Regenerate requests and presentations when changing the offer.

By default the holder refuses rows missing an OPTIONAL witness or a
provable comparison operand. To allow the holder to omit these rows,
pass `&ZkRdfMatches.available()` to `prove`. Keep the original offer and
pass `&ZkRdfMatches` to `verify`. The answer must still be nonempty and
fill any positive LIMIT. When a SELECT bag cannot be proved, the holder
may try one match per tuple for queries without GROUP BY or LIMIT.

With ordinary or available matches, projecting a signed position can
reveal its join partners in another row. Equal hidden terms share a
placeholder. To limit both disclosures, pass `&ZkRdfMatches.separate_masks()`
to `prove` only. This also allows the omissions above. Two rows can use the
same signed statement only if they agree which of its terms are public.
Independent hidden bindings stay separate, even when equal. This may cost
more range proofs. Required joins and credential roots remain linked.
Without LIMIT the holder adds tuples in projection order and skips one that
conflicts with every choice of witnesses for the earlier ones. With LIMIT it
proves the first full slice in projection order that fits the byte cap. For
that answer it minimises the views, then the encoded bytes, then the shown
statements. The [search limits](../zkrdf/SKILL.md) apply within a proof.
The verifier slices the view in the same lexical projection order. Tied
witnesses can differ. At a LIMIT boundary the holder may use other
occurrences of the same tuple without replacement. Left-only OPTIONAL
combinations of signed facts never contribute to a verified result.

Original `ZkRdf` uses compact JSON, allows a zero result limit, presents
all matching witnesses in its chosen credentials and refuses incomparable
operands, including issuer IRIs in wildcard comparisons. Keep `Key::Bbs`
for original credentials. For one witness issue with
`sparq_zkrdf::Profile::AskV3.issue(&issuer, triples)?`, authorize
`Key::BbsAskV3(issuer.public_key())`, offer `ZkRdfAskV3.declaration()`
and pass `&ZkRdfAskV3` at both ends. It requires a positive limit, skips
unsupported operands, refuses literals with a base direction and returns
`ResultKind::Contained`. The signing domains are separate.
Single-witness credentials from PR #7604 used an earlier header and
cannot verify under ASK v3. Reissue them with `Profile::AskV3.issue`,
authorize `Key::BbsAskV3` and replace the offer with `ZkRdfAskV3`.
Regenerate requests and presentations for any offer that changed,
even when another method answered. Original ASK and matches credentials
need no reissuance for this change.

For `typed-v1`, upgrade both endpoints together and regenerate affected
presentations. Earlier holders could skip a public end-of-day timestamp
or a noncanonical integer in VALUES or BIND. For example, midnight at the
end of a day and at the start of the next can both contribute the same
projected row. Both revisions can decode the other presentation and
then reject it with `WrongAnswer` because their row counts differ.
The credential encoding is unchanged.

Upgrade ordered matches verifiers first. Earlier verifiers under the
same ordered identifier can reject positive rows if their signed facts also produce an
unmatched OPTIONAL row or a public operand eliminated by a FILTER.
Earlier ordered verifiers can also reject a CONSTRUCT view across issuers
when fully visible columns distinguish rows beyond the pair budget.
A newer verifier can reject an older `ordered-v1` proof
even if its CONSTRUCT graph fits. With N = `max_result_size`, all
groups share N(N − 1)/2 pair checks. Skip these checks if a subset of
columns distinguishes all the tuples. Each such column must use one
common credential or fully visible facts throughout the group.
Exceeding the allowance returns `Capacity` at verification.
A failed holder self-check can instead yield `ResultNotProvable`.

Two more changes apply to `ordered-v1`. Solutions of equal rank now follow the
query and the view positions instead of the engine's order. If a LIMIT or a
repeated row leaves a choice between them, an endpoint without this rule can
reject a proof that the other accepts. Terms with a base direction are refused,
also by ASK v3. Upgrade both endpoints together, regenerate stored proofs with
such rows, and reissue credentials that contain directional literals.

Reissue interim `zkrdf-matches:v1` credentials and authorize `Key::BbsMatches`.
Strict selection checks proof support after the engine applies the original
scoped FILTERs. The verifier applies visible comparisons in the same scope.
Hidden operands still require range proofs.

ASK v3 and matches group equivalent providers by the facts they cover.
Strict retries check repeated variables in potential input triples.
Try up to `sparq_zkrdf::MAX_SELECTIONS` issuer choices. Original ASK
refuses excess choices before the search. For a single issuer, ASK v3
tries documents supporting a complete solution before truncating the
search, retaining hash order within each class.
For a large set of equivalent answers, the holder can check up to two
extra combinations per cover. It keeps the forward choice and revisits
choices once in reverse order to estimate shared costs. Both compete on
actual frame size. Each distinct witness bag gets one trial per provider
assignment. Previously priced choices are excluded
from both the draw and the count of remaining alternatives.
The bounded search can miss a feasible assignment. It prefers the eligible
wallet's answer, falling back to the first feasible answer in issuer IRI
and signed document hash order. For that answer it prefers fewer views,
then smaller frames, then fewer disclosed facts. Each tried cover has a
quota. Try larger covers if smaller ones fail the cap. Unsliced, ungrouped
SELECT bags can retry one row per tuple after a failed proof or a row
or byte overflow. The retry takes the remaining full selection budget
minus one, with at least one trial. Prefer a feasible full answer.
A reduction of the same answer still competes on cost. Count each
successful document set once per answer. Weight ties by estimated group
size. Bounded sampling can be uneven. Ranking can reveal that the search
found no preferred proof. Search time depends on the wallet, so consider
asynchronous delivery.
The holder caches envelope room per answer for one request and accounts
for multibase expansion.
For these profiles, wallet-dependent refusals after admission use
`Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable)`.

Original ASK retains detailed errors and the generic query restrictions.
Original ASK, VM, circuit and disclosure verifiers reject a CONSTRUCT
result or `authenticatedMatches` kind as `Rejection::Malformed` before
validating the digest.
SELECT gives `Rejection::RequiresCompleteDataset`. In an integer FILTER,
`-1` is admissible while `- 1` and `+ 7` give `Rejection::UnsupportedQuery`.
Keep refusal details local. Verify the received envelope against the
original request. Native `Presentation::decode` also needs that request
to recover the correct encoding from cached JSON.

Original ASK statement indices reveal lexical rank. New matches and
ASK v3 issuance uses HMAC-SHA-256 order with a suite key derived from
the issuer secret. Verifiers rely on issuers to follow this order.
Relative order is stable for a signing key and suite. Key rotation can
change it. Known lines limit which hidden lines can precede a shown line.
Reissue older matches credentials to change their order. Views reveal
graph sizes and stable positions can link presentations. Without DISTINCT,
witness count and shape are visible. Multiplicities are lower bounds. The
verifier relies on issuers deduplicating triples before signing.
