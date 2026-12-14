// Zero-knowledge SPARQL answers: the query request a verifier service sends and the answer
// presentation a holder service returns, as RDF with a JSON-LD serialization. This is the data
// model only; transport is left to the carrying protocol. Two informative companions sit
// beside it: zksparql-answers-oid4vp.typ (carrying it over OpenID for Verifiable
// Presentations) and zksparql-answers-implementation.typ (how the code compares).

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite

#set document(title: "Zero-Knowledge SPARQL Answers: Request and Presentation Data Model")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")

#spec-head()

#intro-section("abstract", "Abstract")[
  A verifier asks a SPARQL query. A holder evaluates it over their own verifiable credentials
  and returns the answer with a proof that it is correct, without handing over the
  credentials. This document defines the two resources that pass between a verifier service
  and a holder service, the #dfn[query request] and the #dfn[answer presentation], as RDF with
  a JSON-LD serialization and a companion vocabulary and context. The answer presentation is a
  verifiable presentation in the sense of the VC Data Model. The request says how the verifier
  evaluates issuer trust, which cryptosuites and proof methods it accepts, whether the issuers'
  signatures stay hidden inside the proof or are revealed, and, optionally, which input dataset
  the answer must be about. Proof methods, which need not be zero-knowledge, plug in by IRI, as
  cryptosuites do for VC Data Integrity. The proof methods in the sparq repository are research
  prototypes and have not been externally audited.
]

#sotd()

Two informative companion documents accompany this one: #emph[Zero-Knowledge SPARQL Answers
over OpenID for Verifiable Presentations] (https://sparq.jeswr.org/specs/zksparql-answers-oid4vp)
shows how OpenID4VP can carry the request and the presentation, and #emph[Zero-Knowledge SPARQL
Answers: Implementation Status] (https://sparq.jeswr.org/specs/zksparql-answers-implementation)
records earlier implementation stages. The current authenticated query profile is described
in @sec-envelope-draft.

= Introduction <sec-intro>

This section is informative.

In the usual verifiable-credential exchange #cite("VC-DATA-MODEL-2.0"), a holder shows a
verifier the credentials, or selected claims from them. Many questions need less than that. A
lender may only need to know whether any payment in a bank statement was returned. The answer
is one boolean, but showing the statement would reveal every payment.

This document lets the verifier send the question as a SPARQL query #cite("SPARQL12-QUERY")
and lets the holder send back only the answer, with a proof that the answer is correct. The
three roles are those of the VC Data Model:

- an #dfn[issuer] signs credentials about a subject;
- a #dfn[holder] keeps credentials and answers queries over them;
- a #dfn[verifier] asks a query and checks the answer.

The exchange has three steps:

+ The verifier service sends a query request (@sec-request).
+ The holder service builds an RDF dataset from some of its credentials, evaluates the query
  over it, proves the result with a proof method the request accepts, and sends an answer
  presentation (@sec-presentation).
+ The verifier service checks the presentation against the request it sent (@sec-verify).

Any SPARQL query form this document allows can be asked, including queries whose answer
depends on what is absent, such as `NOT EXISTS`, `MINUS`, `OPTIONAL` and aggregates. Such an
answer is about the input dataset the proof covers. Whether that dataset holds everything the
verifier cares about is a separate question, which @sec-input and @sec-cwa address.

== Example <sec-example-intro>

The lender asks whether any payment was returned:

```sparql
PREFIX ex: <https://bank.example/terms#>
ASK { ?payment a ex:Payment ; ex:status ex:Returned . }
```

An answer of `true` shows that a returned payment exists in the credentials the proof covers.
An answer of `false` shows that none of those credentials records a returned payment; it is
only as useful as the lender's confidence that the holder included every relevant statement.
The lender can get that confidence by agreeing the input dataset in advance (@sec-input).
@sec-example shows the full request and presentation.

= Conformance and terminology <sec-conformance>

The key words #strong[MUST], #strong[MUST NOT], #strong[REQUIRED], #strong[SHOULD],
#strong[SHOULD NOT], #strong[RECOMMENDED], #strong[MAY] and #strong[OPTIONAL] are to be
interpreted as described in #cite("RFC2119") and #cite("RFC8174") when, and only when, they
appear in all capitals. Sections marked informative, notes and examples are not normative.

There are three conformance classes: a #emph[verifier service] produces query requests and
verifies answer presentations; a #emph[holder service] consumes query requests and produces
answer presentations; a #emph[proof method] (@sec-methods) defines how one kind of proof is
made and checked.

This document uses the RDF 1.2 terms #emph[RDF dataset], #emph[graph], #emph[IRI],
#emph[literal], #emph[blank node] and #emph[triple term] #cite("RDF12-CONCEPTS"), and the SPARQL
1.2 terms #emph[query form], #emph[solution mapping] and #emph[solution sequence]
#cite("SPARQL12-QUERY"). It also uses:

/ Input dataset: The RDF dataset a holder evaluates the query over, built from credentials as
  the proof method states. The methods in this document use the RDF merge
  #cite("RDF12-SEMANTICS") of the credentials' graphs as the default graph, which keeps each
  credential's blank nodes apart. The credential statement profile also gives each credential
  a named graph and collects verified issuer assertions in one reserved named graph
  (@sec-envelope-draft).
/ Dataset commitment: A digest that fixes the input dataset without revealing it. It includes
  a random salt chosen by the holder, so equal datasets do not give equal commitments unless
  the same salt is reused.
/ Proof method: A way of producing and checking evidence that a SPARQL result is correct,
  named by an IRI (@sec-methods).
/ Proof: The evidence a proof method produces. Depending on the method, it is a
  zero-knowledge proof, a proof that is not zero-knowledge, a signed attestation, or the
  credentials themselves.
/ Statement: The values a proof is about: the request digest, the dataset commitment, the
  result, the signature mode and, in the revealed mode, the signed messages and signing keys (@sec-binding).
  In the credential statement profile the verifier also supplies the public policy derived
  from the stored request (@sec-envelope-draft).
/ Signed message: The bytes an issuer's signature is computed over, as the cryptosuite defines
  them. For `eddsa-rdfc-2022` #cite("VC-DI-EDDSA") it is the SHA-256 hash of the canonical
  proof configuration followed by the SHA-256 hash of the canonical credential document.
  The P-256 profile of `ecdsa-rdfc-2019` #cite("VC-DI-ECDSA") signs the same form of
  hash concatenation with ECDSA and SHA-256. P-384 uses SHA-384 throughout. The
  Merkle-root cryptosuites #cite("ZK-MERKLE-CRYPTOSUITE") (`eddsa-sha256-merkle-2026`,
  `schnorr-poseidon2-merkle-2026` and `mldsa44-sha256-merkle-2026`) sign a digest of the suite
  identifier, a 32-byte salt, the number of quads, the root of a Merkle tree with one leaf per
  canonical quad of the credential, and the digest of the canonical proof configuration.
  The Poseidon2 member also binds the opened proof metadata for creation, verification
  method and signing key.

= Vocabulary and serialization <sec-vocab>

Both resources are RDF graphs. This document defines their terms in the vocabulary
`https://w3id.org/sparq/vcq#` (prefix `vcq:`, @sec-vocab-defs) and serializes them as
JSON-LD 1.1 #cite("JSON-LD11") in compacted form with the context
`https://w3id.org/sparq/vcq/v1` (@sec-vocab-defs). It reuses existing terms where they have the
meaning needed:

- `cred:` (`https://www.w3.org/2018/credentials#`) for `VerifiablePresentation`, `validFrom`
  and `validUntil` #cite("VC-DATA-MODEL-2.0");
- `sec:` (`https://w3id.org/security#`) for `proof`, `challenge`, `domain`, `proofValue`,
  `cryptosuite`, `verificationMethod`, `Multikey` and `publicKeyMultibase`
  #cite("VC-DATA-INTEGRITY");
