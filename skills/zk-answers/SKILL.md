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
RDFC-1.0 for blank-node ties that the positions of the nodes leave open. Read
`_:b0`, `_:b1`, … as first occurrences in final row and column order. With `ORDER BY` in the underlying evaluator,
rows tied on every key and differing only in blank nodes reveal the order of
the credential's own labels. `verify` rejects malformed tables with
`Rejection::ResultForm`. The exact method and compact zkRDF matches use the same row
order, but the exact method has its own sequence for `ORDER BY`, which its
verifier checks. Ordered and typed zkRDF matches show the sequence of their
proofs. The circuit keeps its own row order and blank numbering.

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
  Use a `p256::ecdsa::SigningKey` from `p256` 0.14 for `sign_p256`, `sign_vc_jwt`
  and `sd::issue`. Get the point with `key.verifying_key().to_sec1_point(true)`.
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
- For the indexed Merkle member, use
  `Circuit::prepare_with_profile(compiler, query, bounds, mode, OpeningProfile::Indexed { run, presence })`.
  Issue with `sparq_merkle_suite::indexed::issue`, store the credentials in
  `Wallet::indexed` and authorize the issuer with `Key::IndexedSchnorr`.
  Its method offer uses `sparq_zk_query::request::INDEXED_METHOD`.
  Opened scans admit one credential per issuer and map a repeated issuer to
  `Rejection::InvalidProof`. Even in hidden mode an accepted opened proof shows
  that the credentials have different issuers and that no scan selected more than
  `run` statements of one credential. The declaration says so with
  `Disclosure::OpenedScans` (revealed mode: `SignaturesAndOpenedScans`). Show
  this to the holder before asking for consent. Full indexed openings map duplicate pairs of issuer
  and unsalted content to `Rejection::Credential` regardless of tree salt. See the
  [query skill](../zk-query-proofs/SKILL.md) for profile and run selection.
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
  offer `ZkRdf.declaration()` and allow `Mode::Hidden`. Use the same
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

## zkRDF answers

`ZkRdf` accepts one basic graph pattern with optional integer or date bounds.
The verifier sees the masked statements and tested bounds. The lender demo's
positive ASK hides the amount.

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

