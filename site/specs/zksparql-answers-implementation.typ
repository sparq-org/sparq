// Informative companion to zksparql-answers.typ: how the code compares with the data model.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite

#set document(title: "Zero-Knowledge SPARQL Answers: Implementation Status")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")

#spec-head()

#intro-section("abstract", "Abstract")[
  How the code in the sparq repository compares with #emph[Zero-Knowledge SPARQL Answers: Request and Presentation Data Model] (https://sparq.jeswr.org/specs/zksparql-answers): what matches, and what is different or not built yet. This document is informative; the data model is the normative text.
]

#sotd()

This document is informative.

= Proof methods <sec-impl-methods>

The proof methods currently in the sparq repository, named as §9 of the data model defines,
are below. The table records what the code does, not what is assured: none of them has had
an external cryptographic audit.

#table(
  columns: (1.5fr, 1.3fr, 1.2fr),
  align: (left, left, left),
  table.header[IRI][Results][Issuer checking],
  [`urn:sparq:vcq:method:` \ `risc0-exact:v3` (RISC Zero program)], [The full result of
    SELECT, ASK and CONSTRUCT queries in its fragment], [none: usable only with a request that
    has no `trustedIssuers`],
  [`urn:sparq:vcq:method:` \ `risc0-authenticated-rdf:v5` (RISC Zero program)], [The full
    result of SELECT, ASK and CONSTRUCT queries in its fragment], [`eddsa-rdfc-2022` against
    listed keys, or open issuers in revealed mode through the low-level host.
    The hidden answer profile also supports P-256 `ecdsa-rdfc-2019` and
    `eddsa-sha256-merkle-2026`],
  [`urn:sparq:vcq:method:` \ `noir-query:v1` (Noir)], [Bounded exact ASK, SELECT and CONSTRUCT (native Noir)],
    [Listed, trust-list reference and open in Rust],
  [`urn:sparq:vcq:method:` \ `noir-selected-support-unsigned:v2` (Noir circuits)], [Only that
    returned solutions are solutions: ASK when `true`, and SELECT over basic graph patterns
    with integer FILTERs; not usable with the data model yet (@sec-impl)], [Schnorr
    signatures over the sparq commitment format, inside the proof],
  [`urn:sparq:vcq:method:` \ `disclosed-reevaluation:v1` (`proof-methods/disclosed`)],
    [The full result; the holder sends the signed credentials and the salt, and the verifier
    checks the signatures and evaluates the query itself. Its dataset commitment is the one
    `risc0-authenticated-rdf:v5` computes, so one agreed commitment serves both. A baseline
    that hides nothing.], [`eddsa-rdfc-2022` against `IssuerKeys`, by the verifier],
  [`full-disclosure:v1` (answer comparison)], [Reevaluation of the full credentials],
    [`eddsa-rdfc-2022` or P-256 `ecdsa-rdfc-2019`],
  [`selective-disclosure:v1` (answer comparison)], [Reevaluation of the disclosed claims],
    [P-256 `ecdsa-sd-2023` or baseline `bbs-2023`],
  [`zkrdf:v1` (answer comparison)], [Positive answers from a disclosed view],
    [BBS-based by construction, using `zkrdf-bbs-sha256-v1`],
  [`urn:sparq:vcq:method:` \ `tee-attestation:v1` (`proof-methods/tee`)], [The full result,
    attested by a program in an AWS Nitro Enclave whose attestation document carries the
    statement digest. Only the `aws-nitro` platform is built.], [`eddsa-rdfc-2022`, inside the
    enclave; hidden mode only],
)

A prototype of `vole-designated-verifier:v1`, an interactive proof based on vector oblivious
linear evaluation (VOLE) as in QuickSilver, proves the ACIR of the Noir circuits
(`proof-methods/vole`); it is not yet a proof method in the sense of the data model. The
following methods are proposed and not built. Their IRIs use the same prefix and end in
`:v1`.