- `rdf:JSON` for values that are JSON documents, such as SPARQL query results
  #cite("JSON-LD11"). JSON-LD 1.1 does not fix one lexical form for these literals, so this
  document does: it is the JSON value serialized under the JSON Canonicalization Scheme (JCS)
  #cite("RFC8785"), and equal JSON values give equal literals.

Rules for both resources:

+ A JSON-LD document of either resource MUST use the context of @sec-vocab-defs, after the VC
  base context `https://www.w3.org/ns/credentials/v2` where the resource is a verifiable
  presentation. Outside the value of `resultGraph`, a receiver MUST reject a document in which
  any property or type does not expand to an IRI defined by these contexts, as Data Integrity
  requires for signed documents #cite("VC-DATA-INTEGRITY"). Ignoring an unknown term could make
  a verifier accept a weaker answer than it asked for. The value of `resultGraph` is query
  data and may use any IRI.
+ In the whole document, including `resultGraph`, a receiver MUST reject a document from which
  JSON-LD expansion drops any key or value, for example a key that maps to no IRI.
+ Whether a resource has a property is decided on its RDF graph: it has the property if the
  graph holds at least one triple with that resource as subject and that property as
  predicate. A term whose value is a list MUST NOT be given as an empty array, since an empty
  array produces no triple and so is the same as an absent term; a receiver MUST reject a
  document that does so.
+ Byte strings are multibase-encoded base64url without padding (prefix `u`)
  #cite("VC-DATA-INTEGRITY"), typed `sec:multibase` in RDF.
+ Digests are SHA-256 #cite("FIPS180-4") and are 32 bytes before encoding.
+ Times are `xsd:dateTime` values, as in the VC Data Model #cite("VC-DATA-MODEL-2.0"), and
  MUST include a time zone offset.
+ The #dfn[request digest] is SHA-256 over the canonical N-Quads of the query request's RDF
  dataset under RDF Dataset Canonicalization (RDFC-1.0) #cite("RDF-CANON"). Two JSON-LD
  documents with the same RDF content have the same request digest.

This document has no version member. A change of meaning gets new terms or a new context URL;
a proof method that changes gets a new IRI (@sec-methods).

= Query request <sec-request>

A query request is a resource of type `vcq:QueryRequest`. Its properties, by JSON-LD term:

#table(
  columns: (1.6fr, 1fr, 3fr),
  align: (left, left, left),
  table.header[Term][Value][Meaning],
  [`type`], [`QueryRequest`], [REQUIRED.],
  [`id`], [IRI], [OPTIONAL. An identifier for the request.],
  [`query`], [string], [REQUIRED. The SPARQL query text (`vcq:query`). Compared and hashed
    exactly as given.],
  [`inputCommitment`], [byte string], [OPTIONAL. A dataset commitment the verifier agreed in
    advance (@sec-input). If present, the answer MUST be over the dataset it fixes.],
  [`trustedIssuers`], [list of trust requirements], [OPTIONAL. If present, a non-empty
    issuer policy (@sec-trust). Use listed keys (the default form), one trust-list
    reference or one open requirement. Absence requests no issuer authentication.],
  [`cryptosuite`], [list of strings], [REQUIRED and non-empty if `trustedIssuers` is present. The
    cryptosuites the verifier accepts for credential proofs, for example
    `"eddsa-rdfc-2022"`.],
  [`signatureMode`], [list of IRIs], [REQUIRED and non-empty if `trustedIssuers` is present.
    The signature modes the verifier accepts: one or more of `hidden`, `revealed` and
    `disclosed` (@sec-modes).],
  [`proofMethod`], [list of objects], [REQUIRED, non-empty. The proof methods the verifier
    accepts; the holder service uses any one of them. Each has `method` (the method's IRI),
    `verificationKey`
    (byte string) and `parameters` (JSON). @sec-methods.],
  [`maxPresentationBytes`], [integer], [REQUIRED. Bounds the encoded presentation.],
  [`maxResultSize`], [integer], [REQUIRED. Bounds the solutions in a SELECT result or the
    triples in a CONSTRUCT result.],
  [`challenge`], [string], [REQUIRED. At least 128 bits of randomness, fresh for this
    request (`sec:challenge`).],
  [`domain`], [string], [REQUIRED. Identifies the verifier, for example its OpenID client
    identifier (`sec:domain`).],
  [`validFrom`, `validUntil`], [times], [REQUIRED. The period in which the verifier accepts a
    presentation for this request (`cred:validFrom`, `cred:validUntil`). `validFrom` MUST be
    earlier than `validUntil`.],
)

The query MUST meet these requirements:

+ It is a SPARQL 1.2 query #cite("SPARQL12-QUERY") of form SELECT, ASK or CONSTRUCT.
+ It is self-contained. Every IRI in it is absolute, or relative and resolved by a `BASE`
  declaration in the query itself; nothing outside the query text is needed to parse it.
+ It reads only the input dataset. It uses no `FROM` or `FROM NAMED` clause, no `SERVICE`
  pattern, and none of the functions whose value depends on when or where they are evaluated
  (`NOW`, `RAND`, `UUID`, `STRUUID`, and `BNODE` with no argument).

The optional draft credential statement profile (@sec-envelope-draft) adds request-bound
holder-key use, status and validity requirements for methods that implement that profile.

= Answer presentation <sec-presentation>

An answer presentation is a verifiable presentation #cite("VC-DATA-MODEL-2.0") with types
`VerifiablePresentation` and `vcq:QueryAnswerPresentation`. The VC Data Model allows a
presentation to carry data derived from credentials, such as a zero-knowledge proof, instead of
the credentials themselves. Its properties, by JSON-LD term:

