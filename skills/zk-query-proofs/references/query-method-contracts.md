<!-- zkp-16.1: usage reference for the experimental sparq-query-protocol crate. -->
# Query-method contracts (`sparq-query-protocol`)

`crates/sparq-query-protocol` is an experimental, unpublished, dependency-free leaf crate. It
holds the typed negotiation and method contract of the
[VC query protocol draft](../../../research/vc-query-protocol.md) (§5 to §7), a validated stored
request subset, a named LOCAL structural encoding and a shared challenge-store contract. It has
**no proof backend, interoperable wire encoding, transport, parser, hash or other cryptography,
proves no cryptographic claim**, and is not externally audited (sq-qhy4). The crate registers
no method. <!-- --> In the [method registry](../../../research/vc-query-methods.json),
`adapter_available` is true only for `method:risc0-exact` version 3, and only for the six tuples
of its experimental adapter: SELECT bag, ASK and CONSTRUCT, each under holder-declared or
verifier-agreed authority, with source evidence `None`, status `NotRequested` and holder
`BearerAccepted`. It is false for every other entry and version. See the [crate README](../../../crates/sparq-query-protocol/README.md)
for the full rule list. Its consumers are the optional, off-by-default `vcq`
feature of the detached exact-evaluator host crate (see [vcq exact adapter](vcq-exact-adapter.md))
and, since zkp-14.6, its `vcq-authenticated` feature: a V5 issuer-authenticated RDF adapter
whose registry entry keeps `adapter_available` false, because an independently audited genuine
receipt covers only one tuple of the earlier union mapping, `select-bag-verifier-agreed`, on one public synthetic
fixture (see [vcq authenticated-RDF adapter](vcq-authenticated-rdf-adapter.md)). That adapter
is the first source to declare `SourceEvidence::IssuerAuthenticated` tuples with a suite. It
names its guest relation as the authenticity enforcer; that is a source declaration, exercised
by that one receipt and not by any receipt for the other five tuples.

## Credential SELECT results