#table(
  columns: (1.5fr, 1fr, 2fr),
  align: (left, left, left),
  table.header[Name][Evidence kind][What it is],
  [`vole-designated-verifier`], [zero-knowledge proof, interactive, designated-verifier],
  [An interactive proof based on VOLE. It convinces only the verifier that took part.],
  [`tee-attestation` on other platforms], [attestation], [The `parameters` name the platform:
    `intel-tdx`, `amd-sev-snp` or `nvidia-cc`.],
)

= Implementation status <sec-impl>

This section compares the data model with the code in the sparq repository on 2026-10-10.

What matches: the two RISC Zero proof methods (`zk/sparql-evaluator`) prove the full result
of a query over an input dataset and bind a request digest, the dataset commitment, whether
the commitment was agreed, and the canonical result in their public output (the
#emph[journal]). The `sparq-query-protocol` crate holds the verifier-side request, the
admission check against declared proof-method capabilities and the one-time challenge store.
Through the adapters in `zk/sparql-evaluator/host` (features `vcq` and `vcq-authenticated`),
the challenge, domain and validity period reach the proof through a nonce derived from the
request.

What differs or is missing:

+ No code produces or parses the JSON-LD documents of the data model (its §4 and §5), and its
  context and vocabulary are not yet published at their `w3id.org` IRIs. The
  adapters pass Rust values, and the presentation is a descriptor digest plus the serialized
  receipt.
+ The request digest is computed over a project-specific binary encoding of the Rust values,
  not over RDFC-1.0. Two implementations could not yet agree on a digest.
+ The code still carries an answer kind (Supported or Exact), which the data model no longer
  has. The RISC Zero methods implement what is here the only kind; the Noir method implements
  only the "returned solutions are solutions" results of §9 of the data model.
+ Results are in the proof's own canonical form (N-Triples term strings), not SPARQL Query
  Results JSON or a JSON-LD graph; the conversion of §5.1 of the data model is not written.
+ The evaluator implements SPARQL 1.1 and has no triple terms. The adapters also reject
  SELECT queries with ORDER BY, and the evaluator does not support SERVICE, DESCRIBE, FROM or
  nested EXISTS. Each method's published list of excluded features has still to be written.
+ The version 5 RISC Zero method implements the hidden and revealed signature modes for
  `eddsa-rdfc-2022`, and the zkVM relation implements `eddsa-sha256-merkle-2026`; the other
  Merkle-root cryptosuites are specified only. The Noir circuits support both modes, but the
  Noir method (`noir-selected-support-unsigned:v2`) cannot yet produce a presentation for the
  data model:
  it keeps graph roots and salts private, so it has no dataset commitment to publish, and it
  requires a credential-status root that the data model has no property for.
+ The version 5 policy (issuer keys and capacity bounds) has no RDF encoding yet, so the
  mapping from `trustedIssuers` and `parameters` to the adapter's parameter digest is not
  defined.
+ The code names methods by an identifier without the `:vN` suffix plus a separate version
  number; the data model folds the version into the IRI.
+ The methods in `proof-methods/` work on the internal version 5 request and statement, which
  do not bind the domain, the validity period, the accepted methods or the signature mode,
  and they define no canonical statement or proof encoding yet.
+ The RISC Zero methods' image ID is eight 32-bit words; the code encodes it as the words in
  order, each little-endian.
+ Only one end-to-end proof of the version 5 adapter has been made and independently checked
  (a SELECT over an agreed input); its other combinations have run only in tests without
  proving.

The older zkSPARQL proposal on this site describes the Noir proof manifest in detail. The data
model replaces neither it nor the code; it fixes the data model that both sides should
converge on.

= Defining the reserved trust requirements <sec-impl-trust>

The data model reserves these trust requirement types (its §6.3):

#table(
  columns: (1.2fr, 3fr),
  align: (left, left),
  table.header[Type][Trust source],
  [`TrustedList`], [Issuers listed for a service type in an ETSI trusted list
    (TS 119 612, as the eIDAS national lists are #cite("ETSI-TS-119-612")) or list of trusted
    entities (TS 119 602, as for EU PID providers #cite("ETSI-TS-119-602")), given by the list's
    IRI and the service type IRI. Corresponds to the OpenID4VP `trusted_authorities` type
    `etsi_tl` #cite("OID4VP").],
  [`FederationTrustAnchor`], [Issuers with a trust chain to an OpenID Federation trust anchor,
    optionally holding a trust mark of a given type #cite("OPENID-FEDERATION"). Corresponds to
    `openid_federation`, which has no trust mark condition.],
  [`RecognitionCredential`], [Issuers that a recognition credential, signed by an authority
    the verifier trusts, recognizes for a purpose #cite("VC-RECOGNITION"). This is the one
    source here that is already RDF.],
  [`TrustFramework`], [Issuers certified under a governance framework, such as the UK digital
    identity and attributes trust framework, with the scope of the certification checked as
    the sparq trust-expression proposal describes #cite("SPARQ-TRUST-EXPRESSION"). The UK
    register names certified organisations and services but publishes no keys, so it cannot
    yet be resolved to a key set.],
)

The types the data model reserves (its §6.3) follow the trust sources verifiers already use. Defining one needs three
things the data model does not yet fix: which entries of the list count as issuers of
credentials; how holder and verifier agree on the same version of the list, for example by
the verifier resolving it at a stated time and putting a digest of the sorted key set in the
request; and how a proof shows that each credential's key is in that set, for example by a
Merkle membership proof against that digest, which also keeps hidden which listed issuer
signed. A verifier can already resolve these sources into `IssuerKeys` or pin a snapshot
in a supported proof method's list format using `TrustListReference`. The latter does
not define how to interpret a particular framework's entries. A vocabulary for verifier trust policies is
also planned by the W3C Verifiable Credentials Working Group ("Verifiable Issuers and
Verifiers"); a later version of the data model should reuse it.

= Draft: Noir query credential statement method <sec-impl-noir-draft>

#strong[Draft answers-data-model integration.]
The proposed identifier is `urn:sparq:vcq:method:noir-query:v1`. The statement amendment is
@sec-impl-envelope-draft. The envelope is registered in the real core package alongside the suite and compiler
operators. The local Rust and Node APIs use generated circuits with envelope policy checks.
The answers-data-model presentation format and method admission remain draft work. This method
is research grade and externally unaudited.

== Evidence, query scope and trust

The proposed evidence is a publicly verifiable UltraHonk zero-knowledge proof over one Noir
program generated from the verifier's query and compiled capacities. The method targets complete
bounded SELECT, ASK (including false) and CONSTRUCT answers over the credential named graphs and
their default merge, under simple entailment. Absence is relative to the selected input dataset;
the data model's closed-world qualifications apply even for an agreed commitment. Agreement
authenticates which dataset was selected, not world completeness.

The local Rust Noir compiler supports CONSTRUCT over its bounded WHERE fragment.
The plan records the template slots and projects the complete solution bag onto the
template variables. Each template blank is identified by its first occurrence in the
template and the row index in canonical solution order, separate from source blanks.
Unbound terms, literal subjects and non-IRI predicates suppress that triple. The circuit
checks both directions of set equality with a strictly ordered triple table and a
bijection on blank identities. The final projection bucket times the template length must fit
64 candidates. Excess capacity refuses the request.

As in the zkVM method, the released `resultGraph` is RDFC-1.0 canonical N-Triples
of the default graph using SHA-256 and Appendix A literal escapes for both
blank-node hashing and output. The verifier checks this spelling, encodes each
`_:c14nN` as the positive label `N + 1` and reconstructs the table in term-encoding
order. The Node catalogue remains limited to its published query shapes.

The target excludes SERVICE, FROM, FROM NAMED, DESCRIBE, evaluation-time and environment
functions (NOW, RAND, UUID, STRUUID and argument-free BNODE), RDF triple terms, and REGEX or
REPLACE forms outside the admitted bounded expression profile. Property-path closure must fit
its compiled depth. Numeric and lexical operations must fit the exact admitted value and byte
capacities. An overflow, unsupported datatype, expression, cardinality or time precision is a
refusal, never rounding, truncation or substitution. The coverage manifest records which
parts of this target fragment the local implementation has exercised.

The verifier must trust its issuer-to-key authorization data, authenticated and
freshness-curated status snapshots, clock and durable one-time challenge store; the suite's term
and signature encodings; the correctness of lowering, operator gadgets and generated program;
the pinned compiler and backend; and the proof system's assumptions and reference string
provenance. Both parties derive the plan and verification key from the request. The holder
refuses an entry whose key differs from its independently derived key. The verifier uses its
stored query and domain, never a query or key chosen by the presentation. Trust in these
components is required in addition to any issuer claims about the world.

== Statement, layout and disclosures

The target public statement binds the complete request digest, dataset commitment, chosen
signature mode and canonical released result. The authenticated layout binds
request digest bytes, input commitment bytes, signature-mode byte, credential/quad/row bounds,
term parameters, index parameters, released result, the envelope policy group below, ordered
credential quad bounds, revealed credential count, signed-message words, signer key encodings
and statement binding, as defined in `statement::Layout` and `ops_core_statement`.

In the local implementation, the verifier stores the signature mode in the request. Revealed
mode discloses the signature, signed message and signer public key for each credential in slot
order. The verifier checks each disclosed signature before verifying the proof. The generated
program binds the messages and keys to the same openings and trust set that supply the reserved
issuer graph. Hidden mode checks signatures inside the circuit. The modes share the compiled
program and verification key, and the request digest binds the selected mode.

The research-grade, externally unaudited Rust query method keeps the original parameters
for listed issuers. For a reference its canonical parameters add `issuerPolicy` set to
`trustList`, `trustListUrl` and `trustListDigest` (unpadded base64url). For open issuers
they add `issuerPolicy` set to `open` and select revealed mode. Both forms reserve zero
issuer root and depth in the request. The verifier derives the actual public words from
detached evidence as specified in the credential statement profile. This leaves the
plan and verification key unchanged. The Node package uses listed issuers.

The V5 zkVM host supports only listed and open issuers. `OpenIssuerRequest` derives a
separate guest nonce for open mode and uses the unchanged revealed guest. Its request
digest binds the disclosed table. Any verifier-agreed dataset commitment must cover
that table and revealed mode. The verifier checks each signature against the method
named by the receipt, rejects unused table entries and applies its decision in journal
order. The low-level host consumes the original nonce on acceptance. The separate
`vcq-authenticated` adapter remains listed only.

The envelope uses the following public group,
after the result and before `credential_quad_bounds`, with exactly this declaration order:

```noir
issuer_root: Field
issuer_depth: u32
holder_required: bool
holder_issuers_present: bool
holder_issuer_count: u32
holder_issuers: [Field; 4]
status_required: bool
allow_missing_status: bool
snapshot_root: Field
snapshot_depth: u32
validity_required: bool
now: u64
freshness_required: bool
earliest_created: u64
```

The holder issuer list holds unique suite IRI encodings in unsigned big-endian field order, with
zero padding. Its capacity is four entries; a request above that capacity is refused before
deduplication. The group flattens to seventeen canonical big-endian field words. Rust's
`envelope_policy` module derives these words and both minimal set depths from typed
stored-policy input. Disabled flags have zero subordinate words, which the circuit asserts. An
absent holder list has zero count and issuer words and selects all trusted issuers when holder
binding is enabled. A present list MUST be non-empty; an empty list is refused on the host and
in the circuit. To require no holder keys, omit `holderBinding`. Roots are computed by the
verifier, never by a generated circuit. Compilation may provide larger path capacity, but the
circuit hashes only levels below the public depth, bounds that depth, and checks unused siblings and index bits are
zero.

There is no request or policy derivation inside the circuit. The existing Rust request module
computes the RDFC stored-request digest; it enters as thirty-two public bytes. The holder
message hashes its two exact unsigned big-endian halves under the holder domain. The verifier
reconstructs every policy word independently from that same stored request and verifies against
that entire public sequence, rather than accepting policy words from a presentation. A proof
with evidence for policy B cannot verify under public policy A. Query constants, capacities and
the result remain bound by the shared statement. A plan hash identifies the generated structure
and encoding version.

The local compiler binds the envelope policy in the generated declarations, public-input
reconstruction and statement. The method registry remains pending answers-data-model admission.

Hidden mode keeps credential messages, issuer selections, holder keys and signatures, status
indices and paths, selected snapshots, individual bound-presence flags and all intermediate
tables private. Each selected issuer must still satisfy the authorization-set relation. The
query can disclose an issuer or a credential field, and a singleton trust set can identify an
issuer without projecting it. Revealed mode in the local Rust and Node APIs also discloses
issuer keys, signatures, signed message words and the number of credentials. Step two maps
those disclosures into the draft answers-data-model wire format.

The verification key and plan identify the compiled credential, quad, intermediate-row,
lexical-byte, numeric and path-depth buckets. These are public upper bounds, chosen from request
bounds, not assertions of actual private cardinalities. The released result exposes its size and
duplicates, and any query-selected identifiers. A public key-set or snapshot-set digest can
distinguish verifier policies. Graph names are derived from the public request digest and credential index. Different
requests change them; reuse of a request repeats them. Stable selected values can also link
answers. Canonical term order fixes choices
left open by SPARQL, including unordered slices, SAMPLE and GROUP_CONCAT ordering in admitted
profiles.

The holder service needs a consent and query-history decision before repeated or related
requests, across domains when practical. Comparing results can reveal facts neither answer alone
states. This step does not implement that service decision. Agreed commitments and reused
presentation salts are linkable; revealed signatures remain stable. Hidden mode and fresh salts
do not eliminate linkage through the result, policy, bucket or query choices.

== Draft encodings and present boundary

The proposed `verificationKey` is the exact backend verification-key byte file, carried as the
data model's multibase base64url byte string without padding. It is opaque bytes, not a sequence
of host-endian words, and its byte identity is checked against independent plan compilation
under the pinned toolchain. An encoding change gets a new method identifier.

`parameters` is JCS JSON with required `planHash`, `encodingProfile`, `capacities` and
`toolchain` members. `planHash` is a multibase SHA-256 digest of the canonical plan bytes;
`encodingProfile` names the final suite/term, statement and snapshot profiles. `capacities`
names all the public buckets above. `toolchain` pins the compiler and backend versions. There
are no implicit capacity or profile defaults. The accepted request carries the trust and
snapshot digests and requirement values as defined in the amendment. The draft context defines
the new request terms and the amendment fixes policy-root ordering, padding and minimal depth.
Admission still requires integrating the draft wire format with the local plan and digest
encodings and defining an admitted method descriptor.

The draft `proofValue` encoding is a length-prefixed evidence frame: an unsigned big-endian
length followed by the backend proof bytes, then an unsigned big-endian length followed by the
backend public-input bytes. Both lengths are four-byte unsigned integers, with the public-input
payload consisting of canonical big-endian field elements. Declared lengths must equal the
remaining framed payloads and fit the request bound. The verifier requires exact consumption
with no trailing bytes, enforces the presentation bound before decoding, and compares the entire
public-input sequence against its reconstruction. No key, source program or private diagnostic
is carried in that frame. The frame and statement byte vectors must be checked against the
generated ABI in step two; there is no interoperable proof encoding in this step.

Step two covers mapping the local dataset commitment and revealed signatures into this wire
format. Equality with the zkVM commitment requires identical signed-message
bytes, ordering, presentation salt and commitment algorithm on both methods; the revised suite
and final adapter determine whether those premises hold. A verifier must not reuse an agreed
commitment across methods before that comparison is fixed and tested. The shared `QueryMethod`
admission and stored-request/challenge-store adapter are also step two work under the programme
issues. This draft adds no alternate nonce store.

The method registry's `entry_status` enumeration has no draft value. This step therefore does
not register an executable or proposed adapter in `research/vc-query-methods.json`.

= Draft amendment: implementation boundary <sec-impl-envelope-draft>

The answers-data-model amendment proposes credential named graphs, a method-asserted
`vcq:verifiedIssuer` triple in `vcq:verifiedIssuers`, `holderBinding` with an optional `issuer` collection,
`earliestCreated`, `statusPolicy` with accepted snapshot digests and an explicit missing-status
option, and `validityTime`. Existing methods retain their declared semantics until they opt into
this profile. The proposal vocabulary and context include the draft `verifiedIssuer`, `verifiedIssuers`,
`holderBinding` and `earliestCreated` terms. The transport adapter is unchanged.

`zk/noir-query/core/src/envelope.nr` uses complete credential quad arrays with the design's term
cells and padding. Property reads count every matching quad; a presence flag is computed, not
supplied. All credential-root status entries must be covered. Unsupported shapes and multiple
values where the profile requires a singleton are refused. The graph builder emits the complete
credential named graph and default copies, and places each verified-issuer assertion in the
reserved graph. The envelope set-merge helper collapses duplicate default triples while
preserving all named graphs.
Graph construction uses the operator table order, a sorting network and direct indexed output
writes. Its sorting depth is fixed by the compiled quad bucket and adds no public input.
The local query compiler uses the shared envelope checks described above.

The envelope consumes lane A's `OpenedCredential` directly. Its hidden suite opener verifies
all signed quads, salted root, message and proof metadata; no separate credential metadata
transport remains. Complete singleton reads use `credential_subject()`, `property()`,
`valid_from()` and `valid_until()`. The issuer property is an exact IRI from that table.
The verification-method IRI and verification-key Multikey come from the opened proof metadata.
The trust leaf hashes the trust domain, issuer encoding, verification-method encoding,
`Poseidon2(suite ID, key x, key y)` and the exact `assertionMethod` IRI encoding, in that order.
The key coordinates must open the authenticated Multikey before membership is checked.

Holder keys open the credential subject's confidence-method Multikey against the suite's
canonical checked constructor, including its keyed encoding; one signature covers the public
request digest per distinct required key.
Status purposes and decimal-string indices open the actual entry cells with
`open_status_purpose` and `open_status_index`. Snapshot digests and tagged leaves retain the
encodings above: snapshot domain, list, purpose, bit length, status-bit tree depth and root;
status-leaf domain, bit and a zero field. The bit-tree depth is separate from public
snapshot-set membership depth. Every status entry must have evidence, even in quads unused
by the query. Default native component cases use the same four signed credentials in the full Solid quad
bucket. They cover shared and distinct holder keys, issuer scope, both status purposes, validity,
freshness, complete credential graph views and merge behavior on their signed shared fact.
The named combined case retains every condition and the whole-dataset merge together; running
it requires a larger machine and explicit opt-in. Separate controls change each condition.

All public request instants are exact nonnegative Unix epoch milliseconds within the signed
sixty-four-bit range. `Timestamp.known()` and `Timestamp.millis()` supply the authenticated
creation instant; `open_time` checks lexical openings of signed validity cells without rounding.
Signed pre-epoch bounds retain their ordering. Endpoints are inclusive. An absent individual
bound adds no comparison; with both absent, authenticated creation is the inclusive start and
there is no end. Unknown creation refuses that fallback and required freshness. An absent
freshness property adds no freshness condition. Fractional milliseconds that cannot be represented
exactly are refused. The host policy helper emits these millisecond values unchanged.

Graph names use `term::credential_graph` with the public request digest's exact unsigned
big-endian halves and the credential index. No private graph scope is accepted by the envelope
entry. The same request and index repeat the graph name; changing either changes it. Generated
wiring MUST pass the same credential-index binding to the bounded opener and
`from_authenticated_bounded`, which also takes the public request digest.
`credential_dataset(credential, issuer, view)` consumes that direct converted view and the
verified issuer result; it accepts no second index or private graph scope. The converted view
MUST NOT be supplied as independent witness data. Value and metadata reads keep their own
checked constructors. Request and policy derivation stay on the host.

The accepted-snapshot and trust roots follow the amendment exactly: sort unique canonical
unsigned field values as thirty-two big-endian bytes, refuse zero members and empty enabled
sets, pad with zero leaves to the least power of two and reduce adjacent pairs with the
two-input Poseidon2 hash. A singleton has depth zero. The Rust helper returns roots, minimal
depths and sorted unique members; a separate Noir native test helper supplies fixed
cross-language vectors. The native helper lives only in the test package, so envelope entry
points cannot call it. Capacity does not extend the tree. Each `verifiedIssuer` assertion in
`vcq:verifiedIssuers` names the same presentation-local graph blank node used by `GRAPH`. Its issuer object
is an IRI with exact trust-member and credential spelling. No IRI normalization is performed,
and credentials containing the reserved predicate are refused.

Vocabulary was checked against the VC Data Model, Bitstring Status List and VC Confidence Method
editor sources on 2026-11-13, using the exact source URLs recorded in the amendment.
`confidenceMethod` on a credential subject and the cryptographic-key profile provide the holder
relation; its Schnorr encoding is specific to this draft. The current VC Data Model editor
source identifies a later draft than the cited v2.0 Recommendation. The draft retains v2.0
validity semantics, including the indefinite-period note, and adopts no new requirements from
the later version without saying so.

The exact editor documents used, retrieved 2026-11-13, are
#link("https://raw.githubusercontent.com/w3c/vc-data-model/main/index.html")[VC Data Model],
#link("https://raw.githubusercontent.com/w3c/vc-bitstring-status-list/main/index.html")[Bitstring Status List], and
#link("https://raw.githubusercontent.com/w3c/vc-confidence-method/main/index.html")[VC Confidence Method].

= References <sec-refs>

#references((
  ("ETSI-TS-119-612", [ETSI. #emph[Electronic Signatures and Trust Infrastructures (ESI);
    Trusted Lists]. ETSI TS 119 612.]),
  ("ETSI-TS-119-602", [ETSI. #emph[Electronic Signatures and Trust Infrastructures (ESI);
    Lists of Trusted Entities; Data model]. ETSI TS 119 602 V1.1.1, November 2025.]),
  ("OID4VP", [Terbu, O.; Lodderstedt, T.; Yasuda, K.; Fett, D.; Heenan, J. #emph[OpenID for
    Verifiable Presentations 1.0]. OpenID Foundation, Final Specification, 9 July 2025.
    https://openid.net/specs/openid-4-verifiable-presentations-1_0.html.]),
  ("OPENID-FEDERATION", [Hedberg, R.; Jones, M. B.; Solberg, A. Å.; Bradley, J.; De Marco, G.;
    Dzhuvinov, V. #emph[OpenID Federation 1.0]. OpenID Foundation, Final Specification, February
    2026.]),
  ("VC-RECOGNITION", [W3C Credentials Community Group. #emph[Verifiable Recognition Credentials
    v0.9]. Final Community Group Report, 20 March 2026.]),
  ("SPARQ-TRUST-EXPRESSION", [The sparq project. #emph[Trust Expression: A Verifier-Holder
    Contract for Framework-Anchored Attestation Queries]. Unofficial Proposal Draft, 2026.
    Published on this site as `trust-expression`.]),
))