#table(
  columns: (1.6fr, 1fr, 3fr),
  align: (left, left, left),
  table.header[Term][Value][Meaning],
  [`type`], [list], [REQUIRED. `VerifiablePresentation` and `QueryAnswerPresentation`.],
  [`requestDigest`], [byte string], [REQUIRED. The request digest of the query request
    answered.],
  [`inputCommitment`], [byte string], [REQUIRED. The dataset commitment of the input dataset.
    Equal to the request's `inputCommitment` if the request has one.],
  [`signatureMode`], [IRI], [REQUIRED if the request has `trustedIssuers`, and absent
    otherwise. One of the request's signature modes.],
  [`revealedSignature`], [list of objects], [REQUIRED in the revealed mode when the input
    dataset has at least one credential, and absent otherwise. One per credential in the input
    dataset, each with `verificationMethod`,
    `cryptosuite`, `signedMessage` (byte string) and `signatureValue` (byte string: the
    signature alone, without any other value the cryptosuite's `proofValue` carries).
    For open issuers, include the zero-based `credentialIndex` and the public key
    in the verification method (@sec-trust). @sec-modes.],
  [`trustListContent`], [byte string], [REQUIRED for a trust-list reference and absent
    otherwise. The exact bytes identified by the request.],
  [`result`], [JSON], [REQUIRED for SELECT and ASK, and absent for CONSTRUCT. @sec-result.],
  [`resultGraph`], [graph], [REQUIRED for CONSTRUCT, and absent otherwise. @sec-result.],
  [`proof`], [object], [REQUIRED. A `vcq:QueryAnswerProof` with `proofMethod` (the IRI of one
    of the request's proof methods), `challenge` and `domain` (equal to the request's), and
    `proofValue` (byte string: the evidence, encoded as the proof method defines).],
)

Except in the disclosed signature mode (@sec-modes), the presentation carries no credential.
In hidden mode, issuer identity is not required as additional presentation metadata. A query
can select provenance or issuer information under the draft profile (@sec-envelope-draft),
so its result can disclose those values. What the verifier learns is listed in @sec-learns.

== Result <sec-result>

- A SELECT or ASK result is a SPARQL 1.2 Query Results JSON document #cite("SPARQL12-RESULTS-JSON"),
  carried as a JSON literal (`rdf:JSON`) in `result`. A SELECT result keeps duplicate
  solutions; its order is the order of the proved solution sequence, which follows the query's
  ORDER BY, and without ORDER BY the order carries no meaning.
- A CONSTRUCT result is an RDF graph, carried as the named graph `resultGraph`.
- A blank node in a result is scoped to that result. It has no relationship to any blank node
  in a credential, even if the labels are equal.

The proof is over the proof method's canonical encoding of the result: the RDFC-1.0 canonical
form for a CONSTRUCT result, and the method's canonical encoding of the solution sequence
otherwise. The verifier MUST derive that encoding from the presentation and MUST reject the
presentation if the result is not exactly the proved one.

#note[
  A SELECT result is carried as a SPARQL Query Results JSON literal rather than as RDF
  because SPARQL 1.2 results can bind triple terms, which JSON-LD 1.1 cannot express, and
  because the results format is the one SPARQL 1.2 maintains. The W3C result-set test
  vocabulary was considered; the SPARQL 1.2 test suite no longer uses it. For the same
  reason, a CONSTRUCT result that contains a triple term cannot be carried until a JSON-LD
  version supports RDF 1.2 (@sec-rdf12).
]

= Semantics <sec-semantics>

This section is normative. Let $Q$ be the request's query and $D$ the input dataset the proof
is about.

== Answers <sec-answers>

The result in a presentation MUST be a result that SPARQL 1.2 #cite("SPARQL12-QUERY")
permits for $Q$ over $D$, complete and untruncated: for SELECT a solution sequence with every
solution and duplicate, for ASK `true` if and only if the solution sequence after its solution
modifiers is not empty, and for CONSTRUCT the graph. Where SPARQL permits more than one result,
for example LIMIT without ORDER BY, the holder chooses one; a proof method MAY fix that choice
(@sec-methods). A result too large for `maxResultSize` or the proof method cannot be answered.
Queries whose answer depends on absence are covered by the same definition; @sec-cwa says what
a verifier needs before relying on them.

== Input dataset <sec-input>

If the request has no `inputCommitment`, the holder chooses which of its credentials make up
$D$, and could leave one out. If it has one, the verifier agreed that dataset commitment
beforehand, by means outside this document, and the presentation's `inputCommitment` MUST
equal it. Where a proof method computes the commitment differently in each signature mode, a
request with an `inputCommitment` MUST list only the mode it was computed under.

The authenticated Noir query method commits to the ordered signed credential messages with a
private presentation salt. Its verifier can check a pre-agreed commitment. The Node report's
`complete` describes evaluation over those presented credentials. A claim that a registry
supplied every relevant credential for a subject and period requires separate evidence.

== Trust requirements <sec-trust>

The #dfn[issuer policy] in `trustedIssuers` applies to every credential in $D$, even one
that contributes no result row. For each such credential the method MUST establish a valid
Data Integrity proof #cite("VC-DATA-INTEGRITY") under a requested cryptosuite. A
#dfn[trust requirement] is a resource whose type determines how the verifier evaluates the
signing key. An authenticated request MUST use exactly one of these forms. Both services
MUST reject mixed forms, unsupported requirements and unsupported policy and mode combinations.

- #strong[Listed (default).] Keep the existing list of one or more `IssuerKeys` resources.
  Each credential MUST match at least one entry. No extra discriminator is added.
- #strong[Trust-list reference.] Give exactly one `TrustListReference` with a
  `trustListUrl` (absolute HTTP or HTTPS URL) and a `trustListDigest` (byte string).
  The request digest covers both. The holder supplies `trustListContent`. Both parties
  MUST compare SHA-256 of the original bytes with the requested digest before decoding.
  The proof method defines the list encoding and bounds. Both parties MUST derive the same
  non-empty authorization set of issuer, verification method and key entries from those bytes.
  Reject malformed or oversized lists. No reserialization, live lookup or substitution of
  a newer list is permitted during verification. For both this and the listed form the
  proof MUST bind the authorization set and establish membership for every credential.
- #strong[Open (issuer disclosed).] Give exactly one `OpenIssuers` and request only
  `revealed`. Any signing key may participate. The proof MUST bind the count and, for each
  credential in the method's order, its signing key and signed message as public output.
  Each `revealedSignature` MUST identify its slot with `credentialIndex` and supply the
  verification method with its public key. Indices MUST cover the slots exactly once.
  Repeated keys still appear for each use. The verifier decides whether to trust the
  disclosed signing keys after proof verification, using its own policy. This choice is
  separate from the `disclosed` signature mode, which releases credentials (@sec-modes).
  Omitting `trustedIssuers` never selects this policy.

For example, the following request fragment pins a list snapshot. The digest is
abbreviated. The issuer entries travel with the answer.

```json
{
  "trustedIssuers": [{
    "type": "TrustListReference",
    "trustListUrl": "https://example.org/issuers.json",
    "trustListDigest": "u…"
  }]
}
```

To defer the decision until the signing keys are available, use this fragment instead.

```json
{
  "trustedIssuers": [{"type": "OpenIssuers"}],
  "signatureMode": ["revealed"]
}
```

#table(
  columns: (1.2fr, 3fr, 1fr),
  align: (left, left, left),
  table.header[Type][Meaning][Status],
  [`IssuerKeys`], [An issuer (`issuer`, an IRI) and its verification methods
    (`verificationMethod`, each a `Multikey` #cite("CID") with `id`, `controller` and
    `publicKeyMultibase`). The keys are given, not looked up, so both sides prove and verify
    against the same keys.], [Defined.],
  [`TrustListReference`], [A URL and SHA-256 digest identifying one list snapshot.], [Defined.],
  [`OpenIssuers`], [Disclose all signing keys for a verifier decision.], [Defined.],
  [`TrustedList`], [Issuers on an ETSI trusted list or list of trusted entities.],
    [Reserved.],
  [`FederationTrustAnchor`], [Issuers with a trust chain to an OpenID Federation trust
    anchor.], [Reserved.],
  [`RecognitionCredential`], [Issuers recognized by a verifiable recognition credential.],
    [Reserved.],
  [`TrustFramework`], [Issuers certified under a governance framework.], [Reserved.],
)

A reserved type is not yet defined well enough to be used: a verifier service MUST NOT put
one in a request, and a holder service MUST reject a request that has one or that has any
type it does not implement. The implementation status companion describes the sources the
reserved types correspond to and what defining each one needs.

== Signature modes <sec-modes>

When the request has `trustedIssuers`, the signatures on the credentials in $D$ are shown to
the verifier in one of three modes, which the request lists and a proof method supports per
cryptosuite (@sec-methods):

- #emph[hidden] (`vcq:hidden`): the proof shows that every credential in $D$ carries a valid
  signature by a trusted issuer. Signatures, signed messages and keys stay hidden.
- #emph[revealed] (`vcq:revealed`): `revealedSignature` gives each credential's signature and
  signed message, the verifier checks them itself, and the proof shows that $D$ is exactly the
  data those messages cover. `signatureValue` carries the signature bytes only; other values a
  cryptosuite's `proofValue` carries, such as the salt the Merkle-root cryptosuites append
  #cite("ZK-MERKLE-CRYPTOSUITE"), MUST NOT be sent.
- #emph[disclosed] (`vcq:disclosed`): the proof carries the credentials, or presentations
  derived from them by a selective-disclosure cryptosuite such as `bbs-2023`
  #cite("VC-DI-BBS") or `ecdsa-sd-2023` #cite("VC-DI-ECDSA"); the verifier checks them, builds
  $D$ from them and evaluates the query itself.

What each mode discloses is listed in @sec-learns.

== Example <sec-example>

This example is informative. Long values are shortened with `…`. The lender's request, over an
input dataset it agreed earlier:

