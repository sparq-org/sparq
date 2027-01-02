---
name: zk-query-proofs
description: Prove and verify SPARQL answers over signed RDF credentials in zero knowledge with sparq-zk and sparq-zk-compose. Covers Poseidon2 graph commitments, issuer signatures that bind the commitment method, status lists, the single-circuit result proof, inference proofs, unlinkable claims, single-use nonces and the exact evaluators. Use when committing or signing a credential graph, proving or checking an answer, or building the inputs of the shared Noir circuits. Needs the Noir toolchain (nargo and bb).
---

# sparq-zk-query-proofs

Zero-knowledge proofs that a SPARQL answer follows from RDF in signed credentials. **`sparq-zk`** canonicalizes each named graph (RDFC-1.0), commits to it as a Poseidon2-BN254 commitment `C(G)`, and signs commitments with a Schnorr-over-Baby-JubJub issuer key. **`sparq-zk-compose`** makes the inputs of the shared Noir circuits in `zk/compose/` and drives `nargo` and `bb`. Its `result` module proves a whole answer in one circuit, and a relying party checks it against its own trust anchors (issuer keys, status lists, a fresh nonce).

The older verifier, which joined one proof per query part through a manifest, is no longer here. It is not sound, and its code is kept in [sparq-zk-compose-archive](https://github.com/sparq-org/sparq-zk-compose-archive).

<!-- sq-im8u: the `scaffold-caveat` anchor is single-sourced into
     book/src/getting-started/capabilities.md via mdBook {{#include}}. Load-bearing honesty
     caveat; keep the anchored line link-portable (bead refs + inline code only, no
     repo-relative links) so it renders under both mounts. Keep the ANCHOR markers
     one-per-line — mdBook excludes only the exact marker line. -->
<!-- ANCHOR: scaffold-caveat -->
> **Research-stage / experimental, not externally audited (sq-qhy4).** A proof that verifies is no guarantee against an adversarial prover until that audit is done. Read the "Honest scope" section before relying on one. The single-circuit result proof covers nonempty `SELECT DISTINCT` answers from one or two credentials, within fixed sizes, and does not show that the answer is complete.
<!-- ANCHOR_END: scaffold-caveat -->

For the isolated BBS+/BLS12-381 and Circom/LegoGroth16 composition experiment, see
[`zk/native-composition/README.md`](../../zk/native-composition/README.md). Its dedicated
CI runs real proof tests. The native-only [Ark tracing patch](../../zk/native-composition/vendor-support/README.md)
has separate provenance and compatibility checks; it does not certify upstream
constraint arithmetic. Its optional `native-rdf` feature adds a separately
versioned [public RDF support API](references/native-rdf.md): `issue_rdf`,
`prove_public_bgp`, and `verify_public_bgp` authenticate reconstructed public BGP
triples against verifier-owned issuer/status policy. Public signed-slot indices
and status references are disclosed. Support selection covers all accepted roles
when a matching allocation exists. Signed epoch labels must match exactly;
status bytes use the native least-significant-bit-first convention documented in
the reference. It provides no hidden RDF predicate or Noir
linkage and remains unaudited. The original tuple executable stays separate.

`prepare_public_bgp` exposes the honest prover's support preparation
without a proof or authentication verdict. The separate `native-binding` feature
enables the [finite binding-job adapter](references/native-binding-tests.md),
which reports native preparation, admission refusals and actual proof verification
as distinct outcomes. Its `rdf::binding_tests` helper constructs genuine weaker
statements for synthetic fixture controls; these must fail the required verifier.
The mandatory malicious-proof library suite remains separate.
The native CI lane also requires the complete shared finite binding replay;
see the [native CI profile](../../bench/zk-bindings/README.md#native-finite-ci-replay)
for its fixed domain, actual-verifier negative requirements and evidence limits.
CI matches the retained Cargo package/target executable record to the supplied
binary; manual calls without those records explicitly retain no build attestation.

The native [dependency policy record](../../research/native-dependency-policy/README.md)
separates inherited trust records, exact-version licenses and candidate-owned
metadata checks. Native audit-coverage and maintenance failures remain open;
passing the proof tests does not satisfy these dependency gates.

The [VC query protocol draft](../../research/vc-query-protocol.md) and its
[method registry](../../research/vc-query-methods.json) propose separating credential suites
from pluggable query proof methods, and map the selected-result, exact-evaluator and native
paths from source. They are externally unaudited design records. In the registry, only
`method:risc0-exact` version 3 has `adapter_available: true`, for exactly the six tuples of the
exact V3 adapter below; every other entry and version stays `false`.

The experimental, unpublished, dependency-free `sparq-query-protocol` crate adds a
first executable layer of that draft. It provides typed descriptors, whole capability tuples,
obligation enforcers, `admit` negotiation that rejects wildcards, fallbacks and downgrades, and
a `QueryMethod` trait with opaque witnesses and typed claims. It also validates a stored request
subset (`StoredRequest`: query text, original `Challenge32`, audience, validity window, form,
shape-checked base IRI, DESCRIBE policy), encodes it and descriptors under the LOCAL structural
profile `local-struct-v1`, and defines a shared `ChallengeStore` contract that consumes the
original challenge once. It has no backend, interoperable wire encoding, transport, parser,
hash or other cryptography, ships no production challenge store, proves no cryptographic claim,
and registers no method. See [query-method contracts](references/query-method-contracts.md).
Native provers can set `SPARQ_BB_PROVER` (unset by default) to a trusted
[GPU bb binary](../../zk/gpu/README.md). This research-grade, externally unaudited
option changes only proving. Keep pinned stock bb on PATH for key generation
and verification. For existing artifacts use
`CircuitProver::prove_witness_into(&acir, &witness_gz, &private_dir)`.
Read `proof`, `public_inputs` and `vk` from that directory.

The research-grade, externally unaudited [Noir query compiler contracts](references/query-method-contracts.md#noir-query-compiler)
cover portable planning, canonical envelope policy, [issuer policy](references/query-method-contracts.md#issuer-policy)
(`IssuerPolicy::Listed` by default, `TrustList` or `Open`), verifier-selected capacities,
private holder/status evidence, indexed core SCAN hints and native proof lifecycle.
ORDER BY, MIN and MAX share one total value order: unbound, blank nodes, IRIs,
then literals. Literals rank as numbers by exact value, `xsd:string`, booleans,
dateTimes, dates and language strings (text, then tag). NaN, dateTimeStamps,
ill-formed literals and unknown datatypes come last, by canonical term order.
Dates and dateTimes compare all fractional digits. A missing timezone reads as
UTC, so equal instants tie with or without a zone.
A GROUP_CONCAT string can feed another GROUP_CONCAT, a private ORDER BY
or a relational FILTER or HAVING against a simple string constant.
These consumers use the complete string even when it exceeds a single input slot.
For example, `HAVING (GROUP_CONCAT(?v) < "z")` compares all the UTF-8 bytes.
Use `evidence.check_slots(&plan, &credentials)?` to check the envelope counts before proving.
Present credentials in holder order. Use a default graph with one VerifiableCredential
root, one issuer IRI on that root and at least one `cred:credentialSubject` on it.
Omit `vcq:verifiedIssuer` everywhere. Both compilers return `Error::DuplicateCredential`
for equal issuer IRIs and canonical quads, regardless of salt or signing key.
Both signature modes enforce this in the proof. Verifying revealed Merkle signatures
alone cannot detect reissuance with a different salt.

Use one Merkle member across the input, matching the opening profile. Graph assembly
checks the member before assigning names and returns `Error::Invalid("credential opening suite")`
for a mismatch. Use `Credential::cells` for signed credentials and
`interp::CredentialCells::supplied(quads)` for unauthenticated operator fixtures.
Equality compares numbers after promotion. Values of two kinds, such as a
string and a number, are unequal. Ordering them is an expression error, and so is
ordering two language-tagged strings.
For two distinct literal terms, an ill-typed literal, an unsupported datatype or
an `xsd:string` with U+0000, U+FFFE or U+FFFF causes an expression error in FILTER,
IN and released expressions. Invalid literals and language-tagged strings have no
effective boolean value. Dates and dateTimes without a timezone count as UTC.
Ordering an `xsd:date` against an `xsd:dateTime` produces an expression error
in either direction. Negating the comparison preserves that error.
Credential evidence follows presented credentials. Holder slots use the plan's credential capacity.
Leave both evidence lists empty when presenting no credentials.
Leave status lists empty when status is disabled.
For native `Answer::release`, build the vocabulary with `driver::release_vocabulary(&credentials, &result_terms)?`.
The default-off native `sparq-zk-query/provekit` feature adds
`Compiler::provekit(root, zk, cli)?`. Use the [pinned ProveKit build with ordered coefficients](references/query-method-contracts.md#provekit)
on both sides. This research-grade, externally unaudited experiment keeps the classical issuer signature.
For the research-grade, externally unaudited Rust alternative, see
[direct ACIR](references/query-method-contracts.md#direct-acir). Check its resource,
literal and operand limits before proving. Use `xsd:dateTime` for optional creation
metadata and revocation with the exact string index `"0"` for direct status checks.
Malformed or nonzero signed index strings return `Invalid("ACIR status index")`.
Omit `statusSize` on the signed entry. The direct prover returns `Unsupported`
for an explicit integer size of one, status `allowMissing`, issuer-scoped holder
binding and credential graph label release. With validity enabled, supply both
signed endpoints. A refusal for an otherwise valid open interval names the
missing endpoint.
Include computed SUM and AVG terms in the
[result vocabulary](references/query-method-contracts.md#result-vocabulary). Its profile includes exact numeric AVG,
canonical SAMPLE and negated property sets on the default graph.

For `ASK { ?x <urn:p> ?x }` and `ASK { ?x !<urn:q> ?x }`, Noir SCAN matches subject and
object by RDF term identity and keeps the subject's payload in the private trace.
Default patterns read the credential merge.
Use `GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer <urn:issuer> }`
to match the issuer for a credential graph. Release re-encodes the computed
integer or decimal spelling for COUNT, SUM and AVG and checks its RDF
identity. The Noir compiler accepts
`OPTIONAL { ?s <urn:q> ?y FILTER EXISTS { ?x <urn:allows> ?y } }` and its
`NOT EXISTS` variant. The condition sees both the left binding of `?x` and
the candidate `?y`. It can combine these tests with other supported filters.
Subqueries under GRAPH keep the active graph. REDUCED removes
every duplicate, as DISTINCT does. An ordered slice or a hidden ORDER BY column
uses private key openings and a checked permutation before projection,
DISTINCT and slicing. Equal keys fall back to the canonical term order of the
columns that the sorted SELECT projects, in schema order. Hidden keys take no
part. MIN keeps the
first of equal operands in canonical input order, MAX the last. Equal numeric keys such as `1`,
`1.0` and `1E0` can occur in a different order in the engine. Add an
explicit tie-breaking key before slicing when the distinction matters.
GROUP_CONCAT sorts private members by the operand’s UTF-8 bytes. Direct
inline VALUES keep their public source order. The engine may concatenate
the same bag of members in a different order. Use
`trace.release(&plan, &vocabulary, &SuiteEncoder)?` to resolve GROUP_CONCAT
literals. SUM and AVG add their members in canonical table order. This decides the
result when a floating-point sum rounds or an integer sum overflows on the
way. An absent grouping variable gives one unbound key on nonempty input.
GROUP_CONCAT joins `xsd:string` and language-tagged literals. Any other
operand, an unbound one or a failed expression leaves that group's result unbound.
All blank nodes tie in ORDER BY, MIN and MAX, whatever their labels.
COUNT(DISTINCT *) compares solution variables, excluding query blank labels.
COUNT, MAX and SAMPLE skip unbound and failed operands. MIN has no value when
an operand is unbound or failed, because unbound sorts first.
SUM and AVG treat an unbound operand as an error, as SPARQL 1.1 does, so
one such row leaves the total unbound. A bound nonnumeric member does the
same. SUM of no rows is zero, and so is AVG when no row has a value. The
engine skips an unbound variable in both, and leaves AVG unbound when an
expression fails in every row, so use `SUM(COALESCE(?v, 0))` or `FILTER(BOUND(?v))` for one answer
from both. For a supported BIND expression such as `COUNT(?v + 1 > 2)`, the
compiler sets `GroupAggregate::evaluated`.
Private groups open each lexical operand and follow the engine's numeric
promotion for integer subtypes, decimals, floats and doubles. Exact totals
[never round](references/noir-expressions.md#differences-from-the-engine).
ORDER BY rejects synthetic credential graph names, including aliases.
GROUP_CONCAT over them has no value, as for blank nodes.
The public `OpeningProfile::Wide` allows 256-byte object spellings and IRIs
(including datatype IRIs) with up to 128 language-tag bytes. The same
profile applies to active and padded openings for all issuer suites.
Request bounds can select up to four credentials, 256 quads per credential
and 64 result rows. Each public quad limit rounds up to the first fitting
bucket in 4, 8, 16, 32, 64, 128 or 256. A direct scan
feeding a private sort, DISTINCT or an aggregate reserves enough slots
for all requested quads. This includes a single implicit group and a
DISTINCT whose ORDER BY uses only released columns. It covers intervening projections,
filters, aliases and groups. Every inner join uses `Operator::Join` (tag 2)
and a checked private pair of input indices for each output occurrence.
The input capacities may multiply to at most 2²⁰. The output has its own
row bucket. Private reductions reserve the product of the input bounds
unless the query gives a tighter limit. A direct scan contributes
at most one match per row when the other input binds its entire variable
tuple. Scans with different fixed predicates split the quad budget.
A private sort over OPTIONAL keeps all matching extensions and one
fallback for each left row without a match. A fully bound scan key allows an
unconditional OPTIONAL to use checked pair indices. Other shapes charge
the output scans and sorting against the public work limit. Hidden
unbound keys sort before bound keys in ascending order. MINUS checks both complete inputs
and can only remove left rows. Correlated EXISTS predicates in the sort
input need one check per private input slot. The resulting program must
fit the public plan size limit.
A UNION adds its input bounds, including public VALUES.
HAVING checks the full group table before filtering. An ordered subquery
inside ASK retains the window even when the Boolean answer has one slot.
Private slices over a fixed-start path reserve both endpoints per quad.
Use `Plan::with_credential_quad_bounds` for smaller public limits per slot.
Request planning, generation and evaluation reject oversized closures with
`Error::Capacity("path closure relation")` before inspecting graph contents.
See the [path contract](references/query-method-contracts.md#noir-query-compiler)
for the public admission rule.
With two variable endpoints, a private window or aggregate reserves
space for all reachable pairs. Each positive walk starts and ends on
a matched step. A nullable path also includes the identity pair for
every subject and object in the graph. A fixed endpoint can supply its
own identity even if absent. A variable midpoint in `:p*/:q*` must
occur in the graph to start a zero-length suffix. The default-graph
plan can restrict the suffix to the private prefix's midpoints and
retains one result per matching route. The plan encoding binds both the
prefix table and the column used by `PathReach.origins`. Every plan includes
the [version 18 capability word](references/noir-expressions.md#plan-encoding)
and release record, even when both take their default values.
`plan.recognizes_shape(mode, bytes)` accepts only the current encoding for
that mode. Derive the active program and verification key from the current plan.
When a CONSTRUCT template omits WHERE bindings, the planner keeps
matching rows through any ordered window and then removes duplicate
template bindings. Templates with fresh blank nodes keep each occurrence.
Direct path steps and existential scans also use the dataset bound.
For longer fixed paths, backwards semijoins discard dead ends before
forward joins enumerate each complete route with its multiplicity. A bare ASK over an acyclic basic graph pattern with
query blank nodes uses semijoins to check for a common solution. Smaller
explicit table buckets preserve the full private scan capacity.
`BIND(- 1 AS ?n)` binds the integer −1, so EXISTS
can match that RDF term. Expression errors leave the target unbound.
For arithmetic comparisons such as `?n + 1 != ?y`, use exact integers
(including XSD integer subtypes in VALUES) or decimals. An IRI or blank
node compares unequal to a numeric result. For floats and doubles, supply
constants or a finite public `VALUES` domain.
A private arithmetic operand must fit the credential read profile unless
its complete cell equals a public parameter. Matching the numeric value
alone is insufficient.

In EXISTS and NOT EXISTS, captured bindings constrain subquery inputs before
projection and both sides of OPTIONAL before matching. Dependent nested
tests also capture locally bound terms. Both operands of MINUS share the outer
solution, so a compatible right row always removes the left row. Planning
refuses MINUS there when the outer solution may bind no variable.
The planner refuses unordered slices and SAMPLE/MIN/MAX that can choose a
capture for FILTER, BIND or an OPTIONAL condition. A group key can feed
a join and a capture while an unrelated MAX appears in the result. COUNT
remains available. An outer OPTIONAL may use LIMIT 1 for an unrelated label.
Inside the body, a sliced OPTIONAL is allowed when only emptiness matters.
The subprocess driver remains native.
Use `plan_closed::exists_row_bounds` to keep smaller capture inputs when raising
the row limits for a fixture. Code generation checks every capture against its
input capacity. For SELECT, `statement::Layout::new(&plan).rows` follows the
final projection's public capacity, which can be below the request ceiling.
The [closed graph fixture adapter](references/query-method-contracts.md#closed-graph-fixtures)
documents canonical fixture ordering, per-table bounds and the current integration
boundary. Source generation, interpreter checks, circuit execution and proof
verification have separate evidence requirements.
Open verification uses `Compiler::verify_with_issuer_decision` in Rust. The separate V5
zkVM host supports listed keys and `authenticated_rdf::OpenIssuerRequest` only.
For hidden or revealed `ecdsa-rdfc-2019` use `Cryptosuite::EcdsaRdfc2019` and a compressed
P-256 SEC1 byte vector in `AuthorizedKey.public_key`. Ed25519 uses a 32-byte
vector. For `mldsa44-rdfc-2024`, select `Cryptosuite::Mldsa44Rdfc2024` and
pin the 1312 raw public key bytes. Hidden mode verifies the raw signature
inside the guest. The V5 journal binds the suite identifier.

For hidden `Cryptosuite::VcJwtEs256`, pin a compressed P-256 key and call
`authenticated_rdf::verify_vc_jwt(compact, &policy)`. Signed `exp` maps to UTC
`validUntil`. Both must denote the same instant. V5 leaves `iat` unmapped.
For `EcdsaSd2023` (positive ASK only) and `Bbs2023`, base proofs require
`mandatoryPointers == ["/issuer"]`. The [answer adapters](../zk-answers/SKILL.md)
derive public proofs for `evaluate_disclosed`. Use the host's
`authenticated_rdf::session_limit(suite)` for the larger BBS pairing budget.

The [V5 model](references/authenticated-rdf-model.md) exposes
`authenticated_rdf::check_rdf_sizes` for standard frame bounds and `RDFC_LIMITS`
for canonicalization. V5 applies the selected suite's proof configuration byte
limit. All configuration statements must share one blank subject. Credential
documents must omit the `vcq:verifiedIssuer` predicate. The relation builds
one named graph per credential, the `vcq:verifiedIssuers` graph and a default
graph that merges the credential graphs (`Mapping::VerifiedIssuerGraphs`, the
only mapping). Only the guest generates the issuer links, after checking the
credentials. To attribute a claim to an issuer, join `GRAPH ?g` with the issuer
graph. A default-graph pattern reads all credentials together.
Use `authenticated_rdf::canonical_select` on a table evaluated with
`QueryBudget::canonical_answers`. Use `authenticated_rdf::check_select` on
the host to check the [result form](references/authenticated-rdf-model.md#select-results)
against a parsed query without running a prover.
V5 uses RDFC-1.0 Appendix A for signature inputs. Both the exact and V5 guests use the Appendix A graph
encoder for CONSTRUCT. When that encoder changes, export and approve each
rebuilt image separately before verifying receipts. Earlier receipts cover
only their recorded images. The VCQ [parameter digest](references/vcq-authenticated-rdf-adapter.md#policy-binding)
binds `Cryptosuite::max_witness_bytes()`. Only selective suites use
`MAX_SD_WITNESS_BYTES`. The VCQ adapter accepts only hidden
Ed25519 or ML-DSA-44 RDFC with listed keys, and admits `GRAPH` only for
`CredentialNamedGraphs` requests. See the [guest build inputs](references/authenticated-rdf-guest.md#features-and-images).
The host feature [`mpc-input`](../../zk/sparql-evaluator/mpc-input/README.md) uses a separate guest.
It checks a holder's committed stores, fact bins and local zero rows or sums against signed
credentials. Use an approved image for version 1 and plan digest `/6`. The proof covers one
join with the columns layout. Set `Limits::layout` to `Layout::Columns` for grouped queries.
Build the statement with `sparq_mpc_proved_input::statement`. Convert each shared table's
opening with `sparq_mpc_proved_input::opening`. Keep the openings private. The guest checks
each distinct fact key's bin against its two buckets. The journal omits the placement.
The [Lean operator model](../../formal/zk-sparql-lean/README.md) proves bag semantics
for a hand-written fragment and lists the assumptions for relating it to Noir.
SELECT release encoding and ORDER BY are outside that fragment.

For [CONSTRUCT in native Noir](references/query-method-contracts.md#construct-graphs),
use `QueryForm::Construct`, `ResultContract::GraphRdfc10` and a holder-approved
`BucketPolicy`. The research-grade, externally unaudited compiler returns
`Answer::Construct { ntriples }` as canonical `resultGraph` text. RDFC-1.0 Appendix A
uses the same escapes for blank-node hashing and output. When building a
witness directly, call `trace.release(&plan, &vocabulary, &SuiteEncoder)?` first.

For SELECT, use `Plan::released_variables()` for answer columns and
`Plan::result_schema()` for the proved table. Use `trace.witness_result(&plan)`
for witness generation and `Compiler::verify` for acceptance. The Rust and
Node verifiers share `Answer::encode_for_plan`. It checks the bindings and
order specified by the disclosure plan, and checks uniqueness when
`Plan::released_set()` marks terminal set equality. Unsliced ORDER BY on
released columns uses the value order and breaks ties by canonical term order.
Released blank nodes are `b0`, `b1` and so on in order of first appearance in
the presented rows. Verification refuses any other numbering. Call
`trace.release` once and present the answer it returns.
Rebuild requests when folding public arithmetic changes the plan. See the
[disclosure rules](../../research/zk-minimal-disclosure.md).

The Noir query compiler admits bounded property paths. Sequences and alternatives
preserve multiplicity. Sequence midpoints stay local to each sequence join, and
repetition returns distinct endpoint pairs. Steps and
zero-length matches follow the active graph. The default graph contains the merged
claims. A `GRAPH` pattern can select the reserved issuer graph. See the
[property path profile](references/query-method-contracts.md#property-paths) for
capacity refusals and composition limits.

For an authenticated Noir query, use
`request.with_signature_mode(SignatureMode::Revealed)?` to bind revealed mode
into the verifier's request digest. `Compiler::prove` and
`Compiler::prove_with_envelope` then disclose the issuer Schnorr signature,
signed digest word, signer public key and `RecordIdentifiers` (securing mechanism,
cryptosuite, verification method, and the issuer under open issuers) for each
credential, in slot order.
These values link repeated presentations of the credential. `Compiler::verify`
uses the stored request, resolves each issuer from the policy entry with the
record's verification method (or from the issuer evidence under open issuers),
refuses a record that disagrees and checks those signatures outside the circuit.
The proof binds the signed words, signer keys, verification methods and issuers
slot by slot to the credential openings and the stored issuer root. A request
that names no issuers refuses revealed mode. Hidden is the default. It keeps signatures and per-slot
signer keys as private witnesses, with signed digests computed inside the same
circuit for signature verification. Both modes keep credential openings,
presentation salts and query traces in the witness. The released answer or trust
roster can still identify the signer. `capacity::MAX_CREDENTIALS` is the protocol
ceiling for credential slots, and the stored request may impose a smaller bound.

The detached exact-evaluator host crate's optional `vcq` feature (off by default) adds
the first `QueryMethod` adapter, `sparq_proved_evaluator::vcq::Risc0ExactV3`, over the V3 relation:
bag SELECT, boolean ASK and CONSTRUCT graphs under holder-declared or verifier-agreed authority,
with the fixed default V3 policy. It binds the stored request through a derived nonce and consumes
the original challenge once, after every other check. It authenticates no credential and checks no
status or holder key. The ignored `host/tests/vcq_genuine.rs` prove and verify-only row-bound modes
take an explicit `SPARQ_VCQ_PROOF_JOB`. One run at source `872c219ca` was independently certified
(seven genuine Succinct receipts, one rejected as `capacity`; public synthetic fixture, not a full
gate, no benchmark). See [vcq exact adapter](references/vcq-exact-adapter.md) for tuples and caveats.

For the opt-in synthetic selected-support measurement adapter, its strict
experiment manifest, timing boundaries and unavailable stages, see
[experiment instructions](../../bench/zk-compose/experiments/README.md). Driver
measurements are explicitly enabled by `with_stage_metrics()` and drained by
`take_stage_metrics()`; they remain local diagnostics outside presentations. Local
measurements are NONcanonical and do not establish external security assurance.

Use the [binding corpus and replay harness](../../bench/zk-bindings/README.md) to retain original goldens and separate native, actual constraint, and genuine proof coverage. Imported negative cases require their declared rejection category and phase; an ambiguous evaluation/budget error cannot certify capacity rejection. Explicit version-specific positive goldens preserve the original V1 rejections and unchanged inputs. The [existing engine/storage replay](../../bench/zk-bindings/engine-replay.md) preserves seed/query/dataset identity; normalized oracle agreement never authorizes proof reuse. The experimental [engine proof replay bridge](../../bench/zk-bindings/engine-proof-replay.md) (`sparq_proved_evaluator_model::replay` plus the `engine_replay_proof` host example) prepares one retained cell for exact V3 evaluation and can prove and independently verify it; it authenticates no source credential. The Turtle conversion and original-file hash checks are host checks, not proved by the guest. Only a verifier-agreed anchor that the verifier prepared from the originals binds the converted N-Quads to them. For synthetic experiments, `engine_replay_setup synthetic REPLAY_DIR PROFILE EXPECTED.json RUN_ID NEW_OUTPUT_DIR` writes `holder.json`, `holder-declared.json`, `verifier-agreed.json`, a byte-exact `expected.json` and `setup.json`. Before writing, it checks both authorities natively against the independently supplied expectation. It creates no proof. Its `RUN_ID`-derived nonces are test challenges, never a production challenge source. The host computes its agreed anchor from the original `data.ttl` while also acting as holder, so that anchor is test-setup trust input, not source authentication. The ignored `real_engine_replay_omission_is_an_observed_guest_abort` test (`SPARQ_ENGINE_REPLAY_OMISSION_JOB`) creates no proof. It requires the exact SDK guest-abort message for an omitted statement under the agreed anchor. That is an observed execution rejection, not a negative cryptographic proof.

The V5 host also exposes `AnswerPresentation`, `verify_answer_with_artifact` and
`verify_answer_with_artifact_timed`. The timed entry point partitions the existing
verifier work once, with an absent signature interval in hidden mode; see the
[authenticated RDF guest reference](references/authenticated-rdf-guest.md) and its
linked host measurement boundaries. Authenticated evaluator requests may use `GRAPH` over the credential
graphs and the issuer graph. Size records distinguish serde_json number-array
carriers from complete bincode companion encodings. These local diagnostics add no cryptographic
assurance; external audit remains pending.

## Field hex values

For a constraint backend mirroring the native hash, `sparq_zk::poseidon2::parameters()`
returns the internal diagonal and round constants in permutation order.

Hardening: field-hex values compare by field element, with a canonical serialized form.
`types::FieldHex` accepts short, uppercase and prefix-free spellings without
changing their field value. `to_field()` uses
`sparq_zk::field::field_from_hex_str_strict`, which refuses malformed hex and
integers at or above the modulus; the existing `field_from_hex_str` retains
modular reduction for callers that explicitly need it. `canonical()` returns
`field_to_hex` for valid values and the original text otherwise; use it as the
key for field sets and maps. Equality compares valid values by element and
invalid values by exact text. Deserialization preserves input text, while
serialization emits canonical valid hex.
Invalid text round-trips verbatim and is refused when parsed.

## Issuance

Use `sig::SecretKey::generate()` for platform CSPRNG keys and its canonical
byte/hex export and import for caller-owned storage. See the
[key format, validation and custody contract](references/successful-results.md#issuer-key-generation-and-storage).

Issuance hardening: a typed attestation API that always binds the commitment method for dual-leaf and value-only commitments.
Use `sig::SecretKey::attest(&MethodCommitment, &salt, &status_ref, holder_pk_digest)`
for every non-string-canonical issuance. `None` selects the presentation message
(`ZKSIG_M5`); `Some(&holder_digest)` selects the holder message (`ZKSIG_M4`).
The API derives the scheme digest from `MethodCommitment.method`.
`commit::GraphCommitment::method_commitment()` supplies the string-canonical pair;
`dual_leaf::DualGraphCommitment::method_commitment()` supplies the version recorded
by the V1 or V2 builder (`dual-leaf` feature). For the opt-in value-only research
dial, construct `sig::MethodCommitment { method: CommitmentMethod::ValueOnlyV1,
commitment }` and use the same issuance call. Existing method-selection restrictions
and external-audit obligations remain unchanged. The [quickstart](#quickstart) issues a credential this way.
The four raw `sign_commitment*` helpers are for string-canonical legacy commitments only.
[`scripts/check-raw-commitment-signers.py`](../../scripts/check-raw-commitment-signers.py)
inventories non-test raw signer calls with counted certification exceptions;
`docs-quality / quick-gates` runs it and its self-tests on every PR.

The research query compiler uses `driver::ProgramProver` over a caller-controlled
Nargo workspace and a checked package identifier. Its `compile`, `execute`,
`prove`, `canonical_vk` and `verify_with` entries share the existing driver,
private witness lifecycle and exact pinned-version matcher. `execute` discards
its private witness after checking the relation. The caller derives its package,
key and public inputs independently of the presentation.
`CircuitProver::with_crs_path` and `ProgramProver::with_crs_path` select an existing
local CRS cache directory; absent this setting, the native tool uses its default cache.
The query compiler exposes the same explicit path setting. Its draft
`method::Compiler::{prepare, prove, verify}` primitive lives in `driver.rs`;
`request::Request` owns the stored protocol request, bounds and expected key.
The default generated proof path opens complete Poseidon Merkle-suite credentials and
checks canonical trust-member membership in both signature modes. The circuit
verifies issuer signatures in hidden mode, and the verifier checks them natively
in revealed mode. Use `Request::new_authenticated_with_envelope` for typed policy
or `Request::new_authenticated` to supply the authoritative issuer root.
`Compiler::prove` takes `credential::Credential` inputs. The fixed
`credential::SuiteEncoder` drives request constants and RDF result reconstruction.
For distinct public quad limits per credential slot, use
`prepare_with_credential_quad_bounds` and
`Request::new_authenticated_with_quad_bounds`. The default-off `ordered-json` test feature exercises request canonicalization
with the insertion-order JSON backend. The public inputs carry the issuer root
and ordered quad limits as well as the request, commitment and result. The statement
lane supplies the protocol adapter and holder, status and validity envelope.
Verification derives its plan and result encoding from the stored request and RDF
answer and consumes the original challenge last. Toolchain pins and verifier
target are independent of the cache location.

For W3C `ecdsa-rdfc-2019` use the research-grade, externally unaudited Rust Noir
profile with listed bearer issuers. Use one suite per plan. The direct ACIR backend
refuses ECDSA. Changing only the proof configuration (including `created`) leaves
the document hash unchanged and a repeated credential is refused in either mode.
Pass `OpeningProfile::EcdsaRdfc2019(bytes)`
to `prepare_with_opening_profile` and approve that plan with `BucketPolicy`.
Set `accepted_suites` to `request::ECDSA_SUITE` and store
`Request::new_ecdsa(stored, bounds, key, members, bytes)` with `ecdsa::TrustMember`
entries and `capacity::EcdsaBounds { document_bytes, config_bytes }`.
For per-slot quad or per-table row limits, call
`Request::new_ecdsa_with_bounds(stored, bounds, key, members, bytes, quad_bounds, table_rows)`
with the same optional slices as `Compiler::prepare_with_table_rows` and use
the default envelope features. Each credential must fit its own slot.
Use `Compiler::prove_ecdsa` with `ecdsa::Credential` and `Compiler::verify_ecdsa`.
Supply the complete RDFC-1.0 default graph and single assertion proof configuration
including final line feeds, raw P-256 signature and compressed SEC1 key.
Use Appendix A escapes, including U+FFFE and U+FFFF. An optional `created` is
an XSD 1.1 dateTime of up to 32 bytes. Keep its signed fractional seconds intact.
The [profile](../../crates/sparq-zk-query/README.md#w3c-ecdsa-rdfc-2019)
sets the byte limits. Revealed mode publishes both unsalted SHA-256 hashes.

`capacity::OpeningProfile::Indexed { run, presence }` selects only
`schnorr-poseidon2-merkle-pos-2026`. Use the Noir compiler and set
`accepted_suites` to `request::INDEXED_SUITE`. The
[merkle-credentials skill](../merkle-credentials/SKILL.md) defines the P-O-S
index key, signed message and issuer ordering rules. For both indexed profiles,
including full openings, `request::method` selects the provisional
`request::INDEXED_METHOD` in the descriptor, canonical RDF and answers offer.
Other profiles, including P-256, use `request::METHOD`.

The plan hash binds the opening choice. `Plan::opens_scans_by_index` reports
whether the plan uses paths. Both path openings require at least one scan,
issuer authorization alone (`envelopeFeatures` is zero) and a plan built from
unit, scan, values, join, filter, projection, distinct and slice. For holder
binding use `LongObjects` with the original Poseidon2 Merkle member.

- **Sorted range** (`presence: false`) supports `SELECT` and `ASK`, including
  slices. Every scan must have a constant predicate and variable subject, or
  three constants. A direct filter on the object variable can narrow the
  prefix by at most one lower and one upper comparison in the same decimal
  or date class. Other filters apply to the complete prefix. The circuit
  authenticates the contiguous run and its bracketing neighbours against the
  signed root. It checks consecutive positions, strictly increasing keys,
  membership inside the run and the lower and upper bounds at the neighbours
  or at positions zero and the signed count. This gives exact scans for joins
  and proves absence with an empty run. Other eligible indexed plans use
  full recomputation under the same indexed profile. A range that fixes the
  object or bounds it by an interval checks the key of every opened leaf
  against its lexical form, which makes a very large program whose native
  proofs are not reliable. `Plan::ranges_check_object_keys` reports such a
  plan, and the answers adapter refuses it. Under both indexed profiles a
  filter that is not part of a range repeats the check for each row of its
  input. That case is not reported, so keep its row capacity small.
- **Presence** (`presence: true`) requires a positive `ASK` without
  `LIMIT` or `OFFSET`. No scan pattern may combine a constant subject with a
  variable predicate or object. The circuit checks
  the paths of the selected quads and requires a true result.

`bounds.openedRun` publishes `run`, a capacity of 1 through 64 per scan per
credential. The named capacity is `Error::Capacity("opened run")`.
Range counts every matching quad before slicing. For presence with one scan,
no `VALUES` and at most one pushed interval as the only filter, the holder
selects the first qualifying quad per credential in primary-tree order
(CIRC-40) before applying the capacity.

Indexed plans require the canonical envelope. Both signature modes return
`Error::Unsupported("indexed opening requires canonical envelope")` for suite fixtures.
Presence and range openings admit one credential per issuer. A repeated issuer
returns `Error::Invalid("indexed issuer repeated")` even with different claims.
An accepted opened proof thus shows, also in hidden mode, that the issuers differ
and that no scan selected more than `run` quads of one credential. Tell the
holder before asking for consent.
The issuer trust leaf names the member that the profile opens. Build the policy
with `envelope_policy::derive_for(&policy, profile)`. A root from `derive`
authorizes keys for the ordinary member only, and an indexed request refuses it
with `issuer authorization set`.
Whole indexed openings and graph assembly return `Error::DuplicateCredential`
for the same issuer and content across salts. The content value consists of the quad count and the unsalted quad
hashes in increasing order. The host applies `indexed::check_admission` before
rendering. For full openings, `core::ops_core_statement::check_suite_dataset`
compares the authorized issuer and the private content digest across occupied
slots. The dataset commitment covers the signed messages in holder order.
Both indexed paths bind the complete result digest. Revealed mode also binds each
message, key, verification method and authorized issuer.

Value reads under an indexed profile are the reads of every other profile, so
they admit every comparison class. Selectors that fix an object or carry an
interval recompute the comparison key from each literal's lexical form in the
run and both neighbours. The object limit is 65 bytes and the datatype IRI limit
is 41 bytes for those literals and for every value read. For example, the
datatype IRIs for `xsd:int` and `xsd:integer` fit, and `xsd:unsignedInt` does
not. A term that no selector or expression reads enters by its digest and has no
length limit in a path opening. A predicate-only selector reads no object key.

Generate a supplied-cell operator program directly from the lowered plan with
`codegen::generate_operator_fixture(&plan)`. Use `Request::new_operator_fixture`
when a test needs an unauthenticated fixture request. Authenticated proofs require
an authenticated request.

Public request bounds can reach four credentials, 256 quads per credential
and 64 rows per table. `OpeningProfile::Wide` allows up to 256 UTF-8 bytes
each for resources, object lexicals and datatype IRIs, and 128 bytes for a
language tag. Select the profile before opening any credentials. Its limits
apply to each signed object and to every expression read of that object.
For example, `isNumeric` can check an `xsd:unsignedLong` and return false
on a language-tagged literal in the same column.

See [expressions on signed RDF terms](references/noir-expressions.md)
for string, calendar and numeric functions, casts, arithmetic predicates,
mixed `IN` lists, conditional comparisons, the `GroupAggregate::lexical`,
`evaluated` and `missing` fields and the version 18 capability flags.
For supplied-cell fixtures use
`interp::evaluate_with_vocabulary(&plan, &cells, &encoder, terms)` or
`dataset.with_vocabulary(terms)` with a `Vec<oxrdf::Term>` of the input
terms. The proof driver gathers them from the signed documents.
Equality, ordering and `IN` can need the spelling of a private instant
even when the public operand has a compact key. The evaluator collects
public spellings from the request, including `VALUES` and aliases. If a required preimage is absent, `interp::evaluate`
returns `Error::Invalid("missing RDF vocabulary".into())`.
For expressions over constants or a finite public `VALUES` domain,
lowering can compute the alternatives in advance. For predicates it checks whether
all public candidates fit the comparison keys. If any need extra precision,
the plan records the engine's Boolean results and errors for the domain.
Scalar plans bind folded RDF results and mark expression operands in groups.
`SUM` and `AVG` are unbound when an operand is unbound or its expression fails, except that `AVG` without any value is zero.
A join can select rows privately from that domain. The generated
program checks each selection by RDF identity and represents an expression
error as an unbound term. Term tests, `IF` and `COALESCE` can also consume
credential columns. Use `Trace::release` to recover computed aggregate literals.

Native holders start with the published Node catalogue's row bucket allow-list.
For a custom list, start with `capacity::BucketPolicy::default()`, call
`allow_plan(&plan)` for each independently selected plan and pass the policy to
`Compiler::with_bucket_policy`. `Compiler::holder_plan(&request)` checks the
request's plan hash and public row limit. `prove` and `prove_with_envelope`
return `Error::RowBucketsNotAllowed` on a policy miss before compiling or
generating a witness. An interpreter capacity failure returns
`Error::EvaluationCapacity` from both proving methods. To inspect the reason
locally, configure `Compiler::with_capacity_diagnostics` with a callback that
implements `UnwindSafe` and `RefUnwindSafe`. These bounds let callers keep using
`Compiler` with `catch_unwind`. The plan hash identifies the source that this
release generates. A key belongs to the plan hash and the trusted library source,
so index stored keys by both. Include the exact public row limit when approving
requests. See the
[query-method contracts](references/query-method-contracts.md#holder-row-bucket-policy).

The query crate's `envelope_policy::{PolicyInput, derive, public_words}` helper
prepares the agreed public policy extension from typed stored-policy input.
`TrustMember` binds issuer, verification method, suite and key; `HolderBinding`
selects all issuers when its issuer list is absent, or a non-empty explicit list with
a capacity of four before deduplication. An empty list is refused with
`Invalid("empty holder issuer list")`. To require no holder keys, omit `holderBinding`.
`AcceptedSnapshots` takes verifier-curated digests. The helper sorts canonical set
members, computes minimal roots/depths and emits zero words for disabled conditions.
`holder_message` hashes the complete request digest for holder signing. `status_leaf`
and `snapshot_digest` reproduce the tagged status-tree encodings; callers authenticate
and admit the status list separately. The fixture generator uses these same helpers.
The digest remains a separate host-computed public input. This helper is not yet
admitted as a complete generated method. The envelope consumes authenticated suite metadata,
uses exact Unix epoch milliseconds for request instants, and scopes graph names by the public
request digest. Generated policy enforcement remains an integration item; the method is not
externally audited. `check_holder_key` binds each active credential's key, and
`check_holder_signatures` checks the accumulated required slots once across the batch;
generated callers must derive those slots from active credentials and the public policy.
`credential_dataset<N, O, G>(credential, issuer, view)` consumes the direct result of
`ops_core_suite::convert_authenticated`, with the same credential index bound at authentication and
conversion and the public request digest supplied to conversion. The view is internal data,
never an independent witness. The builder uses the operator order and fixes its sorting depth
`G` so the smallest tree covers the default/named copies plus the issuer assertion.

## Prerequisites

- **Noir toolchain on `PATH`** (the only way to prove/verify): `nargo` **1.0.0-beta.21** and Barretenberg `bb` **5.0.0-nightly.20260324** (bb target `noir-recursive`). Other versions may change the bb public-input byte layout the verifier reconstructs against. If `nargo`/`bb` are absent, all host-side helpers still work, but nothing can be proved or verified.
- **Running the LIVE test suites.** The integration suites in `crates/sparq-zk-compose/tests/`
  split into a structural half (no external tooling) and a LIVE half that shells out to a real
  `nargo execute` and/or `bb prove`/`bb verify`. The LIVE half shares one gate
  (`tests/support/mod.rs`, `support::gate`) which **fails the test** when `nargo`/`bb` are
  missing, naming the missing tool — a toolchain-free run can no longer report `ok` for a body
  that never executed. Put the tools on `PATH` to run them (in a cloud container they are
  installed outside `PATH`: `export PATH=$PATH:/root/.nargo/bin:/root/.bb`).
  A live test owns the returned token and consumes it with `support::complete(token)`
  as its last statement after all assertions (before a tail `Ok(())`, if present).
  The job ledger requires `enter <file>:<line>` and `complete <file>:<line>` for each
  expected gate site. It records a set of sites, so any completed corpus job satisfies
  the adapter's shared `run_job` key; `bench/zk-bindings/run.py` grades every corpus
  job, and a campaign failure still fails its step. Native adapter jobs require no
  external tools; other tiers require the pinned toolchain, including version checks.
  - `SPARQ_ZK_ALLOW_MISSING_TOOLCHAIN` (default: unset) — set to a non-empty value other than
    `0` to declare a lane deliberately toolchain-free. Each live test then prints
    `SKIP <test>: …` to stderr and returns instead of failing (nextest hides that line for a
    passing test unless `success-output` is set; the lane's environment is the declaration).
    `ci.yml` and `feature-matrix.yml` set it at workflow level (neither installs the
    toolchain); `zk-toolchain.yml`, which does install it, asserts the variable is **unset**
    so a stray export cannot silently restore the old false green, and runs both the
    `#[ignore]`d live suites and the default-run live tests with the toolchain on `PATH`.
- **Compiled circuit family** lives at `zk/compose/` in the repo (a Nargo workspace, NOT linked — driven by subprocess). `CircuitProver::from_crate_root()` locates it as `../../zk/compose` relative to the crate. `ProgramProver::new(workspace, package)` takes any one package of a workspace.
- **Cargo deps** (both crates are `publish = false` and no default member needs them; the `result` module needs the feature `successful-results`):
  ```toml
  sparq-zk = { path = "crates/sparq-zk" }
  sparq-zk-compose = { path = "crates/sparq-zk-compose", features = ["successful-results"] }
  ```

## Quickstart

Issue a credential, prove an answer with a hidden number, and check the proof. It needs the feature `successful-results` and both tools on `PATH`.

```rust
use std::collections::BTreeMap;

use oxrdf::{Literal, NamedNode, Term, Triple};
use sparq_zk::{commit::commit_triples, encode::salt_from_bytes, sig};
use sparq_zk_compose::driver::CircuitProver;
use sparq_zk_compose::result::{prepare_result, verify_result, ResultCredential, ResultPolicy};
use sparq_zk_compose::types::StatusListSnapshot;
use sparq_zk_compose::{InMemorySeenNonces, VerifierNonce};

// 1. The issuer commits to a graph and signs the commitment, its method and its status entry.
let iri = |s: &str| NamedNode::new(s).unwrap();
let facts = [
    Triple::new(iri("urn:alice"), iri("urn:name"), Literal::new_simple_literal("Alice")),
    Triple::new(iri("urn:alice"), iri("urn:age"), Literal::from(30)),
];
let graph = commit_triples(&facts, salt_from_bytes(&[7; 32])).unwrap(); // use random bytes
let issuer = sig::SecretKey::generate().unwrap();
let (list, index, version) = ("urn:status", 3, 1);
let status = sig::status_ref_digest(&sig::status_list_id_to_field(list), index, version);
let signature = issuer.attest(&graph.method_commitment(), &graph.salt, &status, None);
let credential = ResultCredential {
    graph,
    issuer: issuer.public_key(),
    signature: sig::signature_from_hex(&signature).unwrap(),
    status_list: list.into(),
    status_version: version,
    status_index: index,
};

// 2. The verifier fixes the query, whom it trusts, and a fresh nonce.
let query = "SELECT DISTINCT ?name WHERE { ?p <urn:name> ?name ; <urn:age> ?age FILTER(?age >= 18) }";
let policy = ResultPolicy {
    trusted_issuers: vec![issuer.public_key()],
    snapshots: vec![StatusListSnapshot { status_list: list.into(), version, bits: vec![0; 16] }],
    min_version: 1,
    max_version: 1,
    admit_unbound_legacy: false,
};
let nonce = VerifierNonce::from_hex("0x2a").unwrap(); // use a random value, once

// 3. The holder proves the answer. The age stays hidden.
let rows = [BTreeMap::from([("name".to_owned(), Term::from(Literal::new_simple_literal("Alice")))])];
let prover = CircuitProver::from_crate_root();
let dir = std::env::temp_dir().join("sparq-zk-quickstart");
let proof = prepare_result(query, &[credential], &rows, &policy, &nonce)
    .unwrap()
    .prove(&prover, &dir, "quickstart")
    .unwrap();

// 4. The verifier checks it. Use FileSeenNonces outside of tests.
let seen = InMemorySeenNonces::new();
verify_result(query, &proof, &policy, &nonce, &seen, &prover, &dir.join("verify")).unwrap();
```

## Key APIs

Stage 1 (`sparq-zk`):
- `encode::salt_from_bytes(&[u8;32]) -> Fr` — a per-graph bnode salt. In trusted ingest use `ingest::IngestedDataset` instead (mints a fresh globally-unique salt per graph).
- `commit::commit_triples(triples: &[Triple], salt: Fr) -> Result<GraphCommitment, CommitError>` and `commit::commit_graph_content(&sparq_core::Graph, salt) -> Result<GraphCommitment, _>`. `GraphCommitment { canonical, leaves, commitment: Fr, salt: Fr }`.
- `commit::CommitmentMethod` (sq-zzxt, config-only — selects HOW a graph was committed over the `zk:scheme` slot): `StringCanonicalV1` (the byte-unchanged `DEFAULT`/back-compat anchor) · `DualLeafV1` (RECOGNISED and verifiable, but NOT production-selectable — it records the in-band no-value sentinel `research/zk-field-native-encoding.md` §14.1 asks to be out of band; see `dual_leaf_v2::*`) · `DualLeafV2` (scheme IRI `registry::ZK_SCHEME_POSEIDON2_DUALLEAF_V2` — the dual-leaf method selectable for NEW issuance) · `ValueOnlyV1` (only under the OFF-by-default `commitment-value-only` feature — a **benchmark/research dial, never a production default**). A **closed, fail-closed enum**: `from_scheme_iri(iri) -> Option<Self>` returns `None` on an unknown/unselectable IRI (never a default). `scheme_iri()`/`scheme_node()` serialize it; `removes_inv_vl()` / `is_production_selectable()` report the honest per-method posture, and `checked_for_issuance() -> Result<Self, MethodNotSelectable>` / `checked_for(MethodUse) -> Result<Self, MethodNotSelectable>` turn that posture into a REFUSAL a new-issuance path cannot skip (`MethodUse::{NewIssuance, LegacyAlreadyIssued}` — `NewIssuance` is the `Default` and refuses a superseded version or a research dial; `LegacyAlreadyIssued` is the written-down opt-in for re-deriving or re-verifying an ALREADY-ISSUED commitment, which accepts every recognised method; `MethodNotSelectable::{method, scheme_iri}` names what was refused). `RegistryEntry::method() -> Option<CommitmentMethod>` reads the selection; The method is set only at CONSTRUCTION and the `scheme` field is private (read it with `RegistryEntry::scheme()`): `RegistryEntry::from_commitment(doc, &graph_commitment)` makes an unsigned entry whose `C(G)`, salt and method all come from the commitment (the ingest paths use it), `RegistryEntry::new_already_issued(doc, c, salt, m)` records a method AS-IS (what DECODING and ALREADY-ISSUED entries need, so it still accepts `DualLeafV1`), and `RegistryEntry::new_for_issuance(doc, c, salt, m)` / the signed `RegistryEntry::issued(doc, c, salt, m, sk)` / `issued_with_status(doc, c, salt, m, status_list, index, version, status, sk)` return `Result<Self, MethodNotSelectable>` and refuse a non-selectable method. The issuer signature covers the recorded method for EVERY method, `string-canonical` included: issuance signs `sig::commitment_message_with_scheme` / `commitment_message_with_status_and_scheme` over `sig::scheme_iri_to_field(scheme)`, and `verify_commitment_signature{,_with_status}` recompute it from the recorded scheme, so changing an entry's `zk:scheme` after signing fails verification and an unrecognised scheme fails closed. A registry entry is never verified over the method-independent `commitment_message_with_salt` / `commitment_message_with_status` message, so a registry signature made before the method binding does not verify (none shipped: `sparq-zk` is unpublished and no released artifact calls registry issuance). Recording is NOT retirement: an existing entry keeps its method and retiring one in a deployed registry stays the operator's choice. These host entry points take the same `MethodUse` argument and fail closed on `NewIssuance`: `dual_leaf::{commit_triples_dual, commit_graph_dual}(…, MethodUse)` (new `DualCommitError::MethodNotSelectable`), `dispatch::resolve_circuit_for_use(method, id, MethodUse)` (new `DispatchError::MethodNotSelectableForIssuance`; plain `resolve_circuit` stays the VERIFICATION view and refuses V1 value members) and compose's `driver::CircuitProver::prove_value_lane(method, MethodUse, challenge, &ValueLaneProof, out_dir, tag)` (refuses before any `nargo`/`bb` subprocess, `DriverError::Dispatch`). Compose's V1 value-lane builders, renderers and constants are reachable only by name under `legacy_v1::*` (see the dual-leaf value-lane entry below); the ordinary names produce V2 only. **`LegacyAlreadyIssued` is TRUSTED-CALLER INPUT**, not evidence of issuance history: nothing on these paths reads a signature, a registry entry or a timestamp to confirm it, so it records a written-down downgrade at the call site and no verifier gate may treat it as authenticated. The method a verifier acts on is the ATTESTED one (`method_auth`), authenticated separately and not derived from this flag. Per-term encoders (`dual_leaf::encode_literal`, `dual_leaf_boolean::encode_boolean`, `dual_leaf_datetime::{encode_datetime, encode_date}`, …) stay UNGATED building blocks — they produce components, not a commitment, a recorded entry, a rendered `Prover.toml` or a proof. **Config plumbing only — no circuit, no leaf-shape change** (the dual-leaf/value-only encodings + the per-method circuit dispatch are separate audit-gated beads); `DualLeafV1` and `DualLeafV2` carry the #769-accepted INV-VL downgrade (value↔lexical agreement rests on trusted-issuer honesty); V2 lanes are research-grade, not externally audited, an open external-audit obligation (CR-G8 / sq-qhy4), and asserts NO soundness/privacy property. <!-- privacy-claims-allow: opt-in config plumbing only; dual-leaf INV-VL downgrade framed as an OPEN audit obligation; asserts no soundness/privacy property; sq-qhy4 / CR-G8 -->
- `dual_leaf::*` (sq-xojl, behind the OFF-by-default `dual-leaf` feature — host encoding only, no circuit in this repository opens it): `encode_literal(&Literal) -> Result<DualLeafComponents, DualLeafError>` encodes a NON-NEGATIVE `xsd:integer` under the dual-leaf shape `Enc = h3(h3(VALUE_HOOK, DATATYPE_CONST, LANG_NONE), lexical_component, TYPE_CODE_LITERAL)` with **fail-closed same-leaf co-binding** (derives the value handle and the lexical hash from the SAME parse; a non-canonical / signed / overflowing form is rejected, so sparq's own ingest cannot self-desync); `DualLeafComponents { value_hook, datatype_const, lexical_component }` exposes `.value_component()` / `.leaf()` so the verifier/circuit cross-check reconstructs the committed `operand_enc`; `lexical_component` is byte-identical to the string-canonical `h_s` (identity ops unchanged). Selecting legacy `DualLeafV1` carries the #769-accepted **INV-VL downgrade** (value↔lexical agreement on the value-FILTER lane is trusted-issuer-honesty, NOT machine-enforced), an open external-audit obligation (CR-G8 / sq-qhy4); it asserts NO soundness/privacy property (estate NOT externally audited). Datatype classes (sq-2ezsx adds double + decimal): `encode_literal` (integer, sq-xojl), `encode_double` (`xsd:double` — accepts canonical scientific notation plus `INF`/`-INF`/`NaN`, rejecting Rust-parser extensions such as lowercase `e`, leading `+`, and redundant zeros; value handle = the SPARQL-numeric CANONICAL IEEE bits via `canonical_f64_bits`, so `-0.0`/`+0.0` and all NaN payloads collapse to ONE handle; sq-vh829), `encode_decimal` (`xsd:decimal` — value handle = the SIGNED scaled magnitude at the lexical's canonical fraction scale, with the scale folded into `datatype_const` via `decimal_datatype_const(fd)` so `"5.0"`/`"5.00"` get distinct handles). Both are fail-closed co-binding (a non-canonical form is rejected). **Whole-graph HOST commitment builder (sq-vvfte — the §11 bead-2 host slice):** `encode_term_dual(&Term, &Fr) -> Result<Option<Fr>, DualLeafError>` / `encode_triple_dual(&Triple, &Fr)` / `commit_triples_dual(&[Triple], Fr) -> Result<DualGraphCommitment, DualCommitError>` / `commit_graph_dual(&sparq_core::Graph, Fr)` are the `DualLeafV1` mirror of `encode.rs`/`commit.rs` — SAME RDFC10 canonicalization, SAME canonical leaf order (index = leaf index), SAME single flat Poseidon2 sponge; only the per-term leaf SHAPE changes to the design §3.2 value-first tuples: IRI `h3(NO_VALUE, blake3(iri), TYPE_CODE_IRI)`, blank node `h3(NO_VALUE, h2(salt_G, blake3(label)), TYPE_CODE_BLANK_NODE)` (Q6 salt-scoped inner retained), a hookable literal its lane encoder's `.leaf()`, and `xsd:string`/`rdf:langString`/opaque literals the DATATYPE-FOLDED degenerate `h3(h3(VALUE_NONE, blake3(datatype IRI), LANG_CONST), h_s, TYPE_CODE_LITERAL)` (design Q1's leaf-SHAPE choice resolved proceed-and-document, epic-owner sq-1s2.1; `LANG_CONST` = `lang_const(lang)` for `rdf:langString`, `LANG_NONE` otherwise). `degenerate_value_component(datatype, language) -> Result<Fr, DualLeafError>` is **fail-closed on the `LANG_NONE` separation**: a language tag whose constant equals `LANG_NONE` is refused with `DualLeafError::ReservedLanguageConstant` rather than encoded (`checked_lang_const(language) -> Result<Fr, DualLeafError>` is the gate; `lang_const` stays the raw derivation). `lang_const` is a 248-bit truncated BLAKE3 digest and `LANG_NONE` is the field element `1`, so the refusal fires only on a fixed-target preimage; it changes no committed value. This is the HOST half of the §14.1 assert; no Noir member asserts it for V1 (the in-circuit assert exists only in the V2 component-witnessed members selected by dedicated V2 ids). What separates a degenerate `value_component` from a real one **in this build** is the datatype-folded tuple plus the ROUTING discipline — slot 1 (`DATATYPE_CONST`), not slot 0: every hookable datatype is routed to its lane encoder by `encode_literal_dual` (so a hookable `DATATYPE_CONST` never carries a degenerate `value_component`), and no real `VALUE_HOOK` is ever emitted under a non-hookable one (`xsd:string`, `rdf:langString`, an opaque datatype). That routing argument is what the scoped test pins, and it does **NOT** retire the design's reserved-tag invariant: `research/zk-field-native-encoding.md` §14.1 additionally REQUIRES `VALUE_NONE` to be a domain-separated `blake3_field` constant ASSERTED outside the whole reachable handle band `[0, 2^64) ∪ (p − 2^64, p)`, host-side and in Noir — precisely because the routing argument stops holding the moment any lane degrades instead of rejecting. The shipped `VALUE_NONE = 2` sits INSIDE that band, so that invariant is **NOT discharged**: it stays an OPEN external-audit obligation (§14.3, CR-G8 / sq-qhy4), and the test proves only current routing plus `VALUE_NONE ∉ {0,1}` for the two unrouted boolean hooks — not the cross-lane reserved-tag exclusion. IRI / blank-node leaves instead take the FLAT slot-0 `NO_VALUE` sentinel (the same reserved tag, unfolded — they have neither a datatype nor a language to fold), and are separated from literals by the `TYPE_CODE` in slot 2 regardless. The slot-1 lexical component is byte-identical to the string-canonical `h_s` for EVERY term class, so term identity is unchanged. **Fail-closed ingest:** a literal on a HOOKABLE lane (`is_hookable_datatype`) whose lexical the lane encoder rejects fails the WHOLE commitment (`DualCommitError::Leaf`) — NEVER a silent string-lane downgrade (that downgrade is the §6 desync); an RDF-1.2 triple term yields `Ok(None)` → `DualCommitError::UncommittableTerm`. The `xsd:boolean` and `xsd:dateTime`/`xsd:date` lanes are a documented, tested SEAM (not yet routed; their degenerate/real value components still cannot collide — `VALUE_NONE ∉ {0,1}` and the dateTime/date `datatype_const`s are scale-folded). HOST slice ONLY — no circuit/verifier change (the scan/join leaf recompute, `reconstruct_public_inputs`, and the cross-vectors are the paired follow-on), and the DEFAULT `string-canonical` pipeline is byte-unchanged. <!-- privacy-claims-allow: opt-in dual-leaf host encoder; INV-VL downgrade framed as an OPEN audit obligation; fail-closed co-binding is a host mitigation, not a guarantee; asserts no soundness/privacy property; sq-qhy4 / CR-G8 -->
- `dual_leaf_boolean::encode_boolean(&Literal)` (sq-hh7a4) and `dual_leaf_datetime::{encode_datetime, encode_date}(&Literal)` (sq-we9vs) — the remaining **dual-leaf value lanes**, behind the SAME OFF-by-default `dual-leaf` feature, returning the SAME `DualLeafComponents` under the SAME fail-closed same-leaf co-binding as `dual_leaf`. The full lane set is therefore **integer · decimal · double · boolean · dateTime · date**. **`xsd:boolean` (design §3.3):** `VALUE_HOOK` = `0` (false) / `1` (true) under `dual_leaf_boolean::boolean_datatype_const()` (= BLAKE3 key derivation over the `xsd:boolean` IRI under the context `dual_leaf_boolean::BOOLEAN_LANE_CONTEXT`, a hash domain separate from the plain `blake3(datatype IRI)` a string-lane leaf folds, for every byte string, so no such leaf can be opened on the boolean FILTER, whose member range-checks the hook to `u64`) with the `LANG_NONE` sentinel; ONLY the canonical lexicals `"true"`/`"false"` are accepted — the XSD-legal but NON-canonical spellings `"1"`/`"0"` (and any other lexical form or datatype) are REJECTED with a `DualLeafError`, never silently canonicalised, so sparq's own commitments cannot self-desync. The handle is injective on the two boolean VALUES but MANY-TO-ONE on the TERM (reject-list (v): `"true"` and `"1"` denote one value), which is exactly why `lexical_component` stays EXACTLY the string-canonical `h_s = blake3_field(literal.to_string())` — identity ops (`sameTerm`/`DISTINCT`/`join`) keep term identity unchanged. **`xsd:dateTime` / `xsd:date` (design §13):** `VALUE_HOOK = sign(T) * |T|` where `T` = milliseconds from `1970-01-01T00:00:00Z` on the XSD proleptic-Gregorian `timeOnTimeline` (NO leap seconds — XSD's timeline has none), at the member-fixed sub-second scale `EPOCH_SCALE_FS = 3`; canonical lexicals with `1..=FS` fraction digits are scaled UP to `FS` exactly, NEVER rounded (rounding would break injectivity AND desync the §6 co-binding), the sign is folded by field negation (mirroring `encode_decimal`) and `-0` cannot arise. `FS` is folded into the lane constant exactly like the decimal `@scale=` bind (B4): `datetime_datatype_const()` = `blake3("<xsd:dateTime IRI>@epochscale=3")` and `date_datatype_const()` = `blake3("<xsd:date IRI>@epochscale=3")`, so a hook at one scale can never collide a hook at another and `xsd:date` is its OWN lane (its hook is the scaled epoch of the date's STARTING instant, midnight UTC — XSD orders dates by their starting moment), which is load-bearing because the two hooks collide NUMERICALLY (`"1970-01-02Z"` and `"1970-01-02T00:00:00Z"` both hook `86_400_000`). **The §13.2 timezone rule — hookable domain = timezoned `Z` ONLY:** accepted lexicals are strict XSD-canonical `Z`-timezoned forms; fail-closed REJECTED (a `DualLeafError`, never a silent desynced leaf, never an implicit timezone) are **bare / un-timezoned** lexicals (XSD order between an un-timezoned and a timezoned value is PARTIAL — indeterminate inside the ±14:00 window — and mapping both into one scalar domain would compare indeterminate pairs determinately, inconsistent with the engine's own residual partial order, sq-2k5py), **non-`Z` offsets including `+00:00`/`-00:00`** (offset-normalisation is the documented §13.6 widening, NOT this module), **`24:00:00`** (two lexicals for one value) and the **leap second `60`** (not an XSD lexical), non-canonical year zeros, fractions with more than `FS` digits or a trailing zero, and a scaled-epoch magnitude overflowing `u64` (far-proleptic years — rejected, never wrapped, mirroring the integer lane). Within that domain the hook is injective-on-value within the datatype and, in slice 1, injective on the TERM too (the `Z`-only canonical domain admits one lexical per value), so no new row joins the §3.3 many-to-one hazard table until the §13.6 offset widening lands; `lexical_component` again stays EXACTLY the string-canonical `h_s`. Both lanes are the HOST half ONLY (no circuit/verifier change lands with them) and both inherit the #769-accepted **INV-VL downgrade** — value↔lexical agreement on the value-FILTER lane rests on TRUSTED-ISSUER HONESTY, not machine enforcement, and the §6 co-binding binds honest sparq ingest ONLY, not a malicious external issuer. The §13 rule set is itself registered as an OPEN external-audit obligation (gap **CR-G8** / `sq-qhy4`). Neither asserts a soundness or privacy property; the estate is NOT externally audited. Note the SEAM: these two lanes are deliberately NOT yet joined to `dual_leaf::is_hookable_datatype`, so under the whole-graph builder such literals still take the DEGENERATE string lane (see the `dual_leaf::*` entry). <!-- privacy-claims-allow: opt-in host encoders for two dual-leaf value lanes; the INV-VL downgrade and the §13 rule set are framed as OPEN audit obligations; the fail-closed co-binding is described as a host mitigation binding honest ingest only, not a guarantee; asserts no soundness/privacy property; sq-qhy4 / CR-G8 -->
- `dual_leaf_v2::*` (behind the SAME OFF-by-default `dual-leaf` feature — the `DualLeafV2` host scheme, added ALONGSIDE V1 with V1's constants, vectors and public API byte-unchanged): the V1 leaf SHAPE is kept and only the CONSTANTS are re-derived. `lane_const(datatype, params) -> Fr` derives a value-lane `DATATYPE_CONST` in BLAKE3's KEY-DERIVATION mode under the public context `LANE_CONTEXT` over the LENGTH-FRAMED pair `u32_be(len iri) ‖ iri ‖ u32_be(len params) ‖ params`, with the named lanes `integer_lane_const()` / `double_lane_const()` / `decimal_lane_const(fd)` / `boolean_lane_const()` (params `LANE_PARAMS_BOOLEAN = "bit"`) / `datetime_lane_const()` / `date_lane_const()`; `lang_const(language)` moves into its own `LANG_CONTEXT` domain; `degenerate_datatype_const(datatype)` is deliberately the PLAIN fold a string-lane leaf carries. The framing makes a lane constant injective in `(datatype, params)` jointly for ARBITRARY BYTE STRINGS (so the argument does not rest on the datatype being a valid IRI), and the two BLAKE3 modes put a lane constant and the plain fold in separate hash domains — both PROPERTIES under BLAKE3's mode domain separation and, after the 248-bit field reduction, its collision/preimage resistance, NOT unconditional facts. `value_none()` is derived under `VALUE_NONE_CONTEXT` and re-derived with a `u32` counter until it falls OUTSIDE the reachable handle band, which `is_in_handle_band(&Fr)` decides and a host test asserts — that asserted exclusion discharges the §14.1 reserved-tag requirement FOR V2 **on the HOST side** (the in-circuit MIRROR has shipped as the `zk/dual-leaf-v2` Noir library — `VALUE_NONE_V2`, `LANG_NONE` and the scale-free lane constants as `global`s, the band exclusion re-checked by `nargo test`, each literal pinned to its host derivation by `crates/sparq-zk/tests/dual_leaf_v2_noir_pin.rs` — and `compose_core::dual_leaf_v2_leaf::recompute_term` imports it to assert the band exclusion at each witnessed component site, but no compiled program uses it) (V1's `VALUE_NONE = 2` sits inside the band and stays as shipped); `no_value()` mirrors it unfolded for IRI / blank-node leaves. The lane encoders `encode_integer` / `encode_double` / `encode_decimal` / `encode_boolean` / `encode_datetime` / `encode_date` return the SAME `DualLeafComponents` under the SAME fail-closed same-leaf co-binding and the SAME handles as V1 (only the constants differ), and `encode_literal` / `degenerate_value_component` / `encode_term` / `encode_triple` / `commit_triples` / `commit_graph` / `is_hookable_datatype` mirror the V1 whole-graph builder — SAME RDFC10 canonicalization, SAME canonical leaf order, SAME flat sponge, but V2 routes ALL SIX value lanes — `is_hookable_datatype` and `encode_literal` route `xsd:boolean` / `xsd:dateTime` / `xsd:date` as well as `xsd:integer` / `xsd:decimal` / `xsd:double`, so a V2-committed graph carries a real value hook under that datatype's own lane constant for every literal on them. Two deliberate consequences: the three newly routed lanes inherit the §6 FAIL-CLOSED rule, so an XSD-legal but NON-canonical lexical on them (`"1"^^xsd:boolean`, a bare or non-`Z` `xsd:dateTime`, a `24:00:00` instant) now fails the WHOLE commitment instead of taking the degenerate string lane; and a V2 commitment over a graph CONTAINING such a literal is RE-BASED. Every leaf on the three already-routed lanes, every degenerate string-lane leaf, every IRI / blank-node leaf and the whole-graph commitment over a graph of only those are BYTE-UNCHANGED (a fixed vector captured before the routing change pins both halves). `DualLeafV1`'s routing is unchanged, so an already-issued V1 graph is unaffected. The no-language slot still folds V1's `LANG_NONE = 1`; V2's `degenerate_value_component` returns `Result` and refuses a tag whose V2 `lang_const` equals it through the same gate as V1 (`dual_leaf_v2::checked_lang_const`, `DualLeafError::ReservedLanguageConstant`). The component-witnessed V2 scan/join members enforce the reserved sentinel and no-language checks in-circuit. The flat verifier accepts V2 value FILTERs through the query-derived obligation predicate and verifies every sub-proof with bb. V1 and V2 both rest on the INV-VL issuer-honesty assumption. V1 value members are refused. V2 lanes are research-grade, not externally audited (sq-qhy4).
- `ingest::IngestedDataset::ingest(store: &Graph, names: &[NamedNode]) -> Result<Self, IngestError>` — per-named-graph commitments, each under a fresh OS-random salt; `.commitments()`, `.salts()`, `.names()`.
- `sig::SecretKey::{from_seed(u64) /*test/tooling only*/, public_key(), sign_commitment_with_status(&Fr c, &Fr salt, &Fr status_ref) -> String}`; free fns `commitment_message_with_status`, `status_ref_digest(&Fr list_id, index, version)`, `status_list_id_to_field(iri)`, `public_key_to_hex` / `public_key_from_hex`, `verify`, and `SignatureScheme::Poseidon2SchnorrV1`. **`PublicKey::is_prime_order()`** (sq-l15mi, audit H-1) gates a key as on-curve + prime-order-subgroup (`[L]·pk == O`) + non-identity: Baby-JubJub has cofactor 8, so a torsion/low-order key admits a no-secret Schnorr forgery on the hidden-issuer path. `public_key_from_hex`, `key_set_leaf`, and `in_circuit_witness` fail-closed unless prime-order (`PublicKey`'s inner field is `pub`, so a torsion point can be constructed directly); the in-circuit `issuer.nr::schnorr_verify` mirrors this with `assert_in_prime_order_subgroup` on `pk` and `R`. This closes ONE finding; the estate is still audit-gated (sq-qhy4). <!-- privacy-claims-allow: describes a soundness-hardening guard + its scope; explicitly states it closes one finding and the estate remains NOT externally audited (sq-qhy4) -->.
- `verify::fragment_typed_filters(&str) -> Result<Vec<TypedQueryFilter>, VerifyError>` — the DATATYPE-GENERAL sibling of `fragment_filters`, for a relying party that needs a FILTER constant's datatype and lexical form rather than a `u64`. `TypedQueryFilter { variable, op: FilterCmp, constant: oxrdf::Literal }` keeps the literal VERBATIM (a non-canonical lexical form is returned as spelled — refusing it belongs to whatever consumes the filter, where the refusal can name which encoder rejected it). Same independent `spargebra` parse, same walk order, same `SELECT`/`ASK`-only + no-dataset-clause admission, and the same flip of a `const op ?var` comparison. It widens the DATATYPE axis ONLY: `?var op <literal>` is still the sole admitted conjunct, so `?a op ?b`, arithmetic, IRI operands, disjunction, `EXISTS` and a `Not` over a non-equality all remain `UnsupportedFragment`. `fragment_filters` now shares one private walker with it and is otherwise UNCHANGED — behaviour and error strings alike (a regression test asserts the three messages verbatim). `verify::query_filter_u64(&TypedQueryFilter)` gives the same `u64` view without parsing the query again.
- `commit::CommitmentMethod::recognised() -> &'static [CommitmentMethod]` — every method THIS BUILD recognises, the enumeration counterpart of `from_scheme_iri`. A verifier that must authenticate a commitment method builds one candidate signed message per entry (see `sparq_zk_compose::method_auth`); the `value-only` dial is absent unless its feature is on. Being listed says the method is recognised and decodable — not that any policy ADMITS it (`DualLeafV1` is listed and not production-selectable).
- The METHOD-BOUND **PRESENTATION** messages, each under its own domain tag: `sig::presentation_message_with_status_and_scheme(&Fr c, &Fr salt, &Fr status_ref, &Fr scheme_digest)` (`ZKSIG_M5`) for a bearer attestation, and `sig::commitment_message_with_holder_and_scheme(&Fr c, &Fr salt, &Fr status_ref, &Fr holder_pk_digest, &Fr scheme_digest)` (`ZKSIG_M4`) — the ONE shape that binds a holder key AND a commitment method into a single signed object. Sign with `SecretKey::{sign_presentation_with_status_and_scheme, sign_commitment_with_holder_and_scheme}`, passing `scheme_digest = sig::scheme_iri_to_field(method.scheme_iri())`. Purely additive (new domain tags; every existing signature verifies over the message it was made against). **`ZKSIG_M5` is NOT the registry's `ZKSIG_M3`** `commitment_message_with_status_and_scheme`, which has the same preimage shape under a different tag: recording a commitment in an issuer's registry is a separate statement from authorising its presentation, so a registry signature never verifies as a presentation attestation (and an issuer that holder-bound a credential has not thereby made it presentable as a bearer one).
- `sig::IssuerSignatureScheme` (sq-1hsl, the **OFF-circuit signature seam** — an OPEN trait, distinct from the CLOSED in-circuit `CommitmentMethod` enum because signature verification is verifier-side): `cryptosuite_iri() -> &str`, `verify_message(pk_hex, &Fr m, sig_hex) -> bool` (fail-closed, never panics), `in_circuit() -> InCircuitVerifier::{None, Native{member_hint}}` (the honest discriminator: whether a scheme has a native in-circuit verifier). `SchnorrBjjScheme` is the first/default impl — byte-for-byte the existing `public_key_from_hex`+`signature_from_hex`+`verify` path (back-compat), reporting the `hidden_issuer` native member. `resolve_signature_scheme(cryptosuite_iri) -> Option<Box<dyn IssuerSignatureScheme>>` (fail-closed; in lock step with `SignatureScheme::from_cryptosuite_iri`) and `verify_commitment_with_scheme(cryptosuite_iri, pk_hex, &Fr m, sig_hex) -> bool` (resolve + verify; no default fallback) compose the seam — independent of the commitment-method axis. The trait is the additive extension point for a second verifier-side scheme (an EdDSA/ECDSA-over-a-VC ingest bridge); only the Schnorr scheme is implemented today, and the trait asserts **no** soundness/privacy property (estate NOT externally audited, sq-qhy4). <!-- privacy-claims-allow: open trait BOUNDARY + Schnorr impl moved behind it byte-unchanged; only the in-tree Schnorr scheme is implemented; explicitly asserts no soundness/privacy property; sq-qhy4 -->
- `secprop::*` (sq-bevd3, behind the OFF-by-default **`secprop-annotations`** feature — the machine-readable form of `research/zk-configurable-commitment-security.md` §4, the per-method security posture): a STATIC annotation graph (`ontologies/secprop-methods.ttl`) keyed on the `zk:scheme`/`zk:cryptosuite` IRIs the registry records, parsed to a typed model via `parse_annotations() -> BTreeMap<String, MethodAnnotations>`. Each `MethodAnnotations { method, assertions }` holds `PropertyAssertion { property, level, assurance: Assurance::{Proven, Claimed, Conjectured}, audit_status, assumption, scope: Scope::{QueryProofLayer, SourceLayerOnly} }`. The three over-claim GUARDS are public: `audit_overclaim_violations(&ann)` (guard 1 — no `Proven` on a positive property while `audit_qhy4_open()` is `true`; only settled NEGATIVES `PQForgeable`/`Replayable`/`SchemeRevealed` may be `Proven`), `completeness_violations(&ann, &production_method_iris())` (guard 3 — every production-selectable `zk:scheme` is annotated), and `source_layer_transfer_violations(&ann, &constraints)` + `MethodAnnotations::admits_query_proof_property(property, level)` (guard 2 — a `SourceLayerOnly` property NEVER satisfies a query-proof constraint; `zk:sourceCryptosuite` is provenance, design §5.3). It RECORDS claims + their epistemic basis — it is **NOT** a proof; the dual-leaf soundness assertion carries an explicit `secx:IssuerHonesty` assumption (the #769-accepted INV-VL downgrade) and stays `Claimed`; `recorded_assumptions() -> BTreeMap<String, RecordedAssumptions { assumed, not_assumed }>` returns each method's `secx:assumption` and `secx:doesNotAssume` statements, the input to an ODRL `secx:forbidsAssumption` constraint (an assumption in neither set is simply not recorded); `value_only_posture()` returns the OFF-by-default research dial's prose posture (never a graph subject). The `secx:` vocabulary is single-sourced in the dependency-free `sparq-secprop-vocab` leaf crate ([#3705](https://github.com/sparq-org/sparq/issues/3705)), which owns the constants, the canonical `secprop-ext.ttl` and the one TTL drift test; this feature takes that (zero-dependency) edge, so the IRIs are imported, not redeclared. Before #3705 sparq-trust owned them and, because sparq-trust depends on sparq-zk, the reverse edge was a cycle — so they were copied here and pinned by a cross-package `include_str!` (which also broke `cargo package` for this crate). Both the copies and `LOCAL_SECX_IRIS` are gone; `SEC_PROP_NS` and `SECX_EXTERNAL_SIGN_OFF_PENDING` remain, re-exported from the leaf. Asserts NO soundness/privacy property (estate NOT externally audited, sq-qhy4); the assurance default is `Claimed` and no method is `Proven` on a positive property while sq-qhy4 is open. <!-- privacy-claims-allow: opt-in annotation graph that RECORDS claims + epistemic basis; the over-claim guards forbid Proven on a positive property while sq-qhy4 is open; explicitly asserts no soundness/privacy property; sq-qhy4 / CR-G8 -->
- `vc_bridge::*` (sq-9c5e, behind the OFF-by-default `vc-bridge` feature — the **OFF-circuit W3C VC ingest bridge**, design §5): brings a W3C Data-Integrity VC into the commitment pipeline. `VcCryptosuite::{EddsaRdfc2022, EcdsaRdfc2019, Mldsa44Rdfc2024}` + `from_token`/`token` (fail-closed; `bbs-2023`/`ecdsa-sd-2023` never resolve HERE — they belong to the DELEGATING `vc_bridge_sd` seam below). `ecdsa-rdfc-2019` carries TWO curve profiles under one token and the token does not name the curve, so it is resolved from the issuer key by `EcdsaProfile::from_sec1_key(&[u8]) -> Result<EcdsaProfile, VcBridgeError>` (SEC1 33B/65B -> `P256`/SHA-256; 49B/97B -> `P384`/SHA-384; 67B/133B P-521 -> `UnsupportedKeyCurve`; anything else -> `MalformedPublicKey`) BEFORE the hash is taken (sq-txg1y). `verify_source_proof(credential: &[Triple], proof_config: &[Triple], suite, issuer_pk: &[u8], signature: &[u8]) -> Result<VerifiedProofOptions, VcBridgeError>` (and `verify_source_proof_by_token(.., cryptosuite_token: &str, ..)`, which resolves the W3C token fail-closed first) RDFC10-canonicalises the credential + proof-config, derives the suite's `hashData` (`proofConfigHash || documentHash`) via `hash_data_from_triples` (SHA-256, 64B — Ed25519 + ECDSA-P256) or `hash_data_from_triples_sha384` (SHA-384, 96B — ECDSA-P384), and verifies the source proof OFF-circuit with the REAL Ed25519 (`ed25519-dalek`) / ECDSA-P256 (`p256`) / ECDSA-P384 (`p384`) verify path — fail-closed (`VcBridgeError::{UnsupportedCryptosuite, UnsupportedKeyCurve, MalformedPublicKey, MalformedSignature, VerificationFailed, …}`) on a malformed/out-of-scope key/signature/cryptosuite or a non-verifying proof, never a panic. `VerifiedProofOptions { verification_method, purpose, created, expires, issuer }` holds what the signature covers; compare the method, purpose and issuer with the ones you authorize and the times with `sparq_vc::check_validity`. `ingest_verified_vc(document, credential, proof_config, suite, issuer_pk, signature, salt) -> Result<IngestedCredential, VcBridgeError>` verifies FIRST then re-commits (`commit_triples`) and returns the options as `proof_options`; `IngestedCredential::registry_entry()` records `zk:sourceCryptosuite` (the verbatim source W3C suite token) alongside `C(G)`. **Provenance only — NOT a re-verifiable in-proof property** (§5.3): the query proof binds to sparq's `Poseidon2SchnorrV1` commitment signature and does NOT re-check the VC's Data-Integrity proof in-circuit. The RDF-native surface above takes triples; the ADDITIVE `vc_bridge_json::*` layer (same `vc-bridge` feature, sq-txg1y) adds the JSON-LD **envelope** entry points — `parse_vc_json(vc_json: &str, contexts: &[(&str, &str)]) -> Result<VcEnvelope, VcBridgeError>` splits a DI-secured VC into `VcEnvelope { credential, proof_config, cryptosuite, verification_method, signature }` (strip `proof`; proof config = proof − `proofValue` with the document's `@context` per DI §3.2.2; `u`/base64url for ML-DSA-44 and `z`/base58-btc for Ed25519 and ECDSA; expand both halves with `sparq_vc::jsonld::expand` and convert them to RDF), and `verify_vc_json(vc_json, contexts, issuer_pk) -> Result<(VcEnvelope, VerifiedProofOptions), VcBridgeError>` runs the SAME off-circuit check on the result. A document with a member that JSON-LD expansion drops (an unmapped term, a `null` value) or over the limits of `sparq_vc::jsonld` is refused (`MalformedVcJson`). `contexts` IS the `@context` allowlist — NO network, an unlisted context URL is refused by name (`JsonLdExpansion`); named-graph expansion is refused, not flattened (`NamedGraphUnsupported`); a `proof` array (proof set/chain) is refused. No `did:` resolution anywhere (caller supplies resolved key bytes and must itself check `verification_method` names them). NOT externally audited (sq-qhy4); asserts no in-circuit / query-soundness property. <!-- privacy-claims-allow: opt-in OFF-circuit ingest-time DI verifier; explicitly provenance-only and NOT a re-verifiable in-proof property; asserts no in-circuit/query-soundness property; sq-qhy4 -->
- `vc_bridge_json` converts the expanded credential and proof configuration with `sparq_jsonld::quads::to_quads` using `NoopLoader`. Named graphs are refused. JSON-LD rounding of double values can affect canonical N-Quads and signature verification.
- `vc_bridge_sd::*` (opt-in `vc-bridge`) delegates verification of `SdPresentation` to a host `SelectiveDisclosureVerifier`. `SdCryptosuite::{Bbs2023, EcdsaSd2023}` is a separate type from `VcCryptosuite`, and neither `from_token` accepts the other's tokens. The default `UnavailableSdVerifier` refuses all suites. `verify_disclosed_proof` checks suite support before delegation. `ingest_disclosed_vc` checks the disclosure before committing its RDF subset and recording suite provenance. It returns an `IngestedSdCredential` with the commitment to the disclosed triples, `source_cryptosuite` and `verifier_id`, the verifier that accepted the derived proof. This is provenance only: the bridge itself claims no selective-disclosure soundness and no unlinkability, and it is not externally audited (sq-qhy4). The detached [answer methods](../zk-answers/SKILL.md) provide `sparq_zk_answers::sd::EcdsaSd2023` for the P-256 RDF profile and `sd::Bbs2023` for baseline derived proofs with an independently supplied presentation header. For a derived credential as JSON-LD, `vc_bridge_json::parse_sd_vc_json(vc_json, contexts) -> Result<SdVcEnvelope, VcBridgeError>` applies the envelope rules above, accepts these two suites only, decodes the `u` (unpadded base64url) `proofValue` and refuses a context under which the proof configuration names another suite; pass `envelope.presentation(&issuer_pk)` to either function. It verifies nothing by itself: check `verification_method` against the key you resolved, and read the purpose and times from `proof_config`. The caller supplies an authorized issuer key. This off-circuit check is research grade and externally unaudited.

Stage 2 (`sparq-zk-compose`):
- `driver::CircuitProver::{from_crate_root(), new(dir), with_crs_path(path), prove_witness_into(..), verify_with(..)}` and, for any one package, `driver::ProgramProver::{new(workspace, package), compile(), execute(toml, tag), prove(..), canonical_vk(work_dir), verify_with(..)}`.
- Trust anchors and freshness: `result::ResultPolicy { trusted_issuers, snapshots, min_version, max_version, admit_unbound_legacy }` holds what the relying party trusts. `VerifierNonce::{from_hex, from_field}`, `FileSeenNonces::open(path)` (durable), `InMemorySeenNonces::new()` (test-only).
- **Authenticated commitment method** (`method_auth`, always compiled): the commitment method is not read from what the prover sends and not assumed. It is RECOVERED from the issuer signature. `method_auth::candidate_messages(&CommitmentMessageInputs { commitment, salt, status_ref, holder_digest })` builds the METHOD-BOUND PRESENTATION message (`sig::presentation_message_with_status_and_scheme`, the `ZKSIG_M5` tag; or `sig::commitment_message_with_holder_and_scheme`, `ZKSIG_M4`, when the attestation is holder-bound) of every `CommitmentMethod::recognised()` method, plus the method-UNBOUND message (`ZKSIG_C3`/`ZKSIG_C4`) the verifier used before. A registry entry's `ZKSIG_M3` signature is NOT a candidate. `method_auth::classify(&candidates, verifies)` is a PURE function of the candidate set and a "does this message verify" predicate: exactly one BOUND candidate verifying gives `AuthenticatedMethod::Bound(m)`, none-bound-but-unbound gives `AuthenticatedMethod::Unbound`, more than one bound is `MethodAuthError::AmbiguousMethod` (refused, not resolved), nothing verifying is `MethodAuthError::NoCandidateVerified`. `AuthenticatedMethod::method() -> Option<CommitmentMethod>` names the absent case: `Unbound` means that NO method was attested and must never be read as a default one. Issuer side: `SecretKey::attest`, see Issuance. Not externally audited (sq-qhy4).
- Hidden issuers and holders: `issuer::{key_set_root, key_membership_witness, hidden_issuer_prover_toml, HiddenIssuerWitness}`, `holder::{holder_set_root, holder_set_membership_witness, holder_set_prover_toml, HolderSetWitness}`. Status lists: `revocation::{merkle_root, merkle_witness, MerkleWitness, accepted_set_root, accepted_set_witness, hidden_ref_witness, HiddenRefWitness}`. The `unlinkable_*` circuits and the result circuits use them.
- **One use per period (`sparq_zk::nullifier`, circuits `holder_set_once_d{4,10}`):** a holder of a set shows a number, `nullifier(&secret_key, &epoch)`, that the proof ties to the holder's hidden key. `epoch(verifier, period)` names the verifier (such as its origin) and the period (such as `2027-01-31`), so a holder has one number per period, and nobody without the key can connect the numbers of two verifiers or periods. `Prover.toml` is `holder_set_prover_toml(..)` plus the lines `epoch = "0x…"` and `nullifier = "0x…"`; run it with `driver::ProgramProver`. **Verifier:** the public inputs are `challenge`, `holder_set_root`, `epoch`, `nullifier`, and all but the last are your own values. Check the proof first, then `nonce::SeenNonces::record_fresh(&VerifierNonce::from_field(nullifier))` on a durable store of its own (`FileSeenNonces`); `false` means that this holder was here before. One use per *key*, not per credential. No manifest carries these proofs, so nothing ties the holder of the set to the holder in a credential. Example: `crates/sparq-zk-compose/tests/holder_once.rs`. Not externally audited (sq-qhy4).
- Status Merkle roots and witnesses require the entire byte-sized snapshot to fit `2^depth` bits; oversized snapshots return `None` before hashing. Nonempty snapshots therefore require depth at least three. Missing trailing status bits remain revoked padding. This admission also protects legacy accepted-policy anchors and successful-result policies; the successful-result verifier derives depth 10/17/20 from its complete accepted policy.
- Large-registry scaling (sq-8k3h, host-side only): `issuer::{key_set_root_sparse, key_membership_witness_sparse}` and `holder::{holder_set_root_sparse, holder_set_membership_witness_sparse}` build the BIT-IDENTICAL root + authentication path in `O(n·depth)` (no `2^depth` materialisation), so a very large issuer/holder registry commits at any depth. The in-circuit relation is depth-generic and UNCHANGED — these are a drop-in for the dense builders, asserting NO new soundness/privacy property.

<!-- zkp-3: host planner, never a proof verification shortcut. -->
The `sparq_zk_compose::planner` API admits strict SELECT DISTINCT / true ASK,
selects successful per-result witnesses, and derives public disclosure versus
remaining proof obligations. Its credential/leaf references and metrics are
PRIVATE planning data; authentication remains required for public triples and
FILTER operands. See [disclosure planning](references/disclosure-planner.md) for
the API, bounds, result contract, and limitations. Host planning is not
cryptographic verification; this surface is not externally audited. Typed IN
obligations live in `DisclosureQuery::in_filters` and require backend enforcement
separately from numeric filters; see the [membership contract](references/successful-results.md#typed-constant-list-membership).
`planner::signed::SignedDisclosureQuery` and its signed planning/optimization
functions separately admit canonical `i64` FILTERs. They preserve committed RDF
terms and do not extend the existing unsigned proof verifier. See the signed
admission section in the disclosure-planning reference.

## Post-quantum issuer members (opt-in)

`Plan::with_issuer_suite(IssuerSuite::HashBased | IssuerSuite::MlDsa44)` selects
an opt-in member for a canonical-envelope program. `IssuerSuite::Schnorr` is the
default and leaves the plan encoding and generated program unchanged; the other
members add their name to the plan encoding. Status and validity consumers are
refused with these members; holder binding is a hash-preimage key.

* `credential_pq::PqCredential::{hash_based, ml_dsa}` wrap a member credential;
  `PqTrustMember` is a trust-set entry by key word; `credential_pq::derive_policy`
  and `assemble_dataset` replace the Schnorr policy and dataset helpers.
* `witness::prover_toml_pq(plan, credentials, trace, digest, salt, PqInput { .. })`
  renders the witness. Holder evidence is `HashHolderWitness { secret }`; the
  credential carries `credential_pq::holder_key_quads` under its subject.
* `HashBased` verifies the issuer signature inside the proof (hidden signature
  mode). `MlDsa44` uses the revealed signature mode: the proof releases each
  signed message, key encoding, verification method and issuer, and the verifier
  calls `credential_pq::verify_released(&released_signatures, &members)` with its
  own trust set before accepting.
  Released messages recur across presentations of one credential and link them.
* Public request path: `credential_pq::PqPolicy { suite, members, envelope }`
  is the verifier's suite, listed trust set and optional holder or freshness
  rules (its Schnorr `trust_members` must be empty; status and validity are
  refused). `Compiler::prepare_pq(query, bounds, &policy, quad_bounds, profile,
  table_rows)` prepares the key; `Request::new_pq(stored, bounds, key, policy,
  ..)` stores the suite and trust set, requires the accepted suite
  `urn:sparq:cryptosuite:<IssuerSuite::name>`, adds `issuerSuite` to the
  canonical request parameters and fixes the signature mode
  (`with_signature_mode` to the other mode is refused). `Request::plan()`
  rebuilds the plan with the stored suite; `Request::issuer_suite()` reads it.
  `Compiler::prove_pq(&request, &credentials, salt, holders, holder_slots, now)`
  returns a `credential_pq::Presentation`; `Compiler::verify_pq(&request,
  &presentation, audience, store, now)` checks, before proof verification and
  challenge consumption, that each released ML-DSA key is in the stored trust
  set and that `verify_released` accepts the released message
  (`Request::revealed_inputs_pq`); hash-based presentations must carry no
  released signatures. A request without a post-quantum policy keeps the
  default member and its unchanged plan bytes and canonical request.

Not established: zero knowledge of the whole ProveKit proof, a current
cryptanalysis of Poseidon2 at these parameters, and simulation extractability
of the proof system, on which holder binding through the request digest relies.

## Honest scope (what is and isn't supported)

- **`owl:sameAs`:** its circuits (`sameas_k1_n16_u4`, `sameas_k1_n16_u8`) check a union-find canonicalisation of the committed equalities, with the host mirror and witness builder `sparq_zk_compose::sameas::{CanonTable, CanonEntry, CanonError, OWL_SAME_AS}`. Term equality alone is the wrong test once `owl:sameAs` merges terms, so no other circuit accepts a step that introduces or uses an equality. No verifier in this repository calls these circuits yet. Research-grade, not externally audited (sq-qhy4).
- **N3 dataset-supplied rules — witnessed rule shape, research-grade (`sq-rsd3v.3`):** RDFS/OWL-RL have a FIXED PUBLIC rule table, so `derivation.nr` hard-codes six shapes behind a tag. An N3 rule set is **dataset-supplied** (`{p1 . p2 …} => {c1 …}`), so `zk/compose/compose_core/src/n3.nr` (`n3_derivation_check`) generalises that member two ways: (a) the **rule author becomes an issuer** — the rule graph is committed to a PUBLIC `rules_root` the circuit recomputes from the witnessed shapes, so the proof says WHOSE rules and an invented rule has no witness (signing that root is the existing `sq-z9l` `issuer.nr` machinery, not this member); and (b) the **rule shape is itself a witness** — each slot is `(kind, konst, var)` and the conclusion must be the rule's conclusion pattern under a substitution that is consistent by construction (an array indexed by variable id). Leaves still anchor to committed-graph membership and join premises still chain to earlier conclusions, so antecedents stay HIDDEN. **SAFETY (every conclusion variable bound in the premise) is enforced in-circuit and is load-bearing, not stylistic:** the substitution is a private witness, so an unbound conclusion variable would let the prover choose the derived triple — `rule_subset_check` runs a binding schedule (join atoms bind their variable slots; arithmetic builtins require bound inputs and bind their output; comparisons bind nothing) and refuses the rule. The whitelisted `math:` builtins are fixed gadgets: the five comparisons reuse `filter_signed`'s `signed_verdict`, every operand is bound to its canonical `xsd:integer` term by one BLAKE3 opening per distinct number, and `sum`/`difference`/`product` are exact field equations (magnitudes `< 2^64` against a `~2^254` modulus) that fail CLOSED when a result leaves the representable range. Everything else is **rejected, never approximated** — existentials-in-conclusion, `log:notIncludes`/`log:collectAllIn` (a negative over the closure, deferred with completeness), `math:quotient`/`exponentiation`/floats, `string:`/`list:`/`time:`, `log:semantics`/`log:includes`. The refusal is structural: the host gate `sparq_zk_compose::n3::{N3RuleSet, N3Rule, N3Premise, N3Slot, N3Builtin, N3SubsetError}` runs `admit` BEFORE `commit` folds, so **an out-of-subset rule graph has no root** and cannot reach the circuit at all. Two programs are compiled, `n3_k1_n16_r2_p2_c1_m4_v4` for derivations without builtins and `n3_k1_n16_r2_p3_c1_m4_v4_o4` with them, for up to four different 64-bit integers; `bench/zk-compose/CONSTRAINT_COUNTS.md` has their gate counts. `sparq-zk-inference` makes their inputs from a proof of `sparq-reason` (next point). No privacy property is claimed. Inherits every `sq-rsd3v.2` caveat; research-grade, NOT externally audited (sq-qhy4).
- **Inputs for a proof of inference (`crates/sparq-zk-inference`, unpublished):** the reasoner explains a conclusion, and this crate turns the explanation into the inputs of the circuits above. `rdfs::explain(&graph, &conclusion)` and `n3::explain(&graph, &rules, &conclusion)` run `sparq-reason` over the canonical form of a `GraphCommitment` (blank nodes have their canonical labels there) and return a `ProofTree`; `rdfs::inputs` / `n3::inputs` return `ProgramInputs { program, prover_toml, public_inputs }` for the smallest compiled program with room, or an `Error` that says what does not fit: a fact outside the graph (`NotCommitted`), a rule that no circuit knows (`UnknownRule`), more facts, steps, rules or numbers than the program takes (`TooLarge`). `n3::Rules::parse` reads the rule document (rules only; `<=`, facts and everything outside the subset are refused) and puts a calculation behind the patterns that give it its numbers; `Rules::commitment(&program)` is the root that the author of the rules signs, and it differs per program because the unused places are folded in. The proof does not say who made either commitment. `answer::admit(&policy, &answer, verifier, &nonce, &seen, proof_holds)` does the whole check of a verifier for one conclusion: a trusted issuer signed the graph (`SignedGraph::sign`, a signature that binds the commitment method and the key of the holder), it is not revoked, its holder signed this challenge, the rules are those of RDFS or OWL or signed by a trusted author (`SignedRules::sign`, `SecretKey::sign_rules`), and the proof holds for the public inputs that follow from all this. The holder computes `sig::challenge_for(verifier, &nonce)` from the name of the verifier they talk to, so nobody can pass an answer on. The graph's commitment and the holder's key are the same in every answer and connect them. A verifier does not need the crate's word: it builds the expected list with `rdfs::public_inputs` / `n3::public_inputs` and checks the proof against the canonical verification key, as `crates/sparq-zk-compose/tests/inference_circuits.rs` does. **OWL 2 RL has no circuit of its own:** `owl::RULES` writes its rules in Notation3 under their names in the recommendation, `owl::inputs` also returns the names that a derivation used, and the verifier turns the names into the same rules with `owl::rules(&names)` and compares their commitment. So the proof shows which rules were used, but not on what. Missing are the rules that read an RDF list, have more than three premises, conclude `owl:sameAs` or find a contradiction.
- **Completeness under entailment is not built and not claimed (`sq-rsd3v.7`).** A proof of inference shows that a derived triple is entailed. It never shows that no entailed answer is missing. That needs a sweep over the whole graph and a proof that no rule yields anything new, and sparq has neither circuit. A closure that somebody computed outside the circuit and signed is a different trust model: the relying party then trusts the signer for the entailment. See `research/zk-inference-and-credentials.md` §3.6(c) and §3.7.
- **Query fragment:** the result proof takes nonempty positive `SELECT DISTINCT` queries. Its limits and its predicates are in the [successful-result contract](references/successful-results.md). The Groth16, zkVM, zkRDF and TEE methods cover more of SPARQL; the [query method contracts](references/query-method-contracts.md) say which method proves what.
- **Wave-1 extended fragment gate (query-side, `sparq-zk`):** `sparq_zk::verify::fragment_query` re-derives the *monotone* fragment extensions of `research/zksparql-fragment-extension.md` §3–§4 from the query text — property-path rewrites (predicate/inverse/sequence with deterministic `!`-namespace intermediates), bounded `?`/`*`/`+` closures over an atomic step as `PathReach` obligations (the `path_reach_d{k}` statement family: `k` is a public input, never query text; `p?` pins `k=1`), UNION branch lists (joins distribute; capped at `MAX_FRAGMENT_BRANCHES`), VALUES public rows (`UNDEF` = wildcard; triple terms rejected), and subqueries with inner-only variables renamed apart — failing closed on everything else (OPTIONAL / MINUS / (NOT) EXISTS / GRAPH / SERVICE / BIND / aggregates / ORDER BY / `FROM` / subquery LIMIT / non-atomic closures / negated property sets). `verify::branch_obligations` extends the Q6 coarse rule per-branch (path endpoints join like pattern variables; a multi-graph path attribution additionally flags `path_link_non_bnode`). The stage-1 entry points (`fragment_patterns`/`fragment_filters`/`recheck`) are unchanged and still reject the extensions. **Dataset clauses now fail closed on BOTH gates (sq-p2hci):** the stage-1 entry points (`fragment_patterns` / `fragment_filters` / `fragment_expr_trees` / `recheck`) previously *ignored* a `FROM` / `FROM NAMED` clause and accepted the query. That was a consumer-honesty defect, not a missing feature — the statement these gates certify is fixed ("these solutions are in the answer over the **committed union**", witnesses drawn from the public attributions), so a consumer reading `SELECT * FROM <g1> …` read the verdict as scoped to `g1` while the proof admitted scans attributed to any committed graph; since the FROM-restricted answer is a *subset* of the union answer, a disclosed solution could be one the query as written does not produce. The clause is also unenforceable here (the graph set is private by design, plan §2.4), so every entry point now rejects it with the same reason `fragment_query` already used. The prover side refuses it too: `ZkDataset::query_traced` returns `TraceError::Query` with that reason before evaluating, instead of tracing an empty answer over the default-graph-only union. (sq-3kd2g.3; ZK-soundness posture unchanged: internally re-checked, external audit pending — sq-qhy4.)
- **Query-side FILTER/BIND expression-tree extraction (`sparq-zk`, sq-3kd2g.8):** `sparq_zk::verify::fragment_expr_trees(&str) -> Result<Vec<ExprObligation>, VerifyError>` generalizes the single-comparison `fragment_filters` path to a full **typed expression tree** (`ExprTree` = `Var` / `Const` / static `Bound` / `Node{op: ExprOp, args}`) over the design record §5.1 IN-fragment operator set — logical `&&`/`||`/`!`, comparisons across datatype lanes, `sameTerm`, `IN`/`NOT IN` constant lists, `IF`/`COALESCE`, arithmetic, term accessors (`STR`/`LANG`/`DATATYPE`/`isIRI`/`isBlank`/`isLiteral`/`isNumeric`), string / numeric / date-component functions, and the **bounded** (literal + anchored only) `REGEX`/`REPLACE` subset — for both `FILTER` conditions (`ExprObligation::Filter`) and `BIND`/`Extend` targets (`ExprObligation::Bind{target, expr}`). `extract_expr(&Expression)` is the per-expression extractor and `expr_leaf_vars(&ExprTree)` extends the variable→(pattern,slot) map (`variable_slots`) to expression leaves. The tree is re-derived from the query text ALONE, is an EXACT structural image (`!=`/`NOT IN` stay `Not(Eq)`/`Not(In)`; operand order and literal lexical forms preserved), and is FAIL-CLOSED: EXISTS, non-deterministic builtins (`RAND`/`NOW`/`UUID`/`STRUUID`/`BNODE`), term constructors (`IRI`/`STRDT`/`STRLANG`), estate-gap functions (`langMatches`/`TZ`/hash digests, pending sq-3kd2g.4), a `REGEX` beyond the bounded subset, aggregates-in-expression, and every other form yield `UnsupportedFragment`. This is the QUERY side only — it emits the neutral tree the compose verifier (sq-3kd2g.9) will bind a node-per-operator sub-proof estate against (§5.2 Option C); rooting leaves to scan rows and binding nodes to circuits is downstream. The existing `fragment_filters`/`QueryFilter`/`FilterCmp` path is byte-unchanged. (ZK-soundness posture unchanged: no circuit yet, internally re-checked, external audit pending — sq-qhy4.)
- **Fixed circuit sizes.** Compiled are `result_v1` to `result_v5` (one or two credentials), `derivation_k1_n16_m{4,8}`, `sameas_k1_n16_u{4,8}`, three `n3_*` programs, `holder_set_once_d{4,10}` (at most 16 or 1024 holders, one use per period), and `unlinkable_claims_n16_c4_i4_d10_a4` and `unlinkable_delegated_n16_c4_i4_d10_a4` (inputs and the verifier's checks are in `sparq-zk-unlinkable`). `hidden_issuer_d{4,10}` and the other single checks are functions of `compose_core` and no longer programs of their own. An input that fits no program is an error, never a proof of something smaller.
- **Privacy defaults:** the result proof shows which issuers signed, the sizes and the answer. Status list, index and version stay hidden. The unlinkable circuits also hide the issuer and the holder.
- **The graph commitment is not blinded:** `C(G)` is disclosed on every path. It links every presentation of the same graph, and whoever guesses the whole graph can recompute it and confirm the guess. Do not present a graph with guessable contents, such as a yes/no fact about a named person, to someone who must not learn them; the `sparq-zk-exact` methods ([zk-answers](../zk-answers/SKILL.md)) blind their commitment. An issuer never gives two graphs the same salt: use `ingest::SaltMint` and start it with `from_registry`. No verifier can check that rule. ([record](../../research/zk-hidden-path-salt-disclosure.md))
- **Trust anchors come from the relying party, never from the prover:** the trusted issuer keys and the status lists are fields of `ResultPolicy`, and a presentation carries neither.
- **Proving is subprocess-only** (`nargo` and `bb`), with no embedded prover. Give each job its own `tag`.
- **Replay/freshness:** use `FileSeenNonces` (durable: `flock` + `fsync`, single-host) in production. `InMemorySeenNonces` is non-durable, test-only (a restart reopens the replay window). For multi-host, back `SeenNonces` with a DB UNIQUE constraint / CAS store.
- **Toolchain pin:** `nargo 1.0.0-beta.21`, `bb 5.0.0-nightly.20260324`, bb target `noir-recursive`. Other versions may change the public-input byte layout the audit-#1 reconstruction byte-compares against.
- **Maturity:** v1; flagged for ZK re-review. Treat as a research seam, not a hardened product.
- **Dual-leaf commitments (feature `dual-leaf` of `sparq-zk`):** V2 has value lanes for integer, decimal, double, boolean, dateTime and date. No circuit in this repository opens a value lane. No proof checks that the value of a leaf matches its lexical form, so the issuer is trusted for that (the INV-VL assumption). Research-grade, not externally audited (sq-qhy4).
- **Numeric type promotion in mixed integer/float comparisons (sq-3x7dl.5):** the `noir_XPath` circuit layer (`xpath/src/numeric_types.nr` in the `sparq-org/noir_XPath` face repo — formerly the in-tree `zk/xpath/xpath/src/numeric_types.nr`, externalized by sq-5reoy / #1599) previously truncated the `xs:integer` operand to `i8` before converting to `xs:float`/`xs:double`, silently producing wrong comparison results for integers outside [-128, 127] (e.g. `256 == 0.0` was `true`). This was a soundness-flavoured flaw: an adversarial prover could satisfy a FILTER constraint with a wrong integer value that happens to match after i8-wrap. Fixed by using the generated `From<i64>` trait (`f64::from(n)` / `f32::from(n)`) for all 20 mixed comparison functions (eq/lt/le/gt/ge — 5 operators × 2 operand orders × 2 float types). XPath 2.0 F&O §6.2 / Appendix B.1 type promotion uses IEEE 754 round-to-nearest-even (exact for |n| <= 2^53 in f64, |n| <= 2^24 in f32; correctly rounded beyond). Also fixed: `get_common_type(float, decimal)` now returns `float` per spec rather than `double` (Bug B); `XsdDouble::from_float` now correctly converts denormal f32 values to f64 rather than mapping them to signed zero (Bug C). These are internal circuit corrections; no Rust public API surface changed.
- **`op:numeric-divide` vs `idiv` de-aliasing + `fn:number` interior whitespace (sq-3x7dl.4):** `noir_XPath` previously wired BOTH `xpath_op::numeric_divide` and `xpath_op::numeric_integer_divide` to truncating i64 division, so `7 div 2` silently evaluated to `3` — and SPARQL 1.1 §17.4 maps `/` to `op:numeric-divide`, so any FILTER/BIND dividing integers could constrain against a wrong value (the qt3-generated corpus only records exact-quotient cases, so the truncation was never exercised). Per XPath F&O §4.2.6, two `xs:integer` operands yield the `xs:decimal` quotient (`7 div 2 = 3.5`); the module has no arbitrary-precision decimal type, so `numeric_divide_int_as_double` implements the documented approximation: `XsdDouble::from_i64` promotion (exact for |n| <= 2^53, RNE beyond) + correctly-rounded IEEE 754 double division, fail-closed `assert(b != 0)` (err:FOAR0001 — no Infinity escape for decimal operands). `numeric_divide_int` remains only as `op:numeric-integer-divide` (`idiv`, truncates toward zero) — a distinct code path, with tests pinning `div(7,2)=3.5` vs `idiv(7,2)=3` against an independent Python IEEE 754 oracle. Also fixed: `fn_number_from_string` now implements the xsd `whiteSpace="collapse"` rule it delegates to — leading/trailing whitespace accepted, but once trailing whitespace starts any non-whitespace byte is invalid, so `fn:number('1 2')` is NaN (previously folded to `12`). Internal circuit corrections; no Rust public API surface changed.
- **`fn:avg(())` — DECIDED conformance divergence: keep the fail-closed error (sq-jxh15):** XPath F&O §15.4.4 says `fn:avg(())` returns the **empty sequence**; `noir_XPath` instead **rejects** (fail-closed assert). The DECISION is to **keep the error and record it as a deliberate divergence**, not to implement empty-return. Rationale, in the order it matters: (1) the "SPARQL-aggregate reading" originally offered to justify the error is **factually wrong** and must not be cited — SPARQL 1.1 §18.5.1.5 defines `Avg({}) = "0"^^xsd:integer` (a BOUND zero; sparq's own evaluator implements exactly that, `crates/sparq-engine/src/exec.rs:19047` + the `avg_over_empty_is_integer_zero_one_row` test at `:19121`), so "error" matches NEITHER spec. (2) The right reason to keep it is representability + fail-closed conservatism: `avg_int` returns a bare integer without a flag for "no value", so the only two encodings available are *refuse* or *return some in-band value*. Refusing can only ever make a witness unsatisfiable; coercing to an in-band `0` would make the FALSE proposition `fn:avg(()) = 0` satisfiable in-circuit — the same wrong-value-is-witnessable shape as the `sq-3x7dl.5` i8-wrap defect. A conservative refusal is the correct image of "no value"; a fabricated zero is not. (3) The divergence is **currently unreachable from sparq**: `zk/compose` does not consume `noir_XPath` at all (`research/zk-audit-readiness-dossier.md` §1.3), and every aggregate is already fail-closed out of the ZK query fragment (`sparq_zk::verify::aggregates_error`, `crates/sparq-zk/src/verify.rs:1427`, reached from `GraphPattern::Group` and the `Extend`-over-`Group` shape at `:1410`/`:1417`), so no sparq proof path can evaluate `fn:avg` on any input. **Revisit if and only if** `noir_XPath` grows a real empty-sequence representation (an `Option`-shaped return across the aggregate surface) — at that point F&O empty-return becomes representable and this entry expires. **Checked against `noir_XPath` v0.3.0:** `avg_int` and `avg_int_partial` refuse an empty input, and they cut the average to an integer. `fn:min`, `fn:max` and `SAMPLE` already return `(value, present)` there; `fn:avg` does not, so this entry stands. The differential harness (`zk/xpath/differential`) samples `fn:min` and `fn:max`, not `fn:avg`. Documentation-only decision; no in-tree code or Rust public API changed, and the ZK estate's posture is unchanged — research-grade, external cryptographer sign-off still pending (`sq-qhy4`).
- **Per-method security-property annotations (opt-in, `secprop-annotations`):** the `sparq_zk::secprop` module ships the machine-readable per-method posture (`ontologies/secprop-methods.ttl`, design §5a) keyed on the `zk:scheme`/`zk:cryptosuite` IRIs. It RECORDS claims + their epistemic basis — it is NOT a proof. Three over-claim GUARDS are enforced by test AND exposed as public functions: no `Proven` on a positive privacy/soundness property while sq-qhy4 is open (only settled negatives — `PQForgeable`/`Replayable`/`SchemeRevealed` — may be `Proven`); completeness (every production-selectable scheme is annotated); and source-layer non-transfer (`zk:sourceCryptosuite` provenance never satisfies a query-proof constraint). The default assurance is `Claimed`+`ExternalSignOffPending`; promoting any annotation to `Proven` is HARD-GATED on the external sign-off (`sq-qhy4`, Phase 7 `sq-8ac8l`), out of agent scope. Asserts no soundness/privacy property. <!-- privacy-claims-allow: opt-in annotation graph recording claims + epistemic basis; the guards forbid Proven on a positive property while sq-qhy4 is open; asserts no soundness/privacy property; sq-qhy4 -->
- **W3C VC ingest bridge** (opt-in `vc-bridge`) verifies `eddsa-rdfc-2022`, `mldsa44-rdfc-2024` or `ecdsa-rdfc-2019` (P-256 or P-384) at ingest. The RDF and JSON-LD entry points require one `sec:DataIntegrityProof` node with a single `sec:cryptosuite` literal of type `sec:cryptosuiteString` matching the selected suite. Supply exactly one IRI-valued `sec:verificationMethod` and `sec:proofPurpose` and check that your application permits it. Each optional `dcterms:created` and `sec:expiration` must be a single valid `xsd:dateTime` with a time zone. Before expansion, set `proof.type` to the exact string `"DataIntegrityProof"`. Supply `proofPurpose` and any `challenge`, `created` or `expires` as JSON strings. It rejects a `verificationMethod` that differs from its single expanded IRI. Compare the returned `VerifiedProofOptions` with your authorized method, purpose, issuer and clock. The bridge hashes the original timestamp spelling. The key selects the hash for both blank-node labeling and the final digests using Appendix A. Supply contexts for JSON-LD expansion. Selective disclosure uses the delegated verifier described above. The query circuit checks the commitment signature. Source suite metadata records provenance only. Remote context fetching, DID resolution and in-circuit Data Integrity verification are outside this profile. Research grade and externally unaudited.

## See also

- Internal reviews of the circuits for hidden issuers and holders: [`research/zk-membership-pok-reaudit.md`](../../research/zk-membership-pok-reaudit.md). They come before the external sign-off (sq-qhy4) and do not replace it. <!-- privacy-claims-allow: link to an internal review that does not replace the external sign-off; asserts no property -->
- [`site/specs/zksparql.typ`](../../site/specs/zksparql.typ) — the zkSPARQL specification, rewritten from this code (#6652); it states what each method proves.
- `verifiable-credentials-zk` — credential signature schemes, commitment choices, and the credential↔circuit public-input contract.
- `noir-circuit-patterns` / `noir-optimisation` — writing/sizing the Noir circuits this crate drives (`zk/compose/`).
- `sparql-formal-semantics` — the Pérez–Arenas–Gutiérrez fragment + blank-node scoping the Q6 guard and `verify::recheck` enforce.
- `mpc-protocols` — the multi-party layer that composes with this single-prover ZK estate.

## Private successful-result experiment

With `sparq-zk-compose/successful-results`, use
`result::prepare_result(query, credentials, rows, policy, nonce)`, then
`PreparedResult::prove(driver, output_dir, unique_tag)`. The relying party calls
`result::verify_result(expected_query, presentation, policy, nonce, seen, driver,
work_dir)` with independently chosen request/trust/status/freshness inputs.
Successful verification returns released mappings. The contract is narrow: only nonempty positive `SELECT DISTINCT` answers, selected
IRIs/literals, private canonical nonnegative integer predicates, and canonical
timezone-free `xsd:date` comparisons are admitted. `ResultOptions::integer_capacity` selects the default
range policy or explicit `IntegerCapacityPolicy::HideInU64`; method-bound hidden
integer comparisons use the full-width family and keep decimal length private.
Hidden `IN` membership requires the default capacity policy. The result adapter
requires exactly one GRAPH block with one triple pattern per graph variable
for every issuer-scoped query.
Status capacity is independently derived from all freshness-accepted snapshots.
Public predicates run in the verifier and select the member without numeric
circuitry. Roots/salts/status indices and intermediate encodings are private;
issuer slots/capacities/result size remain public. See the [successful-result contract](references/successful-results.md)
for exact scope. Before proving or verifying, it requires the exact
pinned version field (`nargo version = 1.0.0-beta.21` as the first line; trimmed
`bb` output `5.0.0-nightly.20260324`); substrings, diagnostics and non-UTF-8
output are rejected. This is a pin guard, not binary attestation (no hash check).
New issuance is METHOD-BOUND: `prepare_result` selects a `result_v5_*` member
(contract version 5), whose relation recomputes the METHOD-BOUND presentation
message (`ZKSIG_M5`) binding the STRING-CANONICAL commitment method, so the
issuer attests that method and not merely the commitment. A method-unbound
(`ZKSIG_C3`) credential is refused by default. The shipped version-1 to -4
members are RETAINED unchanged and their proofs keep verifying;
`ResultPolicy::admit_unbound_legacy` is the written-down opt-in that acts on
method-unbound material and issues through them. Method-bound hidden-integer members cover both
credential-capacity shapes at every admitted status depth. Dedicated date
members cover a single hidden date predicate in the shallow status profile;
the signed and public-pattern families still require the opt-in. Each credential
is witnessed under the message the
selected member's relation folds, and an attestation that does not match that
message is refused rather than witnessed.
Date keys are derived in-circuit from the complete canonical literal token,
including the exact datatype and Gregorian calendar validation. Query admission
refuses timezone suffixes, alternate date spellings and date-time bounds by name.
`planner::IntegerFilter::datatype` records `PredicateDatatype::{Integer, Date}`;
planner admission and verification retain this distinction when evaluating keys.
Both planners record projected and hidden IN obligations in `PlannedRow::filters`.
Each IN obligation names its `DisclosureQuery::in_filters` index and authenticated
operand slot. Hidden-IN result members require the default integer capacity.
Research-stage, not externally
audited: no complete-answer, absence, wallet-size or holder-identity guarantee.

`planner::plan_disclosure_admitted` additionally accepts a predicate
`Fn(pattern_index, MembershipRef, &Triple) -> bool` that excludes ineligible
backend candidates while retaining all query checks. It preserves original
wallet/leaf indices and is private preparation, never a verifier trust decision.

Result preparation filters issuer/status/backend eligibility before
selecting witnesses. Each proof uses an internally unique private witness directory;
canonical-key generation and verification also isolate concurrent scratch files.
Caller tags are descriptive and cannot cause private-result input collisions.
All witness/proving entry points validate tags before I/O: ASCII letters,
digits, underscores, hyphens and dots are accepted; `.`/`..`, separators and other
characters reject. Legacy untagged APIs retain the empty tag; successful-result
proofs require a nonempty label. Dots are injectively encoded as `%2E` internally
and every filename has a fixed prefix; literal percent signs reject. Input
writes reject final-component symlinks on
Unix. Workspaces and their parent directories must be controlled by the caller.

Successful-result proofs now select a one- or two-credential circuit
bucket, so removing a credential also removes its in-circuit signature check.
The default `CredentialCapacity::Smallest` reveals the selected capacity; choose
`prepare_result_with_options(..., ResultOptions { credential_capacity:
CredentialCapacity::HideInTwo, ..ResultOptions::default() })` to keep the fixed two-slot policy. The verifier
checks the bounded issuer-slot shape and derives the member independently.

Explicit `planner::optimize_disclosure[_admitted]` jointly minimizes
credential authentication count and then shared membership count for fixed
released rows. Its bounded report distinguishes `Optimal`, `Infeasible`, and
`BudgetExhausted`; an exhausted feasible plan never implies optimality. Backend
admission and credential-capacity limits remain enforced. This is structural host
selection, not a calibrated speed claim or cryptographic assurance; see
[disclosure planning](references/disclosure-planner.md).

`prepare_result` defaults to joint `WitnessSelection::Optimize` with the
backend's credential bound. Set `ResultOptions.witness_selection` to `FirstSuccess`
for the baseline, and `max_search_steps` to bound candidate attempts. Inspect
`PreparedResult::work().optimization`: an exhausted feasible incumbent is usable
but has no established optimum; exhaustion without a feasible plan returns
`ResultError::SearchExhausted`. Neither diagnostics nor private attributions enter
the public presentation, and the independent verifier is unchanged.

`CircuitProver::compile` returns an immutable content-addressed snapshot
under the ignored target cache. Driver compile/execute calls share a Unix advisory
workspace lock, and proof/key jobs consume their own ACIR copies. Concurrent driver
processes may share a local workspace; do not run external nargo writes or remove
the cache during those jobs. Unique legacy prover tags remain required for legacy
witness APIs. Lock failures reject; the existing Unix platform and Rust 1.88
minimum are preserved.

Both planner selection paths enforce `MAX_DISCLOSURE_CREDENTIALS` on the
supplied slice before traversing credentials; empty and ineligible graphs count.
This input bound is independent of candidate-triple search fuel.

Successful-result preparation also checks `MAX_DISCLOSURE_CREDENTIALS`
before its authentication prepass. Its graph contract is string-canonical only;
the generated gate matrix records dual-leaf and value-only pairs as unsupported.

[Exact temporal keys and enforced year capacity](references/exact-temporals.md)
cover the shared evaluator and separate native/actual-guest regression evidence.

The exact-dataset evaluator applies the [aggregate operand boundary](references/aggregate-profile.md) in both native admission and guest evaluation. Non-COUNT aggregate operands must be constants or variables proven bound by the inner algebra; expression operands and nullable bindings are outside this initial profile. This is a restriction, not complete aggregate conformance.

## Exact evaluator and issuer-authenticated RDF

Opt-in zkVM methods with their own contracts. None is externally audited (sq-qhy4).

- [Exact evaluator](references/exact-evaluator.md): bounded default-graph evaluation. Its first version says nothing about issuers or status.
- [Named datasets, V2](references/exact-datasets-v2.md) and [graph results, V3](references/graph-results-v3.md).
- [Issuer-authenticated RDF, V5: model](references/authenticated-rdf-model.md), [guest](references/authenticated-rdf-guest.md) and [query method adapter](references/vcq-authenticated-rdf-adapter.md).
- [What each run proves](references/evaluator-evidence.md), the [query coverage corpus](references/evaluator-conformance.md) and the [experiment adapter](../../zk/sparql-evaluator/experiments/README.md).

## Exact-evaluator SDK dependencies

The separate [exact evaluator](../../zk/sparql-evaluator/README.md) uses
detached workspaces. Its [SDK patch record](../../vendor/zk-sdk/README.md) preserves
upstream source/license identity and documents discovery-only dependency selection
and derive-macro, server-profiler and kernel-binary feature boundaries, with
executable patch reconstruction, explicit lockfile patch-selection corruption
controls, and the native `edge_matrix.py` feature compiler. The kernel's default
binary dependency activation and embedded ELF remain unchanged; the patch record
separately documents an upstream real-target binary compilation limitation.
Synthetic dependency checks remain separate from actual guest proof evidence.
The exact evaluator enables the [numeric capacity guard](references/numeric-capacity.md). Valid values beyond the finite arithmetic lane can be returned directly; integer/decimal EBV uses exact zero classification. Unsupported arithmetic/comparison consumption fails the entire evaluation. Native default budgets leave this option off.

The SDK provenance checks bind both workspace patch tables and resolved
feature-matrix package manifests to the exact inventoried vendor directories.
The [SDK reference](../../vendor/zk-sdk/README.md) distinguishes direct Cargo
kernel defaults from the embedding helper's explicit feature requirement, and
records library-only Clippy scope separately from kernel or guest execution.

The exact evaluator admits the [bounded nullable alternative/inverse profile](references/nullable-paths.md). Bag duplicates and concrete absent endpoints are retained; nullable sequences, nested nullable quantifiers and residual paths in EXISTS remain excluded. Actual guest evidence must bind the updated admission artifact.

The exact model's `evaluate_detailed`, `v2::evaluate_detailed` and
`v3::evaluate_detailed` evaluate their same versioned requests and emit
the same journal as `evaluate`, while returning `EvaluationError` with distinct
`Budget`, `Capacity`, `Execution` and existing `Rejected` cases; their
`BudgetExceeded` and `EvaluationCapacity` enums are re-exported by the model. Execution causes
come from actual engine emitters; private engine diagnostics are discarded. The
legacy `evaluate` APIs keep their original execution rejections, including V3's
separate query and graph diagnostics. This error
API is outside request/journal encoding and adds no receipt evidence by itself.

The [shared original-corpus controller](../../bench/zk-bindings/README.md)
retains native versus actual-proof counters and independently pinned goldens.
Row-only goldens keep the caller's default `--variables`, except
where a hash-pinned reviewed projection override matches the exact source file
and fixture. Imported SELECT goldens whose row width differs from the
projection width are rejected, not replayed.

Original successful-result v1 circuit, ABI and verification-key bytes are
preserved under the pinned toolchain and checked against independent baseline
keys in the toolchain suite. Expanded v2 tiny and predicate-free profiles have
representative genuine-proof checks in addition to wrapper execution coverage;
see the successful-result reference for evidence and scope.

Opt-in `result::prepare_result_public_pattern` (unchanged
`ResultOptions`) emits version 4 (`PUBLIC_PATTERN_VERSION`): the first
all-constant-or-projected pattern is checked against a verifier-derived public
triple table instead of private typed openings. `verify_result` recognizes it;
default dispatch is unchanged. The pattern moves to index zero identically in
prover and verifier, and the `public_triples` table is appended last to the
`result_v4_k{1,2}_n16_p3_r4_f0_d10` public ABI. Signatures, hidden roots, salts,
status references, policy paths and leaf membership stay in-circuit. Remaining
patterns keep the generic typed and shared-variable checks. The verifier
rebuilds the pattern, table, package and byte order from its query, released rows,
issuer-slot count and policy. Public subjects and predicates must be IRIs, and
objects must be IRIs or literals. Dispatch never uses the witness choice or count.
Only F0 (no FILTER on a hidden variable), status depth 10 and K1/K2 are
supported; no public pattern or any other profile rejects without fallback. It
proves support for the selected rows only, not completeness. Research-grade, not
externally audited; no runtime saving is claimed.
Checked-in static evidence for both members, from one independent
non-canonical Linux x86_64 work-box run at source `14d426bd`: `bb gates` circuit
sizes in the [gate snapshot](../../crates/sparq-zk-compose/tests/gate_count_snapshot.json),
plus ACIR, ABI and source-bound tool provenance in
[`result_public_gates.json`](../../bench/zk-compose/result_public_gates.json).
`bench/zk-compose/scripts/verify_result_evidence.py` checks these records
against the snapshots and the shared Noir source inventory. The refreshed legacy
inventories stay value-identical, and legacy keys are compared byte-for-byte by
test with no key files retained. Static counts are not a runtime or security
audit. In that run the ignored toolchain tests
`result_real_public_pattern_k1_k2_proofs_and_verifier_controls` (one genuine K1
and one K2 proof, each with typed verifier-rejection controls) and
`result_relation_public_pattern_rejects_tampered_retained_witnesses` passed. Their
proof outputs are not retained in the repository (that run's evidence bundle has
SHA-256 `a1944e1c49692b360155fc725ad8800b33ebe7a5ef09de8afdfd68ae63b81fbb`), so
future CI replays are still required.
The [binding corpus](../../bench/zk-bindings/README.md) registers an
explicit `noir_public_pattern` backend over its existing finite domain; it never
substitutes version 1 or signed members. A separate non-canonical EC2 run at
corpus source `2e0f4a9dba47d537835b4745c66147f097c68e43` executed all 576 native cells (72 accepted, 468 support
refusals, 36 empty-graph refusals) and all 46 real cells (4 genuine K1 proofs,
32 absent-binding and 10 private-witness-attack constraint failures). That run is
distinct from the `14d426bd` measurements above, is not a hosted CI run, and makes
no gate, runtime or security claim; see the corpus README for its controls and hashes.

The `result_experiment` example also accepts a separately versioned
schema-3 manifest for a paired `baseline_v1` versus `public_pattern_v4` ablation
over K1 and K2 synthetic wallets. Both arms use one eligible query, the same
released rows, signed inputs, policy and realized issuer-slot count, and one
acceptance digest per profile. Relation version, package and proof stay
separately visible, and transcripts are not claimed byte-identical. The legacy
selected-support query is not version-four eligible and stays unchanged. The
adapter reports raw per-sample timings only. No schema-3 manifest file is
committed; the
[experiment instructions](../../bench/zk-compose/experiments/README.md) carry an
inline sample to save outside the checkout, plus the round options, schedule,
controls and limits. No measured outcome is recorded in this skill.

`result::signed` exposes separately versioned canonical signed-integer
preparation and verification, with a fixed capacity and no public sign/length
selector. See the [signed result contract](references/signed-results.md) for its
API, lexical limits and evidence boundary, and
[signed admission](references/disclosure-planner.md#canonical-signed-integer-admission)
for the independent planner. Native/core checks do not constitute genuine signed
result-proof evidence.

Default host checks validate the legacy compatibility evidence's source
hashes and byte lengths. The ZK toolchain lane independently rebuilds the fixed
foundation keys in addition to checking current keys. Only v1 byte stability is
promised; unchanged v2 circuit sizes do not establish key compatibility.

The selected-support and exact-evaluator examples also admit separately
versioned materialized synthetic profiles: bounded wallet candidates and named
organization counts. Each generated manifest runs one ordinary sample and preserves
the existing authentication, authority, replay and typed rejection contracts.

The [bounded workload campaign](../../bench/zk-compose/campaigns/README.md)
materializes wallet candidate and named-organization fixtures before measurement,
then interleaves real adapter subprocesses. It preserves per-sample failures,
unsupported combinations, exact inputs, authority/authentication identities and
raw reports. Paired planner acceptance contracts retain visibly different public
capacities; exact authority modes and selected support are separate contracts.

The [Node package and host seam](references/successful-results.md#node-package-and-webassembly-host)
use the same private preparation and independent statement reconstruction.

The Node policy's optional `issuers` map admits GRAPH queries naming one issuer
per proof. The adapter parses the request with `planner::AdmittedIssuerQuery::parse`
and carries its admitted algebra through preparation and reconstruction. It checks
the policy key against credentials and every authenticated public issuer slot.
Per-fact binding across issuers belongs to the query method. See the contract for
named refusals and report semantics. Research grade, not externally audited.