For filters and BIND expressions over terms that the answer shows, issue with
`sparq_zkrdf::Profile::CompactMatches`, authorize `Key::BbsCompactMatches` and
use `ZkRdfCompactMatches` in the same way. It accepts the queries of the typed
method too and replaces their range proofs by one shorter proof. See
[expressions over shown terms](../zkrdf/SKILL.md#expressions-over-shown-terms).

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

## Exact bounded answers

**Answers cover only the credentials the holder presents.** The holder can omit other eligible credentials, changing counts, rankings and absence. Set `min_credentials` to at least one for non-monotone plans. Admission conservatively requires this for negation, MINUS, OPTIONAL, groups, aggregates, slicing (including ORDER BY with LIMIT), IF and existence or compound Boolean values. For completeness use an issuer-certified collection or an agreed dataset. Include a credential count in the query if the verifier needs to see it.

Upgrade both endpoints together to experimental, externally unaudited `algebra-bn254-v14` for every exact shape, including age and linkable answers. Regenerate setup, pin the compiler revision with the full artifact and verifier key digests in trusted configuration and recreate requests. Method identifiers stay unchanged.
The setup header omits the compiler revision. Your application must check trusted revision metadata before calling `ReleaseSlot::receive`, which rejects earlier profiles before download and validates the key. `Incoming` takes only the verifier key pin. When pinning the full artifact, compare its SHA-256 with the trusted digest inside `fetch` before returning the bytes.
Local matrix validation checks the actual order. For stored requests call `StoredRequest::check_profile(bytes)?` before setup retrieval or `HolderCache::prefetch`. It checks the size limit, exact compact JSON round trip, `QueryRequest` type and a single exact proof method with the current profile. Duplicate members fail this check.
Use compact JSON with object keys recursively sorted as in RFC 8785 (by UTF-16 code units), including inside arrays. Sorting by code point gives a different order for supplementary characters. The profile screen follows the active JSON number backend. Only the full reader checks the typed request. Keep array order and duplicates in result rows. This rule also covers RDF JSON parameters, SELECT statement inputs and presentations, even with `serde_json/preserve_order`.
Recreate any insertion-ordered requests with `StoredRequest::create` and produce fresh presentations. Reordering an old request by hand can leave a stale digest. After approval, always use `read` or `read_pinned` on the same bytes. `ReleaseSlot::receive` already screens incoming requests. Direct `prove_many` timing can reveal cache reuse.
On a cache miss, `HolderCache::prefetch` checks the supplied verifier pin against the compressed verifier key after parsing the setup header and before decoding points. A mismatch returns `Error::Key`. A match still requires full decoding, a pin check on the decoded key and local validation. The cache lookup and `VerifierKey::register_own` use the digest of the entire setup.

For the experimental `exact-g16` row, generate the verifier's own `sparq_zk_exact::Setup`, obtain `owner = setup.verifier()?` and call `HolderCache::prefetch` with the requested VK digest and encoded setup before accessing the wallet. Fetch unconditionally, including on cache hits.
The adapter forwards its default `fast-prover` feature to `sparq-zk-exact`. [Run either backend](references/exact-prover.md) with defaults for portable Rust or `--no-default-features` for stock arkworks.
Check `sparq_zk_exact::PROVER` and the routing row's `prover` field (`portable` or `arkworks`). Both are [variable-time](../../crates/sparq-zk-exact/README.md#holder-prover-and-timing).
Both use the same setup decoder and key checks. Local approval and registration report inconsistent key vector lengths as `Error::Key` and consistent dimensions that disagree with the local template as `Error::Plan`.
Use `ExactG16::new(owner, approved, origin, select, consent)?` with an independently authenticated peer origin. At wallet import push the result of `sparq_zk_exact::Imported::import(&credential)?` into `Wallet::columns`. Use only the method declaration and `Key::Columns` issuers sharing the driving licence schema. The declaration pins the singleton allowed type list.
Selection receives `&sparq_zk_exact::Request` before wallet access. Return `Some(index)` for local processing or `None` to decline. Consent receives `(&Request, &Evidence)` from `sparq_zk_exact` after self-verification. Return true only to authorize the actual disclosure.
The comparison adapter returns `Rejection::Refused` on failure and has no send scheduler. Use the scheduled draft carrier for exchanges. Keep the challenge tied to the originating session and credit only that session. Offer the method's own declaration and use `AnswerPresentation::encode` for its fixed-width multibase fields. The exact ASK can return false.
The exact comparison adapter writes compact JSON with object keys sorted
recursively, including when a dependency enables `serde_json/preserve_order`.
SELECT columns, row order and duplicate rows stay intact. Recreate older
insertion-ordered presentations with a fresh challenge. The decoder rejects
duplicate keys and requires byte-for-byte agreement with the encoder.
The comparison adapter supports listed keys and one bearer credential. It uses the local half-open window. The nested draft measurement uses a separate stored request with `allowed_types: vec![columns::LICENCE.into()]` and inclusive clock checks. Call `stored.present(&approved, origin, &wallet.columns, slot, select)`.
See the [exact crate](../../crates/sparq-zk-exact/README.md) for designated trust,
issuer assertions and the unaudited disclosure target.

For checked exact ASK, SELECT or CONSTRUCT use the draft carrier directly. Set the credential
minimum and maximum (up to four), `checks: Checks::default()` with the
desired `validity_time`, `earliest_created` (Unix milliseconds),
`holder_binding` (IRIs of listed issuers, empty means all) and `status` overrides.
Construct a `StatusPolicy` with the digests of independently validated
`Snapshot` values and explicitly set `allow_missing`. Keep `trust_list` and
`input_commitment` absent unless requested. For a pinned list use
`TrustList::pin(url, &issuers)?` and preload its exact bytes. For agreement
use `Agreement::create` on the ordered imported entries and send only the
commitment to the requester. Reuse of that commitment is linkable.

For [per-verifier pseudonyms](references/exact-pseudonym.md), set `checks.pseudonym = Some(Pseudonym { label: "vote-2027-03".into(), uses: 1 })`, leave `holder_binding` absent and generate a separate setup. Use a positive minimum and the same signed holder key throughout. Supply `Inputs.keys` and `choose_use: Some(&choose)`. Show the authenticated domain, label and limit before choosing a private index. Repeated indices disclose the same value in that scope. Implement `AcceptOnce::accept_once_with_pseudonym` to consume both values atomically. Read `Acceptance::pseudonym` after verification. Local `Evidence::pseudonym` alone consumes nothing.

For [issuer-signed status](references/exact-status.md), set
`checks.signed_status = Some(SignedStatus { max_age_seconds, lists })`.
Supply revocation for every issuer and both summaries for issuers signing both purposes.
Keep `checks.status` and `input_commitment` absent. Use hidden keys.
Show all named lists to the holder. Everyone learns that each selected credential belongs to a named list with a clear entry at its signed instant.
The proof keeps the index and the choice among lists and issuers private. Naming a single list can identify it.
The holder hides only among issued clear entries. `snapshot.clear()` is an upper bound. Refuse summaries that `conflicts`.
Supply whole lists to all holders alike through `Inputs.snapshots`, without per-index retrieval.
Later revocation counts from the next summary. Reuse the same revocation-only setup across list layouts for a fixed query shape. Adding suspension selects a separate setup.

Generate `Setup::generate_for(&request)?`, retain its owner key and validate
the full artifact as above. Call `StoredRequest::create(request, &owner, session)?`.
For an incoming artifact use `slot.receive(incoming, fetch, &wallet.columns, &inputs, select)`.
Build `service::Incoming { request: bytes, origin, pin: owner.digest(), issuers }`
with `service::IssuerSource::Resolved(issuers)` or `service::IssuerSource::Pinned(list_bytes)`.
Public checks on the request, origin, pin and release window precede retrieval.
The `fetch` closure returns `Result<Vec<u8>>`. Budget for cold validation on each call.
For previously approved local keys use `StoredRequest::read_pinned(bytes, list_bytes, &approved)?` or
`StoredRequest::read(bytes, issuers, &approved)?`. Call
`present_many(&approved, origin, &wallet.columns, &inputs, slot, select)`
with local `Inputs { keys, snapshots, agreement, ..Default::default() }`.
Each approval keeps the last public request, its admitted plan and the local matrix digest together.
Only the same complete request and digest reuse that plan. Otherwise the holder admits the new request and uses its own plan.
Each proof checks the assignment and verifies locally.
Selection returns `Some(vec![0, 1])` for two entries or `None` to decline.
Before fetching the artifact choose `at`, an absolute UTC second inside
the window. Allow time for cold validation, proof creation, approval and delivery.
Use `service::ReleaseSlot { at, clock: &service::UtcClock, consent: &confirm }`.
For another trusted clock implement `service::ReleaseClock` with `now()` and
`wait_until(second)` in Unix seconds. The blocking service calls `confirm`
only after validating the candidate and checking the encoded size. Finish
approval before `at`. The service waits for the agreed second even after a
local decline. An early wakeup or missed second refuses. Do not send local
errors or progress. For local evidence only use `approved.prove(&request,
origin, &wallet.columns, select, confirm)` or `prove_many` with `&inputs`
before the selection callback. Verify on the original
stored request. Evidence verification alone never consumes a challenge.
Use `IssuerKey::Hidden(public_key)` for this method. Regenerate artifacts for
holder binding. `Snapshot::new` accepts up to `Snapshot::MAX_BITS` bits.
The routing driver records checked draft cases in separate `age-*` rows.

### Linkable exact answers

Only use the experimental draft method `urn:sparq:vcq:method:exact-g16-linkable:compact:v3`
with explicit consent. The sole additional disclosures are each credential's
stable digest and signature. **Any verifier, observer or the issuer can link
all presentations of that credential.** ML-DSA-44 makes only the issuer
signature post-quantum. Groth16 soundness remains classical.

1. Use [native column issuance](../merkle-credentials/SKILL.md#revealed-column-signatures).
   Pin exactly one issuer with `IssuerKey::Linkable(key)`, no trust list and
   equal positive minimum and maximum. Inspect `request.method()`, `request.suite()`
   and `request.link_key()`. The wire mode is `revealed`.
2. Use `Setup::generate_for` and the full holder check for this shape. The
   two native schemes share the matrix. Read with `StoredRequest::read` and
   your independently resolved issuer. Call `Imported::import_linkable(&credential)?`.
3. Use `Inputs { allow_linkable: true, ..Default::default() }` with `present_many`
   or `prove_many` only after authorizing this disclosure. Default inputs
   refuse it. Agreements and presentations sort the slots by digest. Verification
   uses the original stored request. There is no fallback between methods.

The routing driver includes both native schemes alongside hidden age,
join-absence, payment-bag and group-count. `Approved::constraints()` reports
the matrix size. Linkable proof bytes include all digest and signature pairs.

### Joint exact answers

Several holders can answer one request without showing each other their credentials. Three computing parties make the proof on secret shares with `Approved::joint`, `joint::Session::contribute`, `joint::Session::compute` and `StoredRequest::present_joint`. The verifier's code and the presentation are the ordinary ones.
Soundness does not depend on the parties. Privacy needs at least two honest parties and a third that follows the protocol. Read [how to run it, what it covers and who learns what](references/exact-joint.md).

### Post-quantum exact answers

Use `urn:sparq:vcq:method:exact-whir:v1` directly through `sparq_zk_exact`.
The zero knowledge of masked WHIR has no published proof.

1. [Issue registry credentials](../merkle-credentials/SKILL.md#registry-credentials).
   Each issuer signs private credential messages and a public registry root separately.
2. List only `IssuerKey::Registry { key, root }` entries with a common schema.
   Set `max_bytes` to at least `Request::explain().encoded_bytes` within the 1 MiB
   presentation cap. Save `StoredRequest::create_pq(request, session)?`.
3. The holder resolves current roots independently and calls `StoredRequest::read_pq`.
   Use `Imported::import_registry(&credential, &root, &membership)?` for wallet import.
   Set a positive `Inputs::min_registry` for **every listed root**. Zero refuses
   before selection. The signed leaf count is an issuer claim. For binding supply
   the private preimages in `Inputs::holder_secrets`, never derived from a classic key.
4. Call `present_pq(origin, &wallet, &inputs, slot, select)` with an authenticated
   origin. Consent follows self-verification. Timing can reveal cached queries.
   `pq::prove` gives the holder `Error::TooManyRows` when the answer exceeds
   `max_results`. Keep it local. `present_pq` reports only a refusal.
   Call `pq::forget_keys()` after all concurrent requests finish to clear the cache.
5. Call `verify_pq(bytes, domain, store)` on the verifier's original request with a
   durable shared `AcceptOnce` store. Credit only the accepted session. After restart
   use `StoredRequest::restore_pq` with the verifier's own saved bytes, issuers and session.
   Never restore a carrier that a holder returned.

For compact `LICENCE3` trust lists, pin each epoch with `TrustList::pin` and use
`read_pinned_pq` and `restore_pinned_pq` with the exact list bytes. The presentation
includes the list. For an ordered dataset use `Agreement::create_pq`, send its
commitment as `input_commitment` and supply the agreement in `Inputs::agreement`.
Keep the opening private. Reuse links presentations. Linkable suites are refused under
this method.

### Post-quantum answers in JavaScript

The unpublished [`sparq-zk-exact-wasm`](../../crates/sparq-zk-exact-wasm/README.md) crate
runs the same verifier and holder on wasm32, in a browser worker or Node. Proofs cross
between it and native builds. Build the bindings from source.

- As verifier, call `VerifierRequest.create(JSON.stringify(template), session)`. Save `carrier()`, the issuer JSON and
  the 32-byte session, then `VerifierRequest.restore(carrier, issuers, session)` and
  `await verify(presentation, domain, acceptOnce)`. The callback must check the window and
  record the challenge in one durable transaction. Only `"accepted"` accepts.
  Parse the returned JSON for `session`, `answer` and any `select` or `graph` result.
- As holder, call `HolderRequest.read(carrier, issuers)`, `explain()`, then
  `present(origin, wallet, selection, minRegistry, at, clock, consent)` with a `Wallet`
  filled by `importCredential`, `addHolderSecret` and `addStatusSnapshot`.
  Pass wallet indices as a `Uint32Array` in dataset order. Use Rust for presenting
  against an input commitment. JavaScript supports verification of these requests.
- The template is JSON with `query`, `domain`, `from`, `until`, `maxBytes`, `maxResults`,
  `minCredentials`, `maxCredentials`, `allowedTypes` and either `issuers` or
  `trustList: {url, content}`. Optional members are `inputCommitment` and `checks`
  (`validityTime` and `earliestCreated` in milliseconds, `holderBinding` as a list of
  issuers where an empty list binds all, `status: {accepted, allowMissing}`). `from` and
  `until` are seconds. Set `allowedTypes` to `["https://licensing.example/vocab#DrivingLicence"]`.
  Parse `explainTemplate(JSON.stringify(template))` for `encodedBytes`, `firstFailure`
  and `publicTail`, which is true if the verifier evaluates the final expressions itself.
- JSON binary members use multibase `u`. Encode the bytes from `pinIssuers` for
  `trustList.content`. Pass the raw bytes to `readPinned` and `restorePinned`.
  Native issuers encode keys, credentials and registrations with `wire::encode_*`.
- `Refused` is the holder's only error for a request. Keep verifier diagnostics local.

### General exact queries

The [v14 upgrade](#exact-bounded-answers) applies to every schema, including closed
IRI projections. Mixed profiles fail before wallet selection. The upgrade itself
preserves [signed credential encodings](../merkle-credentials/SKILL.md#signed-tables).
Use fresh issuance for [name views](references/exact-order.md#signed-name-views)
with `columns::TEXT_SCHEMA` or [relative IRIs](references/exact-order.md#relative-iris)
with `columns::REFERENCE_SCHEMA` (`IRIPATH2`). Reissue provisional `IRIPATH1`
credentials and regenerate their setup and pins. Read `Width::encoding` before
using numeric bounds for [terminal products](references/exact-order.md#terminal-products) or signed views.
For Groth16, `Setup::generate()` selects the age and issuer template.
Use `Setup::generate_for(&request)?` for general queries and set the maximum credential count, check flags and `max_results` before setup. The public template query travels in the artifact. Use public example constants.
The circuit reserves `min(live_bound, max_results)` released rows up to 256 and proves the full cardinality. Keep `Error::TooManyRows` local. It precedes consent, and the scheduled service reports only a refusal.
When `ResourceReport::public_tail` is true, the verifier reconstructs the core bag from the presented columns and replays [eligible final expressions and order](references/exact-order.md#final-projections) under the native evaluation budget. Both endpoints derive the split from the request.
The holder recompiles this query and compares the actual request's algebra, page selection, variable wiring and bounds with the validated template. A new challenge, policy values or different scalar constants can reuse a key if the shape matches. Never select a plan from wallet contents.
Use [`HolderCache::with_limits(n, bytes)`](references/exact-prover.md#holder-memory) for a count and byte budget. The defaults are eight artifacts and one GiB of tables.
`ReleaseSlot::receive_with_cache` fetches the full artifact. A new key can reuse a local matrix across verifier pins when the public synthesis inputs match. A tight deadline can reveal prior use. Budget for cold validation and keep a separate cache per trust context. `receive` disables approval retention. Only the default shape uses the process-wide base matrix. Either path initializes it on first use.
`evict(pin)` removes all matching entries and leaves existing handles valid.
After admission, matching the last query text, result limit, full template inputs and digest reuses only the matrix comparison. This includes a fresh challenge on a query different from the artifact.
On a miss, budget for rehashing the approved matrices if the synthesis inputs match the artifact or compiling the incoming program afresh otherwise. The digest check precedes wallet selection.
The holder checks every constraint before producing the proof.

For a single licence with a linked birth date, call
`request.subject_age("2009-05-23", validity_ms, accepted_digests)?`.
Pin authorised issuers and provide current snapshots and the holder key.
The issuer signs the date only when the root has one subject and that
subject has exactly one birth date. A missing or ambiguous association
fails the check. An older person elsewhere can satisfy the general
age ASK. Holder key possession alone cannot identify the driver.

For example, try these queries with the draft carrier.

```sparql
PREFIX : <urn:payments:>
ASK { ?s :account ?a . ?s :amount ?v . FILTER NOT EXISTS { ?s :returned true } }
```

```sparql
PREFIX : <urn:payments:>
SELECT ?g (COUNT(*) AS ?n) { ?s :category ?g } GROUP BY ?g HAVING (COUNT(*) > 1)
```

`Evidence::select` and `service::Acceptance::select` contain `Some(Select { variables, rows })`
for SELECT, including the empty bag. The Boolean `answer` indicates nonemptiness.
Each cell is an optional RDF term. `Select::json()` omits unbound variables. To reproduce the presentation's `result`, use `let mut value = select.json(); value.sort_all_objects(); let bytes = serde_json::to_vec(&value)?;` and preserve array order. Starting with `graph.json()` gives the presentation's `resultGraph`. The CONSTRUCT statement hashes canonical N-Quads. See [exact result bytes in Python and JavaScript](references/exact-order.md#exact-result-bytes) for numeric variable names and UTF-8.
Use `Plan::bounded(query, slots, max_results)` before setup to check the public
query and capacity. `Plan::lower` previews one slot and up to 64 results.
`Plan::with_schema` takes a fourth argument, the signed schema. Set the
same `Issuer::schema` on each issuer. Use `columns::SCHEMA` for compact
credentials or `columns::WIDE_SCHEMA` for wide hidden credentials with
direct issuer keys. Two other wide profiles are available
with `columns::NUMERIC_SCHEMA` and `columns::INDEXED_SCHEMA`. The former
bounds payment fanout and authenticates full-length IRI order keys
for direct default-graph subject scans on the four numeric-profile
pages. The latter bounds fixed subject and residual predicate lookups.
Check the [issuance restrictions](../merkle-credentials/SKILL.md#signed-tables)
before choosing either. `Plan::explain(query, slots, max_results, schema)`
reports physical and live rows, expression widths, result rows, answer bytes
and the first failure. `Request::explain()` includes the full envelope in
`encoded_bytes` and the serialized holder artifact in `setup_bytes`.
A zero `setup_bytes` means sizing has not run, as in a plan preview or an
early failure, or that the request is post-quantum and has no setup. Set `max_bytes` for the presentation. Admission charges 160 bytes
per key bit in `comparison_bits`, including repeated orders, cuts and aggregate comparisons. This
early budget and the separate serialized setup cap each allow 128 MiB.
A registered key supplies the fixed size. Add the current query's source
bytes. The holder applies the local matrix checks or reuses the validated comparison as described above.
Budget for temporary memory beyond the serialized cap. For dynamic templates,
owner registration and the first holder approval synthesize the full symbolic circuit
under the plan limits even for a small key. A rotated key can reuse a resident
local matrix in the same holder cache when all public synthesis inputs match,
including the query source and parameters. Every new artifact undergoes full
validation. When building a new matrix, both paths check dimensions before
expanding symbolic rows. Only synthetic tests enable instance outlining.
Production synthesis rejects it with `Error::Plan`.
The fixed age template builds its matrix once per process on first use,
before the dimension check. The A query length must equal the variable count
and the H query length plus one must equal the evaluation domain size.
Matching dimensions still require full validation against local matrices.
Ordered rows use query keys followed by the [tie rules](references/exact-order.md#ordering-and-aggregates), including hidden scan keys where needed.
Unordered bags use RDF spelling and result-local blank labels.
The circuit checks multiplicity and, when ordered, the mapping to sorted positions.
Use `Answer::Select` with N-Triples cells in the comparison adapter.

For example, request the two largest distinct payments.

```sparql
PREFIX : <urn:payments:>
SELECT DISTINCT ?v { ?s :amount ?v } ORDER BY DESC(?v) LIMIT 2
```

For CONSTRUCT, read `Evidence::graph` or `service::Acceptance::graph`.
The carrier uses `resultGraph` with a single `@graph` array. Use `Construct::json()`
for this object, `len()` for triple count and `nquads()` for canonical RDFC
Appendix A output. `Construct::from_nquads` requires that exact default graph
encoding. Only the exact adapter accepts `Answer::Construct { nquads }` with
its `rdfc-v2` codec. Template blanks are fresh per solution. Invalid or unbound
triples drop out before deduplication. An empty graph uses an empty array,
the empty N-Quads string and a false nonemptiness bit. The empty `@graph`
array extends the current presentation draft.

### Query profile

Use BGPs, GRAPH, joins, OPTIONAL, MINUS, correlated EXISTS and NOT EXISTS,
UNION, VALUES with UNDEF, subqueries, FILTER, BIND and projection.
Subqueries in EXISTS or NOT EXISTS must not reference outer variables, even
in unprojected expressions. Use fixed predicates for ordered comparisons,
and ORDER BY. Admission checks the whole plan.
Path sequences, alternatives and inverses preserve route multiplicity.
Negated property sets exclude directed predicates. With a fixed endpoint
the circuit follows all reachable edges up to a public capacity of 32.
For two variable endpoints the limit is eight edges and sixteen incident
vertices, plus the active graph domain for zero steps. Larger bounds
fail before selection. There is no path truncation. A repeated optional
or reflexive edge has reflexive transitive closure. Inside EXISTS or
NOT EXISTS, keep outer variables out of nullable path endpoints.

For data reads use GROUP BY, COUNT, SUM, AVG, SAMPLE, GROUP_CONCAT, DISTINCT and HAVING.
For MIN and MAX use a grouping key, canonical integer VALUES, publicly eligible boolean VALUES or a direct `NUMERIC4` quantity.
ORDER BY accepts ASC or DESC expressions. Literal families sort as numbers, booleans, dateTimes, dates, short plain
strings and short tagged strings, in that order. Private IRI order keys
must fit thirty bytes unless the query uses one credential and its signed subject key applies. A wide SELECT on a direct scan can
order a complete single-column bag using released terms, including long IRIs and direct copies.
This also works for compact birth dates. A potentially distinguishing private blank key refuses.
For mixed-zone dateTimes, relational comparison is indeterminate within
fourteen hours inclusive. Ordering uses the instant, then timezone presence.

A direct VALUES column keeps input order for SAMPLE and GROUP_CONCAT. SAMPLE takes the first eligible term.
For `NUMERIC4` use the canonical compact build as the parity reference. Other index sets may visit tied terms in a different order.
Use [complete ranks for ordered answers](references/exact-order.md#ordering-and-aggregates). Direct copies retain scan order through transparent projections. On a complete release the verifier can order a visible quantity if the primary rank fixes every other projected value. Otherwise break quantity ties by signed object then subject if needed. DISTINCT retains the best complete rank even for hidden keys. Unresolved ties refuse before setup.
For an observable private cut at least one ORDER BY key must depend on a value that the query leaves free. The planner follows live operands through BIND, SELECT aliases and projections to the operator that binds them, including joins, UNION, OPTIONAL, groups, paths and GRAPH. Constants, a VALUES column with one value and variables pinned by a FILTER supply nothing. For example, `ORDER BY (1)` refuses and so does `FILTER(?x=5) ORDER BY ?x`.
The check reads the query and the schema, never the wallet or the request policy. It does not decide whether a filter can match, so an admitted page can be empty. Complete tie order still applies. With one credential, a direct subject order uses all signed words. Both `Setup::generate_for` and request admission check the signed table’s 256-byte issuer IRI limit. Recheck admission and setup loading when changing compiler revisions within v14.
Restrict SAMPLE to public choices, one possible occurrence or a fixed identity. An independent SELECT inside EXISTS starts a fresh scope and can sample public VALUES. A private mask that distinguishes individual members rules out that choice.
Omit repeated GROUP BY alias keys. Rebuild setup, pins and requests for affected aggregates, copies, ordered releases and windows.
See [ordering, aggregates and wide string projections](references/exact-order.md)
for the compact index configuration, aggregate rules and output limits.

Use [`ClosedSelectPreview::classify(text)`](references/exact-order.md#closed-select-preview) to distinguish `SelectClassification::{Reads, ReadFreeUnsupported, Admitted}`. The exact planner separately checks bounded VALUES tables and requires the default or VERSION 1.2 on every form. Use codepoint escapes only in strings and IRI references. The production parser reads the original bytes.
For [closed SELECTs on wide schemas](references/exact-order.md#closed-public-patterns), check `public_projection` for folding and
`Request::explain().ordinary_failure` for a failed attempt to retain the ordinary setup layout.
With `min_credentials = 0` a folded SELECT gives no evidence of credential possession.
The wildcard `.` follows [F&O 1.0](https://www.w3.org/TR/2010/REC-xpath-functions-20101214/#flags). It matches carriage return (CR) and excludes line feed (LF).
The following limits apply to private data.

- Use Boolean operators, IF, COALESCE, BOUND, sameTerm, IN, NOT IN, comparisons,
  isIRI or isURI, isBlank, isLiteral and isNumeric. Expression errors leave
  BIND targets unbound and fail FILTER. Scanned identities retain lexical forms.
- Integer and decimal inputs use a scale of ten to the eighteenth power with
  up to eighteen fractional digits. Signed inputs have scaled magnitude
  below `2^96` for compact and `2^123` for wide. Computed magnitudes
  must stay below `2^125`. Use unary signs, addition, subtraction,
  exact-scale multiplication, division, ABS, CEIL, FLOOR and ROUND.
  Division and AVG round ties away from zero. ROUND breaks ties upwards.
  Unary plus preserves numeric spelling. Cast bounded numbers and booleans
  with xsd:integer or xsd:boolean. Admission checks worst-case magnitudes
  and scales, including sums, products and divisors. Division by zero
  produces an expression error, as does casting outside signed 64-bit range.
  Overflow in bounded integer addition, subtraction, multiplication, negation
  and ABS promotes to integral binary64. Larger integer spellings use scale-zero
  decimals. See [composition limits](references/exact-order.md#numeric-expressions).
  AVG with zero counted operands and empty SUM give integer zero.
  xsd:boolean accepts the full numeric payment range and tests for a nonzero value.
- Use YEAR, MONTH, DAY, HOURS, MINUTES, SECONDS, TZ and TIMEZONE on positive
  four-digit-year xsd:dateTime values with up to three fractional digits,
  Z, an offset up to fourteen hours or no zone. TIMEZONE on a local value yields an expression error.
- Short strings and normalized tags each fit twelve UTF-8 bytes. Use STRLEN
  and integer-index SUBSTR on code points, STRSTARTS, STRENDS, CONTAINS,
  STRBEFORE, STRAFTER, CONCAT with one to eight arguments and ENCODE_FOR_URI.
  Use ASCII for compact UCASE and LCASE. LANGMATCHES accepts tagged strings and
  folds ASCII case. Wide schema:name projections also allow STR, LANG,
  STRDT to xsd:string, xsd:string, STRLANG, CONCAT and ENCODE_FOR_URI
  under the [final projection limits](references/exact-order.md#final-projections).
  Longer strings allow equality. As in the plain engine, a language-tagged
  string is unequal to any other literal, not an error. The compiler checks
  predicate bounds and derived lengths, including concatenation separators,
  against the [signed schema](../merkle-credentials/SKILL.md#signed-tables).
- STR accepts short text and short IRIs up to twelve bytes. Use LANG and
  DATATYPE for recognized types, STRLANG with a fixed valid tag, STRDT with
  a fixed plain string and datatype, and IRI or URI with an absolute literal.
  SHA256, SHA384 and SHA512 require public plain string literals.
- REGEX accepts a fixed short ASCII pattern of letters, digits, space,
  underscore or hyphen, optionally anchored at one end. REPLACE maps one
  such fixed character to another. For Unicode, casts and additional patterns
  see [signed name views](references/exact-order.md#signed-name-views).

Use up to 16384 query bytes, 96 nodes, 256 parameters, sixteen columns and
8192 candidate rows per node and up to 100,000 work units. Nest at most 16
levels of LIMIT, OFFSET, MIN and MAX in total. Release at
most 256 rows or triples within a one MiB carrier. A single possible
blank column can use one label per row. Multiple interacting SELECT
columns and interacting graph blanks allow up to five distinct labels. CONSTRUCT accepts up to
32 template triples and 256 candidates before deduplication.
Unsupported syntax and public limits return `Error::UnsupportedQuery` or
`Error::Capacity`. This includes DESCRIBE, dataset clauses, SERVICE even
with SILENT, Update, NOW, RAND, UUID, STRUUID, BNODE, MD5, SHA1,
unregistered calls and other casts. Domain checks are conservative even
when a filter could narrow the domain. The released answer must fit the
requested result count, byte limits and blank-label budget. Results are
never truncated to fit.
The draft carrier still needs independent review.