```json
{
  "@context": "https://w3id.org/sparq/vcq/v1",
  "type": "QueryRequest",
  "query": "PREFIX ex: <https://bank.example/terms#>\nASK { ?payment a ex:Payment ; ex:status ex:Returned . }",
  "inputCommitment": "uq0Lx…",
  "trustedIssuers": [{
    "type": "IssuerKeys",
    "issuer": "https://bank.example/",
    "verificationMethod": [{
      "id": "https://bank.example/keys#2026",
      "type": "Multikey",
      "controller": "https://bank.example/",
      "publicKeyMultibase": "z6Mk…"
    }]
  }],
  "cryptosuite": ["eddsa-rdfc-2022"],
  "signatureMode": ["hidden"],
  "proofMethod": [{
    "method": "urn:sparq:vcq:method:risc0-authenticated-rdf:v5",
    "verificationKey": "uYc9B…",
    "parameters": {}
  }],
  "maxPresentationBytes": 2000000,
  "maxResultSize": 1,
  "challenge": "3Jd8…",
  "domain": "x509_san_dns:lender.example",
  "validFrom": "2026-10-10T10:00:00Z",
  "validUntil": "2026-10-10T10:05:00Z"
}
```

The holder's presentation:

```json
{
  "@context": ["https://www.w3.org/ns/credentials/v2", "https://w3id.org/sparq/vcq/v1"],
  "type": ["VerifiablePresentation", "QueryAnswerPresentation"],
  "requestDigest": "uVt2c…",
  "inputCommitment": "uq0Lx…",
  "signatureMode": "hidden",
  "result": { "head": {}, "boolean": false },
  "proof": {
    "type": "QueryAnswerProof",
    "proofMethod": "urn:sparq:vcq:method:risc0-authenticated-rdf:v5",
    "challenge": "3Jd8…",
    "domain": "x509_san_dns:lender.example",
    "proofValue": "uAAEC…"
  }
}
```

The lender learns that the agreed statements, all signed by the bank's key, contain no
returned payment. It learns nothing else about the payments.

= Binding <sec-binding>

This section is normative.

A proof method MUST make the statement part of what its proof proves, so that a proof for one
statement does not verify for another. In particular:

+ The request digest MUST be bound. The digest covers the query, the input commitment, the
  issuer policy including any list URL and content digest, the accepted cryptosuites, signature modes and proof methods, the
  bounds, the challenge, the domain and the validity period. For @sec-envelope-draft it also
  covers the holder requirement, status policy and validity time. Binding it means a proof made for
  one request does not verify for another, including one sent to another verifier, and the
  proof needs only one public value for all of them.
+ The result MUST be bound. The verifier takes the result only from what the proof proves.
+ The dataset commitment MUST be bound.
+ The signature mode MUST be bound. In the revealed mode, every signed message and its signing key MUST be bound,
  and the proof MUST show that $D$ is built from exactly the data those messages cover, so that
  a verifier who checks the signatures outside the proof knows they cover $D$.
+ The proof method's IRI MUST select the proof verification key. A verifier MUST NOT take a
  proof verification key or program from the presentation. Disclosed issuer keys serve a
  separate purpose.

A proof method MAY bind these values directly as public inputs, or bind a single digest over
them, as long as the verifier can recompute every bound value from the request and the
presentation. A proof method MAY also make public any value the verifier can compute from the
request and the result alone, for example the triples obtained by substituting a returned
solution into a query that is a single basic graph pattern: such a value tells the verifier
nothing the result does not.

= Verification <sec-verify>

A verifier service verifies an answer presentation against the query request it sent, in this
order, and rejects it at the first check that fails:

+ Reject a presentation larger than the request's `maxPresentationBytes`, before parsing it.
+ Reject it unless it is a JSON-LD document that follows @sec-vocab and @sec-presentation.
+ Reject it unless `requestDigest` is the request digest of the request, the current time is
  between the request's `validFrom` and `validUntil`, and the proof's `challenge` and
  `domain` equal the request's.
+ Reject it unless the proof's `proofMethod` is the `method` of one of the request's proof
  method entries, and verify with that entry's `verificationKey` and `parameters`.
+ If the request has an `inputCommitment`, reject it unless the presentation's equals it.
+ Resolve the issuer policy from the stored request. For listed issuers use the supplied
  request entries. For a reference, check the content digest and decode the pinned list
  as in @sec-trust. In either case independently compute the authorization set the proof
  must use. Reject missing or unexpected list content.
+ For authenticated requests check the mode and cryptosuite. In revealed mode verify each
  signature over its signed message. For listed or referenced issuers require an authorized
  verification method. For open issuers reject hidden mode and any missing, extra or
  inconsistent disclosure. Use the disclosed key for each signed message. In disclosed
  signature mode the method checks the credentials during verification.
+ Reject it if the result has the wrong form for the query or is larger than
  `maxResultSize`.
+ Verify the proof with the proof method over the statement computed from the request and the
  presentation. Reject it if verification fails.
+ For open issuers evaluate the verifier's own policy over the complete sequence of
  proof-bound issuer keys. Reject unless the decision is affirmative. Only then may the
  service accept the result and consume the challenge.

A verifier service MUST NOT accept more than one presentation with the same challenge, across
all of its instances and at any time, and MUST NOT accept a presentation once the request's
`validUntil` has passed, however long verification took. Implementations typically meet this
with an atomic, durable record of the challenges already used.

On acceptance the verifier has the query, the result, the dataset commitment and whether it
agreed that commitment, and the trust requirements its credentials met.

= Proof methods <sec-methods>

A #dfn[proof method] is a way of producing and checking evidence that the statement holds. It
plays the part for query answers that a cryptosuite plays for VC Data Integrity
#cite("VC-DATA-INTEGRITY"): the presentation names one by IRI, and the verifier accepts only
the methods its request lists. A new version of a method is a new method with a new IRI: a
verifier that accepts `…:risc0-authenticated-rdf:v5` does not thereby accept
`…:risc0-authenticated-rdf:v6`.

A proof method need not be zero-knowledge. Besides zero-knowledge proofs, a method may produce
a proof that hides nothing, an attestation signed by a trusted execution environment (TEE)
stating that a measured program evaluated the query over the input and checked the
signatures, or the signed credentials themselves (in full or selectively disclosed) for the
verifier to check and evaluate the query over. What a verifier relies on differs between
these, so each method states it explicitly.

Each proof method MUST publish:

- its IRI;
- the #strong[kind of evidence]: a zero-knowledge proof, a proof that is not zero-knowledge,
  an attestation, or disclosed credentials;
- whether the evidence is #strong[publicly verifiable] (anyone holding it and the request can
  check it) or #strong[designated-verifier] (it convinces only the verifier that took part);
- #strong[the queries it supports]: the query forms and the SPARQL 1.2 features it can prove,
  stated as the features it excludes. A method that does not support triple terms, a
  function, a property path form or any other feature MUST say so. A holder service MUST
  NOT answer with a method that does not support every feature the query uses, and a
  verifier service SHOULD list only methods that support its query;
- #strong[the results it can prove]: in particular, a method that proves only that the
  returned solutions are solutions, and not that none is missing, can answer only queries
  for which every such result is a permitted result. Examples are an ASK whose answer is
  `true`, and a `SELECT DISTINCT … LIMIT k` query for which it returns `k` solutions, in both
  cases with no subquery, GROUP BY, aggregate, HAVING, ORDER BY, OFFSET or REDUCED, and for
  ASK no LIMIT. With those, which results are permitted depends on solutions not returned, so
  membership alone is not enough;
- #strong[what the verifier must trust] for an accepted proof to mean the statement holds: for
  example the proof system's soundness and any trusted setup, or for an attestation the
  hardware vendor's attestation key, the measured program and the TEE's resistance to physical
  and side-channel attacks;
- #strong[what the verifier learns] beyond the statement: for a zero-knowledge proof, nothing
  the method's privacy argument does not allow; for other evidence, everything it reveals,
  such as a platform identity in a TEE attestation;
- the cryptosuites it can check, how it builds the input dataset from credentials, and the
  issuer policies and signature modes it supports for each cryptosuite, including any
  list encoding, disclosure order and capacity limits;
- the encoding of `verificationKey`, including byte order where the key or image ID is a
  sequence of words, and of `parameters` and their defaults;
- any of the choices @sec-answers leaves to the holder that the method fixes;
- the canonical encoding of the statement and how the evidence binds it (@sec-binding); for an
  attestation, the statement digest MUST be in the signed report;
- the encoding of `proofValue` and any size or capacity bounds.