The V5 adapter checks [canonical SELECT bags](authenticated-rdf-model.md#select-results).
It checks the projection, term spellings, row order and first-use blank labels
before releasing a claim. The V3 exact adapter keeps its encoded string order
and RDFC-1.0 labels. The low-level V5 evaluator also accepts `ORDER BY`. When
all keys tie and only blank nodes differ, the credential's own labels decide
the order, which is visible even after first-use numbering.

## API

```toml
sparq-query-protocol = { path = "crates/sparq-query-protocol" }
```

- Identity: `Identifier::new(&str)` (exact `scheme:rest`, no wildcard), `Digest32::new([u8; 32])`
  (all-zero rejected), `MethodDescriptor::new(method, version, parameter_set, parameter_digest,
  ArtifactIdentity, backend)`. `ArtifactIdentity` is `VerificationKey`, `ZkvmGuest` or `Composite`.
- Axes: `ResultContract`, `EvaluationMode`, `ScopeAuthority`, `SourceEvidence`, `StatusPolicy`,
  `HolderPolicy`, `DatasetAssembly`, `Completeness`, `ComponentStatus`, `QueryProfile`.
  `DatasetAssembly::ExactSourceCatalog` is exact source N-Quads bytes plus an exact graph
  catalog, distinct from the credential assemblies and orthogonal to authenticity.
- Capabilities: `Capabilities::new(CapabilitiesSpec { descriptor, status, adapter_available,
  tuples, ceilings, challenge, disclosure })`. Each `CapabilityTuple` is one allowed
  combination, carries its own exact `query_profile`, and carries an `Enforcement` (one
  `Enforcer` per `Obligation`). There is no method-wide profile list, so a profile never
  crosses tuples.
- Requirements: `QueryRequirements::new(RequirementsSpec { .. })`. Source evidence, status and
  holder policy are `Option`s only so that an omission is `invalid`. `required_obligations()`
  lists what is owed, and a read-only getter exists for every field.
- Stored request: `StoredRequest::new(StoredRequestSpec { requirements, query, challenge,
  audience, not_before, not_after, form, base_iri, describe_policy })`, immutable through
  getters. `Challenge32::new([u8; 32])` rejects all-zero bytes and is not a `Digest32`.
  `BaseIri::new(&str)` is a shape check only (1 to `MAX_BASE_IRI_LEN` bytes, no whitespace or
  control characters, `?` allowed); it is not IRI validation. `QueryForm::supports_contract`
  pairs SELECT with the SELECT contracts, ASK with the ASK contracts and CONSTRUCT or DESCRIBE
  with `GraphRdfc10`. The query is not parsed; adapters check that its parsed form matches.
- Encoding: `encode_stored_request(&StoredRequest)` and `encode_method_descriptor(&descriptor)`
  return `Vec<u8>` under `LOCAL_ENCODING_PROFILE` (`local-struct-v1`), see the schema below.
- Challenges: trait `ChallengeStore: Send + Sync` with `consume(&self, &Challenge32) ->
  Result<ChallengeOutcome, ChallengeStoreError>`; `consume_challenge(&store, &stored_request)`
  consumes the request's ORIGINAL challenge and maps replay to `invalid` and store failure to
  `infrastructure`.
- Admission: `admit(&requirements, &selected_descriptor, &capabilities) -> Result<Admission, ProtocolError>`.
  `Admission` exposes the descriptor, the single matching tuple, its `query_profile()`,
  `obligations()` with their declared enforcers, resources, challenge policy, disclosure and
  completeness. `admit` checks trusted local declarations only: it runs no enforcer and does
  not show that a declared check exists or ran. `Admission` cannot be built outside the crate,
  which shows only that it passed structural admission; anyone can declare local capabilities,
  so it is not an unforgeable security token.
- Methods: trait `QueryMethod` with associated `Request`, `PrivateInputs`, `Witness`,
  `Presentation`, `Output` and `ChallengeStore`, and operations `capabilities`,
  `descriptor`, `admit`, `prepare`, `prove` and `verify`. `prepare` returns a
  `PreparedWitness<Witness>` (no `Clone`, redacted `Debug`), and `prove` consumes it through
  `into_inner_for(descriptor)`.
- Claims: `VerifiedClaim::new(&admission, ClaimEvidence { result, statement_digest, established })`.
  It fails `invalid` at verify when an owed obligation is missing, and records unowed ones as
  `NotEstablished`.
- Failures: `ProtocolError` with `class()`, `phase()` and `code()`. Capacity is reported only
  through `ProtocolError::capacity(phase, CapacityBound)`, and backend failures through
  `ProtocolError::backend(BackendFailure, phase, code)`.

## Failure mapping (draft §11 vectors)

| Situation | Class, phase, code |
|---|---|
| presentation names a descriptor the request does not list | invalid, negotiation, `DescriptorNotRequested` |
| local backend implements another version, parameter set or artifact | unsupported, negotiation, `DescriptorUnavailable` |
| adapter unavailable, whatever the component status | unsupported, request, `AdapterUnavailable` |
| missing source-evidence, status or holder policy | invalid, request, `MissingPolicy` |
| no tuple declares the requested query profile | unsupported, admit, `QueryProfileUnsupported` |
| no single declared tuple matches (weaker mode, authority upgrade, crossed tuples, profile declared only under another tuple) | unsupported, admit, `TupleUnsupported` |
| owed obligation only bound through the challenge, or absent | unsupported, admit, `UnenforcedObligation` |
| request bound above the method ceiling | capacity, admit, `CapacityExceeded(bound)` |
| all-zero challenge | invalid, request, `ZeroChallenge` |
| empty query, or longer than `MAX_QUERY_LEN` | invalid, request, `MalformedQuery` |
| malformed base-IRI shape | invalid, request, `MalformedBaseIri` |
| `not_before >= not_after` | invalid, request, `InvalidValidityWindow` |
| form does not take the result contract | invalid, request, `FormContractMismatch` |
| DESCRIBE without policy, or policy on another form | invalid, request, `DescribePolicyMismatch` |
| original challenge already consumed | invalid, verify, `ChallengeReplayed` |
| challenge store failed | infrastructure, verify, `ChallengeStoreFailure(code)` |

## Local encoding schema (`local-struct-v1`)

<!-- zkp-16.2: mirrors the `encoding` module rustdoc; change both together. -->
A structural, byte-exact encoding of this crate's typed values. It is **not** RDF or SPARQL
canonicalization, not the draft §7.2 wire profile, not a transport and has no decoder, and it
computes no digest. Each object starts with its domain separator
(`sparq:vcq:stored-request:local-struct-v1` or `sparq:vcq:method-descriptor:local-struct-v1`,
then `0x00`), then each field as a one-byte tag plus value in ascending tag order. `bytes` is a
u64 big-endian length then the bytes; `u32`/`u64` are big-endian; `fixed32` is 32 raw bytes;
`option` is `0x00`, or `0x01` then the value; `list` is a u64 big-endian count then each entry in
stored order (never sorted).

| Tag | Stored-request field | Value |
|---|---|---|
| `01` to `08` | query, base IRI, challenge, audience, not before, not after, form, DESCRIBE policy | `bytes`, `option<bytes>`, `fixed32`, `bytes`, `u64`, `u64`, `enum`, `option<bytes>` |
| `09` to `0b` | contract, mode, authority | `enum` |
| `0c` | anchor | `option<fixed32>` |
| `0d` to `10` | source evidence, status, holder, assembly | `enum` |
| `11`, `12` | dialect, fragment | `bytes` |
| `13` to `15` | accepted suites, mappings, linking | `list<bytes>` |
| `16`, `17` | released-row bound, presentation-byte bound | `u32` |
| `18` | methods, preference order | `list<bytes>`, each a full descriptor encoding |

| Tag | Descriptor field | Value |
|---|---|---|
| `01` | method id | `bytes` |
| `02` | version | `u32` |
| `03` | parameter set | `bytes` |
| `04` | parameter digest | `fixed32` |
| `05` | artifact | variant byte, then its `fixed32` fields |
| `06` | backend pin | `bytes` |

Enum bytes start at `01` in declaration order: form Select, Ask, Construct, Describe; contract
SelectDistinctSet, SelectBag, SelectSequence, AskBoolean, AskTrueOnly, GraphRdfc10; mode
SelectedSupport, ExactBounded; authority VerifierAgreedAnchor, HolderDeclared; source evidence
None, IssuerAuthenticated, ReAttested; status Required, NotRequested; holder Required,
BearerAccepted; assembly UnionDefaultGraph, CredentialNamedGraphs, ExactSourceCatalog;
artifact VerificationKey (vk), ZkvmGuest (artifact, image id), Composite (circuit, setup).
`tests/request_binding.rs` pins golden bytes for one descriptor and one stored request. Any
change to a tag, table, order or value form needs a new profile name.

## Not covered

This crate has no interoperable wire request or transport, statement encoding, digest
computation, production challenge store, query parser, IRI validation, credential import,
issuer-authorization check, status check, linking check or proof check. The stored request is a
subset of the draft: issuer sets, status windows, trust-policy roots, disclosure policy and most
of the evaluation context are not modelled. Adapters owe all of these; the README lists each
obligation. Because `QueryMethod` implementations are trusted local code, trait compliance is
not evidence of correctness.

## Noir query compiler

The unpublished `sparq-zk-query` compiler is research grade and not externally
audited. Its canonical plan and opening profile are reconstructed from the
verifier's stored request. Credential-slot, quad and table limits select compiled
capacities; overflow refuses independently of final result limits.

### CONSTRUCT graphs

Native Noir accepts `QueryForm::Construct` with `ResultContract::GraphRdfc10`.
Approve the prepared plan with `BucketPolicy::allow_plan` and supply it to
`Compiler::with_bucket_policy`. The Node catalogue and the direct ACIR backend
do not provide graph proofs. The existing WHERE operator limits apply.

`Plan::result_schema()` describes the projected WHERE bag. The canonical plan
binds ordered template slots by column, public parameter or first occurrence
of a template blank. The stored query and reconstructed parameters bind
constant values. With per-table bounds the final projection bucket replaces
the global row ceiling for this check. Its product with the template length
must fit 128 pairs, or lowering returns `Error::Capacity("CONSTRUCT row-template pairs")`.
Each valid pair produces a triple. An unbound term, literal subject or non-IRI
predicate skips that pair. Repeated solutions retain distinct template blanks.
The proof checks set equality with the strictly ordered three-column result.
The request's released-row limit counts distinct triples.

`Trace::release` returns `Answer::Construct { ntriples }` and updates
`ResultValue::Construct` and the private blank labels for witness generation.
Each fresh blank uses the canonical solution occurrence and template blank
index. Scoped input blanks retain their identity. The circuit checks a
bijection to the graph labels, including across subject and object positions.
The host canonicalizes the default graph with RDFC-1.0 Appendix A and SHA-256,
as in the zkVM method. Both methods escape U+FFFE and U+FFFF in literal values
when hashing blank nodes and serializing triples. The presentation carries only
`resultGraph` for the answer.
`Answer::encode_for_plan` requires byte-identical canonical N-Triples, maps
`_:c14nN` to the positive label `N + 1` and sorts triples by encoded term
identity for the public table. Canonicalization exceeding its work or byte
budget returns a capacity error.

### Operator tables

Generated core SCAN calls take private `target[D]` and `source[R]` arrays after
the output table. The witness renderers index the physical credential slots,
including padding. Canonical-envelope SCAN preserves the reserved issuer slots
as inactive positions. Named scans use the separate graph relation. The circuit
checks matching source rows against their indexed output rows and checks each live
output against its indexed source, including the payload. Output order and
distinctness remain checked, and `source[target[i]] <= i` retains the first matching
payload. Within a match, SCAN visits the subject, predicate, object and then
the graph name if present. The first occurrence of a variable supplies its
payload. Each later occurrence must denote the same RDF term.
Zero-capacity library output tables accept only scans without matches.
Generated programs continue to use positive capacity buckets. The plan encoding
distinguishes the indexed SCAN from the previous scan layout.

The host compiler modules and presentation values build for WebAssembly; the
native `method::Compiler` alone owns subprocesses and temporary proof files.
`Request::plan()` reconstructs the trusted plan and credential limits, while
`Answer::release` converts its canonical result through the supplied vocabulary.
`method::Prepared` and `method::Presentation` remain available on both targets.

`statement::EnvelopeInputs` carries the verifier-stored typed envelope policy.
Admit it with `Request::new_authenticated_with_policy(stored, bounds, key,
envelope, quad_bounds)` and obtain it through `Request::envelope_inputs()`.
`Layout::reconstruct_authenticated_with_envelope` and
`witness::prover_toml_authenticated_with_envelope` consume the same typed group.
The authenticated methods use the canonical issuer and envelope consumers.
Enabled holder, status, validity and freshness policies consume private evidence
through `Compiler::prove_with_envelope`; `prove` supplies empty evidence.
`Request::new_authenticated_with_envelope(stored, bounds, key, policy,
quad_bounds)` takes `envelope_policy::PolicyInput`, derives its canonical roots
and retains it for fresh `envelope_inputs()` derivation during verification.
Validity and freshness times are exact nonnegative Unix epoch milliseconds within
the suite's signed timestamp range. A present-empty
holder issuer list is refused; omit holder binding to require no holder keys.

Expression evaluation uses the shared typed gadgets, with a separate capacity
channel. The generated-query coverage ratchet requires native and WebAssembly
ABI, bytecode and independently derived key agreement for every passing operator
program. Isolated gadget evidence stays distinct from generated-query and proof
evidence.

In `@sparq-org/zk-query`, the holder and verifier trust the published package to
map the canonical plan hash to its circuit program and verification key. The
host bindings pin the catalogue by SHA-256, and each entry pins the program and
key by SHA-256. CI rebuilds these artifacts with the native toolchain, reusing
cached outputs where available, and checks them against the pins. The Node
package accepts only queries that lower to a catalogued plan. The standalone
native `method::Compiler` compiles the plan and derives the key locally.

To derive a key from a checkout of a repository commit, install the pinned `nargo`
and `bb` and fetch the Noir libraries with `nargo check` in `zk/noir-query/core`.
Then run `python3 scripts/check-noir-dependency-aliases.py`. It compares each
library with the commit in `zk/noir-query/dependencies.lock.json`, because `nargo`
selects libraries by tag alone. Derive the key only after this check passes.

The credential suite now authenticates proof metadata. `Credential::metadata`,
`Credential::signed_message` and `credential::dataset_commitment` return `Result`;
propagate their errors. Witness generation carries creation and verification
method as private openings and uses the authenticated opener's returned message.
`credential::credential_graph(request_digest, index)` shares the suite's
presentation-local graph-name construction. Credentials using the reserved
`vcq:verifiedIssuer` predicate or containing named graphs are refused before
dataset assembly. In the
canonical envelope the holder chooses the slot order, so which credential
receives which graph name is the holder's choice. Graph names are
presentation-local blank-node-like labels: answers are equal up to their
renaming, and a query that releases a graph name releases only that label.

Constant membership lists use a fixed parameter block and a public active-length
index, so changing their contents or admitted length preserves plan hash and
program source. Oversized lists receive the named `IN list` capacity refusal.
The existing parameter enum and envelope group order are unchanged.

The plan hash commits to per-table buckets and the bound check they require.
Uniform buckets using the independent ceiling check have a distinct identity
and share a program across ceilings that use that check.
Per-table buckets equal to the default buckets give the default plan, byte for
byte. Otherwise the result capacity of the plan is the capacity of its result
table. Every inner join uses tag 2 and `core::ops_closed_join::join`. The
private input `closed_pairs_i` associates each output occurrence with a
left and right input index. Equal bindings follow input pair order.

### Property paths

The research-grade, externally unaudited Noir query compiler admits inverse,
sequence, alternative, `+`, `*`, `?` and nonempty negated property sets.
Sequences keep each matching route and project away the midpoint before
aggregation. Alternatives preserve duplicate answers across arms. A negated
set deduplicates endpoint pairs within each direction.
Quantifiers return distinct endpoint pairs. Zero-length matches come from
subjects and objects of the active graph, including literals, or from an explicit
endpoint term even if it is absent. A named graph scopes both the steps and the
zero-length domain. Default paths see the merged credential claims.
`GRAPH vcq:verifiedIssuers` can traverse the method-derived issuer assertions,
and `GRAPH ?g` evaluates the path separately in each named graph. The
[V5 adapter](vcq-authenticated-rdf-adapter.md) admits `GRAPH` for
`CredentialNamedGraphs` requests.

The default planner sizes direct step scans from the credential bounds. A
step made of alternatives can include each edge once per arm, so the plan
also binds the number of contributing scans for those tables. When two
constants or a repeated variable filter a closure, the compiler
reserves space for the possible pairs before applying the endpoint test.
A fixed start requires at most twice the number of quads. With a repeated
variable the bound is the square of the possible node count. A single forward
predicate under `+` needs only the square of the quad count. A private
reduction keeps the complete input even under a smaller explicit output bucket.
Other closure tables retain the requested row limit. With per-credential
quad bounds, a default-graph closure uses their sum and a scoped closure
uses the corresponding slot. The issuer graph has one assertion per credential.

Lowering produces the provisional shape. For a closure with R pair slots and
E edge slots, the final request must satisfy `R * max(R, E) <= 2 * 4 * 256 * 64`.
This public relation bound admits a full two-direction edge relation feeding
the standard result profile. Apply `Plan::with_credential_quad_bounds` before
generation to tighten a provisional plan. The check uses the compiled buckets.
It never depends on how many edges actually match. Repetition has no separate
depth parameter. The circuit checks every possible extension and a decreasing
distance to a checked starting pair for every additional pair. A disconnected
cycle therefore cannot justify itself.
Value comparisons over path endpoints use the same lexical read checks as other
bindings. Arithmetic operands retain full reads when they also appear in typed
comparisons.

The compiler simplifies direct repetitions such as `(:p?)+` to `:p*`,
including the zero-length pair for an absent fixed endpoint. An unscoped
reflexive path between equal public terms reduces to a unit relation.
An alternative such as `(:p?|:q)+` can also supply an absent fixed seed.
In `:p*/:q*` the intermediate variable has zero-length matches only on
subjects and objects. Thus a missing fixed start produces no matches
when the end is free. The default graph circuit can use the checked prefix
table to restrict the initial steps of the suffix. Later steps can traverse
any matching edge. The join preserves duplicate routes through each
intermediate node, while repetition over the sequence deduplicates pairs.
Residual property
paths in EXISTS and NOT EXISTS receive the `residual property path in EXISTS`
refusal. The Node package continues to require a catalogued plan.

### Value reads

Value reads carry a datatype profile per column. The compiler derives each
profile from the hashed plan alone: the plan encoding carries the datatype class
of every constant an expression reads (non-literal, numeric, date, dateTime,
boolean, string, other literal) and the generation mode (operator fixture, suite
fixture, canonical envelope). The encoding also commits to the row-bound check
used by the program, so equal plan hashes generate identical programs.
Values and list members stay outside the hash: a public membership list reads
every supported datatype and compares at run time, so a member's class changes
neither the mask nor the program.

Only ordering against constants can narrow a variable's datatype profile.
Integer or decimal constants require checks for both numeric datatypes.
Date and dateTime constants require checks for both temporal datatypes.
Boolean and plain-string constants each require their own datatype.
Equality and IN require the full profile even when the other operand
is constant. The read site checks each typed key against its lexical form,
including for date compared with dateTime. Plain strings can use authenticated
identity when every use permits it. Ordering a string against a number or
a date against a dateTime produces an expression error. FILTER drops the row
even under negation and BIND leaves its variable unbound. A dateTime without
a timezone compares as UTC. Private
reads still require a supported opening or, other than for strings, an exact
public parameter match.

For the closed-world integration, `credential::assemble_dataset` takes complete
opened credential cells, envelope-authenticated issuer cells and the request
digest. Its `interp::Dataset` exposes `quads()` and `credential_counts()`;
`interp::evaluate_dataset` evaluates the default merge while retaining named
copies for the graph dispatcher. The default view contains only the claims.
The method places all issuer assertions in the reserved `credential::VERIFIED_ISSUERS`
IRI graph. `GRAPH ?g` enumerates it alongside the credential graphs. Version 18
binds this dataset layout in both signature modes and includes the release
record even when the disclosure pass performs no transformation.

`credential::assemble_issuer_dataset` accepts complete signed credentials, typed
trust members and the request digest. It derives each assertion's issuer from
the credential's unique root and issuer property, authenticated verification
method and signing key. Trust roots use `envelope_policy`'s canonical set
construction. This host helper prepares the issuer dataset; the generated
consumer remains required to enforce its relation within a proof.

The Noir seam is `ops_core_envelope::open_slot_selected`. Each active slot
uses `ops_core_suite::authenticate_profile_bounded_mode` for a shared signed opening.
That helper checks the issuer signature in hidden mode and binds the opened message,
signer key and verification method to the public inputs in revealed mode. The envelope
consumer binds the issuer that it checked. The same authenticated suite
object supplies the envelope checks and `convert_authenticated`. Inactive
slots use `inactive_bounded`. `Dataset` retains
triple rows and active flags, with a parallel graph-name array.
`append_verified_issuer` receives an issuer term already checked by the envelope
and adds its assertion to the reserved graph.

#### Result vocabulary

`Answer::release` includes both issuer vocabulary IRIs, canonical booleans, and
the integer range from zero to the public row bound for plans with COUNT, even if
they were absent from the source vocabulary. Other result terms use the supplied
vocabulary or the plan's public constants.
The native helper `driver::release_vocabulary(&credentials, &result_terms)?` adds
credential subjects, predicates and objects to the caller's terms. It reads the
documents without authenticating them. `Compiler::prove` calls it internally.

#### Credential openings

The circuit library's `ops_core_profile` contains raw witness structs and
normalization only. Subjects and
predicates enter as `ResourceDigestOpening {kind, framed}`, the framed term
digest the signed root binds, so no resource bytes are opened; objects keep their
bytes because their datatype dispatches value reads. The default graph and
active flags are derived. Scans, joins, GRAPH and DISTINCT compare authenticated
term identity, retaining blank-node scope. Value consumers call
`term::open_key_checked` with fixed datatype identifiers. Raw lexical backing is
bounded for objects and scalars; the resource limit remains a host admission
bound. Shape encoding includes all these capacities.
The verifier selects `capacity::OpeningProfile::{Solid, LongObjects, Extended, Wide}`. Its
`limits()` reports the compiled resource, object, scalar, datatype, language,
creation and verification-method bounds. `Solid` is the default. Choose
`LongObjects` for holder Multikey lexical forms with compact resource/metadata
bounds, or `Extended` for longer identifiers. `Wide` admits 256-byte resource,
object and datatype spellings and 128-byte language tags. The other profiles
admit objects with a datatype of 64 bytes and a language tag of 16, and every
value read of a credential column opens those widths. The compiler
never resizes a profile from private data. Admission through
`Credential::cells_with_profile` and witness rendering refuse excess bytes.
Use `Plan::with_opening_profile` for portable generation, or
`Compiler::prepare_with_opening_profile(query, bounds, quad_bounds, profile)`
for native preparation. The matching request constructor is
`Request::new_authenticated_with_opening_profile(stored, bounds, key,
issuer_root, quad_bounds, profile)`; typed envelope policies use
`new_authenticated_with_envelope_and_profile(stored, bounds, key, policy,
quad_bounds, profile)`. Existing constructors select `Solid`.
`Request::plan()` restores the selected profile and `opening_profile()` exposes
it. Different profiles produce different plan hashes and keys.
Optional consumers are selected before compilation with
`Plan::with_envelope_features(plan::EnvelopeFeatures { holder, status,
validity, freshness })`. Issuer authorization is always enabled. The default
selects no optional consumers. Native callers use
`Compiler::prepare_with_envelope_features(query, bounds, quad_bounds, profile,
features)`. The request's typed policy must select exactly those consumers;
request admission derives the selection and checks its method descriptor.
`Request::plan()` restores it and `envelope_features()` exposes it. Feature
selection changes the plan hash and cached key. Policy values remain public
parameters, so changing a time or accepted root preserves the shape.

The public layout stays the same for every selection. Generated circuits bind
public flags to the compiled selection and require disabled policy values to be
zero. The holder signature consumer runs once over distinct required keys.
The status consumer checks `plan::STATUS_SLOTS` entries per credential through
private row selectors and proves they cover every signed `credentialStatus`
entry. A credential with more entries has no proof; witness rendering returns
a capacity error. The slot count is committed with the status feature.
Fixture entry points retain their explicit contracts.

The envelope seam is `authenticate_profile_bounded_mode` followed by its consumer
and `convert_authenticated`. Credential quads enter by term digest. A literal's
datatype, language and key class are checked where they are read: every value
read opens the literal's bytes on all active rows of its input table.

For two distinct literal terms, equality raises an expression error if either
literal has an unsupported datatype or its lexical form is invalid for its
datatype. Negation preserves that error. Well-typed literals compare by value
with numeric promotion. Language strings require identical text and language tag.
An IRI or blank node compares unequal to a literal. A language string compares
unequal to a plain string or number. A plain string, a number, a date and a
boolean with a value are unequal to each other, and ordering two of different
kinds raises an expression error. These rules apply to FILTER, IN,
BIND and released expressions. Identity tokens cannot supply lexical input
to string functions.

The query proof tests default to `SPARQ_NOIR_QUERY_PROOF_PROFILE=full`.
`smoke` selects a small authenticated ASK sample for hosted CI. Unknown values
are refused; the workflow dispatch input `full_query_proofs`
runs the complete acceptance sweep. Each selected proof still checks its engine result and refuses
an altered answer. Local completion requires the full profile.

The shared Noir bridge exposes `ops_core_expr::temporal_payload(key: Field) ->
Field` for checked suite keys. It extracts the leading biased time word and
constrains the remaining payload bytes to zero. Graph and expression dispatchers
pass the full packed key and retain its checked class separately when constructing
`TemporalLane`; the lane's key is the scalar word.

The generated authenticated ABI carries `result_digest: [u8; 32]` after the result
and before the policy group (CIRC-25 item 7). It is the plan's `CommitmentHash::digest`
of `Answer::canonical_result`: JCS SPARQL JSON for ASK and SELECT, canonical N-Quads
for CONSTRUCT. It covers computed columns, variable names and presented order, which
the row words omit. Provers call `Trace::release` before rendering a witness and
verifiers call `Statement::for_answer` on the presented answer. A presentation never
supplies the digest. `Layout::reconstruct` (supplied-cell programs) has no such words
and refuses a nonzero digest.

Circuit SELECT answers follow the canonical row order. ORDER BY keys compare by value within
the groups numeric, string, boolean, dateTime, date and language string, then all
other literals. Ties and unordered results use canonical term order.
`encode_for_plan` refuses another order. Blank nodes are labelled `b0`, `b1` and so
on by first appearance in the presented rows, and another numbering is refused. The
private `labels` witness links each released table cell to its label, and the circuit
checks that labels and blank nodes correspond one to one.

The ABI also carries `revealed_count: u32` and the blocks `revealed_messages`,
`revealed_keys`, `revealed_methods` and `revealed_issuers`, each `[Field; C]`, after the
ordered quad bounds. They are the last public inputs. Hidden mode requires
zero words there. Revealed mode binds each active credential's message, suite Multikey
encoding, covered verification method and checked issuer to the same slot of each block
and requires inactive slots to be zero. `RevealedSignature` is
`{identifiers, key, message, signature}`, where `RecordIdentifiers` names the securing
mechanism, cryptosuite and verification method.
`statement::RevealedInputs::verify(signatures, &IssuerPolicy, &trust_members)` takes the
records in slot order. Under listed issuers or a trust list the issuer comes from the
entry with the record's verification method. A record that names an issuer, an unknown
method or another key is refused, as is a method with two issuers or keys. Under open
issuers the record names its issuer and must equal the issuer evidence in its slot.
The method then checks each shared suite signature. ECDSA and ML-DSA-44 records follow
the same rules.
`Layout::reconstruct_revealed` accepts that admitted value and a mode-zero statement.
`witness::prover_toml_revealed` renders a witness from complete credentials using the
same verification. Set `Request::with_signature_mode(SignatureMode::Revealed)`
to use this mode through `Compiler`. The request digest binds the selection and
the verifier reconstructs the mode from the stored request. Both modes share
the same plan, key and suite opening per active credential. Hidden mode checks
Schnorr signatures inside the circuit. In revealed mode the verifier checks the
signatures externally and uses the proof's membership check against the issuer
root. The signature, signed digest word and signer public key are disclosed in
slot order and link reuse of a signed message. Openings, presentation salts and
query traces stay private.

CIRC-26 C4 requires a single VerifiableCredential root with one issuer IRI
and at least one `cred:credentialSubject`. Both whole-document openings check
these requirements over active triples and exclude `vcq:verifiedIssuer` everywhere.
The separate holder policy can restrict the subject further.

VCQ-DAT-5 and CIRC-26 C5 require every occupied pair to differ in the root
issuer IRI or content. The host returns `Error::DuplicateCredential` on a
duplicate. Each plan selects one input suite. Both signature modes check
the pairs in the proof and retain holder order for the message commitment.

- Complete Poseidon2 Merkle (Noir and direct ACIR) starts with
  `Poseidon2(MS26CONT, count)` and folds `Poseidon2(state, quad_hash)` over
  the strictly increasing unsalted quad hashes used for the signed tree.
  This private digest excludes padding, salts, signing keys and slot labels.
  The verifier relies on the proof to detect reissuance under a fresh salt.
- ECDSA RDFC (Noir) compares all 32 bytes of SHA-256 of the canonical document.
  The signature covers both configuration and document hashes. Revealed mode
  also checks for repeated document hashes in the disclosures. Each admitted
  document already contains its unique issuer IRI.

Authenticated query programs open complete credential identities once. Value-consuming
FILTER inputs validate each consumed literal on every active input row, including
rejected rows. Cells identical to verifier-reconstructed public parameters reuse
those canonical keys; other literal cells carry separate lexical openings. Each checked cell must equal the row's
authenticated encoding and metadata; no private source index selects the binding.
Select intermediate row bounds for the full scan output, independently of result
limits. An overflowing intermediate table refuses the proof.

`interp::Cell::enc` is the suite's key-independent RDF identity for private tables
and public request parameters. The suite's keyed encoding remains for credential
commitments, revealed verification keys and envelope trust-member derivation.
Plain-string equality and membership use identity; typed-literal equality and
membership remain value consumers. The generated read adapter checks every row
entering those consumers, including later rejected rows.

Released SELECT cells preserve identity, kind, datatype and language but set
`key_class` and `key` to zero. `Answer::encode`, `Answer::release`, the interpreter
and SELECT gadget share this conversion; `Layout` refuses released value metadata.
Result-local blank-node labels retain their existing canonical form. Public request
parameter cells keep their canonical value keys.

Rebuild requests for changed plans. Size per-table bounds from the lowered
nodes. `Plan::released_variables()` lists the SELECT variables and
`result_schema()` lists the physical columns after removing eligible
extensions. Lowering folds checked constant arithmetic in filters, including
public subexpressions beside private operands. `Answer::release` applies the
value order to unsliced outer keys with a canonical row tie-break.
Projected equality on language-tagged literals compares both lexical form
and tag. `Answer::encode_for_plan` checks this sequence, projected terms
and boolean expressions and, for `Plan::released_set()`, uniqueness.
It returns the canonical circuit table. Raw `Answer::encode` only encodes
terms. Verify through the method so that both release checks and proof
verification run before consumption.

For toolchain CI, `python3 scripts/zk_query_ci.py hosted` loads and tests the
committed Noir manifests unchanged, runs the operator contracts, portable host
checks and small live controls. `representative` checks compiler agreement on a
bounded selection of corpus programs. `full` runs the complete core, corpus,
expressions, agreement and proof sweep, by explicit workflow dispatch.
All three require the real pinned tools.
`--list` prints commands or work units and `--root` selects a frozen checkout.

`full` divides the sweep into work units. `--shard i/N` runs one of N disjoint
shards (default `1/1`) and `--evidence DIR`, which is required, receives one record
per unit. `--workers`, `--unit-timeout` and `--deadline` (minutes) bound the run; a failed
unit does not stop the others, and a second run with the same directory and
revision keeps the units that passed. `aggregate --evidence DIR` accepts the
merged records only when they equal the complete inventory. `--only REGEX`
selects units for a quick repetition; such a run is always reported as partial.
The dispatch inputs `full_query_parallel` and `full_query_only` set the number of
concurrent shards and that selection.

`representative` uses the same records and options, except `--only`. Its selection is computed
from the programs: at least one for every `ops_*` circuit function that a passing
program calls, plus the pinned cases. A new operator function therefore enters
it without an edit. `aggregate --of representative` requires that every selected
program was checked. Its titles, records and summary call the run a subset, and
the full aggregate refuses its records.

A long corpus test is split by case. `SPARQ_QUERY_CASE_PART=i/n` (default: every
case) keeps every n-th case, and requires `SPARQ_QUERY_CASE_EVIDENCE`, the path of
a new file for the complete scope and each case that passed. Both are for the
`full` runner: the workflow may not set them, no ledger verifies while they are
set, and the aggregate requires the parts to add up to the recorded scope.
The agreement tests also accept `representative:i/n`, which divides the bounded
selection; every other test refuses it.

Separate runtime
ledger profiles require every declared live entry and completion; a named XPath
failure records unavailable comparison rather than claiming byte or key identity.

Private scalar read admission applies the selected parser byte bound and supported
value datatypes at the consumer. An identity-only source term does not inherit a
scalar parser bound. Unsupported private value datatypes and oversized scalar
lexicals refuse before native execution. Interpreter capacity failures follow
the holder refusal contract below. Exact public parameter matches retain their
verifier-reconstructed key shortcut.

`table::assert_canonicalized(input, out)` verifies a stable canonical permutation
with exact multiplicity and complete metadata. The occurrence ordinals are
computed from the rows; there is no private permutation index. Scan checks its
canonical output directly against every source match and retains the first
matching metadata payload. Projection and SELECT use the permutation verifier.
Padding, output order and overflow remain part of each relation.

`ops_core_expr::temporal_payload_for_class(key: Field, class: u8) -> Field`
extracts the scalar word from a checked packed temporal key and checked class.
Its bounded reconstruction enforces the header and zero tail. The original
`temporal_payload(key)` byte-based helper remains available. Both keep the same
suite representation; the class-aware bridge is also pinned to native keys.

`table::assert_selection(input, selected, out)` verifies a complete stable
subsequence with computed destination ranks and full payload equality. FILTER
derives the selected flags from true, non-error predicates; inactive input rows
remain excluded, and an undersized output refuses.

A leading-column projection preserves the input’s canonical row order. It uses
`table::assert_ordered` to bind each row and its complete payload directly. Other
projections retain the stable canonical-permutation relation. Both paths check
cardinality, padding and capacity.

JOIN matches every compatible source pair to the first unused output occurrence
of its binding, retaining source-pair order for equal identities. The full payload
is bound at that occurrence. Complete pair coverage and complete output use
preserve bag multiplicity; an undersized output refuses. All occurrence choices
are computed inside the gadget.

Plain-string equality classifies its operands from the authenticated datatype
before value-key guards; identity-only comparison does not inspect unused keys.

`Credential::trust_member` derives the signed issuer, proof verification method and
verifying key. `authorization_path(trust_members)` obtains the canonical set and
its membership path through the policy module’s shared builder. Generated envelope
wiring is available through `codegen::generate_enveloped`; its private evidence
contains raw fields, while sealed suite cells remain internal.

`codegen::generate` selects the canonical envelope consumer. `generate_enveloped`
is its explicit spelling. Indexed plans require this mode for both generation and rendering.
For original Merkle suite controls use `generate_suite_fixture` with
`prover_toml_suite_fixture` or `prover_toml_suite_fixture_revealed`.
Construct unauthenticated operator fixtures with `interp::CredentialCells::supplied(quads)` instead of a struct literal.
`prover_toml_authenticated_with_envelope` consumes canonical trust-member paths at
the stored issuer depth, including singleton paths. It renders empty private evidence.
`prover_toml_enveloped` instead takes an `EnvelopeInput` containing typed policy,
`EnvelopeWitness` and optional independently verified revealed inputs. The policy
module owns canonical path construction. `Credential::canonical_issuer_root(depth)`
checks the complete signed issuer/method/key member against its path.

`Compiler::prove_with_envelope(request, credentials, vocabulary, salt, evidence, now)`
accepts `EnvelopeWitness`: ordered `CredentialEvidence` slots, shared `HolderWitness`
signatures and per-row `StatusWitness` paths. Existing `prove` passes empty evidence.
The renderer derives lexical status/validity openings from signed properties;
sealed suite cells never enter the ABI. `StatusWitness.depth` is the actual private
bit-tree depth and must match the supplied sibling count before bounded padding.
The shared bounded consumer binds that depth to the snapshot and path; active
paths constrain unused siblings to zero. The public accepted-snapshot set depth
is separate. The stored request selects the signature mode and how to derive the policy roots.

### Issuer policy

Research grade and externally unaudited. The native Rust compiler keeps
`request::IssuerPolicy::Listed` as the default for authenticated constructors.
`Request::new_authenticated_with_issuer_policy(stored, bounds, key, policy,
issuers, quad_bounds)` also accepts a reference or open issuers. Leave
`policy.trust_members` empty for those two forms. The policy selector and
any URL and SHA-256 digest enter the request digest. All three use the same
plan, key and membership circuit.

For a reference, pin the exact published bytes independently. The list is a
UTF-8 JSON array with one to sixteen entries, each a three-string array of
absolute issuer IRI, absolute verification-method IRI and lowercase compressed
suite public key hex without a prefix. `issuer_policy::encode_trust_list(&members)`
produces these bytes. Use `IssuerPolicy::TrustList { url, sha256 }` with an
HTTP(S) `NamedNode` and a 32-byte digest. No network lookup occurs. The holder
sends the original bytes alongside the presentation. Each side calls
`request.clone().with_issuer_evidence(&content)?` before `prove` or `verify`.
The verifier starts with its own request. The method checks the digest before
decoding and recomputes the canonical root and depth. Hidden mode stays the
default. The verifier sees the whole list, and a singleton identifies the signer.

For `IssuerPolicy::Open` the holder sends
`issuer_policy::disclose_issuers(&credentials)?` alongside the presentation.
Use the same evidence attachment step. The array contains one entry per slot,
including repeated keys. Its set constrains issuer and method names but supplies
no trust decision. Only the keys have a proof-bound slot order. The verifier
always learns the signing keys, signatures, messages and credential count.
Detached evidence counts toward the presentation byte limit. Ordinary `verify`
refuses open requests. Pass the verifier's decision explicitly, for example

```rust
let checked = stored_open.clone().with_issuer_evidence(&content)?;
let answer = compiler.verify_with_issuer_decision(
    &checked, &presentation, &audience, &store, now,
    |keys| !keys.is_empty() && keys.iter().all(|key| trusted_keys.contains(key)),
)?;
```

The callback runs after proof verification and before final freshness and
challenge consumption. An empty dataset has no signatures and passes an empty
slice. Use a local policy that rejects that case if credentials are required.
The Node API remains listed only.

The separate research-grade V5 zkVM host supports listed and open issuers only.
See [the evaluator guide](../../../zk/sparql-evaluator/README.md#issuer-authenticated-rdf-model)
for `OpenIssuerRequest` and the distinction from the listed VCQ adapter.

### Holder row bucket policy

The public `tableRowBounds` vector gives one bucket per plan node in plan order.
The plan hash commits to that ordered vector of compiled capacities. The holder
policy matches the hash together with the request's exact `rows_per_table`
limit. A request without `tableRowBounds` uses the uniform row limit. Both the
native compiler and the Node package use the published catalogue by default.
Native holders can replace it with `Compiler::with_bucket_policy`. Configure the
policy independently of incoming requests and private inputs. Use
`BucketPolicy::allow_plan` to register each approved plan with its row limit.
`Compiler::holder_plan` checks a stored request, and both native proving entry
points enforce the same check before compilation or witness generation. A miss
returns `RowBucketsNotAllowed`. Verifier preparation and verification derive
their plans from the verifier's stored request.

Both native proving methods return `Error::EvaluationCapacity` on interpreter
capacity failures. WebAssembly preparation and Node `prove` use the same
`capacity refusal` message for every such failure. The holder can get the
detailed reason through a local callback configured with
`Compiler::with_capacity_diagnostics` or Node's `onCapacityDiagnostic` option.
The Node callback can be async and may finish after `prove` rejects. Callback
exceptions and promise rejections are discarded in the Node binding. Keep
callback output local. The holder configures the callback outside the stored
request.

In a proven evaluation, each table's active rows fit both its bucket and the
public row limit. This includes intermediate scan and join outputs and the
tables evaluated for each outer binding of a correlated `EXISTS`. For repeated
requests over the same private inputs and equivalent query evaluation, the
smallest successful effective bound for a given table gives its tightest upper
bound from those successes. When the same bound applies to several evaluations
of a correlated table, it also bounds the largest cardinality across them.
A generic capacity refusal covers row counts and other interpreter limits.
When a refusal is known to come from a plan table's row bound, at least one
such table exceeded its effective bound. If successes or other knowledge
establish that every other table fits, the overflow gives a lower bound for
the remaining table. For a correlated table, the lower bound applies to its maximum
cardinality over the evaluated outer bindings. A policy refusal gives no row
count information because the holder makes that decision before evaluation.
The released answer omits intermediate cardinalities as separate fields.
Approved requests can still disclose these bounds.

### Closed graph fixtures

`credential_graphs` supplies a separate research fixture adapter.
`canonical_credentials` rejects duplicate issuer and content pairs before
sorting by signed message. The fixture uses strictly increasing message order
to assign graph positions. The authenticated method preserves holder order.
Reissuing the same canonical quads under the same issuer IRI creates no extra
credential graph in either method.

`credential_graphs::lower` and `bind_issuer_registry` produce issuer-registry
fixture profiles. Use `codegen::generate_operator_fixture` for supplied-cell
relations. Canonical `codegen::generate` refuses that fixture profile and derives
issuer authority through the envelope consumer. Suite fixture entry points are
explicitly named; canonical closed-witness augmentation remains an integration
item and does not establish target proof acceptance.

For per-table fixture limits, lower a skeleton at the outer-row bound and call
`plan_closed::with_row_bounds(plan, request_bounds, node_row_buckets)`. Supply a
supported bucket for every node within the public ceiling. The plan hash commits
each choice and the shared interpreter checks every table. Read
`nodes()[i].output.capacity` for intermediate tables; the refined
`capacity().rows_per_table` selects the public result ABI. EXISTS capture slots
must match the left table's bucket. To select limits for EXISTS and NOT EXISTS,
use `plan_closed::exists_row_bounds(&plan, outer, body)` and set the request
ceiling to `outer.max(body)`. Larger limits preserve the compiled buckets of
capture inputs, including those inside nested bodies. Passing an explicitly
mismatched input bucket to `with_row_bounds` returns a capacity error.
These choices come from the receiver's stored profile, independently of
private cardinalities.

The supplied-cell fixture for `Operator::Join`
uses `witness_closed::operator_prover_toml`, which includes private inverse maps
and makes no credential-authentication claim. `evaluate_cells_for_request` keeps
credential boundaries and request-scoped graph names; use the witness digest.
`evaluate_for_request` is the complete-credential fixture evaluator. Value-read
relations check every active candidate, including rejected NOT EXISTS rows and
non-minimum aggregate operands. Boolean BIND leaves errors unbound. Private SUM and AVG
use the [promoting accumulator](noir-expressions.md#aggregates), including
in keyed groups. An unbound operand, a failed expression,
a blank member or a nonnumeric literal makes the affected total unbound. AVG is
zero when no member has a value.
Other aggregates keep their own selections. MIN and MAX preserve the chosen
RDF term. COUNT and extrema skip failed expressions.

Arithmetic comparisons in FILTER and OPTIONAL accept exact integer and decimal
keys. The built-in XSD integer subtypes promote to integer, including in
`VALUES`. A decimal operand promotes the result to decimal. Private credential
reads require a supported datatype and lexical length. A complete cell
matching a verifier-encoded parameter needs no private opening. For example,
`"1"^^xsd:int` and `"01"^^xsd:int` have the same value but different cells.
The holder refuses an unsupported private datatype before proving with
`N0 credential value datatype`.

Unary signs apply only after lexical validation. An invalid numeric operand
raises a SPARQL expression error, which a surrounding AND or OR can mask.
Use constants or finite public `VALUES` inputs for floats, doubles and
predicates beyond the exact key range. Lowering binds each public outcome
in the scalar plan. The private exact arithmetic relation requires
representable integers or decimals.

A successful numeric result compares unequal to an IRI, blank node or language
string. Equality against a plain string, boolean or temporal literal raises an
expression error in either operand order. Ordering against these terms produces
a type error, as does using a resource inside arithmetic. Errors inside the
arithmetic still propagate.

The closed profile admits correlated EXISTS and NOT EXISTS in boolean FILTER,
BIND and OPTIONAL conditions, implicit-group MIN/COUNT expressions, exact
integer/decimal SUM subqueries and grouped HAVING. Inside OPTIONAL, combine
existence tests with `&&`, `||`, `!` or separate FILTER clauses. The condition
runs on each compatible merge. A false or erroneous condition rejects that
merge. Each left occurrence with no passing merge survives once, with any
right-only variables unbound. For a plain basic graph pattern in the default
graph, a semi-join can avoid building a capture for every pair of slots.
Unbound shared variables remain free to match. Scoped subqueries keep the
active graph for the condition and its EXISTS body. REDUCED and DISTINCT
both remove every duplicate before OFFSET, COUNT and release. The engine keeps
the duplicates of REDUCED. When the full expansion
would exceed the node budget, public VALUES counts can bound the number
of captures in GRAPH. Oversized plans refuse with `plan structure`.
An independent subquery applies ORDER BY before OFFSET and LIMIT. Its outer
consumer sees the selected multiset. A hidden key is opened privately against
the whole input. [Version 18](noir-expressions.md#plan-encoding)
binds expression capabilities, member tables, read dimensions and layout
features in one encoding. Check stored bytes with
`plan.recognizes_shape(mode, bytes)`.
The verifier derives the plan hash and key from the current plan.
The wide profile admits datatype IRIs of up to 256 bytes and language tags
of up to 128 bytes. The request and public constants determine these widths.
For ORDER BY, the verifier uses `sparq_core::temporal::ExactTemporal` for
disclosed keys. Private keys use the same calendar validation as suite
openings with a separate checked seconds calculation and complete fractional
digits. A missing timezone reads as UTC. Invalid values, dateTimeStamps and NaN
sort last with unknown datatypes, by canonical term order. A valid value whose
instant does not fit 64-bit seconds refuses. Float and double keys
are checked against the spelling with round-to-nearest, ties-to-even.
Decimal and integer comparisons retain
all digits, including when distinct values round to the same double.
A term that is no number has an unbound ABS key. A valid number outside the
[exact range](noir-expressions.md#differences-from-the-engine) refuses there.

Full key ties use the projected row, column by column in schema order, by canonical
term order. Rows that then differ only in blank nodes stay tied. For example,
`1`, `1.0` and `1E0` have equal numeric keys. The engine may visit a complete
tie in a different order, so a slice through it can select different rows.
Use another explicit ORDER BY key to resolve such ties across implementations.
MIN and MAX use the same total order. An unbound operand leaves MIN without a
value and MAX skips it. For complete ties,
MIN takes the first occurrence in canonical input order and MAX the last. A sorted
CONSTRUCT uses template variables in order of first appearance. SUM and AVG
add in canonical table order, which decides the result when a floating-point
sum rounds or an integer sum overflows on the way. GROUP_CONCAT
visits direct inline VALUES in source order. For other inputs it checks a
permutation sorted by the operand's UTF-8 bytes. Its DISTINCT test uses RDF
identity. SPARQL leaves member order unspecified, so scan order in another
evaluation can give a different concatenation. A member that is neither an
`xsd:string` nor a language-tagged literal, or is unbound, leaves that group's
concatenation unbound. The circuit uses an empty opening for a blank,
including a synthetic graph name. Blank nodes tie in ORDER BY, MIN and MAX.
The compiler follows ORDER BY and GROUP_CONCAT operands through aliases.
A request-scoped graph name uses a dedicated encoding, so ordering that
column fails during lowering. Unrelated public constants do not widen
private reads. Graph scans and scoped paths retain every match before a
slice, including matches in the issuer graph when the pattern admits it.

COUNT(DISTINCT *) ignores query blank labels when comparing solutions.
A variable absent from all solutions is an unbound group key or argument.
On nonempty input this key produces a single group. COUNT of an absent
variable is zero, SUM and GROUP_CONCAT are unbound and AVG is zero. A later sort or concatenation reads the full string. For a
group with at most N members, L bytes per member and S bytes per separator,
the output needs at most `N * L + (N - 1) * S` bytes. The compiler propagates
this bound through aliases and takes the larger width at a union. The request
must fit the circuit's 32-bit framed array lengths.

For a direct default-graph scan feeding a private sort, DISTINCT or an
aggregate, the planner reserves space for every possible member even
when the result table is smaller. The plan identifies these scans and checks
their lengths against the product of the two public credential bounds.
Before a private sort, filters, projections, aliases and groups keep this
capacity. This applies to every global aggregate and the groups consumed by HAVING.
An inner join before a private reduction reserves the product of the
operand bounds. When two direct scans have different fixed predicates,
each quad can match at most one scan. For a budget of `n` quads the
largest product is `floor(n/2) × ceil(n/2)`. The planner rounds up to
cover that product. A grouping key supplied entirely by one scan can
produce at most `n` groups, even when a join repeats the members.
A UNION reserves the sum of the operand bounds. Public VALUES contributes
its row count. An ordered subquery inside ASK keeps its private window
even when the outer statement has only one Boolean slot.
The compiler rejects bounds that overflow the row counter
or cannot be rounded to a table bucket. The product of the two input
capacities for an inner join can be at most 2²⁰. Its output must fit its
own row bucket.
When one side of an unconditional OPTIONAL is a scan whose entire key the
other side binds, the circuit counts all compatible pairs and unmatched
left occurrences independently of the output. Each output identifies its
source pair. The right table capacity denotes an unmatched left occurrence.
The circuit checks index bounds, the fallback condition, the resulting
row and strict pair order for equal rows. Other OPTIONAL shapes charge an
output pass per pair and per fallback candidate plus canonical sorting.
The compiler checks these public bounds before opening credentials.
Release checks numeric aggregate spellings against the result cell, including
SUM and AVG values absent from the original graph.
A fixed-start path can reach at most two endpoints per quad.
For unscoped fixed predicate chains with independent endpoints, the
compiler checks suffix existence backwards before joining three or more
steps. Each prefix can then extend to a complete route. The forward joins
preserve multiple routes to the same end. A bare ASK can check existence
alone. A repeated endpoint variable still requires the full correlation.
Even with explicit per-table buckets the planner reserves these private
domains before checking the capture layout. The plan hash binds the final
capacities. The result bucket still bounds a released slice.

A signed literal keeps its spelling in BIND. A separate unary plus preserves
the operand and a separate unary minus computes a numeric RDF term.
Expression errors leave the target unbound. A Boolean expression binds a
Boolean. Inside an EXISTS body or a GRAPH with a variable name, BIND stores the
value of its expression as a term. This covers constant expressions, `IF`,
`COALESCE` and comparisons. Arithmetic and functions that compute a term from a variable, such as
`BIND(?x + 1 AS ?n)` or `BIND(STR(?x) AS ?n)`, refuse there with
`Error::Unsupported`.

Each candidate table, body and combined output must fit. Keep the unrolled
left input's row bucket fixed when using
`with_row_bounds`. An EXISTS used as a value operand remains unsupported.

For EXISTS and NOT EXISTS, bound outer terms constrain subquery inputs even
when the SELECT omits their variables. OPTIONAL evaluates both operands with
the same capture and keeps an unmatched left row when the right has no
compatible solution satisfying its condition. Unbound outer cells leave their
variables free to match. Dependent nested tests inherit the captures on both
sides of MINUS, including terms first bound by a local match after an outer
`UNDEF` or unmatched OPTIONAL. Both operands share the outer solution, so a
compatible right row removes the left row even without a common local variable.
The engine keeps such a row. When the outer solution may bind no variable, planning
refuses `MINUS beside an outer solution that can be empty`.

The planner rejects `SAMPLE/MIN/MAX with observable bindings in EXISTS` when
these aggregates can supply a capture, including through aliases. SAMPLE can
select any member. MIN and MAX can tie on distinct RDF terms such as `1` and
`1.0`. The engine can keep the first term while the circuit uses canonical
term order. Admission checks the query structure without assuming that private
inputs have no ties. COUNT can still supply a capture. A join can use the
group key and return a separate MAX when only the key feeds EXISTS. Using
the aggregate as a shared join key, a filter input or a capture makes the
choice observable.

Unordered `LIMIT` and `OFFSET` inside EXISTS and NOT EXISTS are admitted when the
planner can establish that the consumer needs only emptiness or row count, such
as a slice directly under the boolean test. Admission refuses `LIMIT/OFFSET with
observable bindings in EXISTS` when a later operation can inspect which rows
survive. This includes a slice supplying captured bindings to a correlated
FILTER, BIND or OPTIONAL condition, even when the body hides those variables
with SELECT. An EXISTS condition in OPTIONAL can capture either input.
Its reads count alongside captures needed by later expressions.
On the input side, an OPTIONAL with a right subquery limited to one row
preserves each left row exactly once. The planner permits that slice when the
right side supplies none of the required bindings. For example, an issuer
from the left can feed EXISTS while the right supplies an unrelated label.
Capturing the label itself still triggers the refusal.

Inside a body, filters, inner joins and variable GRAPH selectors consume
bindings. When only emptiness matters, either OPTIONAL operand may be sliced
because every left row survives. A later filter, join or OFFSET can observe
the matches. DISTINCT also consumes bindings when its row count feeds OFFSET.
`LIMIT 0` always produces the empty table.

Lexical openings remain profile-bounded. These operator interfaces are research
grade and not externally audited; full target execution and proof evidence remain
required for a whole-method claim.

## ProveKit

Enable the default-off `provekit` feature of `sparq-zk-query` on native Rust.
Build `provekit-cli` in a clean, separate [pinned source tree](https://github.com/worldfnd/provekit/tree/5ecf4c7987b35b33e9abd0f807b8e31804bbbc8f).
For independent key generation, order the combined spread coefficients by
witness index. At this revision, iterating a hash map there gives different
R1CS encodings across preparations. Apply this one-line change to the
external compiler before building on Linux.

```sh
set -e
test "$(git rev-parse HEAD)" = 5ecf4c7987b35b33e9abd0f807b8e31804bbbc8f
file=provekit/r1cs-compiler/src/spread.rs
sed -i '/let mut combined: HashMap<usize, FieldElement>/s/HashMap/BTreeMap/g' "$file"
echo "d876db64f5b3df5132b2638ca30e1bfe405fd02bddf955a13d1acbfca3dad4e4  $file" | sha256sum -c -
cargo build --locked --release --bin provekit-cli
```

Give both parties a trusted, fixed path to that executable. Each calls
`Compiler::provekit(root, zk, cli)?` with its own private scratch directory
and the repository's trusted `zk` tree. Use the usual `prepare`, `prove` and
`verify` methods. `Compiler::new` still uses UltraHonk.

The CLI embeds Noir beta.26 and prepares the generated package with
`--hash sha256 --witness-mode zk`. It requires no CRS or recursive wrapper.
The adapter checks the compiled Noir version, public ABI and verifier file
header. The operator must establish the provenance of the binary.
The request key is the backend identifier followed by the SHA-256 digest
of the locally derived verifier file, which includes the R1CS. The verifier
checks the JSON proof's complete field vector against the reconstructed
statement and verifies the proof using its local file. Allow space for the
JSON proof in the presentation budget. Backend selection is local and
there is no fallback.

This research-grade, externally unaudited mode selects a hiding witness
commitment. It establishes neither full-proof zero knowledge nor post-quantum
credential authentication. The circuit retains its Poseidon2 hashes and
classical Baby Jubjub Schnorr verification.

Run `cargo test -p sparq-zk-query --features provekit --lib provekit` for host
checks. The live test uses the pinned Nargo and bb toolchain. It exercises UltraHonk by default and ProveKit when enabled.
Set `SPARQ_PROVEKIT_CLI` to the trusted executable path for that test only
(unset by default, required when explicitly running the test), then run
`cargo test -p sparq-zk-query --features provekit --test proofs -- independent_ask_proofs_and_witness_controls --ignored --exact`.

## Direct ACIR

This backend serves benchmarks and cross-checks. It is not a configuration of the
published circuit method, because it refuses some inputs that the method proves.

The opt-in, unpublished `sparq-zk-acir` crate is research grade and externally unaudited.
Construct `let compiler = sparq_zk_acir::compiler(work_dir, crs_dir)?;` with a private
local directory and the pinned bb CRS cache. Use the same query preparation,
holder bucket policy, authenticated request and verification steps described above.
Generate the verification key with this compiler and bind it to the request.
A Noir key and a direct key for the same plan are different. Backend selection
is a local decision made before accepting a presentation.

Both compilers also offer a Poseidon2 dataset commitment, which costs a circuit far less
than SHA-256. The verifier prepares with `compiler.with_commitment_hash(plan::CommitmentHash::Poseidon2)`, which changes the
plan hash and key. `Request` then finds the configuration from the stored descriptor
(SHA-256 first), records `commitmentHash` in the request parameters and reports it with
`Request::commitment_hash`. Holders approve the new plan hash in their bucket policy. The
commitment is `P(POSEIDON2_DATASET_DOMAIN, salt, m_0, ..., m_(n-1))`: the suite's Poseidon2
hash, the salt read big-endian and reduced into the field, and the canonical message words,
written as 32 big-endian bytes. Compute it with
`credential::dataset_commitment_with(&credentials, salt, hash)`. Issuer signatures and
the cells are unchanged. `ecdsa-rdfc-2019` and the post-quantum suites refuse this choice
with `Unsupported`. SHA-256 stays the default, with unchanged plan hashes, keys and statements.

`sparq_zk_query::driver::Compiler::native` accepts a trusted `NativeBackend`.
Its compile step receives only the plan. Its prover receives `BackendWitness`
with authorized credentials, trace, presentation salt, envelope evidence and
reconstructed public bytes. Its verifier receives the local key and the verifier's
reconstruction. Each implementation configures its own CRS. The Noir constructor
continues to use `with_crs_path`. The standalone `emit` function produces low-level
artifacts for experiments and does no request or challenge handling.
Standalone emission applies the same `EnvelopeWitness::check_slots` limits as the driver.
It checks subject and predicate IRI lengths in UTF-8 bytes before hashing them.
Exceeding the plan's resource limit returns `Capacity("opening profile lexical bytes")`.
Present no holder evidence when there are no credentials.
Leave each credential's status list empty when the plan has no status consumer.
For split SELECT plans use `Trace::witness_result` for the proved columns.
Both `Compiler::verify` and `Compiler::verify_with_issuer_decision` replay the released
checks on the full answer. [Open issuers](#issuer-policy) require the latter.
Direct holder binding requires one common key across all issuers. For optional
`dcterms:created`, use whole-second UTC `xsd:dateTime` with a final `Z`. Opening a
Merkle credential refuses other creation datatypes, a missing time zone and any other
departure from its [proof configuration](../../merkle-credentials/SKILL.md). Freshness needs a known instant.
Status requires a signed revocation entry, the exact string index `"0"` and
canonical field words for the root and both paths. A padded zero such as `"00"`
with matching revocation evidence returns `Unsupported("ACIR padded status index")`.
An all-zero index longer than the Noir witness limit of 20 bytes returns `Capacity`.
An entry with purpose `"suspension"` and matching evidence returns
`Unsupported("ACIR suspension status purpose")`.
Malformed or nonzero signed indices return `Invalid("ACIR status index")`.
Omit `statusSize` on the selected entry. An explicit integer one returns
`Unsupported("ACIR explicit statusSize")`. Other sizes fail validation.
The direct prover rejects `allowMissing: true` and an explicit holder issuer list
even when every credential has matching evidence. The respective `Unsupported`
reasons are `ACIR status allowMissing` and `ACIR issuer-scoped holder binding`.
For validity, supply signed `validFrom` and `validUntil` on each active credential.
An otherwise valid open interval returns `Unsupported` with `ACIR validity requires validFrom`
or `ACIR validity requires validUntil`. If both are absent and the creation time
would satisfy the policy, the refusal names `validFrom` first.
ASK and SELECT can match a credential graph. Returning its label in a SELECT
cell gives `Unsupported("ACIR credential graph label release")`.

Check the [direct profile](../../../research/zk-direct-acir.md#limits-and-evidence)
for both signed objects and value reads. Even an unread ill-typed literal can
prevent opening the credential. Decimal reads count trailing fractional zeros.
Use boolean terms for effective boolean value, complete string keys for ordering
and numeric operands for SUM, AVG, MIN and MAX. AVG requires an exact scaled
quotient. Include newly computed SUM or AVG literals in the
[result vocabulary](#result-vocabulary) with the exact datatype and canonical spelling.
For example, the average of integers `1` and `4` uses the following decimal.

```rust
let average = oxrdf::Literal::new_typed_literal("2.5", oxrdf::vocab::xsd::DECIMAL);
let vocabulary = [oxrdf::Term::Literal(average)];
let presentation = compiler.prove(
    &request, &credentials, &vocabulary, &sparq_zk_query::credential::SuiteEncoder,
    salt, || now,
)?;
```

SAMPLE selects the least bound term in canonical identity order.
Negated property sets on the default graph deduplicate endpoint pairs per
direction. Propagate `Unsupported` and `Capacity`
without changing the requested bounds or policy.
