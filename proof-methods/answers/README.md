# sparq-zk-answers

Research grade and externally unaudited. This unpublished Rust crate compares
proof methods for the [answer specification](../../site/specs/zksparql-answers.typ).
The existing circuit and guest keep their own protocols. The comparison uses a
typed request and a local JSON presentation. The transport is local even when
the signed credential contains JSON-LD. See the [issuance comparison](../README.md#one-driving-licence-across-issuance-methods).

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
The circuit rows cover the original and indexed Poseidon2 Merkle members and the [P-256 opening](../../crates/sparq-zk-query/README.md#w3c-ecdsa-rdfc-2019).
Set `Key::P256Rdfc` to the compressed key, put the output of `sign_p256` in `Wallet::ecdsa`
and pass both byte limits to `Circuit::prepare_ecdsa`. The adapter resolves the method
and recovers Appendix A signing bytes from the same credential used by full
disclosure and the guest. Revealed mode exposes unsalted hashes.
For the indexed member the lender uses presence for the positive ASK and a sorted range for SELECT.
A sorted range that fixes the object or bounds it by an interval, as Q1 needs, returns `Rejection::IndexedRangeObjectKeys` before compilation. Its circuit checks every opened object key against the lexical form and can be too large to prove reliably. A filter outside the range repeats that check for each row, so keep `rows_per_table` small there. The original member answers Q1.
Both scan modes require one credential per issuer (`Rejection::InvalidProof` for a repeat). An accepted proof therefore also shows that the issuers differ and that each scan stayed within `run`, which the method declares as `Disclosure::OpenedScans`. Whole indexed openings require distinct pairs of issuer and unsalted content (`Rejection::Credential` for a repeat).
Q1 asks whether **any** payment was returned. It yields false for June–August 2026.
The bank asserts completeness separately. The numeric ASK yields true and SELECT returns the amount.
The zkRDF row refuses Q1 with `ZkRdf(ResultNotProvable)` because a disclosed view cannot
establish absence. It accepts the positive ASK with the amount hidden.

Each query has one request per issuance suite, since a request lists a method
IRI once. The matrix crosses every method IRI with every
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
| `exact-g16:v2` | `ExactG16` | `schnorr-poseidon2-columns-v3` | Experimental hidden compact credentials, local setup |
| `noir-query:v1` | `Circuit::prepare`, `Circuit::prepare_ecdsa` | `schnorr-poseidon2-merkle-2026`, `ecdsa-rdfc-2019` (P-256) | Hidden or revealed, pinned query key and plan |
| `noir-query-pos:v1` (provisional) | `Circuit::prepare_with_profile` with `OpeningProfile::Indexed` | `schnorr-poseidon2-merkle-pos-2026` | Hidden or revealed, `Wallet::indexed` credentials and `Key::IndexedSchnorr` |
| `risc0-authenticated-rdf:v6` | `ZkVm::new` | All seven shared V5 suites, executor-checked | Hidden, credential graphs and issuer graph. No receipt produced for this comparison |
| `full-disclosure:v4` | `FullDisclosure`, `FullDisclosureMlDsa44`, `FullDisclosureEcdsa`, `FullDisclosureMerkle`, `FullDisclosureVcJwt`, `FullDisclosureEcdsaSd`, `FullDisclosureBbs` | Same as the V5 receipt method | Hidden for `bbs-2023`, revealed otherwise. All available statements |
| `selective-disclosure:v1` | `SelectiveDisclosure`, `SelectiveDisclosureBbs` | `ecdsa-sd-2023`, `bbs-2023` (baseline) | Revealed for `ecdsa-sd-2023`, hidden for `bbs-2023`. Authenticated subset |
| `zkrdf:v1` | `ZkRdf` | `zkrdf-bbs-sha256-v1` only | Hidden, true ASK |
| `zkrdf:v3` | `ZkRdfAskV3` | `zkrdf-bbs-sha256-v2` | Hidden, single-witness ASK |
| `zkrdf-matches:typed-v1` | `ZkRdfTypedMatches` | `zkrdf-matches-bbs-sha256-typed-v1` | Hidden, matches with typed casts |
| `zkrdf-matches:compact-v1` | `ZkRdfCompactMatches` | `zkrdf-matches-bbs-sha256-compact-v1` | Hidden, matches with typed casts, expressions over shown terms and one proof for all ranges |
| `zkrdf-matches:ordered-v1` | `ZkRdfMatches` | `zkrdf-matches-bbs-sha256-ordered-v1` | Hidden, individually authenticated matches |
| `development-replay:v6` | `ZkVm::development` | Same as the V5 receipt method | Hidden for `bbs-2023`, revealed otherwise. Native replay with public evidence, no receipt |
| `disclosed-reevaluation:v2` | `DisclosedReevaluation` | Same as the V5 receipt method | Hidden for `bbs-2023`, revealed otherwise. Public credentials and salt, credential graphs and issuer graph, re-evaluated by the verifier |
| `tee-attestation:v2` | `TeeAttestation::nitro`, `TeeAttestation::confidential_space` | Same as the V5 receipt method | Hidden, enclave journal and attestation, credential graphs and issuer graph |

The signature mode says who checks the issuer signatures. In hidden mode the
verifier receives a proof that they are valid. In revealed mode it checks them
itself. The mode does not say how much of a credential is shown. For that see
`Declaration::disclosure`. Requests and presentations no longer accept
`disclosed`. Regenerate those that used it, including zkRDF presentations.

The draft routing driver also exercises checked requests with the
[bounded exact method](../../crates/sparq-zk-exact/README.md).
`age-subject` requires a single subject with one birth date, including
validity, holder and status checks. Compare the ordinary age ASK on a
licence that also mentions a different, older person. The draft carrier
allows an empty `@graph` array for an empty CONSTRUCT answer.

For local comparisons use `ExactG16::new(owner, approved, origin, select, consent)`.
Selection chooses a wallet entry for private processing. Consent sees a
self-verified candidate. Use the [scheduled carrier](../../crates/sparq-zk-exact/README.md#-exchange-and-disclosures)
for transport. The measurement driver advances a fixture clock without sleeping.

`ExactG16` carries the setup's `VerifierKey::conditions()` in the declaration's
`dataConditions` parameter and in `AnswerPresentation::conditions`. For a nonempty
list the declaration uses `Disclosure::ResultAndConditions`. Leave
`Wallet::allow_conditions` false unless the holder authorizes the checks.
A presentation shows that the data met the listed conditions, and a refusal can mean that it did not.
The verifier must therefore name the conditions in the request, and the consent callback receives the proved list in `Evidence::conditions`.

`DisclosedReevaluation`, `TeeAttestation` and `ZkVm` default to `eddsa-rdfc-2022`.
Use `.with_suite(suite)` on each adapter to select another V5 suite. For
zkVM execution, BBS pairing checks require the larger session limit selected
by the host's `authenticated_rdf::session_limit(VmSuite::Bbs2023)`.

Both TEE constructors return `Outcome<TeeAttestation>`. The prover attaches an `Enclave`
with `.with_enclave(...)`. The verifier needs only the platform policy. The
entry's `verificationKey` pins the accepted PCR0 or Confidential Space image digests.

The V5 nonce is the digest of the entire request, including the query,
audience, validity window and challenge. It also serves as the Nitro document's
`nonce`, the second `eat_nonce` of a Confidential Space token and the presentation
header of a disclosed BBS proof. Other disclosed credentials can answer a new
request. Use `sparq_zk_answers::verify` to check the envelope and consume each
challenge once across methods. The lower-level verifiers in `sparq-vcq-tee`
and `sparq-vcq-disclosed` consume no challenges.

For ML-DSA-44, use `sign_mldsa44`, `Wallet::mldsa44` and the issuer's
`Key::MlDsa44`. Choose `VmSuite::Mldsa44Rdfc2024` for the authenticated guest.
The guest verifies signatures in hidden mode and journals the suite identifier.
The holder is a bearer. The receipt helper requests a succinct STARK without a wrapper.

Use `Key::Es256` with a compressed P-256 public key for
[VC-JOSE-COSE](https://www.w3.org/TR/vc-jose-cose/) compact JWS. Import with
`verify_vc_jwt(compact, &request.issuer_policy(VmSuite::VcJwtEs256))` or
issue with `sign_vc_jwt(payload, method, &key)`. Store the returned parts in
`Wallet::vc_jwt`. The verifier checks the original encoded segments, a protected
header containing only `typ` (`vc+jwt`), `alg` (`ES256`) and an authorized IRI
`kid`, and the expanded issuer. Use the VC v2 context alone in an array,
absolute IRIs for additional properties and safe integer JSON numbers. The
offline loader names unsupported contexts on import. The profile excludes
`aud` and `nbf`, checks `iss` when present and rejects `typ: application/vc+jwt`.
It type-checks `iat` without mapping it to RDF. A signed `exp` in whole Unix
seconds maps to the credential's `validUntil` as a UTC `xsd:dateTime`. If
the payload supplies both, they must denote the same instant. Equivalent
offsets yield one UTC statement. Use a SPARQL filter to compare expiry with
a chosen instant. V5 does not check credential validity against a clock.

For standalone V5 calls use `wallet.private_credentials(suite)?` for the TEE
or guest and `wallet.disclosed_credentials(suite, &request.digest()?)?` for public evidence.
The latter derives all available statements from the same `selective` or `bbs`
wallet entries as the selective adapters. Only the holder and private evaluator
receive base proofs. For BBS the public verifier requires zero hidden messages.
ECDSA SD and BBS base proofs require exactly `mandatoryPointers == ["/issuer"]`
for private evaluation and holder derivation. Public verification checks
the signed mandatory statements by index and can accept other mandatory sets.

Each declaration pins one suite. A request offers each method IRI once and
`digest` refuses a repeated one with `Rejection::InvalidRequest`, whatever the
suites. Send one request per suite to accept several under one IRI.
The local JSON presentation names the offer with `method` and `suite`. The request digest binds the suite to each issuer key and
the result kind to each offer. Regenerate earlier requests and presentations.
Read `result_kind` from the `AnswerPresentation` returned by `verify`. Full
disclosure, circuit and V5 methods return `ResultKind::Exact` for their input
dataset except that every ECDSA SD adapter, selective disclosure, `ZkRdf` and `ZkRdfAskV3`
return `ResultKind::Contained`. Both zkRDF matches methods return
`ResultKind::AuthenticatedMatches`, encoded as `authenticatedMatches`.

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
window (both ends included), challenge, audience, method, key and parameters, optional commitment,
mode, result form and row bound. It checks the evidence and time before consuming
the challenge. The circuit checks revealed signatures through its native verifier.
The outer digest serves as the circuit and zkRDF challenge and the guest's nonce.
The circuit uses its compiled verification key and a digest of plan and bounds.
A request with an agreed `commitment` may offer only `ResultKind::Exact`
methods. Any other offer in it gives `Rejection::InvalidRequest`.
The guest pin contains eight little-endian image ID words. The disclosure
methods use the request's issuer keys directly and an empty method key.

The profile takes issuer keys directly. It supports bearer credentials and
rejects additional required checks. ASK and unordered SELECT use a restricted
SPARQL fragment with basic patterns, joins, unions and comparisons. SELECT cells
are RDF term strings or null. Backend admission and capacity limits also apply.
Queries follow SPARQL 1.2: a `VERSION` must be `"1.2"`, and the
re-evaluating methods treat the effective boolean value of an ill-typed boolean
or number as an error. Every method refuses `MINUS` inside `EXISTS` or
`NOT EXISTS`. The zkVM, re-evaluation and TEE methods also refuse `EXISTS`
together with `GRAPH`, and `GROUP_CONCAT` over a variable that may hold a
blank node. They reject `EXISTS` over a credential that contains a blank node
with `Rejection::Credential`. Full disclosure
evaluates `EXISTS` in both cases.
The exact adapter extends this fragment to bounded expressions, paths,
ordering, slicing and CONSTRUCT. Its `Answer::Construct { nquads }` contains
canonical default-graph N-Quads. The empty string represents an empty graph.
See its [query limits](../../skills/zk-answers/SKILL.md#exact-bounded-answers).
The [zkRDF matches extension](#zkrdf) uses the same variant for a nonempty
set of authenticated matches encoded as sorted default-graph N-Triples.
Both `Circuit::prepare` and `Circuit::prepare_ecdsa` return
`Rejection::UnsupportedQuery` for CONSTRUCT
before compiling a key.

### SELECT answers

Full disclosure, disclosed re-evaluation, TEE and zkVM use the same
[canonical results](../../skills/zk-query-proofs/references/authenticated-rdf-model.md#select-results).
A missing time zone means UTC. Compare cells in projection order, with
unbound first, then blank nodes, IRIs and literals. Compare N-Triples text
within a kind, leaving blank labels empty. Rows that differ solely
in blank nodes are ordered by where those nodes occur in the table. Ties that
this leaves between repeated nodes need the bounded RDFC-1.0 table encoding.
A table beyond its limits is refused, with `Rejection::Capacity` by full
disclosure and `Rejection::Credential` by the others. In final row and column
order, name each new blank node `_:b0`, `_:b1`, … and reuse that name.
The underlying evaluator also supports `ORDER BY`. If all keys tie and only
blank nodes differ, the credential's own label order is visible.

`verify` returns `Rejection::ResultForm` for a wrong projection, row width,
term spelling, language tag case, first-use label or checkable row order.
Compact zkRDF matches sort the proved rows into this order for the answer. The
ordered and typed matches show the sequence of their proofs. The exact method
follows the canonical order too, but declares its own sequence for `ORDER BY`
queries, which its verifier checks. The circuit keeps its own check. It
numbers blank nodes before the public sort, so `_:b1` can appear before `_:b0`.

### Full and selective disclosure

These methods accept one to four credentials. They check the count before
processing credential contents and apply the V5 canonicalization work limits.
They authenticate each credential before local evaluation. Full disclosure
requires a `cred:credentialSubject` on the credential root.
P-256 issuer and proof-scoped keys must be valid compressed SEC1 points
with prefix `02` or `03`.
They merge claims into the default graph with separate blank-node scopes and
assign each credential a fresh graph name. Only the method populates
`vcq:verifiedIssuers` with one `vcq:verifiedIssuer` edge per graph. Full disclosure
shares V5's salted commitment. That commitment covers the V5 dataset mapping, so
one made before the credential-graph dataset no longer matches. All RDFC issuers use Appendix A for the
signature input and the commitment, including literal escapes for U+FFFE and U+FFFF. Selective disclosure commits to the sorted hashes
of **disclosed** documents with a fresh salt. The circuit retains its own commitment.

The [W3C ECDSA selective suite](https://www.w3.org/TR/vc-di-ecdsa/#test-vectors)
implementation operates on expanded RDF, P-256 and the mandatory pointer
`/issuer` (root types, issuer edge and issuer properties). It uses a fresh
proof-scoped signing key, HMAC-SHA-256 blank-node labels and tagged CBOR.
The selective adapter rejects repeated proof-scoped keys, including across
different views. It orders views by their hash and then by the authenticated
key bytes. Equal selective views from distinct keys are allowed. V5 also
rejects repeated canonical documents. The selective proof authenticates
mandatory statements and claims matching any query triple pattern. Selection
checks constants and repeated variables, ignoring joins and filter selectivity.
A broad pattern may disclose many statements. Patterns confined to the reserved
issuer graph need no optional claims.

The [BBS baseline](https://www.w3.org/TR/vc-di-bbs/) uses the draft-15
BLS12-381 SHA-256 byte API in `sparq-zkrdf`. It signs one message per
non-mandatory statement. The proof configuration and mandatory statements
supply the signed header. The presentation header binds the request digest.
The selective adapter allows at most one BBS credential per authorized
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

The [native profiles](../../crates/sparq-zkrdf/README.md) use separate BBS
signing domains and term encodings. Store their credentials in `Wallet::zkrdf`.
For original ASK use `sparq_zkrdf::issue(&issuer, triples)` with `Key::Bbs`.
For matches
use `sparq_zkrdf::Profile::Matches.issue(&issuer, triples)` and authorize
`Key::BbsMatches`. A `bbs-2023` credential cannot supply these term slots.

The adapter orders issuer IRI, verification method IRI and key
entries by verification method IRI. Keys must be unique. Each presentation
contains one to four contributing credentials, at most one per issuer IRI.
For ASK v3 and matches the holder first checks each credential against the
offered suite, signing key and mandatory issuer statements. For alternative
credentials of an issuer, each choice must satisfy the selected holder policy.
Each view shows its credential type and the listed issuer on the same root. The
adapter passes the audience, query and limits to the native verifier and
compares the verified result and view commitment with the envelope.

Both ASK methods require a basic graph pattern with optional integer or
date comparisons and no modifiers. Matches also support UNION,
VALUES, static term BIND, witnessed OPTIONAL and zoned timestamp bounds.
The verifier learns statement
positions, issuer indices, predicates, visible terms, equality patterns and bounds.
Use `ZkRdf` only for true ASK. Offer `ZkRdfMatches.declaration()` for
nonempty SELECT and CONSTRUCT. This authenticates individual matches while
allowing the overall answer to change as facts are added. SELECT supports
DISTINCT, grouping keys and filled positive limits. CONSTRUCT reveals the
full named projection. `nquads` holds sorted default-graph triples.
The holder applies LIMIT to rows sorted lexically by N-Triples cells in
projection order, including all named bindings for CONSTRUCT. A different
unordered slice can also be valid.
The commitment covers the view and fresh placeholders. `Options::salt` has no effect.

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

For filters and BIND expressions over terms that the answer shows, issue with
`sparq_zkrdf::Profile::CompactMatches`, authorize `Key::BbsCompactMatches` and
use `ZkRdfCompactMatches` in the same way. It accepts the queries of the typed
method too and replaces their range proofs by one shorter proof. See
[expressions over shown terms](../../skills/zkrdf/SKILL.md#expressions-over-shown-terms).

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
statements. The [search limits](../../skills/zkrdf/SKILL.md) apply within a proof.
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
SELECT gives `Rejection::RequiresCompleteDataset`. In an integer FILTER
of an original ASK request, this adapter admits `-1`, while `- 1` and `+ 7` give
`Rejection::UnsupportedQuery`. The native API refuses them as
`UnsupportedComparison`. The other zkRDF methods admit all three.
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