A proof method MAY be interactive, with the verifier taking part in producing the evidence.
Such a method defines the channel and the messages, MUST bind the request digest into the
protocol transcript, and defines what `proofValue` then carries (for example the transcript,
or an identifier of the completed session). For such a method, verifying the proof
(@sec-verify) means completing the protocol and checking its outcome.

A method is defined by what the verifier checks, not by how the evidence is produced: the same
proof produced on a CPU or on a GPU or other proving accelerator uses the same method. A new
circuit or program for the same method, for example a circuit compiled directly to ACIR
instead of from Noir, has a new verification key, and the verifier names that key in
`verificationKey`.

== Local credential method declarations (informative)

The research comparison lists one offer per method and cryptosuite. Each offer binds
its suite, issuer keys and proof parameters into the request. Each issuer entry binds its
own cryptosuite alongside its verification method. The presentation identifies
both the method and the suite. The following names use the `urn:sparq:vcq:method:` prefix.

- `risc0-authenticated-rdf:v5` checks `eddsa-rdfc-2022`, P-256 `ecdsa-rdfc-2019`
  or `eddsa-sha256-merkle-2026` in the pinned guest in hidden mode. The separate
  `development-replay:v5` checks the same suites locally and reveals the whole witness.
- `full-disclosure:v1` checks complete credentials under `eddsa-rdfc-2022` or
  P-256 `ecdsa-rdfc-2019` and evaluates the query over the supplied dataset.
- `selective-disclosure:v1` checks P-256 `ecdsa-sd-2023` or baseline `bbs-2023`
  derived proofs. The latter uses the request digest as its presentation header.
  The verifier evaluates the query over the authenticated disclosure.
- `zkrdf:v1` is BBS-based by construction. Its `zkrdf-bbs-sha256-v1` view binds
  hidden RDF terms and numeric predicates using its own message encoding. A
  `bbs-2023` Data Integrity proof cannot substitute for this view.
- `noir-query:v1` uses the pinned circuit with `schnorr-poseidon2-merkle-2026`
  or P-256 `ecdsa-rdfc-2019`.

An authenticated subset alone cannot establish absence from the original dataset.
These local declarations describe research-grade, externally unaudited code.

The implementation status companion records earlier method designs
(https://sparq.jeswr.org/specs/zksparql-answers-implementation). The implementations described
here are research grade and externally unaudited.

= Security and privacy considerations <sec-security>

== Open-world and closed-world queries <sec-cwa>

RDF has an open-world reading: a graph that does not state something does not deny it. A query
that only matches patterns respects this. If it has a solution over the input dataset, it has
that solution over any dataset that includes it, so a `true` ASK or a returned pattern match
stays true whatever else the holder holds.

A query whose answer depends on absence, through `NOT EXISTS`, `MINUS`, an unmatched
`OPTIONAL`, an aggregate such as `COUNT`, or an ASK that returns `false`, reads the input
dataset as complete. Its answer is correct for the input dataset, and the proof shows that.
It is the right answer to the verifier's question only if the input dataset holds every
statement relevant to it. The proof cannot show that, because it covers only the credentials
the dataset was built from:

- If the holder chose the input dataset (the request has no `inputCommitment`), the holder
  could have left out a credential that changes the answer, for example the statement that
  records a returned payment. A verifier SHOULD NOT treat such an answer as complete unless it
  trusts the holder to include every relevant credential.
- If the verifier agreed the input dataset in advance, the answer is about that dataset. The
  verifier's guarantee is then exactly as good as its reasons for agreeing the commitment, for
  example that it saw which credentials the dataset holds and that they cover the period it
  asks about.
- Trust requirements and signature checks show who made the statements, not that no other
  statement exists.

== What an accepted answer does not establish <sec-not-established>

- #strong[Unrequested credential conditions.] Status, holder-key use and credential validity
  are established only when the request requires them and its selected method implements
  @sec-envelope-draft. Other methods retain their declared bearer and status semantics.
  Key use alone does not establish a person's identity.
- #strong[Truth of claims.] A valid issuer signature shows that the issuer made the claims, not
  that they are true #cite("VC-DATA-MODEL-2.0").
- #strong[More than the method's trust assumptions.] An accepted proof means the statement
  holds only if what the method says the verifier must trust (@sec-methods) holds. The proof
  methods built so far are research prototypes without an external audit; an accepted
  proof is evidence produced by that code, not a guarantee.

== What the verifier learns <sec-learns>

The verifier learns the query (it wrote it), the result, the proof method used and the dataset
commitment. The size of the result can reveal more than its values (for example, the number of
payments that match). Requests with narrow results, such as an ASK, reveal least.

- #strong[Listed.] The verifier already knows the candidate keys. Hidden membership need
  not identify which signed. A singleton list or the query result can identify the issuer.
- #strong[Trust-list reference.] The verifier learns the complete pinned list, even in
  hidden mode. The same inferences apply as for listed keys. The verifier chooses the
  source and acceptable age of the snapshot. The digest identifies bytes and conveys
  no assurance about who published them or whether they are current.
- #strong[Open.] The issuer key is always disclosed for every credential. The verifier
  learns the number of credentials and repeated uses of a key, including when the query
  returns no rows. A claimed issuer name alone does not establish who controls a key.
  The verifier must evaluate that relationship independently whenever its decision
  depends on the name.

In the revealed signature mode the verifier also learns each credential's signature, signed
message and issuer key, and so the number of credentials. A signature and its signed message
are the same in every presentation of that credential, so verifiers can link presentations of
the same credential. When the signed message is an unsalted hash of the credential, as with
`eddsa-rdfc-2022`, a verifier who can guess a credential's full content can confirm the guess
by hashing it. The Merkle-root cryptosuites sign a salted digest, which avoids the second
problem while the salt stays private, but not the first. For this reason the revealed mode
sends the signature without the salt (@sec-modes). Whether signatures can be forged by an
attacker with a quantum computer depends on the cryptosuite, not on the mode: for Ed25519, the
public key alone is enough.

Where SPARQL 1.2 permits several results (@sec-answers), the holder chooses among them, and the
choice can carry information: for `SELECT ?x WHERE { VALUES ?x { 0 1 } } LIMIT 1` the
returned value can encode one bit of the holder's choosing. A zero-knowledge proof does not
prevent this, because the result is public. This matters when the holder does not fully trust
its holder service, for example when a third party operates it.

In the disclosed signature mode the verifier learns everything the disclosed credentials or
derived presentations contain, including claims the issuer made mandatory to disclose.

A holder service SHOULD use a fresh salt for each presentation over a dataset it chose. A
reused salt over the same credentials repeats the commitment, which lets verifiers link
presentations. An agreed commitment is linkable by design, to the verifier that agreed it.

== Replay <sec-replay>

The request digest covers the challenge, the domain and the validity period, and the proof
binds the request digest. A presentation therefore verifies only for the request it answers.
The verifier accepts at most one presentation per challenge (@sec-verify), so a captured
presentation cannot be replayed to the same verifier, and the domain stops it being used with
another. Without a challenge, anyone who captured a presentation could present it again within
the validity period, so `challenge` is required even though Data Integrity makes it optional.

== RDF 1.2 <sec-rdf12>

This document depends on RDF 1.2 and SPARQL 1.2, which are not yet Recommendations; it will be
revised as they change. Three related limits apply now. JSON-LD 1.1, and so the credentials it
serializes, cannot express triple terms; JSON-LD 1.2 is planned to. RDF Dataset Canonicalization
1.0 does not handle triple terms, so neither the request digest nor a canonical CONSTRUCT
result can contain one. And a proof method states which SPARQL 1.2 features it does not
support (@sec-methods); the methods in this document support none of the features new in 1.2.

= Vocabulary and context <sec-vocab-defs>

This section is normative.

The vocabulary `https://w3id.org/sparq/vcq#` defines every `vcq:` term in RDF, with its label,
meaning, domain and range. The context `https://w3id.org/sparq/vcq/v1` maps the JSON-LD terms
of @sec-request and @sec-presentation to those IRIs and to the reused terms of @sec-vocab, with
the datatypes this document requires. Both are normative. Each term SHOULD be dereferenceable
to its description in RDF.

#note[
  The namespace and context IRIs are under `w3id.org` so that they can stay stable if the
  documents move. The redirect is not yet registered; until it is, the vocabulary is at
  https://sparq.jeswr.org/ns/vcq/vcq.ttl and the context at
  https://sparq.jeswr.org/ns/vcq/v1.jsonld. A Working Group taking this design forward would
  decide the final IRIs.
]

= Draft amendment: credential statements <sec-envelope-draft>

This opt-in profile applies to methods that authenticate the selected credentials and enforce
the requested conditions. A verifier MUST refuse a method that substitutes supplied values
for credential authentication or a required policy check. The authenticated
`urn:sparq:vcq:method:noir-query:v1` method
implements these checks for bounded ASK and SELECT. Its Node package uses catalogued query
shapes and keys, a typed request and a method-specific presentation. The JSON-LD exchange in
@sec-request and @sec-presentation is a proposed wire format. The implementation is research
grade and externally unaudited.

== P-256 credentials in the Rust Noir method

The research-grade, externally unaudited Rust compiler admits either the Poseidon2
Merkle suite or the P-256 profile of `ecdsa-rdfc-2019` #cite("VC-DI-ECDSA") per plan.
For the latter, the verifier MUST pin `urn:sparq:cryptosuite:ecdsa-rdfc-2019`
and the exact `documentBytes` and `configBytes` limits in its request. Both limits
include the final LF. They enter the plan hash and determine the two witness array
lengths. Exceeding either limit MUST refuse the credential with the corresponding
document or config capacity error. This profile supports listed issuers, bearer
credentials and issuer authorization alone.

The holder supplies RDFC-1.0 canonical N-Quads for the default-graph document
and a single proof configuration without the proof value. Context processing and
blank node canonicalization precede the opening. The configuration MUST contain
the Data Integrity proof type, suite, assertion purpose and verification method IRI.
It MAY also carry a creation time in the lexical space of XSD 1.1 `dateTime`
within the 32-byte opening. The host and circuit check calendar validity and
preserve the exact signed spelling, including fractional seconds. This check
requires no conversion to a millisecond comparison key. Both graphs use
RDFC-1.0 Appendix A escapes, including `\uFFFE` and `\uFFFF` in literals.
The circuit checks the complete configuration.
It parses the document using bounded lexical hints, matching every token, escape,
separator and line feed in strictly increasing line order through the exact final
byte. Padding MUST be zero. Each parsed triple yields one scoped row using the
ordinary term encoding. All query operators consume that complete table.
Value comparisons reconstruct their keys from the corresponding lexical openings.

Let `hashData = SHA-256(configuration) || SHA-256(document)`. The circuit computes
both digests. The trust leaf binds the credential root's issuer IRI and the
configuration's verification method to assertion authorization and the P-256
key. The suite key word is the length-bound term byte hash with domain
`RDFCP256` on the concatenated big-endian coordinates. The slot message uses
the same hash with domain `RDFCMSG1` on `hashData`. The salted dataset commitment
uses these slot messages in order.

Hidden mode verifies the raw P-256 signature over `SHA-256(hashData)` inside
the circuit, using the equivalent low-S representation. Revealed mode discloses
the compressed SEC1 key, original signature and `hashData`. The verifier MUST
check ECDSA with SHA-256 on that message and reconstruct the public key and
message words. The circuit checks both words and issuer membership. These
unsalted hashes allow a verifier to test guesses and link repeated disclosures.

== Implemented policy in the Node packages

The Node package supports listed issuers only. In `@sparq-org/zk-query`, the public request digest binds the exact query, including any
issuer constraints. The verifier reconstructs the trust root, holder scope, status policy and
time requirements from its stored request. The generated program checks the corresponding
private evidence for each active credential. A successful report's `issuers` lists the trusted
keys and `subject` lists the issuers to which holder binding applies. Fact attribution comes
from joining the query's graph pattern to the verified issuer of that same graph.

The Node policy maps `trustMembers` to the issuer authorization set,
`holderBinding.issuers` to the optional issuer scope, and `acceptedSnapshots` to the status
policy. When holder binding is requested, the holder supplies one key to the Node prover.
The `allowMissing` option defaults
to false. The optional `validityTime` and `earliestCreated` instants use Unix milliseconds.
The request's own acceptance window uses Unix seconds.

The table lists the verifier's policy for the native Solid App Suite examples. Each query
scopes facts by issuer. “Required” status means every credential must have an entry whose
bit is clear in a verifier-accepted snapshot.

#table(
  columns: (2fr, 1fr, 1fr),
  table.header[Query][Holder binding][Status],
  [Insurance (count and closed graph)], [All issuers], [Required],
  [Trial eligibility], [All issuers], [Required],
  [Recycled content (MIN, SUM and HAVING)], [Omitted], [Required],
)

The independent `@sparq-org/zk-result` method proves support for selected solutions. Its
scoped query form requires every authenticated issuer slot to carry the key for one policy
issuer IRI. A query requiring different issuers for different facts is refused. Its
`trustMembers` report echoes the verifier's roster. This method checks status against the
verifier's versioned snapshots and has bearer semantics.

== Dataset and issuer per fact

A request for this profile MUST include `trustedIssuers`, `cryptosuite` and `signatureMode`. A
method implementing this profile MUST open every quad of every selected credential. Each
credential MUST contain only a default graph; a credential containing a named graph MUST be
refused. The method assigns each credential a distinct presentation-local blank node graph name,
scopes its blank nodes to that credential, and places its triples in that named graph. The
default graph is the RDF merge of the credential graphs, with duplicate triples collapsed. The
method adds one named graph, `vcq:verifiedIssuers`
(`https://w3id.org/sparq/vcq#verifiedIssuers`), containing exactly one method-asserted triple per
credential:

```sparql
?credentialGraph vcq:verifiedIssuer ?verifiedIssuer .
```

`vcq:verifiedIssuer` is reserved for this method assertion. Input credentials using that
predicate MUST be refused. The assertion's subject is the credential's assigned graph name; its
object MUST be an IRI, with exactly the spelling of the issuer in the trust-set member whose key
actually verified the credential, and in the credential's `issuer` or `issuer.id`. A non-IRI
issuer or a different spelling MUST be refused. There is no case folding, trailing-slash change
or `did:` rewriting; a `did:web:` issuer remains a `did:web:` IRI. Ordinary graph patterns
read only the credential merge. `GRAPH ?g` ranges over all named graphs, including
`vcq:verifiedIssuers`. A credential graph is addressed through a variable because its name is
a blank node. The graph name is the suite-domain hash of the two unsigned big-endian halves of the
public request digest and the credential index; its blank-node scope is that index plus one.
The request digest MUST supply this scope; a private presentation value MUST NOT replace it.
Different request digests change graph names. Reusing a request repeats its graph names.
Authentication and dataset conversion MUST use the same credential-index binding. The envelope
consumes the resulting internal view; an independent witnessed view MUST NOT replace it.
The method makes no additional graph-to-issuer inference. The trust set binds issuer, verification method, cryptosuite,
assertion authorization and key together. The issuer IRI comes from the opened credential
root's unique `issuer` property. The verification-method IRI comes from the authenticated
proof metadata. For the Poseidon2 suite the key coordinates MUST open the signed Multikey. The
authorization term is exactly `https://w3id.org/security#assertionMethod`. Hidden mode proves
membership in its public digest with the member and membership path private. A query can require an issuer for a particular
fact, for example:

```sparql
GRAPH ?c { ?payment ex:status ex:Returned }
GRAPH vcq:verifiedIssuers { ?c vcq:verifiedIssuer <https://bank.example/> . }
```

With hidden membership a query that neither selects nor pins the issuer need not release
its identity. Open policy always discloses the signing keys. A
projected graph name is scoped to this presentation, not a persistent credential identifier. The
method fixes graph-name assignment and the merge; the holder cannot add assertions to it.

== Optional request properties and presentation meaning

These are draft `vcq:` properties in the proposal vocabulary and context. Their presence in that
draft context does not establish admission of an implementing method. A request using them with
a method that does not enforce their meaning MUST be refused. They are part of the request RDF
dataset and therefore part of the request digest, along with the exact query, domain, challenge,
issuer policy and accepted method. No value is taken from the presentation as a substitute for the
verifier's stored request.

There is no request or policy derivation inside the circuit. Rust computes the request digest
from the stored request and supplies it as a public input, used for holder-signature messages
and binding the proof to that request. The verifier independently derives the public
policy words. It MUST NOT accept roots or flags supplied by the holder. For a trust-list
reference it reconstructs the issuer root and depth from the digest-checked content.
For the Noir method the list is a UTF-8 JSON array of one to sixteen triples
`[issuerIRI, verificationMethodIRI, publicKeyHex]`. Each item is a string. Both IRIs are
absolute. The key is the canonical lowercase hex encoding of the compressed suite public
key, without a prefix. Invalid keys and entries of any other shape are refused.

In the Noir open form the holder also supplies these triples as auxiliary method evidence,
one for each credential in slot order. The verifier checks the sequence of keys against
the revealed signatures and builds the set from the triples. Membership constrains the
opened issuer and method to this set. The set grants no trust. Only the proof-bound
signing keys are used for the decision. If a key occurs with several names the set does
not determine their order. For zero credentials the auxiliary array is empty, the
revealed count is zero and the unused issuer root and depth are one and zero respectively.
Detached bytes count toward the presentation limit.

The public policy includes the trust-set root and minimal depth, holder requirement and issuer
scope, status requirement, missing-status option, snapshot-set root and minimal depth, validity
requirement and instant, and freshness requirement and earliest creation instant. When a
requirement flag is false its value words MUST be zero: no holder scope, count or issuer words
for disabled holder binding; no missing-status option, snapshot root or depth for disabled
status; no validity instant for disabled validity; and no creation bound for disabled freshness.
All public instants (`now` and `earliest_created`) are exact nonnegative Unix epoch
milliseconds, at most the maximum signed sixty-four-bit integer. The suite timestamps
retain signed epoch milliseconds for comparisons, including pre-epoch credential bounds.
No fractional milliseconds are rounded; unrepresentable instants are refused.

An absent holder issuer list has zero count and issuer words even when holder binding is
enabled. The circuit MUST assert these encodings as well as applicable credential conditions.

- `holderBinding`: optional object; absent means no holder requirement. Its optional
  `issuer` RDF list contains issuer IRIs matched exactly against the signed issuer IRIs.
  The `holderBinding` scoped JSON-LD context preserves the list structure. When present,
  the list MUST be non-empty; an explicitly empty list MUST be refused. Omission of the
  list means all trusted issuers. To require no holder keys, omit `holderBinding`.
  A credential from a listed issuer MUST carry the profile's
  subject-to-key relation. The evidence MUST contain exactly one Schnorr signature per
  distinct required holder key, each over a domain-separated encoding of the entire request
  digest. Credentials sharing a key share that signature; distinct keys require distinct
  signatures. Missing key or signature is a refusal. Issuers outside the collection impose
  no holder requirement. This establishes use of the key the issuer named; a claim about a
  person additionally depends on the issuer's subject binding. The collection is interpreted
  as a set; the method sorts its unique suite IRI encodings as canonical unsigned
  big-endian field bytes before assigning padded policy slots. The issuer-list capacity is
  four entries; a request with more entries MUST be refused before deduplication.
- `earliestCreated`: optional `xsd:dateTime` with an explicit timezone. When present,
  every credential's authenticated suite creation instant MUST be at or after this bound,
  including equality. Unknown creation MUST be refused. This is freshness, separate from
  validity. The verifier computes the bound, for example from its desired age limit;
  the circuit only compares the instants. Absence of this property imposes no freshness
  condition, even when creation is unknown. It does not alter the fallback validity start.
- `statusPolicy`: optional object; absent means status is not checked. When present it has
  a non-empty `acceptedSnapshot` collection of snapshot digests and `allowMissingStatus`
  (boolean, absent means false). Each accepted digest binds the list identifier, purpose,
  bit length, tree depth and a Merkle root of its decompressed bits. The verifier
  authenticates the source status-list credential and decides freshness before admitting its
  digest. Each
  status entry on each credential MUST have its indicated bit clear in such a snapshot.
  Missing evidence for an entry is a refusal. Absence of all `credentialStatus` triples is
  permitted only when `allowMissingStatus` is true. This exception states absence, not a
  successful check against a list. This status check supports only single-bit revocation and suspension entries; a required
  check of other purposes, sizes or entry shapes MUST be refused.
- `validityTime`: optional time, with the time-zone requirement of @sec-vocab. When present,
  every credential's `validFrom` MUST be at or before it and `validUntil` MUST be at or
  after it, including equality at either endpoint. An omitted individual bound contributes
  no comparison. If both are absent, validity has no end, with creation assumed as the
  start in the VC Data Model. The method MUST establish that creation instant from
  authenticated suite metadata and require the request time to be at or after it; when
  that instant is unavailable, this profile refuses the validity requirement. It MUST NOT
  infer a creation timestamp from an absent property or use an unverified timestamp. A present but unrepresentable time MUST be refused,
  never treated as an absent bound. The request's own acceptance window remains separate.

The proof statement establishes these requirements for every credential in the input dataset,
including credentials contributing no result row. An empty dataset satisfies such universal
conditions without establishing that any credential exists. The request digest publicly fixes
which requirements apply. Per-credential keys, signatures, status indices, snapshot selection,
and presence flags remain private in hidden mode unless the query result discloses them. No
additional presentation flags can turn a required check off. A method MUST document its exact
public-input layout and bind the same statement to the result and dataset commitment.

Absence is exact: the evidence checks all of each credential's authenticated quads, not just
quads used by a matching solution. Each credential has one root typed as
`cred:VerifiableCredential` and one issuer IRI on that root. When holder binding applies, the
method follows the root's single `credentialSubject` to its confidence-method key. A required
status check covers every `credentialStatus` entry on the root, with singleton list, purpose
and index fields. A required validity check applies each present `validFrom` and `validUntil`
on the root. A method
MUST refuse ambiguous cardinalities or unsupported shapes rather than select a convenient entry.
Exact absence still says nothing about other credentials the holder did not include; the
closed-world qualifications in @sec-cwa and dataset agreement in @sec-input still apply.
Agreement fixes the selected dataset, not a claim that it covers the world.

== Vocabulary basis and privacy

The vocabulary choices were checked on 2026-11-13 against the editor sources linked below.
The VC Data Model source currently identifies itself as a later editor draft; this amendment
retains the validity-period interpretation of the cited VC Data Model v2.0, including its
earliest/latest endpoint wording. The current holder-key extension uses `cred:confidenceMethod`
on a credential subject, with a cryptographic key such as `sec:Multikey`. This profile chooses
that shape and a method-specific Schnorr key encoding; it does not introduce a W3C
`holderBinding` credential property or treat the older `confirmationMethod` example caption
as a defined property. The proposal history is recorded in VC Data Model issue
#link("https://github.com/w3c/vc-data-model/issues/882")[882].
Bitstring entries use `cred:credentialStatus`, `status:BitstringStatusListEntry`,
`status:statusListCredential`, `status:statusListIndex` and `status:statusPurpose`, where
`status:` is `https://www.w3.org/ns/credentials/status#`. Bit order follows the W3C list
encoding; the method's Merkle digest is a profile commitment to that snapshot, not a new
W3C digest property. Snapshot acceptance includes authenticating the list and its purpose. The internal trust-set
and snapshot commitments in this draft use domain-separated Poseidon2 field digests,
canonically encoded as big-endian field bytes; this is an explicit exception to @sec-vocab's
SHA-256 rule for these profile commitments only. Request, plan and result digests keep their
specified algorithms. The method must identify the internal profile and exact byte encoding
in its parameters before wire use.

The snapshot digest is `P(SNAPSHOT, list.enc, purpose.enc, bitLength, D, root)`, where `D` is
the actual depth of the snapshot's bit tree, bounded by the compiled maximum. Unused path
siblings are zero. The current query program admits one status entry per credential and
refuses larger counts. A status leaf is `P(STATUS_LEAF, bit, 0)`, with `bit` restricted
to zero or one; internal nodes remain `P(left, right)`. `P` is the length-bound Poseidon2 hash.
The distinct status-leaf tag and arity separate leaves from other envelope hash inputs,
including internal nodes. The draft tags are `SNAPSHOT = 0x5643515f45534e50` and `STATUS_LEAF =
0x5643515f45534c46`.

== Deterministic policy roots

The accepted-snapshot set and trust set use the same canonical set-tree algorithm. A snapshot
member is the field digest specified above. A trust member is `P(KEY_SET_LEAF, issuer.enc,
verificationMethod.enc, P(SUITE_ID, key.x, key.y), assertionMethod.enc)`. `KEY_SET_LEAF =
0x5643515f454b4559`; `SUITE_ID` and RDF term encodings are those of
`schnorr-poseidon2-merkle-2026`. `assertionMethod` is the exact IRI
`https://w3id.org/security#assertionMethod`. This binds the issuer IRI, method, authorized
assertion use, suite and both key coordinates. All identifiers preserve their RDF spelling.

Encode each member as its canonical unsigned field value in exactly thirty-two big-endian bytes,
with no modular reduction. Sort those byte strings in ascending lexicographic order and collapse
byte-identical duplicates. A member equal to the zero field value MUST be refused. An enabled
policy set MUST be nonempty. Let `n` be its unique member count and choose the least depth `d`
such that `2^d >= n`, including depth zero for a singleton. Put members in sorted order in the
first `n` leaves; fill every remaining leaf up to `2^d` with the zero field value. Reduce
adjacent pairs left to right with `P(left, right)` until one root remains. Larger compilation
capacity adds no levels to this tree. There is no separate leaf rehash after the member digest
and no extra root wrapper. A computed zero root MUST be refused; zero is reserved for a publicly
disabled policy. The verifier computes both set roots and their minimal depths in Rust as specified
by the stored policy and the checked evidence above. Roots and depths enter the circuit as public inputs.

A membership path has the compiled maximum number of siblings, from the leaf upward. Only the
first `d` levels enter the root hash, using directions from the member's zero-based index. Every
sibling and index bit above that public depth MUST be zero. The public depth MUST NOT exceed the
compiled maximum. The circuit refuses a leaf opened one level too shallow or too deep for the
accepted root. Root construction and sorting never run in a generated circuit. Thus different
enumerations or duplicate listings of the same set give the same root for every verifier. This
set-tree depth is distinct from the status-bit-tree depth `D` inside a snapshot digest.

#strong[Source snapshots, retrieved 2026-11-13:]
#link("https://raw.githubusercontent.com/w3c/vc-data-model/main/index.html")[VC Data Model,
Validity Period, Status and confidenceMethod extension];
#link("https://raw.githubusercontent.com/w3c/vc-bitstring-status-list/main/index.html")[Bitstring
Status List, entry model, validation and bitstring encoding];
#link("https://raw.githubusercontent.com/w3c/vc-confidence-method/main/index.html")[VC Confidence
Method, Data Model and Cryptographic Key]. These are editor sources as retrieved on that
date, not assertions that their current drafts are Recommendations.

A holder service SHOULD assess cumulative disclosure before answering another question,
including a repeated question with a different filter, time or dataset. Comparing answers can
reveal individual facts even if each answer is small. A service SHOULD apply a consent and
query-history policy across verifier identities and refuse questions exceeding that policy;
fresh challenges and zero-knowledge proofs do not enforce that policy. This draft specifies that
policy boundary without claiming an implemented holder-service hook.

A fresh presentation salt and private credential roots avoid repeating a dataset identifier for
holder-chosen datasets. A reused salt, an agreed input commitment, revealed signatures,
query-selected identifiers, distinctive results and public policy or capacity choices can still
link presentations. Hidden membership establishes an authorized issuer without publishing its
selected key; a singleton trust set or a query pin can itself identify it. Domain binding limits
where a presentation verifies; it does not prevent parties comparing results they already
received. These statements are disclosure limits, not an external audit or an assurance of
unlinkability.

= References <sec-refs>

#references((
  ("RFC8785", [Rundgren, A.; Jordan, B.; Erdtman, S. #emph[JSON Canonicalization Scheme
    (JCS)]. RFC 8785, June 2020. https://www.rfc-editor.org/rfc/rfc8785.]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017.]),
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
  ("SPARQL12-QUERY", [Hartig, O.; Seaborne, A.; Taelman, R.; Williams, G.; Pellissier Tanon, T.
    (eds). #emph[SPARQL 1.2 Query Language]. W3C Working Draft, 8 October 2026.
    https://www.w3.org/TR/sparql12-query/.]),
  ("SPARQL12-RESULTS-JSON", [Seaborne, A.; Taelman, R.; Williams, G.; Pellissier Tanon, T.
    (eds). #emph[SPARQL 1.2 Query Results JSON Format]. W3C Working Draft, 13 August 2026.
    https://www.w3.org/TR/sparql12-results-json/.]),
  ("RDF12-CONCEPTS", [Kellogg, G.; Hartig, O.; Champin, P.-A.; Seaborne, A. (eds).
    #emph[RDF 1.2 Concepts and Abstract Data Model]. W3C Candidate Recommendation Snapshot,
    7 April 2026. https://www.w3.org/TR/rdf12-concepts/.]),
  ("RDF12-SEMANTICS", [Patel-Schneider, P.; Arndt, D.; Franconi, E. (eds). #emph[RDF 1.2
    Semantics]. W3C Candidate Recommendation Draft, 24 September 2026.
    https://www.w3.org/TR/rdf12-semantics/.]),
  ("JSON-LD11", [Kellogg, G.; Champin, P.-A.; Longley, D. (eds). #emph[JSON-LD 1.1]. W3C
    Recommendation, 16 July 2020. https://www.w3.org/TR/json-ld11/.]),
  ("RDF-CANON", [Longley, D.; Kellogg, G.; Yamamoto, D. (eds). #emph[RDF Dataset
    Canonicalization]. W3C Recommendation, 21 May 2024. https://www.w3.org/TR/rdf-canon/.]),
  ("VC-DATA-MODEL-2.0", [Sporny, M.; Thibodeau Jr, T.; Herman, I.; Cohen, G.; Jones, M. B.
    (eds). #emph[Verifiable Credentials Data Model v2.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/vc-data-model-2.0/.]),
  ("VC-DATA-INTEGRITY", [Sporny, M.; Thibodeau Jr, T.; Herman, I.; Longley, D.; Bernstein, G.
    (eds). #emph[Verifiable Credential Data Integrity 1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/vc-data-integrity/.]),
  ("CID", [Sporny, M.; et al. (eds). #emph[Controlled Identifiers v1.0]. W3C Recommendation,
    15 May 2025. https://www.w3.org/TR/cid-1.0/.]),
  ("VC-DI-BBS", [Sporny, M.; Longley, D.; et al. (eds). #emph[Data Integrity BBS Cryptosuites
    v1.0]. W3C. https://www.w3.org/TR/vc-di-bbs/.]),
  ("VC-DI-ECDSA", [Sporny, M.; Longley, D.; et al. (eds). #emph[Data Integrity ECDSA
    Cryptosuites v1.0]. W3C Recommendation, 15 May 2025. https://www.w3.org/TR/vc-di-ecdsa/.]),
  ("VC-DI-EDDSA", [Sporny, M.; Longley, D.; et al. (eds). #emph[Data Integrity EdDSA
    Cryptosuites v1.0]. W3C Recommendation, 15 May 2025. https://www.w3.org/TR/vc-di-eddsa/.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 2026. Published on this site as
    `zk-merkle-cryptosuite`.]),
))
