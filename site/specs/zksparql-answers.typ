// SPARQL query answers over verifiable credentials: the query request a verifier service
// sends, the answer presentation a holder service returns, the issuance profiles that turn a
// secured credential into an RDF graph, the statement an answer presentation asserts, and the
// verifier's procedure. Proof methods are specified in their own documents.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "SPARQL Query Answers over Verifiable Credentials")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")
#show heading: heading-anchor
#show table: set par(justify: false)
#set table(align: left)

// A stable requirement identifier, rendered at the normative statement that carries it.
#let rid(id) = context {
  let label-text = "[" + id + "]"
  if target() == "html" {
    html.elem("span", attrs: (class: "req-id", id: "req-" + lower(id)))[#label-text]
  } else {
    text(size: 8pt, weight: "bold", fill: rgb("#555"))[#label-text]
  }
}

// A reference to a requirement identifier.
#let rref(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "req-ref", href: "#req-" + lower(id)))[#id]
  } else { text(id) }
}

// An open issue (W3C style). Local fallback with the look of `note`, until `_lib/spec.typ`
// provides `issue`.
#let issue(n, body) = context {
  if target() == "html" {
    html.elem("aside", attrs: (class: "note issue", id: "issue-" + str(n)))[
      #html.elem("span", attrs: (class: "note-title"))[Issue #n]
      #body
    ]
  } else {
    block(width: 100%, inset: 8pt, radius: 3pt, stroke: (left: 3pt + rgb("#c80")), fill: rgb("#fff8ec"))[
      #strong[Issue #n.] #body
    ]
  }
}

#spec-head()

#intro-section("abstract", "Abstract")[
  This specification defines how a verifier asks, in a query request, a SPARQL query about a
  holder's verifiable credentials, and how the holder returns, in an answer presentation, the
  result with a proof that the result is an answer over credentials that meet the verifier's
  conditions. The specification also defines
  the conversion of a secured credential to the RDF graph that the query reads, the dataset
  built from those graphs, the statement that a presentation asserts, and the verifier's
  procedure. A proof method, identified by an IRI, produces and verifies the proof, as a
  cryptosuite does for Data Integrity. A proof method either keeps the credentials with the
  holder and proves the answer, in zero knowledge or by attestation, or discloses the
  credentials to the verifier.
]

#sotd()

This document is written as a proposal that a W3C working group on verifiable credentials
or on trust can take up, and it has no standing at W3C. In the Merkle-root cryptosuites
#cite("ZK-MERKLE-CRYPTOSUITE"), one family of securing mechanisms, the issuer signs the roots
of hash trees over a credential's quads.

The implementations of this specification in the sparq repository are research prototypes
that have had no external audit.

Four documents that this draft depends on are in progress at W3C: SPARQL 1.2
#cite("SPARQL12-QUERY"), RDF 1.2 #cite("RDF12-CONCEPTS"), Verifiable Credential Confidence
Methods #cite("VC-CONFIDENCE-METHOD"), which holder binding uses, and the BBS cryptosuites
#cite("VC-DI-BBS"). Four features are at risk: the CONSTRUCT query form, the holder binding
check, the `bbs-2023` cryptosuite in the selective-disclosure profile and the profile
`vcq:JoseCose`. This draft has six open issues, Issue 1 to Issue 6.

Before release, the sparq project registers the `w3id.org` redirect for the vocabulary and
the context, completes the vocabulary and context files (@sec-vocab-defs), publishes the test
vectors of @sec-vectors, and asks for the presentation proof (@sec-presentation-proof) to be
listed in the Verifiable Credential Extensions registry, as #cite("VC-DATA-MODEL-2.0")
recommends for securing mechanisms.

= Introduction <sec-intro>

== Overview <sec-overview>

This section is non-normative.

In an exchange of verifiable credentials #cite("VC-DATA-MODEL-2.0"), a holder shows a verifier
whole credentials or selected claims. A venue that admits adults needs one fact from a
visitor's driving licence: whether its date of birth lies at least eighteen years back.

Example 1: the venue's question as a SPARQL query #cite("SPARQL12-QUERY").

```sparql
PREFIX cred: <https://www.w3.org/2018/credentials#>
PREFIX ex:   <https://licensing.example/terms#>
PREFIX xsd:  <http://www.w3.org/2001/XMLSchema#>
PREFIX vcq:  <https://w3id.org/sparq/vcq#>
ASK {
  GRAPH ?licence {
    ?root a cred:VerifiableCredential, ex:DrivingLicence ;
          cred:credentialSubject ?person .
    ?person ex:dateOfBirth ?born .
  }
  GRAPH vcq:verifiedIssuers { ?licence vcq:verifiedIssuer <https://licensing.example/> . }
  FILTER (?born <= "2008-12-13T00:00:00Z"^^xsd:dateTime)
}
```

The first pattern finds a driving licence and a date of birth of its subject in one
credential, which the query reads as a named RDF graph. The second pattern requires that the
licensing authority issued that credential.

+ The venue's software, the verifier service, stores and sends a query request, a document
  with the query and the conditions on an answer, such as the accepted issuer keys and proof
  methods.
+ The visitor's software, the holder service, converts the credentials it chooses to RDF
  graphs, evaluates the query over them, has an accepted proof method prove the result, and
  returns both in an answer presentation.
+ The verifier service checks the presentation against its stored request and accepts the
  result at most once.

A zero-knowledge proof convinces the verifier, up to an error probability that its proof
method declares, that the statement of @sec-statement holds, and exposes about the
credentials only what that method declares. An attestation is a signed report by a
hardware-protected environment that it ran the evaluation. A disclosure method sends the
credentials, and the verifier evaluates the query itself.

An accepted `true` tells the venue that a driving licence, secured by a key that it lists
for the authority, states such a date of birth for its subject (@sec-sec-established).

== Terminology <sec-terminology>

- From #cite("VC-DATA-MODEL-2.0"): _verifiable credential_ (shortened to _credential_),
  _verifiable presentation_, _issuer_, _holder_, _verifier_, _claim_, _credential subject_,
  _validity period_ and _securing mechanism_.
- From #cite("VC-DATA-INTEGRITY"): _cryptosuite_, _verification method_ and _proof purpose_.
- From #cite("CID"): _controlled identifier document_, _Multikey_, _assertion method_ and
  _multibase_.
- From #cite("RDF12-CONCEPTS") and #cite("RDF12-SEMANTICS"): _RDF dataset_, _default graph_,
  _named graph_, _graph name_, _IRI_, _literal_, _blank node_, _triple_, _triple term_ and
  _RDF merge_.
- From #cite("SPARQL12-QUERY"): _query form_, _graph pattern_, _solution mapping_ (shortened
  to _solution_) and _solution sequence_.
- From #cite("RDF-CANON"): _canonical N-Quads_.

A _quad_ is a triple together with the graph that holds it, which is the default graph or a
named graph.

/ #dfn[query], #dfn[result]: The SPARQL text that a verifier asks, written $Q$, and what it
  returns, written $R$: a solution sequence, a boolean or an RDF graph.
/ #dfn[query request]: A resource of type `vcq:QueryRequest` that carries a query and the
  conditions on an answer to it (@sec-request).
/ #dfn[issuer proof]: The data with which a securing mechanism lets a party check that an
  issuer secured a credential or a view, such as a Data Integrity proof or the signature of
  a JOSE or COSE envelope. The #dfn[issuer signature] is the signature under the issuer's
  key that it carries or shows knowledge of.
/ #dfn[signed message]: The bytes that a securing mechanism gives to its signature algorithm
  for a credential.
/ #dfn[issuance profile]: For one securing mechanism, the algorithm that checks the issuer
  proof of a secured credential (@sec-issuance). It returns the #dfn[credential graph],
  which is the RDF graph of the credential's claims and metadata, and the
  #dfn[issuer record], which holds values about the issuer proof.
/ #dfn[view]: A subgraph of a credential graph that an issuer proof authenticates on its
  own. A #dfn[secured view] is the document in which a selective-disclosure mechanism
  carries a view with that issuer proof.
/ #dfn[issuer policy]: The part of a query request that says which keys are acceptable as
  issuer keys (@sec-trust). It consists of #dfn[trust requirements].
/ #dfn[authorization set]: A set of entries, each with an issuer's IRI, a verification
  method's IRI, a public key and the issuance profiles accepted for that key.
/ #dfn[resolved policy]: What the algorithm of @sec-alg-policy derives from an issuer policy:
  an authorization set, or the value _open_.
/ #dfn[issuer decision]: Under open issuers, the verifier's decision on the issuers that a
  presentation names (@sec-issuer-auth).
/ #dfn[input dataset]: The RDF dataset that the query is evaluated over, written $D$, built
  from the credential graphs (@sec-input).
/ #dfn[signature mode]: One of hidden, revealed and disclosed, which say who checks the issuer
  proofs (@sec-modes).
/ #dfn[credential check]: One of four conditions that a request can require of every
  credential: holder binding, status, validity and freshness (@sec-credential-checks).
/ #dfn[result kind]: An #dfn[exact answer], which is an answer over whole credentials, or a
  #dfn[contained result], which is an answer over views that extends to the whole
  credentials (@sec-answers).
/ #dfn[statement], #dfn[witness]: The record of public values, written $x$, and the holder's
  values, written $w$, that the relation of @sec-statement connects.
/ #dfn[proof method]: A scheme, identified by an IRI, that produces and verifies a proof that
  a statement has a witness (@sec-methods).
/ #dfn[method proof]: The bytes that a proof method produces for one statement.
/ #dfn[presentation proof]: A node of type `vcq:QueryAnswerProof` that names a proof method
  and carries a method proof (@sec-presentation-proof).
/ #dfn[answer presentation]: A verifiable presentation of type `vcq:QueryAnswerPresentation`
  that carries the result of a query request's query and is secured by a presentation proof
  (@sec-presentation).
/ #dfn[verifier service]: The software that creates and stores query requests for a verifier
  and verifies the answer presentations returned for them.
/ #dfn[holder service]: The software that answers query requests for a holder.
/ #dfn[stored request]: The bytes of a query request as the verifier service keeps them.
/ #dfn[request digest]: The SHA-256 digest of the canonical N-Quads of a query request,
  written $h$ (@sec-alg-digest).
/ #dfn[dataset commitment]: A digest, written $k$, that a proof method computes from the
  sequence $C$, such that another sequence with the same digest gives a collision of the
  method's hash. A random #dfn[salt] $s$ that the verifier lacks keeps it from testing a
  guessed dataset against the digest.
/ #dfn[in-proof hash]: The hash function with which a proof method computes the digests
  that its own specification constructs, such as its dataset commitment, named by an
  identifier of @sec-in-proof-hash.
/ #dfn[refuse], #dfn[reject]: A holder service or a proof method refuses, and a verifier
  service rejects, when its processing ends with an error of @sec-errors. An
  #dfn[accepted presentation] is one for which @sec-alg-verify returns `verified` true.

Symbols: $C = (c_0, ..., c_(n-1))$ is the sequence of secured credentials or secured views
over which a proof method evaluates the query (Definition 1), with $n >= 0$. Prefixes:

#table(
  columns: (auto, 1fr),
  table.header[Prefix][Namespace IRI],
  [`vcq:`], [`https://w3id.org/sparq/vcq#`],
  [`cred:`], [`https://www.w3.org/2018/credentials#`],
  [`sec:`], [`https://w3id.org/security#`],
  [`status:`], [`https://www.w3.org/ns/credentials/status#`],
  [`xsd:`], [`http://www.w3.org/2001/XMLSchema#`],
  [`rdf:`], [`http://www.w3.org/1999/02/22-rdf-syntax-ns#`],
)

== Conformance <sec-conformance>

The Abstract, the Status of This Document, the sections marked as non-normative, and all
examples, notes and issues in this specification are non-normative. Everything else in this
specification is normative.

The key words #strong[MAY], #strong[MUST], #strong[MUST NOT], #strong[OPTIONAL],
#strong[REQUIRED], #strong[SHOULD] and #strong[SHOULD NOT] in this document are to be
interpreted as described in BCP 14 #cite("RFC2119") #cite("RFC8174") when, and only when, they
appear in all capitals, as shown here.

Each requirement is a passage with BCP 14 key words that begins with its identifier, of the
form `VCQ-<group>-<n>`, in brackets. A product of one of the following classes conforms when
it meets every requirement that @sec-req-index assigns to its class.

/ Conforming query request (QR), conforming answer presentation (AP): JSON-LD documents.
/ Conforming verifier service (V), conforming holder service (H): Software.
/ Conforming proof method specification (M): A specification of one proof method. An
  implementation conforms to that specification (@sec-method-conformance).
/ Conforming issuance profile specification (IP): Another specification that defines an
  issuance profile (@sec-profile-registry).
/ Conforming vocabulary publication (VO): The vocabulary and context files of
  @sec-vocab-defs, as served, in this and every later version.

An issuer is bound by the specification of its securing mechanism alone.

#rid("VCQ-CNF-1")
A service #strong[MUST] implement at least one combination of a proof method, an issuance
profile, a form of issuer policy and a signature mode that it can use together. A claim that
a service conforms #strong[MUST] list the combinations that the service implements, with the
credential checks and query forms, and say whether it implements the agreed dataset
commitment.

#rid("VCQ-CNF-2")
A holder service #strong[MUST] refuse a request, and a verifier service #strong[MUST] reject
a presentation, that none of its combinations covers.

Another specification extends this one with a proof method or an issuance profile under a
new IRI, or with a form of issuer policy or a credential check under new terms and a new
context URL.

#rid("VCQ-CNF-3")
The context URL identifies the version of a query request and of an answer presentation. A
vocabulary publication #strong[MUST] keep the meaning of every term that a context URL
defines, and a later version that changes a meaning #strong[MUST] define a new term or a new
context URL for it.

= Data Model <sec-data-model>

== Serialization and common rules <sec-common>

A query request is an RDF graph, and an answer presentation is an RDF dataset
(@sec-presentation-graph), with the terms of @sec-vocab-defs. Each is serialized as a
JSON-LD 1.1 document #cite("JSON-LD11") in compacted form. A query request has the media type
`application/ld+json`. An answer presentation has the media type `application/vp`
#cite("VC-DATA-MODEL-2.0").

#rid("VCQ-DOC-1")
A document #strong[MUST] be JSON #cite("RFC8259") encoded as UTF-8, in which every object has
pairwise different member names and every number is an integer of magnitude at most
$2^53 - 1$. A receiver #strong[MUST] refuse or reject a document that breaks this rule
before it processes the document further.

#rid("VCQ-DOC-2")
The value of `@context` in a query request #strong[MUST] be the string
`https://w3id.org/sparq/vcq/v1`. In an answer presentation it #strong[MUST] be the array of
`https://www.w3.org/ns/credentials/v2` and `https://w3id.org/sparq/vcq/v1`, in that order. A
document #strong[MUST] have `@context` as a member of its top object and nowhere else.

#rid("VCQ-DOC-3")
A service #strong[MUST] process a document with its own copies of the two contexts, whose
SHA-256 digests are those of @sec-vocab-defs. It #strong[MUST NOT] retrieve a context from
the network.

#rid("VCQ-DOC-4")
Every member name of a document #strong[MUST] be `@context` or a term that the two contexts
define, and a receiver #strong[MUST] refuse or reject a document with any other member name,
which can state a condition that the sender relies on. The JSON values of `result` and `parameters`
are exempt, and so is the value of `resultGraph`, in which each property and type is an
absolute IRI.

#rid("VCQ-DOC-5")
The conversion of a JSON-LD document to RDF is #dfn[lossless] when expansion
#cite("JSON-LD11-API") drops nothing from the document as received. Outside the values that
the context types as `@json`, every member name is a keyword or expands to an absolute IRI,
every type is `@json` or expands to an absolute IRI, every other IRI is absolute after
expansion, no member is null, and no value has a base direction. A query request and an
answer presentation #strong[MUST] convert losslessly, and a receiver #strong[MUST] refuse or
reject a document that fails this test #cite("VC-DATA-INTEGRITY").

#rid("VCQ-DOC-6")
A document #strong[MUST] give every array at least one element, except inside the
JSON values of `result` and `parameters` and inside `resultGraph`. #rid("VCQ-DOC-7")
A receiver #strong[MUST] refuse or reject a document that has an empty array elsewhere.

#rid("VCQ-DOC-8")
A byte string in a property that this specification defines #strong[MUST] be the multibase
#cite("CID") encoding with the prefix `u`, which is base64url without padding, with the
unused bits of the last character set to zero. Its RDF datatype is `sec:multibase`. A
`publicKeyMultibase` value keeps the encoding of its Multikey.

#rid("VCQ-DOC-9")
A digest that this specification defines #strong[MUST] be computed with SHA-256
#cite("FIPS180-4") and is 32 bytes before encoding. A proof method computes the digests
that its specification lists under #rref("VCQ-HASH-1") with its in-proof hash.

#rid("VCQ-DOC-10")
A time #strong[MUST] have the lexical form of `xsd:dateTimeStamp` #cite("XMLSCHEMA11-2"),
which includes a time zone. A service compares two times as instants.

#rid("VCQ-DOC-11")
A service #strong[MUST] compare two strings, and two IRIs, as sequences of Unicode code
points without normalizing either. Two language tags are equal when they are equal after
mapping ASCII letters to lower case #cite("BCP47").

#rid("VCQ-DOC-12")
The lexical form of an `rdf:JSON` literal #strong[MUST] be the serialization of its JSON value
under the JSON Canonicalization Scheme (JCS) #cite("RFC8785").

#rid("VCQ-DOC-13")
A document #strong[MUST] write each property once, as the member named by its term, with a
value of the JSON kind that Tables 1 and 3 give. A list is a JSON array, also when it has
one element. The order of its elements carries no meaning, and they #strong[MUST] be
pairwise different, except in the `issuer` of `holderBinding` (#rref("VCQ-REQ-21")). The
algorithms of @sec-algorithms read a document as this map from terms to values.

== Query request <sec-request>

#rid("VCQ-REQ-1")
A query request #strong[MUST] have the properties that Table 1 marks REQUIRED, each once, and
#strong[MAY] have those it marks OPTIONAL.

#table(
  columns: (1.5fr, 1.1fr, 1.1fr, 2.2fr),
  table.header[JSON-LD term][Value][Level][Meaning],
  [`type`], [`QueryRequest`], [REQUIRED], [The type.],
  [`id`], [IRI], [OPTIONAL], [An absolute IRI that identifies the request.],
  [`query`], [string], [REQUIRED], [The query (@sec-query).],
  [`trustedIssuers`], [list of objects], [REQUIRED], [The issuer policy (@sec-trust).],
  [`cryptosuite`], [list of strings], [REQUIRED for the profiles that @sec-accepted-securing
    names], [The accepted cryptosuites.],
  [`signatureMode`], [list of IRIs], [REQUIRED], [The accepted signature modes
    (@sec-accepted-securing).],
  [`reuseMode`], [list of IRIs], [OPTIONAL], [The accepted credential reuse modes
    (@sec-reuse).],
  [`proofMethod`], [list of objects], [REQUIRED], [The accepted proof methods (@sec-entries).],
  [`maxPresentationBytes`, `maxResultSize`], [integers], [REQUIRED], [The two bounds
    (@sec-bounds).],
  [`challenge`, `domain`], [strings], [REQUIRED], [@sec-replay-props.],
  [`validFrom`, `validUntil`], [times], [REQUIRED], [The validity window
    (@sec-replay-props).],
  [`inputCommitment`], [byte string], [OPTIONAL], [An agreed dataset commitment
    (@sec-agreed).],
  [`holderBinding`, `statusPolicy`, `validityTime`, `earliestCreated`], [see
    @sec-check-props], [OPTIONAL], [The credential checks.],
)

Table 1: the properties of a query request.

#rid("VCQ-REQ-2")
A verifier service #strong[MUST] keep the bytes of each query request that it sends until the
request's validity window has ended.

=== Query <sec-query>

#rid("VCQ-REQ-3")
The value of `query` #strong[MUST] be the SPARQL text of the query.

#rid("VCQ-REQ-4")
The query #strong[MUST] be a SPARQL 1.2 query #cite("SPARQL12-QUERY") of the form SELECT, ASK
or CONSTRUCT. It is evaluated under simple entailment, so a pattern matches only triples that
the dataset holds.

#rid("VCQ-REQ-5")
The query #strong[MUST] be self-contained: each IRI in it is absolute or is resolved by a
`BASE` declaration in the query text.

#rid("VCQ-REQ-6")
The query #strong[MUST] read the input dataset alone. It #strong[MUST NOT] contain `FROM`,
`FROM NAMED` or `SERVICE`, which read other data. It #strong[MUST NOT] contain `NOW`, `RAND`,
`UUID`, `STRUUID` or `BNODE` without an argument, whose values differ between evaluations.

=== Issuer policy <sec-trust>

The issuer policy consists of one or more trust requirements, which are objects whose type
says where the issuer keys come from.

#rid("VCQ-REQ-7")
Every trust requirement of a request #strong[MUST] have one type, which is
`TrustListReference`, `OpenIssuers` or `IssuerKeys`, and all trust requirements of one request
#strong[MUST] have the same type. The type gives the #dfn[form] of the issuer policy.

#table(
  columns: (1fr, 3fr),
  table.header[Form][Source of the issuer keys],
  [#dfn[Trust-list reference]], [A list that the request identifies by a URL and by the
    digest of its bytes, and that the presentation carries],
  [#dfn[Open issuers]], [The presentation, which discloses each credential's issuer and key
    for the issuer decision],
  [#dfn[Listed keys]], [The request, which lists issuers with their verification methods and
    keys],
)

Table 2: the three forms of issuer policy.

#rid("VCQ-REQ-8")
A request with a trust-list reference #strong[MUST] have exactly one trust requirement. It
#strong[MUST] have `trustListUrl`, an absolute `http` or `https` URL, and `trustListDigest`,
the SHA-256 digest of the list's exact bytes as a byte string.

#rid("VCQ-REQ-9")
A request with open issuers #strong[MUST] have exactly one trust requirement. Its
`signatureMode` #strong[MUST] be the single value `revealed`.

#rid("VCQ-REQ-10")
Each trust requirement of the listed-keys form #strong[MUST] have `issuer`, an IRI, and
`verificationMethod`, a list of one or more objects of type `Multikey` with `id`, `controller`
and `publicKeyMultibase`. Within one request, two such objects with the same `id`
#strong[MUST] have the same `publicKeyMultibase` and belong to trust requirements with the
same `issuer`. By listing a key, the verifier accepts it as an assertion method of that
issuer.

=== Securing mechanisms, cryptosuites and signature modes <sec-accepted-securing>

#rid("VCQ-REQ-11")
Each trust requirement #strong[MUST] have `securingMechanism`, a list of one or more IRIs of
issuance profiles. A profile of Table 4 is named by its term, and a profile that another
specification defines is named by its absolute IRI.

#rid("VCQ-REQ-12")
A request #strong[MUST] have `cryptosuite` when one of its trust requirements names a profile
whose identifiers are cryptosuite names (Table 4). Its value #strong[MUST] be a list of one
or more cryptosuite names.

#rid("VCQ-REQ-13")
The value of `signatureMode` #strong[MUST] be a list of one or more of `hidden`, `revealed`
and `disclosed` (@sec-modes).

=== Credential reuse modes <sec-reuse>

A #dfn[credential reuse mode] says how a presentation proves the credentials that it uses.
In #dfn[fresh proof] mode (`vcq:freshProof`), each presentation performs the checks of its
credentials that its signature mode assigns (@sec-modes), and no proof cached from another
presentation stands in for one of those checks. The modes `vcq:linkedReuse` and
`vcq:unlinkedReuse` are registered names that a later version defines (Issue 6).

#rid("VCQ-REQ-24")
The value of `reuseMode` #strong[MUST] be a list of one or more of `freshProof`,
`linkedReuse` and `unlinkedReuse`, and under this version it #strong[MUST] contain
`freshProof`. A request without `reuseMode` accepts fresh proof mode alone.

#rid("VCQ-PRE-11")
An answer presentation #strong[MUST] have `reuseMode` exactly when its request has
`reuseMode`, with a mode that the request lists. Under this version that mode #strong[MUST] be
`freshProof`, and a holder service #strong[MUST NOT] select another mode.

#issue(6)[
  The two reserved modes let a holder reuse a cached proof of each credential across
  presentations. Under `linkedReuse` the values of the cached proof recur across
  presentations, as the issuer signatures and signed messages of revealed mode do. Under
  `unlinkedReuse` the method proof would check the cached proofs inside it, and whether that
  costs less than proving each credential afresh is open. A later version that defines both
  modes closes this issue.
]

=== Proof method entries <sec-entries>

A #dfn[proof method entry] names a proof method and #dfn[pins] the #dfn[verification key] and the parameters with which the verifier
will verify a method proof.

An issuer's key verifies an issuer signature, and a holder key signs the request digest for
holder binding. A verification key is the public value against which `Verify` checks a
method proof. For a zero-knowledge method it is derived from the program, often called a
circuit, that checks the credentials and evaluates the query, and in some proof systems
from a setup, public data that a ceremony or a public procedure produces once. For an
attestation method it holds the measurement, a digest of the program that the hardware
reports. A method whose `Verify` evaluates the query over disclosed credentials has an empty
key.

#rid("VCQ-REQ-14")
A request #strong[MUST] have one or more proof method entries. Each entry #strong[MUST] have
`method`, the IRI of a proof method, `verificationKey`, a byte string, and `parameters`, a
JSON object. The proof method's specification defines the content of the last two. Each
method IRI #strong[MUST] occur in at most one entry of a request.

The #dfn[request limits] of an entry are the exact limits that the method applies to this
request, such as a maximum number of credentials. An entry's `parameters` carry the request
limits that the method version leaves open and name the accepted configurations
(@sec-method-id). They are an empty object where the method version fixes both.

#rid("VCQ-REQ-15")
A verifier service #strong[MUST] send a request only after the algorithm of
@sec-alg-validate has returned for its bytes. It #strong[MUST] list an entry only after the
algorithm of @sec-alg-admit has returned ok for the entry and the request.

=== Bounds <sec-bounds>

#rid("VCQ-REQ-16")
The two #dfn[bounds] `maxPresentationBytes` and `maxResultSize` #strong[MUST] be non-negative
integers. The first bounds the number of bytes of the answer presentation. The second bounds
the size of the result: the number of solutions of a SELECT result, the number of triples of
a CONSTRUCT result, and 1 for an ASK result.

=== Challenge, domain and validity window <sec-replay-props>

#rid("VCQ-REQ-17")
The #dfn[challenge], the value of `challenge`, #strong[MUST] be the multibase `u` encoding
of at least 16 bytes that the verifier service drew at random for this request alone.

#rid("VCQ-REQ-18")
The value of `domain` #strong[MUST] be a non-empty string that identifies the verifier
service that creates the request.

#rid("VCQ-REQ-19")
The value of `validFrom` #strong[MUST] be earlier than the value of `validUntil`. An instant
$t$ is inside the #dfn[validity window] of the request when `validFrom` $<= t <=$
`validUntil`.

=== Agreed dataset commitment <sec-agreed>

An #dfn[agreed dataset commitment] is a dataset commitment that the verifier and the holder
agree before the request, by means outside this specification, and that the request carries
as `inputCommitment`.

#rid("VCQ-REQ-20")
A request with `inputCommitment` #strong[MUST] list only entries of proof methods that prove
exact answers and that compute the commitment by the definition under which it was agreed.
Every request value that this computation reads (#rref("VCQ-STM-3")) #strong[MUST] equal the
value that the commitment was computed with. Where that computation depends on the signature
mode, the request #strong[MUST] list only modes under which it yields the agreed value. The holder service #strong[MUST] answer
over the credentials that the commitment fixes, with the salt it was computed with.

=== Credential checks <sec-check-props>

#rid("VCQ-REQ-21")
The value of `holderBinding` #strong[MUST] be an object. It #strong[MAY] have `issuer`, a
list of one or more issuer IRIs, read as a set. The check then applies to the credentials
of those issuers, and without `issuer` to every credential.

#rid("VCQ-REQ-22")
The value of `statusPolicy` #strong[MUST] be an object with `acceptedSnapshot`, a list of one
or more byte strings. Each is the digest of a status snapshot (@sec-credential-checks), as
the proof method defines that digest. The object #strong[MAY] have `allowMissingStatus`, a
boolean that counts as false when absent. A request with `statusPolicy` #strong[MUST] list
only entries of proof methods that share one definition of the digest.

#rid("VCQ-REQ-23")
The values of `validityTime` and `earliestCreated` #strong[MUST] be times (@sec-common).

== Answer presentation <sec-presentation>

#rid("VCQ-PRE-1")
An answer presentation #strong[MUST] have each property of Table 3 once under the condition
that the table states, and #strong[MUST] leave it out otherwise.

#table(
  columns: (1.3fr, 0.9fr, 1.8fr, 1fr),
  table.header[JSON-LD term][Value][Present][Condition checked by],
  [`type`], [list], [always: `VerifiablePresentation` and `QueryAnswerPresentation`],
    [@sec-alg-verify],
  [`requestDigest`], [byte string], [always: the request digest of the request answered],
    [@sec-alg-verify],
  [`inputCommitment`], [byte string], [always: the dataset commitment], [@sec-alg-verify],
  [`signatureMode`], [IRI], [always: one of the three modes], [@sec-alg-verify],
  [`reuseMode`], [IRI], [when the request has `reuseMode`: a mode that it lists
    (#rref("VCQ-PRE-11"))], [@sec-alg-verify],
  [`revealedSignature`], [list of records], [in revealed mode with at least one credential],
    [@sec-alg-records],
  [`trustListContent`], [byte string], [when the request has a trust-list reference: the
    exact bytes of the list], [@sec-alg-policy],
  [`result`], [JSON], [for a SELECT or ASK query], [@sec-alg-result],
  [`resultGraph`], [object], [for a CONSTRUCT query], [@sec-alg-result],
  [`proof`], [object], [always: the presentation proof], [@sec-alg-verify],
)

Table 3: the properties of an answer presentation.

=== Result <sec-result>

#rid("VCQ-PRE-2")
The result of a SELECT or ASK query #strong[MUST] be a SPARQL 1.2 Query Results JSON document
#cite("SPARQL12-RESULTS-JSON") in the canonical form of @sec-canonical-result, carried as an
`rdf:JSON` literal in `result`.

#rid("VCQ-PRE-3")
The result of a CONSTRUCT query #strong[MUST] be carried as one RDF graph. The value of
`resultGraph` #strong[MUST] be one JSON object whose single member `@graph` is an array of
one or more JSON-LD node objects. That object is a named graph whose name is a blank node.

#rid("VCQ-PRE-4")
A service #strong[MUST] treat a blank node in a result as scoped to that result.

=== Revealed signature records <sec-revealed-records>

A #dfn[revealed signature record] carries, in revealed mode, the issuer signature and the
signed message of one credential with the identifiers needed to check them, taken from the
credential's issuer record (@sec-issuance-model).

#rid("VCQ-PRE-5")
In revealed mode an answer presentation over $n$ credentials #strong[MUST] have exactly $n$
records. Each record #strong[MUST] have:

- `credentialIndex`, an integer;
- `securingMechanism`, the issuer record's `profile`;
- `cryptosuite`, the issuer record's `identifier`;
- `verificationMethod`, the IRI of the issuer record's `verificationMethod` or, under open
  issuers, the object of #rref("VCQ-PRE-6")\;
- `signedMessage` and `signatureValue`, byte strings with the issuer record's values.

The values of `credentialIndex` #strong[MUST] be the integers from 0 to $n - 1$, each once,
and record $i$ describes credential $c_i$. Every two records #strong[MUST] differ in
`signedMessage`.

#rid("VCQ-PRE-6")
Under open issuers each record #strong[MUST] also have `issuer`, the issuer record's
`issuer`. Its `verificationMethod` #strong[MUST] then be an object of type `Multikey` whose
`id` is that IRI, whose `publicKeyMultibase` encodes the issuer record's `publicKey`, and
whose `controller` is the controller that the holder states for the key. Two records with
the same `id` #strong[MUST] have the same key and the same `issuer`.

#rid("VCQ-PRE-7")
The value of `signatureValue` #strong[MUST] be the issuer signature alone. Any further value
that the issuer proof carries, such as a salt, #strong[MUST] stay with the holder.

=== Presentation proof <sec-presentation-proof>

The presentation proof is an embedded securing mechanism in the sense of
#cite("VC-DATA-MODEL-2.0"), with the verification algorithm of @sec-alg-verify.

#rid("VCQ-PRE-8")
An answer presentation #strong[MUST] have exactly one `proof`, an object with exactly these
properties:

- `type`, with the value `QueryAnswerProof`;
- `proofPurpose`, with the value `queryAnswer` (`vcq:queryAnswer`);
- `proofMethod`, the IRI of the proof method used;
- `challenge` and `domain`, strings;
- `proofValue`, a byte string that holds the whole method proof in the encoding that the
  proof method defines.

#rid("VCQ-PRE-9")
A verifier service #strong[MUST] select the verification algorithm of this specification for
a presentation whose `proof` has the type `QueryAnswerProof`.

=== Presentation graph <sec-presentation-graph>

#rid("VCQ-PRE-10")
The RDF dataset of an answer presentation #strong[MUST] consist of exactly the following
quads, and a verifier service #strong[MUST] reject a presentation whose dataset holds any
other:

- in the default graph, the triples of one root, a blank node, with its two types and the
  properties of Table 3;
- in the default graph, the triples of one blank node per revealed signature record, and
  under open issuers those of each record's Multikey node, which its `id` identifies;
- one named graph, linked from the root by `sec:proof`, with the triples of one blank node,
  the presentation proof;
- for a CONSTRUCT query, one named graph, linked from the root by `vcq:resultGraph`, with the
  result's triples.

The two graph names are blank nodes. Apart from them, each blank node occurs in one graph
only.


= Issuance Profiles <sec-issuance>

== Model <sec-issuance-model>

An issuance profile checks the issuer proof of one secured credential and returns the
credential graph and the issuer record, whose items are:

- `issuer`, the issuer's IRI, and `verificationMethod`, the IRI of the verification method;
- `publicKey`, the key under which the issuer proof verified;
- `profile`, the profile's IRI, and `identifier`, the name of the cryptosuite or algorithm;
- `signedMessage` and `signatureValue`, for the profiles that define them (Table 4);
- `created` and `expires`, the instants that the issuer proof states for its creation and
  its expiry, each when it states one;
- `coverage`, which is `whole` when the issuer proof authenticates the entire credential
  graph and `view` when it authenticates a view.

#rid("VCQ-ISS-1")
A service or a proof method that reads a credential #strong[MUST] obtain its credential graph
and issuer record with the following algorithm, or with a procedure that returns the same
graph and record for every secured credential that the profile admits.

*Obtain Credential Graph.* Inputs: `profile` (the IRI of an issuance profile);
`securedCredential` (a byte sequence, with its media type where the profile reads one);
`keyFor` (a function from a verification method's IRI to a public key). Output:
`credentialGraph` and `issuerRecord`. Error: `CREDENTIAL_NOT_ADMITTED_ERROR`, which every
failing step raises.

+ Where `securedCredential` is a JSON document, parse it and require #rref("VCQ-DOC-1").
+ Run the steps of the profile with `keyFor`. They return the items of `issuerRecord` other
  than `issuer` and `profile`, and either `payload`, a map, or `quads`, an RDF dataset.
+ Run Convert Payload (@sec-conversion) from step 1 on `payload`, or from step 4 on `quads`.
  It returns `credentialGraph` and the issuer's IRI.
+ Set `issuerRecord.issuer` to that IRI and `issuerRecord.profile` to `profile`. Return
  `credentialGraph` and `issuerRecord`.

== From payload to credential graph <sec-conversion>

*Convert Payload.* Input: `payload` (a map) or `quads` (an RDF dataset), and the profile's
coverage. Output: `credentialGraph` and `issuer` (an IRI).

+ Require that the `@context` of `payload` is an array of strings whose first element is
  `https://www.w3.org/ns/credentials/v2`, and that the service holds a fixed copy of every
  context that the array names, within its limits on their number and size
  (#rref("VCQ-ALG-3")).
+ Convert `payload` to an RDF dataset with the `toRdf` method of #cite("JSON-LD11-API"),
  with these options: the document loader returns the service's fixed copies and retrieves
  nothing, `base` is null, `produceGeneralizedRdf` is false, and `rdfDirection` is unset.
+ Require that the conversion is lossless (#rref("VCQ-DOC-5")). Let `quads` be its output.
+ Require that `quads` consists of a default graph alone and that no triple in it has the
  predicate `vcq:verifiedIssuer`. Write every language tag in lower case
  (#rref("VCQ-DOC-11")).
+ Require that exactly one node of the graph has the type `cred:VerifiableCredential`. This
  node is the #dfn[credential root]. Require that it has exactly one value of `cred:issuer`,
  an IRI, and, where the coverage is `whole`, at least one value of
  `cred:credentialSubject`.
+ Return the default graph as `credentialGraph` and that IRI as `issuer`.

Under the profiles that sign RDF (Table 4), the issuer proof authenticates quads: all canonical N-Quads through one digest,
selected N-Quads one by one, or the leaves of hash trees. A proof method that starts from
those quads applies steps 4 to 6 to them (#rref("VCQ-ISS-1")), and its issuance link shows
that the issuer proof authenticates them (#rref("VCQ-ISS-4")).

== Profile registry <sec-profile-registry>

#table(
  columns: (1.5fr, 1.9fr, 0.6fr, 1.5fr, 0.7fr, 1fr),
  table.header[Profile][Securing mechanism and identifiers][Signs][Signed
    message][Coverage][Signature modes],
  [`vcq:DataIntegrityRdfc`], [Data Integrity proof with `eddsa-rdfc-2022` or
    `ecdsa-rdfc-2019`], [RDF], [The hash of the proof configuration followed by the hash of
    the canonical document], [whole], [hidden, revealed, disclosed],
  [`vcq:DataIntegrityJcs`], [Data Integrity proof with `eddsa-jcs-2022`], [JSON], [The same
    two hashes over JCS forms], [whole], [hidden, revealed, disclosed],
  [`vcq:DataIntegritySd`], [Derived proof of `ecdsa-sd-2023` or `bbs-2023`], [RDF],
    [Undefined], [view], [hidden, disclosed],
  [`vcq:JoseCose`], [`application/vc+jwt` or `application/vc+cose`. The identifier is the
    JOSE algorithm name.], [JSON], [Undefined], [whole], [hidden, disclosed],
  [`vcq:MerkleRoot`], [Data Integrity proof with a Merkle-root cryptosuite], [RDF], [The
    suite's salted message], [whole], [hidden, revealed, disclosed],
)

Table 4: the issuance profiles that this specification defines. The identifiers of the four
Data Integrity profiles are cryptosuite names.

#rid("VCQ-ISS-2")
A specification that defines a further issuance profile #strong[MUST] give it an IRI, state
each column of Table 4 for it, and define its steps in the form of @sec-profile-algorithms. The
steps return a payload for Convert Payload or, where the secured data has another format,
the quads of the credential graph, which then meet steps 4 to 6.

== Reserved profiles <sec-profile-sdjwtvc>

The IRIs `vcq:VcSdJwt` and `vcq:SdJwtVc` are reserved for future profiles (@sec-profile-algorithms).

#rid("VCQ-ISS-3")
A query request #strong[MUST NOT] name a reserved profile, and a service #strong[MUST] refuse
or reject a request that names one.

== What a profile establishes <sec-profile-establishes>

When Obtain Credential Graph returns, the issuer proof has verified under `publicKey`.
Under the assumptions of its cryptosuite or algorithm, and with the service's context copies
(@sec-sec-context), a party with the private key signed a message from which the credential
graph follows, or a graph that includes the view. The issuer policy (@sec-issuer-auth)
connects the key to an issuer. A profile establishes this authentication alone. Other validation under #cite("VC-DATA-MODEL-2.0") and the truth of the claims stay
with the verifier.

== Link between a proof method and a profile <sec-issuance-link>

#rid("VCQ-ISS-4")
A proof method #strong[MUST] show the following for every credential. The quads over which
it evaluates the query are the credential graph that the issuance profile returns for an
input whose issuer proof verifies, or a view of that graph. How the method shows this is its
#dfn[issuance link] for the profile. #rid("VCQ-ISS-5")
A proof method specification #strong[MUST] take the conversion of a credential to RDF from an
issuance profile.

#rid("VCQ-ISS-6")
A service that needs a key in the format of JOSE or COSE #strong[MUST] convert the Multikey
of an authorization-set entry as @sec-key-conversion says.

= Input Dataset, Answers and the Statement <sec-semantics>

== Input dataset <sec-input>

*Definition 1 (input dataset).* Let $C = (c_0, ..., c_(n-1))$ be secured credentials or
secured views, in the order that the proof method gives them (@sec-operations). For each
$c_i$ let $G_i$ be the graph that its issuance profile returns and $iota_i$ the issuer's IRI
in its issuer record. Let $G'_i$ be the image of $G_i$ under an injective renaming of its
blank nodes, such that $G'_i$ and $G'_j$ share no blank node for $i != j$. Let
$g_0, ..., g_(n-1)$ be pairwise distinct blank nodes that occur in no $G'_i$. The input
dataset $D$ of $C$ consists of:

- the default graph $G'_0 union ... union G'_(n-1)$, which is the RDF merge of the credential
  graphs;
- for each $i$, the named graph with graph name $g_i$ and graph $G'_i$;
- the #dfn[issuer graph], a named graph with the graph name `vcq:verifiedIssuers` that holds
  exactly the #dfn[verified-issuer triples] $(g_i, mono("vcq:verifiedIssuer"), iota_i)$.

For $n = 0$ the default graph and the issuer graph are empty.

#rid("VCQ-DAT-1")
A proof method #strong[MUST] evaluate the query over the input dataset of Definition 1. A
graph pattern outside `GRAPH` matches the default graph, and `GRAPH ?g` ranges over the
credential graphs and the issuer graph. A query addresses a credential graph through a
variable, because its name is a blank node. A proof method that leaves the issuer graph
unbuilt #strong[MUST] refuse a query that reads it.

#rid("VCQ-DAT-2")
The graph name $g_i$ #strong[MUST] be the value of the method's `GraphName` operation, a
function of the request, the entry and the index $i$.

#rid("VCQ-DAT-3")
The issuer graph #strong[MUST] hold exactly the verified-issuer triples. The object of each
such triple #strong[MUST] be the issuer's IRI with exactly the code points of the
credential's issuer record.

#rid("VCQ-DAT-4")
For an exact answer (@sec-answers), every $G_i$ #strong[MUST] be a whole credential graph,
including the triples that match no pattern of the query. A proof method #strong[MAY] read
fewer quads when its issuance link shows that they determine the answer over the whole
graphs.

#rid("VCQ-DAT-5")
The credentials in $C$ #strong[MUST] be pairwise different, and a proof method #strong[MUST]
show that they are. Two credentials are the same when their issuer records have equal
`issuer` values and their graphs have equal canonical N-Quads, whatever their profiles and
salts. For views, the credentials compared are those that the views are taken from.

The query decides which issuer the verifier believes for a claim, as the second pattern of
Example 1 does.

*Containment.* Let $sigma$ be an injective map from the blank nodes of a dataset $V$ to
those of a dataset $D'$, extended to all terms: it leaves IRIs and literals unchanged and
maps a triple term component by component. $D'$ #dfn[contains] $V$ under $sigma$ when
$sigma$ maps every triple of the default graph of $V$ into the default graph of $D'$, and
every triple of each named graph of $V$ with name $g$ into the named graph of $D'$ with name
$sigma(g)$, which $D'$ has for every named graph of $V$. The input dataset of pairwise
different credentials contains the input dataset of one view of each, in the same order,
under a map that keeps each graph name.

== Answers <sec-answers>

*Definition 2 (answer).* A result $R$ is an answer for $Q$ over a dataset when SPARQL 1.2
#cite("SPARQL12-QUERY") permits $R$ as the result of $Q$, solution modifiers included, with
that dataset as the active dataset, with the implicit timezone `Z` and with one extension.
The operators `=`, `!=`, `<`, `>`, `<=` and `>=` and `ORDER BY` compare two `xsd:date`
literals through `op:date-equal` and `op:date-less-than` #cite("XPATH-FUNCTIONS-31"). Two results
that differ in the labels of their blank nodes alone are the same answer.

*Definition 3 (exact answer).* An exact answer is an answer for $Q$ over the input dataset
of $C$ in which every $G_i$ is a whole credential graph.

*Definition 4 (contained result).* An answer $R$ for $Q$ over the input dataset $V$ of views
is a contained result when, for every dataset $D'$ that contains $V$ under a map $sigma$,
$sigma(R)$ is an answer for $Q$ over $D'$. Here $sigma(R)$ replaces every blank node of $R$
by its image.

*Definition 5 (monotone fragment).* A query is in the #dfn[monotone fragment] when the
translation of its graph pattern to the SPARQL algebra is a pattern $P$ of this grammar:

$ P ::= "BGP" | "Join"(P, P) | "Union"(P, P) | "Graph"(t, P) | "Filter"(e, P) | "Extend"(P, v, e) $

Here $t$ is an IRI or a variable, and the expression $e$ contains neither `EXISTS`,
`NOT EXISTS`, an aggregate nor `BNODE`.

*Lemma (monotonicity).* Let $P$ be a pattern of the monotone fragment, and let $D'$ contain
$V$ under $sigma$. For every solution $mu$ of $P$ over $V$, $sigma(mu)$ is a solution of $P$
over $D'$. @sec-lemma-proof gives the proof and its open issue.

#rid("VCQ-ANS-1")
The result of an answer presentation #strong[MUST] be an exact answer, or an answer over
views that meets the following condition. #rid("VCQ-ANS-2")
An answer over the input dataset $V$ of views #strong[MUST] be accepted only when the query
is in the monotone fragment and has one of two forms, each without a `VALUES` clause after its graph pattern. The first
is an ASK query without a solution modifier, with the result `true`. The second is
`SELECT DISTINCT` over variables or `*`, with the single solution modifier `LIMIT` $ell$
where $ell >= 1$, with a result of exactly $ell$ pairwise different solutions. By the lemma,
such an answer is a contained result, and so extends to the whole credentials that the
views are taken from (@sec-input).

#rid("VCQ-ANS-3")
A proof method that works over views #strong[MUST] prove contained results alone and
#strong[MUST] refuse a request that carries `inputCommitment`.

#rid("VCQ-ANS-4")
Where SPARQL permits more than one result, as for `LIMIT` without `ORDER BY`, a proof method
#strong[MAY] fix the choice, and then declares its rule (@sec-declaration).

#rid("VCQ-ANS-5")
When every answer for the query is larger than `maxResultSize` or than the request limits of
every entry allow, the holder service #strong[MUST] refuse the request.

#rid("VCQ-ANS-6")
A proof method #strong[MUST NOT] prove a result other than an answer in the sense of
Definition 2. Its specification #strong[MAY] declare a closed list of cases that the method
leaves unevaluated, such as an operator on a datatype outside its value spaces, an `IN`
whose operands `=` compares by value, or an intermediate result beyond a declared limit. In
each such case `Prove` #strong[MUST] refuse with `RESULT_NOT_PROVABLE_ERROR`.

== Issuer authentication <sec-issuer-auth>

#rid("VCQ-AUT-1")
A proof method #strong[MUST] establish the following for every credential in $C$, including
one that contributes no solution. Obtain Credential Graph returns a graph and an issuer
record for it, with a profile that a trust requirement of the request names. Where the
profile's identifiers are cryptosuite names, `cryptosuite` lists the record's identifier.
Under a trust-list reference and under listed keys, the record's issuer, verification method
and key equal those of one entry of the authorization set whose trust requirement names the
profile.

#rid("VCQ-AUT-2")
Under a trust-list reference, each service #strong[MUST] compare the SHA-256 digest of the
list's bytes, exactly as received, with `trustListDigest` before it decodes them
(@sec-alg-policy). It #strong[MUST NOT] retrieve `trustListUrl` while it creates or verifies
a presentation.

#rid("VCQ-AUT-3")
Under a trust-list reference and under listed keys, the method proof #strong[MUST] bind the
authorization set (#rref("VCQ-STM-4")).

#rid("VCQ-AUT-4")
Under open issuers, the method proof #strong[MUST] bind the number $n$ of credentials. For
each credential in order, it #strong[MUST] bind the issuer's IRI, the verification method's
IRI, the public key and the signed message of the issuer record. The verifier service checks
each issuer signature under that key (@sec-alg-records). A method #strong[MAY] bind these
values through a digest over them, provided that records with equal keys carry equal issuers
and verification methods.

#rid("VCQ-AUT-5")
Under open issuers, a verifier service #strong[MUST] examine every pair of issuer and
verification method in the revealed signature records after the method proof has verified.
It #strong[MUST] establish that the issuer's controlled identifier document #cite("CID")
authorizes that verification method, with that key and that controller, as an assertion
method. It #strong[MUST] then apply its own acceptance policy to each issuer. These two
steps are the issuer decision.

#rid("VCQ-AUT-6")
An authorization set #strong[MUST] give each verification method IRI one public key and one
issuer. A service #strong[MUST] refuse or reject a trust list whose decoding breaks this rule.

== Signature modes <sec-modes>

The three signature modes are #dfn[hidden mode] (`vcq:hidden`), #dfn[revealed mode]
(`vcq:revealed`) and #dfn[disclosed mode] (`vcq:disclosed`). In disclosed mode the method
proof carries each credential, or a secured view of it, in the form that its issuance
profile reads.

#table(
  columns: (0.8fr, 1.4fr, 1.3fr, 1.7fr),
  table.header[Mode][Who checks the issuer proofs][Who evaluates the query][What the verifier
    receives about the credentials],
  [hidden], [The method proof], [The holder service], [The dataset commitment],
  [revealed], [The verifier service, over the records], [The holder service], [The
    commitment, and each signed message, issuer signature and verification method],
  [disclosed], [`Verify`], [`Verify`, or the holder service where the method withholds terms
    of a view], [The credentials or views],
)

Table 5: the three signature modes.

#rid("VCQ-MOD-1")
In hidden mode, a proof method and a holder service #strong[MUST] keep the following with the
holder, except where the result itself states one: each issuer signature and signed message,
each holder key and holder signature, each status index and the snapshot it was tested
against, the entry of the authorization set that secured each credential, and whether a
credential has a property that a check reads.

#rid("VCQ-MOD-2")
In revealed mode, the method proof #strong[MUST] show the correspondence between $C$ and
the revealed signature records that S1 states (@sec-statement).

#rid("VCQ-MOD-3")
In disclosed mode, `Verify` #strong[MUST] run Obtain Credential Graph on every credential or
secured view that it receives and build the dataset as @sec-input defines. It #strong[MUST]
then evaluate the query and accept only a presentation whose result is an answer for the
query over that dataset. A method that hides terms of a view's triples from the verifier
#strong[MUST] define the check that `Verify` runs in place of these two steps. That check
#strong[MUST] establish S1 to S4 of @sec-statement for the views with their actual terms.

== Credential checks <sec-credential-checks>

#rid("VCQ-CHK-1")
A proof method #strong[MUST] establish each requested check for every credential in $C$,
including one that contributes no solution, and #strong[MUST] derive which checks apply from
the request alone.

#rid("VCQ-CHK-2")
The checks read the credential root of a whole credential graph. A proof method
#strong[MUST] refuse a credential in which a property that a requested check reads has more
values than this section allows. A proof method that works over views #strong[MUST] refuse a
requested check unless its specification shows how the method proof establishes every value
of the properties that the check reads.

*Holder binding.* A credential states a key for its subject as a confidence method
#cite("VC-CONFIDENCE-METHOD"). #rid("VCQ-CHK-3")
When a request has `holderBinding`, each credential in scope #strong[MUST] have exactly one
credential subject on its root, with exactly one `cred:confidenceMethod` value, a node of
the credential graph of type `sec:Multikey` with one `sec:publicKeyMultibase`. Two such keys
are the same when their bytes are equal. The method proof #strong[MUST] show, for each
distinct key, exactly one #dfn[holder signature] that verifies under that key over an
encoding of the request digest, which the proof method defines for this purpose alone
(@sec-sec-established).

*Status.* A #dfn[status snapshot] is the content of one status list
#cite("VC-BITSTRING-STATUS-LIST") at one time: the URL of its status list credential, its
status purposes and its uncompressed bitstring. #rid("VCQ-CHK-4")
A snapshot digest #strong[MUST] fix the URL, the purposes, the bitstring and its length.
When a request has `statusPolicy`, the following #strong[MUST] hold for every
`cred:credentialStatus` entry on the root of every credential. The entry has the type
`status:BitstringStatusListEntry` and exactly one each of `status:statusListCredential`,
`status:statusListIndex` and `status:statusPurpose`. The purpose is revocation or suspension,
the index is the base-10 string of a non-negative integer, and `status:statusSize` is absent
or 1. Some snapshot whose digest `acceptedSnapshot` lists has the entry's URL, has the
entry's purpose among its purposes, is longer than the index, and holds the bit 0 at the
index, where the leftmost bit has the index 0.

#rid("VCQ-CHK-5")
A credential whose root has no `cred:credentialStatus` entry #strong[MUST] pass the check
only when `allowMissingStatus` is true.

#rid("VCQ-CHK-6")
A verifier service #strong[MUST] validate the status list credential that a snapshot comes
from as #cite("VC-BITSTRING-STATUS-LIST") specifies, with its minimum number of entries, and
#strong[MUST] decide that the snapshot is recent enough, before it puts the snapshot's digest
in a request.

*Validity.* #rid("VCQ-CHK-7")
When a request has `validityTime`, the following #strong[MUST] hold for every credential.
Its root has at most one `cred:validFrom` and at most one `cred:validUntil`. Its validity
starts at `cred:validFrom` or, without that property, at the `created` instant of its issuer
record, and the start is at or before `validityTime`. Its `cred:validUntil`, when present,
is at or after `validityTime`, and the `expires` instant of its issuer record, when present,
is after `validityTime`. A
proof method #strong[MUST] refuse a credential that has neither `cred:validFrom` nor
`created`, and a time that it cannot represent.

*Freshness.* #rid("VCQ-CHK-8")
When a request has `earliestCreated`, the `created` instant of every credential's issuer
record #strong[MUST] be at or after it, and a proof method #strong[MUST] refuse a credential
whose issuer record has no `created`.

== Statement and relation <sec-statement>

The statement $x$ of an answer presentation is a record with the fields of Table 6. Two
statements are equal when their fields are equal, and two values of `request` are equal when
their request digests are.

#table(
  columns: (1.2fr, 1.2fr, 2.6fr),
  table.header[Field][Source][Content],
  [`request`], [stored request], [The request, which gives $h$, $Q$, the accepted profiles
    and identifiers, `maxResultSize` and the credential checks],
  [`entry`], [stored request], [The selected entry: the method's IRI, the verification key
    and `parameters`],
  [`policy`], [stored request and `trustListContent`], [The resolved policy
    (@sec-alg-policy)],
  [`inputCommitment`], [presentation], [$k$],
  [`result`], [presentation], [The canonical result of $R$ (@sec-canonical-result)],
  [`signatureMode`], [presentation], [One of the three modes],
  [`revealedRecords`], [presentation], [In revealed mode the records in index order, each
    without `signatureValue` and `controller`. Empty in the other modes.],
  [`resultKind`], [entry and mode], [Exact answer or contained result, as the method's
    `ResultKind` operation returns it],
)

Table 6: the fields of the statement.

The witness $w$ consists of the sequence $C$ with the values that each issuance profile
reads, the salt $s$ where the method uses one, and the inputs of the requested checks, such
as holder signatures and status snapshots.

*Definition 6 (relation).* $cal(R)(x, w)$ holds when the conditions S1 to S4 hold.

/ S1, authentic: The credentials in $C$ are pairwise different (#rref("VCQ-DAT-5")) and each
  meets #rref("VCQ-AUT-1"). In revealed mode $C$ has one credential per record of
  `revealedRecords`, and the record of index $i$ has the values that #rref("VCQ-PRE-5") and
  #rref("VCQ-PRE-6") take from the issuer record of $c_i$.
/ S2, committed: $k$ is the dataset commitment of $C$, under the salt $s$ where the method
  uses one, as the proof method computes it.
/ S3, answered: `result` is the canonical result of some $R$ of the kind that `resultKind`
  names. Either $R$ is an exact answer for $Q$ over the input dataset of $C$, or $C$
  consists of views, $R$ is an answer for $Q$ over their input dataset, and the query and
  $R$ meet #rref("VCQ-ANS-2").
/ S4, within bounds and checks: $R$ is within `maxResultSize`, $C$ and the dataset are
  within the request limits, and every credential in $C$ passes every requested check.

#rid("VCQ-STM-1")
A proof method specification #strong[MUST] show soundness for its method and name every
assumption that the argument uses. Soundness concerns a party with the resources of a named
adversary (@sec-adversaries) that chooses a presentation freely for a stored request. When @sec-alg-verify returns `verified` true for the two with
an entry of the method, a witness $w$ with $cal(R)(x, w)$ exists for their statement $x$,
except with a probability that the specification bounds in terms of its assumptions. A
specification without such a bound #strong[MUST] say so as an open issue.

#rid("VCQ-STM-2")
A proof method specification #strong[MUST] also show completeness. Take a request and an
entry for which `Supports` and `EstablishKey` return ok, a signature mode that the request
lists and the method has, and $x$ and $w$ with $cal(R)(x, w)$, where $C$ is in the order of
`Order` and $R$ is the result that the method's declared choices fix (#rref("VCQ-ANS-4")),
outside the cases of #rref("VCQ-ANS-6") and within the method's declared limits on proof
size. Then `Prove` returns a method proof that `Verify` accepts for $x$, and
@sec-alg-create with these values produces a presentation that @sec-alg-verify accepts, on
these premises: the request omits `reuseMode` or lists `freshProof`, the presentation fits `maxPresentationBytes`, the commitment equals any
`inputCommitment`, the holder approves, the prover and the challenge store answer inside the
validity window, the challenge is unused, and any issuer decision accepts.

#rid("VCQ-STM-3")
The specification of a proof method #strong[MUST] define the computation of the dataset
commitment completely: the inputs and their order, the length, encoding and admissible
values of the salt, the dependence on the signature mode, and whether the commitment covers
whole credentials or views. Of the request, `Commit` #strong[MUST] read only the resolved
policy, the accepted profiles and identifiers, and the entry's `parameters`.

== Binding <sec-binding>

A method proof #dfn[binds] a field of the statement when a method proof that `Verify`
accepts for one statement is accepted for no statement with another value of that field,
except with a probability that the method's argument bounds. The argument has three parts.
The proof system accepts one method proof for one sequence of public inputs only, where the
public inputs are the values that it verifies against. The encoding of the statement into
the public inputs is injective. Every digest that compresses part of the statement is
collision resistant. Soundness (#rref("VCQ-STM-1")) is a separate property and gives no binding.

#rid("VCQ-STM-4")
A method proof #strong[MUST] bind every field of the statement. The method specification
#strong[MUST] give the argument for each field with its assurance (#rref("VCQ-MTH-6")), and
#strong[MUST] state as an open issue each field for which it has no argument.

#rid("VCQ-STM-5")
A verifier service #strong[MUST] compute from the stored request every field that Table 6
sources from it, the entry among them, which is the one whose `method` the presentation
proof names.

#rid("VCQ-STM-6")
A proof method #strong[MAY] bind the fields of the statement directly or through one digest
over them, provided that `Verify` recomputes every bound value from the statement, and
#strong[MAY] make public a value that the request and the result determine.

= Proof Methods <sec-methods>

== Identification <sec-method-id>

#rid("VCQ-MTH-1")
A proof method #strong[MUST] be identified by an IRI. Its specification #strong[MAY] define
#dfn[configurations], named choices of a component such as a cryptosuite, a hash function
or a proof system. An entry's `parameters` name the accepted ones, and the method proof
binds the one used. A change to what a verifier checks
for a method IRI and a configuration #strong[MUST] receive a new IRI or a new configuration
name.

== Operations <sec-operations>

#table(
  columns: (1.3fr, 1.9fr, 1.5fr, 1.8fr),
  table.header[Operation][Further inputs][Output][Purpose],
  [`Supports`], [none], [ok, or an error], [Whether the method answers the request with this
    entry.],
  [`EstablishKey`], [none], [ok, or an error], [Whether the entry's key and parameters
    enforce the statement for this request.],
  [`ResultKind`], [signature mode], [exact answer, contained result, or an error for a mode
    that the method lacks], [The result kind.],
  [`DecodeTrustList`], [bytes], [an authorization set, or an error], [],
  [`Order`], [admitted credentials], [the sequence $C$, or an error], [],
  [`GraphName`], [index $i$], [a blank node], [],
  [`Derive`], [signature mode, credential], [a secured view, or an error], [For methods over
    views.],
  [`Commit`], [signature mode, $C$, salt or absent], [$k$], [The dataset commitment.],
  [`EncodeResult`], [canonical result], [a value of the method], [For methods with an
    encoding of their own (#rref("VCQ-MTH-10")).],
  [`Prove`], [statement, witness], [a method proof, or an error], [The method proof.],
  [`Verify`], [statement, method proof], [ok, or an error], [Its verification.],
)

Table 7: the operations of a proof method. Every operation also takes `request` and `entry`,
and `Commit` takes the resolved `policy`.

#rid("VCQ-MTH-2")
A proof method specification #strong[MUST] define each operation of Table 7 that the method
has as an algorithm with named inputs, a named output and the errors of @sec-errors that it
raises. `Supports` returns ok when the method supports the query, the form of issuer policy,
the bounds, every requested check, a listed signature mode and a named profile. A failing
`Derive` or `Order` raises `CREDENTIAL_NOT_ADMITTED_ERROR`.

#rid("VCQ-MTH-3")
`Verify` #strong[MUST] return ok only for a method proof that, together with the checks that
@sec-alg-verify makes before it calls `Verify`, establishes $cal(R)(x, w)$ for some witness
$w$, under the trust and with the error probability that the method declares.

#rid("VCQ-MTH-4")
A proof method #strong[MAY] have the verifier service take part in producing the method
proof. Its specification then #strong[MUST] define the channel, the messages, the session
state that `Prove` and `Verify` take beyond the inputs of Table 7, and what `proofValue`
carries. The protocol #strong[MUST] bind the request digest into its transcript, which is
the sequence of its messages.

#rid("VCQ-MTH-10")
A proof method #strong[MAY] define `EncodeResult` to give its proof system another encoding
of the result than the canonical result (@sec-canonical-result). Its specification
#strong[MUST] then define the encoding as a function of the request, the entry and the
canonical result, and #strong[MUST] show, with an assurance of #rref("VCQ-MTH-6"), that it
is injective on the canonical results that `Verify` accepts for one request and entry.
`Verify` #strong[MUST] compute it from the statement.

== Declaration <sec-declaration>

#rid("VCQ-MTH-5")
A conforming proof method specification #strong[MUST] be published at a stable URL and
#strong[MUST] declare:

+ the method's IRI and the kind of proof;
+ who can verify a method proof: anyone who has the statement, or the verifier that took
  part in producing it;
+ the queries it supports: query forms, graph patterns, functions and operators, datatypes
  with their value spaces, solution modifiers, the version of SPARQL, and the closed list of
  cases that it refuses (#rref("VCQ-ANS-6"));
+ the result kind for each combination of entry and signature mode;
+ what the verifier trusts: cryptographic assumptions, a setup, or a hardware vendor and a
  measured program;
+ what the verifier learns beyond the statement, and which values recur across presentations
  of the same credentials, for each signature mode and form of issuer policy\;
+ its compatibility table (@sec-compat), its issuance links, and the digests of the context
  copies that its conversion uses;
+ the order of the credentials, the graph names, how it shows #rref("VCQ-DAT-5"), and
  whether it reads whole credentials or views;
+ the credential checks it supports, the encoding and size limit of a trust list, and the
  definition of a status snapshot's digest;
+ the encoding of `verificationKey`, the members of `parameters` with their defaults, its
  configurations, the request limits that the method version fixes, and how a party
  establishes the key\;
+ the choices among permitted results (@sec-answers) and among canonical forms that it
  fixes\;
+ every public input in order with its byte order and canonical form, and for an
  attestation the place of the statement digest in the signed report;
+ the computation of the dataset commitment (#rref("VCQ-STM-3"));
+ the encoding of `proofValue` and its maximum size;
+ whether a method proof shows that its producer held the credentials after the request was
  created;
+ the arguments for #rref("VCQ-STM-1"), #rref("VCQ-STM-2") and #rref("VCQ-STM-4"), each
  step with its assurance\;
+ the limits it places on its inputs before expensive work.

#rid("VCQ-MTH-6")
For the assurance of a step, a proof method specification #strong[MUST] use one of four
words. _Proved_ refers to a mechanised or a published proof, with the theorem, its scope and
its assumptions. _Proved within bounds_ adds the bound. _Tested_ names the kind of test:
exhaustive, differential or conformance. _Assumed_ marks a step with none of these, which
the specification #strong[MUST] list as an open issue. Where an argument has a tested or an
assumed step, the specification #strong[MUST] state the property as conditional on it.

#rid("VCQ-MTH-7")
A proof method specification #strong[MUST] have Security Considerations and Privacy
Considerations sections, which state for each configuration and each adversary of
@sec-adversaries the properties that hold, with their assumptions and assurance, and
#strong[MUST] provide test vectors that cover each operation.

== In-proof hash functions <sec-in-proof-hash>

The digests that this specification defines, the request digest and the digest of a trust
list, are SHA-256 digests (#rref("VCQ-DOC-9")). The hashes inside an issuer proof belong to
the issuer's cryptosuite, and the hashes inside a proof system's keys and transcript belong
to that proof system. The in-proof hash computes the digests whose construction a method's
own specification chooses, such as its dataset commitment. The registered in-proof hashes,
each a function of a byte string $x$, are:

#table(
  columns: (2.3fr, 2.6fr, 1fr),
  table.header[Identifier][Function of $x$][Output],
  [`urn:sparq:vcq:hash:sha-256`], [SHA-256 of $x$ #cite("FIPS180-4")], [32 bytes],
  [`urn:sparq:vcq:hash:poseidon2-bn254`], [$B(d, x)$ of the Poseidon2 profile of
    #cite("ZK-MERKLE-CRYPTOSUITE") (requirement MRK-19), where $d$ is the domain of the
    8-byte label `VCQDIGST`], [32 bytes: the field element as an unsigned big-endian
    integer],
)

A #dfn[byte construction] of a digest is the byte string to which a function of the table
is applied: its tags, salts, lengths and data in order. A #dfn[field construction] applies
$P$ of MRK-19 to a sequence of elements of the scalar field of BN254, for a digest that a
method computes inside an arithmetic circuit over that field.

#rid("VCQ-HASH-1")
A proof method specification #strong[MUST] list the digests that its in-proof hash computes
and give each one byte construction. Under every in-proof hash that the method offers, the
function of the table #strong[MUST] be applied to that byte construction, except that under
`urn:sparq:vcq:hash:poseidon2-bn254` the specification #strong[MAY] declare a field
construction for a digest. A field construction #strong[MUST]:

- begin with the domain of an 8-byte ASCII label of its own, different from `VCQDIGST`, from
  the labels of #cite("ZK-MERKLE-CRYPTOSUITE") and from the label of every other
  construction of the method;
- continue with the data of the byte construction after its tags, in their order, packed
  into field elements by an injective map that keeps every salt whole: a salt is split into
  parts below the field order and never reduced modulo that order;
- write its output as 32 bytes, the field element as an unsigned big-endian integer.

The default in-proof hash is `urn:sparq:vcq:hash:sha-256`. The choice moves cost between the
prover and the verifier's native code: Poseidon2 is cheap inside an arithmetic circuit and
costly in a general-purpose virtual machine, and SHA-256 the reverse.

#rid("VCQ-HASH-2")
The #dfn[effective in-proof hash] of an entry is the value of the member `inProofHash` of its
`parameters`, or `urn:sparq:vcq:hash:sha-256` where the member is absent. A method that offers
more than one in-proof hash #strong[MUST] accept that member. A method #strong[MUST] compute
with the effective in-proof hash of the entry, the configuration that the entry selects
#strong[MUST] have that in-proof hash, and the method proof #strong[MUST] bind it
(#rref("VCQ-MTH-1")). Where a method compares `parameters` with a value of its own, it
#strong[MUST] compare effective in-proof hashes, so that the member with the value
`urn:sparq:vcq:hash:sha-256` and its absence compare equal. The request digest covers the
entry as received.

#rid("VCQ-HASH-3")
A holder service and a verifier service #strong[MUST] treat an entry whose `inProofHash` is
outside the table above, in the version of this specification that the service implements,
as not admitted (@sec-alg-admit), so that a verifier service lists no such entry
(#rref("VCQ-REQ-15")) and a holder service sets it aside.

A later version of this specification adds an in-proof hash by a row with its own
identifier, without a change to the algorithms. This specification states security
properties for the registered values alone (@sec-sec-agility).

== Compatibility table <sec-compat>

#rid("VCQ-MTH-8")
A proof method specification #strong[MUST] contain one #dfn[compatibility table] with a row
for every issuance profile of @sec-profile-registry and, within a profile, for every
identifier. In separate columns, each row #strong[MUST] state whether the method specifies
support, for which forms of issuer policy, signature modes and entry points of an
implementation, whether a named implementation has it, and whether a test vector covers it.
The last two are stated only for code and vectors that exist at publication. For an
unsupported row the table #strong[MUST] give the reason and the construction that would
support it.

== Conformance of an implementation <sec-method-conformance>

A #dfn[prover] is the component of a holder service that runs a method's `Prove`, and a
#dfn[verifier component] is the component of a verifier service that runs its `Verify`.

#rid("VCQ-MTH-9")
A proof method specification #strong[MUST] define conformance of an implementation relative
to a method IRI, an entry's parameters, a statement and the representation of the method
proof: a conforming prover's output is accepted by `Verify`, and a conforming verifier
component returns ok exactly where `Verify` does.

== Method selection <sec-method-selection>

This section is non-normative.

A verifier service that lists several entries (#rref("VCQ-REQ-14")) leaves the choice among
those that Admit Proof Method Entry accepts to the holder service (@sec-alg-create, step 4).
This section gives guidance for that choice: prefer an entry whose presentation shows the
verifier no more than a method proof in hidden mode would, and among those the one that costs
least.

The reference is a proof method in hidden mode with a new salt (#rref("VCQ-ALG-9")) whose
declaration (#rref("VCQ-MTH-5"), item 6) names, beyond the statement, the length of the method
proof alone. The #dfn[reference leakage] for a request and the holder's credentials is the
request, the result and that length. The verifier's #dfn[observation] of a presentation is
every byte that it receives, with the size, the time taken and any refusal. #dfn[Public data]
are the keys that the request lists, the issuance profiles and the credential schemas.

An entry with a signature mode is #dfn[leakage-equivalent] for a request and the holder's
credentials when it passes three tests:

/ Information: An efficient simulator computes the observation from the reference leakage and
  public data. An issuer signature in the clear counts through what it states, that the issuer
  signed those values, which an accepted presentation in hidden mode also establishes when the
  result contains them.
/ Linkability: Across requests answered from overlapping credentials, every value that recurs
  in the presentations, such as an issuer signature, a key, a number of statements or the
  position of a statement, is a function of the results. A recurring value passes when every
  presentation that carries it shows in its result one stable identifier of the credential,
  such as its `id` or its subject's IRI.
/ Evidence: Everything that the verifier receives is evidence for this request alone, through
  its digest $h$ (@sec-priv-reusable).

An entry that passes the information test is #dfn[information-equivalent]. Where it fails one
of the other two, it suits a holder who has agreed to give the verifier reusable evidence that
links presentations.

The following rule is sufficient for the three tests and conservative. It reads the request,
the result of the query over the selected credentials, public data and the holder's standing
approvals (#rref("VCQ-ALG-15")), and takes the first step whose conditions hold:

+ Full disclosure, information-equivalent: the query is a SELECT of every variable of the
  pattern `GRAPH ?g { ?s ?p ?o }`, with no FILTER, OPTIONAL or MINUS and no solution modifier
  other than DISTINCT, so that the result lists every statement of every credential with its
  graph; every value of an issuer proof other than its signature is public data or in the
  result, as when each issuer has one verification method in the request and the proofs carry
  no `created` value; and the holder has agreed to give reusable evidence.
+ Selective disclosure: the query is an ASK without variables and without UNION inside the
  method's fragment, its result is true, the request limits admit one credential, and the
  issuer publishes as public data a fixed number and order of the statements of the
  credential type and its mandatory statements. Under `bbs-2023` this choice is
  leakage-equivalent. Under `ecdsa-sd-2023` it is information-equivalent and needs the
  holder's agreement to give reusable evidence.
+ A method that hides terms of a view's triples (#rref("VCQ-MOD-3")): the query is an ASK
  inside the method's fragment, its result is true, the request limits admit one credential,
  the issuer publishes the number and order of statements as in step 2, the request lists one
  key per issuer, the query names the credential type or the issuer's key signs one type, and
  the credential schema fixes the datatype of every value that the query compares.
+ Otherwise, the entry in hidden mode that costs least among those that remain.

A false ASK result, an absence test, an aggregate, a projection that omits a matched variable,
and a complete SELECT or CONSTRUCT result reach the last step: a view proves only contained
results (#rref("VCQ-ANS-2")), and the statements that it shows bind every variable that they
match. The query form, the fragments, the bounds and the listed entries are known from the
request alone, so a verifier service can apply the same rule to decide which entries to list.
No issuance profile of @sec-profile-registry carries a fixed number and order of statements
for a credential type, so steps 2 and 3 apply only where the issuer publishes one with the
credential schema.

= Algorithms <sec-algorithms>

== Conventions <sec-alg-conventions>

A step that raises an error ends the algorithm, and the caller ends with the same error unless its step
says otherwise. Each failure condition is tested by one step and has one error type, and an
input that fails several conditions gets the error of the first failing step.

#rid("VCQ-ALG-1")
A conforming service #strong[MUST] return, for every input, an output or an error that the
algorithms of this section permit for that input. Where a step leaves a choice to the holder
or to the service, every choice is permitted. A service #strong[MAY] order the work
differently, provided that it returns what the given order returns and calls `decide`, the
issuer decision and the challenge store only when the given order calls them.

== Compute Request Digest <sec-alg-digest>

Inputs: `requestBytes` (a byte sequence); `limits` (the service's limits). Output: `request`
(a map) and $h$ (32 bytes). A failing step raises `MALFORMED_REQUEST_ERROR` unless it names
another error.

#rid("VCQ-ALG-2")
The request digest of a query request #strong[MUST] be the value $h$ that this algorithm
returns.

+ Decode `requestBytes` as UTF-8 and parse the text as JSON. Require #rref("VCQ-DOC-1"). If
  the nesting depth exceeds the limit, raise `RESOURCE_LIMIT_ERROR`.
+ Require #rref("VCQ-DOC-2") and #rref("VCQ-DOC-4").
+ Convert the document to an RDF dataset with the `toRdf` method of #cite("JSON-LD11-API")
  under the options of @sec-conversion. Require that the conversion completes.
+ Require that the conversion is lossless (#rref("VCQ-DOC-5")).
+ Give every `rdf:JSON` literal of the dataset the lexical form of #rref("VCQ-DOC-12").
+ Canonicalize the dataset with RDFC-1.0 #cite("RDF-CANON") and SHA-256. If the work exceeds
  the service's limit, raise `RESOURCE_LIMIT_ERROR`.
+ Serialize the canonical dataset as canonical N-Quads and encode the text as UTF-8.
+ Return the parsed document as `request` and the SHA-256 digest of those bytes as $h$.

== Validate Query Request <sec-alg-validate>

Inputs: `requestBytes`; `limits`. Output: `request` and $h$.

#rid("VCQ-ALG-3")
A service #strong[MUST] validate every request that it sends or answers with this algorithm.
It #strong[MUST] set limits on the length of a request in bytes, on the nesting depth of its
JSON, on the length and the nesting depth of a query, on the work of canonicalization, and
on the number and the size of the contexts that a credential names.

+ If the length of `requestBytes` exceeds the limit, raise `RESOURCE_LIMIT_ERROR`.
+ Run Compute Request Digest to get `request` and $h$.
+ If `request` fails #rref("VCQ-DOC-6"), #rref("VCQ-DOC-8"), #rref("VCQ-DOC-10"),
  #rref("VCQ-DOC-13"), #rref("VCQ-REQ-1"), or a condition of #rref("VCQ-REQ-10") to
  #rref("VCQ-REQ-14") and #rref("VCQ-REQ-16") to #rref("VCQ-REQ-24") that the content of the
  request decides, raise `MALFORMED_REQUEST_ERROR`.
+ If the query exceeds a limit, raise `RESOURCE_LIMIT_ERROR`. Parse it as SPARQL 1.2. If
  parsing fails or the query fails #rref("VCQ-REQ-4"), #rref("VCQ-REQ-5") or
  #rref("VCQ-REQ-6"), raise `INVALID_QUERY_ERROR`.
+ If the issuer policy fails #rref("VCQ-REQ-7"), #rref("VCQ-REQ-8"), #rref("VCQ-REQ-9") or
  #rref("VCQ-ISS-3"), or has a form that the service lacks, raise
  `UNSUPPORTED_ISSUER_POLICY_ERROR`.
+ Return `request` and $h$.

== Admit Proof Method Entry <sec-alg-admit>

A service #dfn[admits] a proof method entry when this algorithm returns ok for it. Inputs:
`request`; `entry`; `methods` (the proof methods that the service implements). Output: ok.

+ If `entry.method` names no method in `methods`, or the entry names an in-proof hash that
  @sec-in-proof-hash leaves unregistered (#rref("VCQ-HASH-3")), raise
  `PROOF_METHOD_NOT_ADMITTED_ERROR`.
+ Run the method's `Supports(request, entry)`. If it fails on a credential check, raise
  `UNSUPPORTED_CREDENTIAL_CHECK_ERROR`. If it fails otherwise, raise
  `PROOF_METHOD_NOT_ADMITTED_ERROR`.
+ Run the method's `EstablishKey(request, entry)`. If it fails, raise
  `VERIFICATION_KEY_MISMATCH_ERROR`.
+ Return ok.

== Resolve Issuer Policy <sec-alg-policy>

Inputs: `request`; `entry`; `trustListContent` (a byte sequence, or absent). Output: `policy`,
in which each entry of an authorization set carries the issuance profiles of its trust
requirement. Error: `ISSUER_POLICY_ERROR`.

#rid("VCQ-ALG-4")
A holder service and a verifier service #strong[MUST] resolve the issuer policy with this
algorithm.

+ For a trust-list reference: if `trustListContent` is absent, or its length exceeds the
  method's limit, or its SHA-256 digest differs from `trustListDigest`, raise the error. Let
  the set be `DecodeTrustList(request, entry, trustListContent)`. If that operation fails,
  or its set is empty or breaks #rref("VCQ-AUT-6"), raise the error. Return the set.
+ For open issuers: if `trustListContent` is present, raise the error. Return _open_.
+ For listed keys: if `trustListContent` is present, raise the error. Return the set with one
  entry per `id` of a listed verification method, which carries the profiles of every trust
  requirement that lists that `id`.

== Build Input Dataset <sec-alg-dataset>

Inputs: `request`; `entry`; `policy`; `mode` (a signature mode); `credentials` (secured
credentials or secured views, each with the IRI of its issuance profile, and under open
issuers with the Multikey of its issuer's key). Output: $C$, the dataset, and the issuer
records in the order of $C$.

#rid("VCQ-ALG-5")
A holder service #strong[MUST] build the dataset with this algorithm, and so #strong[MUST] a
proof method wherever it builds the dataset.

+ For each credential:
  + If no trust requirement names its profile, raise `CREDENTIAL_NOT_ADMITTED_ERROR`.
  + Run Obtain Credential Graph with that profile. Here `keyFor` reads `policy` when it is
    an authorization set and reads the supplied keys when it is _open_.
  + If the credential fails #rref("VCQ-AUT-1"), raise `CREDENTIAL_NOT_ADMITTED_ERROR`.
  + If `ResultKind(request, entry, mode)` is exact answer and the record's `coverage` is
    `view`, raise `CREDENTIAL_NOT_ADMITTED_ERROR`.
+ Let $C$ be `Order(request, entry, credentials)`. If two credentials of $C$ are the same
  (#rref("VCQ-DAT-5")), raise `CREDENTIAL_NOT_ADMITTED_ERROR`.
+ Rename the blank nodes of each graph, let $g_i$ be `GraphName(request, entry, i)`, and
  assemble the dataset of Definition 1. If $C$, a graph or the dataset exceeds a request
  limit of `entry`, raise `BOUND_EXCEEDED_ERROR`.
+ Return $C$, the dataset and the issuer records.

== Create Answer Presentation <sec-alg-create>

Inputs: `requestBytes`; `limits`; `methods`; `held` (the holder's secured credentials, each
with its profile's IRI and the Multikey of its issuer's key); `trustList` (the bytes of a
trust list, or absent); `checkInputs` (the holder's signing function and the status
snapshots); `history`; `now` (the current time);
`decide` (the holder's decision on a proposed release); `agreed` (the credentials and salt
of an agreed dataset commitment, or absent). Output: `presentationBytes`.

#rid("VCQ-ALG-6")
A holder service #strong[MUST] answer a query request with the output of this algorithm or
refuse with its error.

#rid("VCQ-ALG-7")
A holder service #strong[SHOULD] keep a history of the queries it has answered, across
verifiers, and #strong[SHOULD] refuse a request whose result, together with earlier results,
discloses more than the holder's policy allows.

#rid("VCQ-ALG-8")
Before a holder service releases a presentation, it #strong[MUST] show the holder the
request's `domain`, the query, the result, the values that the signature mode releases, and
what the proof method declares that its method proof exposes. It #strong[MUST] release the presentation only on the holder's approval,
given for the single presentation or beforehand as a rule that covers it.

#rid("VCQ-ALG-9")
A holder service #strong[SHOULD] draw a new salt for each presentation over credentials of
its own choosing.

#rid("VCQ-ALG-15")
A holder service #strong[SHOULD] base its choice of an entry and a signature mode in step 4 on
the request, the result of the query over the selected credentials, public data about the
issuers (the keys that the request lists, the issuance profiles and the credential schemas)
and the holder's standing approvals (#rref("VCQ-ALG-8")) alone. A choice that reads a value of
a credential discloses that value through the method that the presentation names.

+ Run Validate Query Request to get `request` and $h$.
+ If `now` is later than `validUntil`, raise `REQUEST_EXPIRED_ERROR`.
+ Run Admit Proof Method Entry on each entry of `request`, and set aside each entry for which
  it raises an error. If no entry remains, raise `NO_ACCEPTABLE_PROOF_METHOD_ERROR`.
+ Select the credentials from `held`: with `inputCommitment` those of `agreed`, otherwise
  credentials of the holder's choosing. If the request has `inputCommitment` and `agreed` is
  absent, raise `INPUT_COMMITMENT_MISMATCH_ERROR`. Select, on the inputs that
  #rref("VCQ-ALG-15") names (@sec-method-selection), a remaining entry `entry` and a
  signature mode `mode` of the request for which `ResultKind(request, entry, mode)` returns
  a kind and which the method supports for the credentials' profiles. Where the request has
  `reuseMode`, select `freshProof`, which its list contains (#rref("VCQ-REQ-24"),
  #rref("VCQ-PRE-11")). If no selection exists, raise `NO_ACCEPTABLE_PROOF_METHOD_ERROR`.
+ Run Resolve Issuer Policy with `trustList` to get `policy`.
+ Where the method works over views, replace each selected credential by
  `Derive(request, entry, mode, credential)`, which takes the credential with its base
  proof. Run Build Input Dataset.
+ Test each requested check (@sec-credential-checks) on every credential of $C$ with
  `checkInputs`, and make each holder signature with the signing function over the method's
  encoding. If a check fails, raise `CREDENTIAL_CHECK_FAILED_ERROR`.
+ Let $R$ be an answer for the query over the dataset, from the method's evaluation where
  the method fixes the choice. If the method leaves the case unevaluated
  (#rref("VCQ-ANS-6")), raise `RESULT_NOT_PROVABLE_ERROR`. If $R$ exceeds `maxResultSize`,
  raise `BOUND_EXCEEDED_ERROR`. If `ResultKind(request, entry, mode)` is contained result and
  the query and $R$ fail #rref("VCQ-ANS-2"), raise `RESULT_NOT_PROVABLE_ERROR`. Raise it also
  for a CONSTRUCT result that `resultGraph` cannot carry: an empty one, or one with a triple
  term or a literal with a base direction. Let `form` be a canonical form of $R$
  (@sec-canonical-result) that the method accepts.
+ Let $s$ be a new random salt among the method's admissible values, or the salt of
  `agreed`, or absent where the method's commitment has no salt. Let $k$ be
  `Commit(request, entry, policy, mode, C, s)`. If the request has `inputCommitment` and $k$
  differs from it, raise `INPUT_COMMITMENT_MISMATCH_ERROR`.
+ In revealed mode, build one revealed signature record per credential from its issuer
  record (@sec-revealed-records).
+ Where the service keeps `history`, apply the policy of #rref("VCQ-ALG-7"). Call `decide`
  with what #rref("VCQ-ALG-8") names. If the policy or the holder declines, raise
  `CONSENT_REFUSED_ERROR`.
+ Let $x$ be the statement, with the canonical result of `form`, and $w$ the witness
  (@sec-statement). Let `methodProof` be `Prove(request, entry, x, w)`. If `Prove` refuses
  under #rref("VCQ-ANS-6") or has no proof for $R$, raise `RESULT_NOT_PROVABLE_ERROR`. If it
  fails otherwise, raise `PROOF_CREATION_ERROR`. If the prover cannot be reached, raise
  `BACKEND_UNAVAILABLE_ERROR`.
+ Assemble the presentation with the properties of Table 3: $h$, $k$, `mode`, the reuse
  mode where the request has `reuseMode`, `form`, the
  records, the trust list, and `proof` with the
  method's IRI, the request's `challenge` and `domain`, and `methodProof` as `proofValue`.
+ If the serialized presentation exceeds `maxPresentationBytes`, raise
  `BOUND_EXCEEDED_ERROR`.
+ Return the serialized presentation.

== Check Result <sec-alg-result>

Inputs: `request`; `entry`; `presentation`. Output: the canonical result and its result
kind.

#rid("VCQ-ALG-10")
A result in a presentation #strong[MUST] have a canonical form (@sec-canonical-result), and
a verifier service #strong[MUST] compute the canonical result with this algorithm.

+ For a SELECT or ASK query: if `presentation` lacks `result` or has `resultGraph`, raise
  `RESULT_FORM_ERROR`. Raise it also if `result` differs from a canonical form for the query
  in its members, in `vars`, in the encoding of a term, in the labels of its blank nodes or
  in its row order. The row order is tested where the query has no `ORDER BY` or every
  order condition is a variable of `vars`. Otherwise the method proof shows it (S3).
+ For a CONSTRUCT query: if `presentation` lacks `resultGraph` or has `result`, or the value
  of `resultGraph` fails #rref("VCQ-PRE-3"), or the dataset lacks the named graph that
  `vcq:resultGraph` links to, raise `RESULT_FORM_ERROR`.
+ If the size of the result (@sec-bounds) exceeds `maxResultSize`, raise
  `RESULT_SIZE_ERROR`.
+ Let `kind` be `ResultKind(request, entry, mode)` for the presentation's signature mode. If
  the method lacks that mode under `entry`, raise `SIGNATURE_MODE_ERROR`. If `kind` is
  contained result and the query and the result fail #rref("VCQ-ANS-2"), raise
  `RESULT_KIND_ERROR`.
+ Return `CanonicalResult` of the result and `kind`.

== Check Revealed Signature Records <sec-alg-records>

Inputs: `request`; `policy`; `presentation`. Output: the records ordered by index. Error:
`REVEALED_SIGNATURE_ERROR`, which every failing step raises.

+ If the presentation's signature mode is other than `revealed`, require that
  `revealedSignature` is absent, and return the empty sequence.
+ If `revealedSignature` is absent, return the empty sequence. Otherwise require that its
  $m$ records meet #rref("VCQ-PRE-5") with $n = m$ and, when `policy` is _open_,
  #rref("VCQ-PRE-6"). Order them by index.
+ For each record:
  + Require that the service implements the profile that `securingMechanism` names, that
    the profile defines revealed mode, that a trust requirement names it, that
    `cryptosuite` is an identifier of that profile and, where those identifiers are
    cryptosuite names, that the request's `cryptosuite` lists it.
  + When `policy` is an authorization set, require that the record's `verificationMethod` is
    the IRI of an entry whose trust requirement names the profile, and take that entry's
    key. When `policy` is _open_, take the key of the record's Multikey.
  + Verify `signatureValue` over `signedMessage` with that key, the signature algorithm of
    the record's identifier and the key checks of its profile. For a Merkle-root cryptosuite
    this is its Signature Verification algorithm. Require success.
+ Return the ordered records.

== Verify Answer Presentation <sec-alg-verify>

The first two inputs are those of the securing mechanism interface of
#cite("VC-DATA-MODEL-2.0"). The output is the verification result of @sec-verification-result.

Inputs: `inputMediaType` and `inputData` (the media type and the bytes of the presentation
as received)\; `storedRequest`\; `limits`\; `methods`\; `now` (a function that returns the
current time)\; `store` (the challenge store, @sec-alg-accept)\; and under open issuers
`controllerDocuments` (a function from an issuer's IRI to its controlled identifier document
as the verifier service obtained it) and `issuerDecision` (the verifier's acceptance policy,
a function from the ordered records to accept or reject).

#rid("VCQ-ALG-11")
A verifier service #strong[MUST] decide on every presentation with this algorithm and
#strong[MUST] treat a result as accepted only when `verified` is true.

+ If `inputMediaType` is other than `application/vp`, raise `MALFORMED_PRESENTATION_ERROR`.
+ Run Compute Request Digest on `storedRequest` to get `request` and $h$. If the length of
  `inputData` exceeds `maxPresentationBytes`, raise `PRESENTATION_SIZE_ERROR`.
+ Parse `inputData` and convert it to RDF as steps 1 to 4 of @sec-alg-digest do, with
  `MALFORMED_PRESENTATION_ERROR` in place of every error of those steps. Raise it also if the
  document fails #rref("VCQ-DOC-6"), #rref("VCQ-DOC-8"), #rref("VCQ-DOC-13"),
  #rref("VCQ-PRE-8") or #rref("VCQ-PRE-10"), breaks #rref("VCQ-PRE-11") for `request`, or
  lacks a property that Table 3 marks as always present. The result graph and the conditions on the other properties belong to the
  algorithms that Table 3 names.
+ If `requestDigest` differs from $h$, raise `REQUEST_DIGEST_MISMATCH_ERROR`.
+ If `now()` is outside the validity window, raise `VALIDITY_WINDOW_ERROR`.
+ If `proof.challenge` differs from the request's `challenge`, raise
  `INVALID_CHALLENGE_ERROR`. If `proof.domain` differs from the request's `domain`, raise
  `INVALID_DOMAIN_ERROR`.
+ If `proof.proofMethod` is the `method` of no entry of `request`, or names a method outside
  `methods`, raise `PROOF_METHOD_NOT_ACCEPTED_ERROR`. Let `entry` be that entry.
+ If `request` has `inputCommitment` and it differs from the presentation's
  `inputCommitment`, raise `INPUT_COMMITMENT_MISMATCH_ERROR`.
+ Run Resolve Issuer Policy on `request`, `entry` and the presentation's `trustListContent`
  to get `policy`.
+ If the presentation's `signatureMode` is absent from the request's list, raise
  `SIGNATURE_MODE_ERROR`.
+ Run Check Revealed Signature Records to get `records`.
+ Run Check Result to get `result` and `kind`.
+ Let $x$ be the statement of Table 6, built from `request`, `entry`, `policy`, the
  presentation's `inputCommitment` and `signatureMode`, `result`, `kind`, and `records`
  reduced as Table 6 says. Run
  the method's `Verify(request, entry, x, proofValue)`. If it fails, raise
  `METHOD_PROOF_ERROR`. If the verifier component cannot be reached, raise
  `BACKEND_UNAVAILABLE_ERROR`.
+ If `policy` is _open_, establish the relationships of #rref("VCQ-AUT-5") from
  `controllerDocuments` and call `issuerDecision` on `records`. Unless every relationship is
  established and the decision is accept, raise `ISSUER_DECISION_ERROR`.
+ Run Accept with `store` and the request's `challenge`, `validFrom` and `validUntil`.
+ Return the verification result with `verified` true.

#rid("VCQ-ALG-12")
Without `inputCommitment` in the stored request, an accepted answer that depends on the
absence of data describes the input dataset alone (@sec-sec-cwa). A verifier
#strong[SHOULD NOT] treat such an answer as complete unless it trusts the holder to include
every relevant credential, and a verifier service #strong[SHOULD] pass the item `agreed` on
with the result.

== Accept <sec-alg-accept>

The #dfn[challenge store] is the durable state, shared by every instance of a verifier
service, that records which challenges are used. Its state is a set $U$ of challenges,
initially empty, and it has a clock whose successive readings are equal or increasing.

*Accept.* Inputs: `store`; `challenge`; `validFrom`; `validUntil`. Output: ok.

The clock check and the change of state happen as one indivisible operation of the store, at
one reading $t$ of its clock:

+ If $t$ is outside the validity window, the state stays $U$. Raise `VALIDITY_WINDOW_ERROR`.
+ If `challenge` is in $U$, the state stays $U$. Raise `CHALLENGE_REPLAY_ERROR`.
+ Otherwise the state becomes $U union {"challenge"}$. Return ok.

If the store fails or leaves the outcome unconfirmed, raise `CHALLENGE_STORE_ERROR`.

#rid("VCQ-ALG-13")
A verifier service #strong[MUST] accept a presentation only through an Accept transition that
returns ok, so that it accepts at most one presentation per challenge across all of its
instances. After `CHALLENGE_STORE_ERROR` it #strong[MUST] treat the presentation as
rejected, and a later Accept for the challenge returns by the state that the store holds. A
store
#strong[MAY] drop a challenge once its clock has passed that challenge's `validUntil`.

== Processing errors <sec-errors>

An error type is an IRI. The IRI of a type `NAME` that this specification defines is
`https://w3id.org/sparq/vcq#NAME`. `INVALID_CHALLENGE_ERROR` and `INVALID_DOMAIN_ERROR` are
the types of #cite("VC-DATA-INTEGRITY"), under `https://w3id.org/security#`
(@sec-error-types).

#rid("VCQ-ALG-14")
A service or a proof method that raises an error #strong[MUST] use the type that the
algorithm names. What a service sends to the other party about an error #strong[MUST] be
limited to the error type. A holder service #strong[MAY] send `CONSENT_REFUSED_ERROR` in
place of a type that steps 4 to 14 of @sec-alg-create raise (@sec-priv-errors).

= Security Considerations <sec-security>

This section is non-normative.

== What an accepted presentation establishes <sec-sec-established>

The verifier relies on the keys, status snapshots and verification key that it put in the
request. Holder binding shows a signature under the key of each
credential subject in scope over an encoding of this request's digest (#rref("VCQ-CHK-3")).
Where that signature scheme is unforgeable and the challenge was unpredictable, a party that
can use the key made the signature after the request was created. The check identifies
neither the party that assembled the presentation nor the party that delivers it, and it
asks for no signature when no credential is in scope. Without the check, any party that has
the witness, which includes the credentials, can produce the presentation.

== Absence of data <sec-sec-cwa>

A result that depends on absence, such as an empty SELECT result, a `false` ASK result,
`NOT EXISTS`, `MINUS` or an aggregate, describes the credentials that the holder chose
(#rref("VCQ-ALG-12")). Acceptance alone leaves open whether any credential exists: over zero
credentials `ASK {}` is `true` and every credential check passes.

== Replay <sec-sec-replay>

Two requests with one digest have the same canonical RDF, short of a collision of SHA-256. Protection against replay rests on
the binding of the digest by the method proof (#rref("VCQ-STM-4")), with the assurance that
the method states, and on the challenge store (#rref("VCQ-ALG-13")), which also admits one
of two presentations with the same statement (Table 6).

== Request integrity <sec-sec-request>

The comparison of digests shows the verifier that a presentation names its stored request.
That the method proof was made for that request rests on binding (#rref("VCQ-STM-4")). The
holder learns the sender of a request from the carrying protocol alone (@sec-carrying).

== Verification keys <sec-sec-keys>

A verifier service that lists a key without establishing what it enforces accepts whatever
that key's computation accepts (#rref("VCQ-REQ-15"), #rref("VCQ-STM-5")).

== Issuer policy <sec-sec-policy>

Under open issuers the presentation proposes the issuer keys, and the issuer decision
(#rref("VCQ-AUT-5")) is the only check of an issuer. It depends on how the verifier
authenticates controlled identifier documents.

== Issuance profiles <sec-sec-issuance>

The profiles admit one proof per credential, a fixed set of proof options and keys that pass
the key checks, so that a signature has one meaning. A proof method that reads credentials
through another conversion can prove statements about another graph (#rref("VCQ-ISS-5")).

== Resource limits <sec-sec-limits>

Each input that the other party controls has a limit that is tested before the work it
guards (#rref("VCQ-ALG-3"), #rref("VCQ-AUT-2"), #rref("VCQ-REQ-16"), #rref("VCQ-MTH-5")).

== Contexts <sec-sec-context>

A retrieved context can differ from the one that the issuer or the verifier used, so
services hold fixed copies (#rref("VCQ-DOC-3")). Under the profiles that sign JSON,
services with different copies obtain different graphs from one credential, so a proof
method declares the digests of its copies
(#rref("VCQ-MTH-5")).

== RDF 1.2 and SPARQL 1.2 <sec-sec-rdf12>

A change in SPARQL 1.2 or RDF 1.2, which are in progress, can change the result of a query
(#rref("VCQ-MTH-5")).

== Algorithm agility <sec-sec-agility>

A verifier withdraws a profile, a cryptosuite, a proof method or a configuration by leaving
it out of its requests.

The registered in-proof hashes (@sec-in-proof-hash) keep different margins. For an ideal
function with $N$ possible outputs, a generic preimage search takes about $N$ evaluations
for the classical adversary and about $sqrt(N)$ oracle queries for the quantum adversary,
by Grover's search #cite("GROVER"), and a generic collision search takes about $sqrt(N)$
evaluations and about $N^(1\/3)$ oracle queries #cite("BHT"). These are the costs of
known generic attacks, and no lower bound for a concrete function. $N$ is $2^256$ for
SHA-256 #cite("FIPS180-4"), and the order $r$ of the scalar field, about $2^254$, for
Poseidon2 over BN254, whose collision resistance is an assumption and whose algebraic
cryptanalysis is younger than that of SHA-256 #cite("POSEIDON2"). The hiding of a salted
commitment is a separate property, which each method states in the random-oracle model for
a salt that is secret and drawn independently with high entropy. Each method specification
gives, per configuration, the properties that depend on its in-proof hash
(#rref("VCQ-MTH-7")).

== Adversary models <sec-adversaries>

Properties are stated against two adversaries. The #dfn[classical adversary] computes in
probabilistic polynomial time on classical computers. The #dfn[quantum adversary] also has
a large fault-tolerant quantum computer and, against a privacy property, can record a
presentation now and analyse it later (harvest now, decrypt later). Each proof method
specification and #cite("ZK-MERKLE-CRYPTOSUITE") state, per configuration, which properties
hold against each (#rref("VCQ-MTH-7")).

= Privacy Considerations <sec-privacy>

This section is non-normative.

== What a presentation exposes <sec-priv-exposed>

The verifier learns the result with the number of its solutions, the dataset commitment,
the proof method, the trust list of a trust-list reference, and what the signature mode
releases (Table 5). In hidden mode it learns that a key of the authorization set secured
each credential, and a set with one entry names the only issuer that can have done so. An
unsalted signed message lets a verifier confirm a guess of the credential.

== Reusable evidence <sec-priv-reusable>

#dfn[Reusable evidence] is issuer-signed data that a party other than the holder can check
against the issuer's key for any request. A full-disclosure configuration carries each
credential whole with its issuer proof. Under `ecdsa-sd-2023` #cite("VC-DI-ECDSA") a derived
proof carries the issuer's base signature, the proof-scoped public key and one signature per
shown non-mandatory statement, and its verification takes no value of the request. In
revealed mode the records carry each issuer signature with its signed message. A verifier can
show any of these to others as evidence that the issuer signed those values, and from a
full-disclosure presentation or an `ecdsa-sd-2023` derived proof it can form a method proof
for a later request that the shown values satisfy. Under `bbs-2023` #cite("VC-DI-BBS") each
derived proof is a new zero-knowledge proof of knowledge of the issuer's signature, which
verifiers cannot link to the base proof or to other derived proofs through its proof value,
and it verifies only with its presentation header, which `zksparql-disclosure-methods`
(@sec-method-specs) sets to the request digest $h$\; the shown statements, labels and
positions still recur (@sec-priv-correlation). In hidden mode the verifier receives no issuer signature
(#rref("VCQ-MOD-1")), and the method proof binds $h$ (#rref("VCQ-STM-4")).

== Correlation <sec-priv-correlation>

#cite("VC-DATA-MODEL-2.0") requires of a securing mechanism that it leak no information that
lets verifiers correlate a holder across presentations.

Verifiers that see a value recur in presentations of the same credentials can link those
presentations. Such values are the issuer signatures
and signed messages of revealed mode, the credentials of disclosed mode, an agreed dataset
commitment, a commitment computed without a salt or with a reused one
(#rref("VCQ-ALG-9")), the result itself, and what a method places in `proofValue`. In hidden
mode with a new salt, the recurring values are the result and those that the proof method
declares (#rref("VCQ-MTH-5")). Fresh proof mode (@sec-reuse) adds no recurring
credential-specific value to those of the signature mode.

#issue(2)[
  Revealed mode, disclosed mode and agreed dataset commitments release recurring values by
  design, at the verifier's request and with the holder's approval. Whether a securing
  mechanism that offers them meets that requirement is open. Either the conformance
  claim is limited to hidden mode with a new salt per presentation, or the linkable
  configurations move to a separate profile.
]

== Consent <sec-priv-consent>

The text of a query can be hard for a person to assess, which is why approval covers the
result and the released values (#rref("VCQ-ALG-8")).

== Query history <sec-priv-history>

Several narrow results can together reveal a value that no single result does, for example
through successive comparisons with a date (#rref("VCQ-ALG-7")).

== Choice of proof method and mode <sec-priv-choice>

A request that lists revealed or disclosed mode alone leaves the holder that mode's release
or a refusal. @sec-method-selection gives guidance for the holder service's choice among
several entries.

== Third parties <sec-priv-third>

A credential can state claims about people other than the holder, and a result can release
them. Under open issuers the verifier needs each issuer's controlled identifier document,
and from a retrieval at verification time the document's host, which can be the issuer, can
infer that a credential of that issuer was presented.

== Errors <sec-priv-errors>

An error type can tell the verifier about the holder's credentials, for example that a
credential check failed (#rref("VCQ-ALG-14")).

== Retention <sec-priv-retention>

A retained presentation of revealed or disclosed mode holds issuer-signed data.

= Internationalization Considerations <sec-i18n>

This section is non-normative.

A query is evaluated over the RDF terms that conversion produces, with language tags in
lower case (@sec-conversion). Outside SPARQL operators, services compare strings by code
point without normalization (#rref("VCQ-DOC-11")). A credential graph and `resultGraph`
carry literals without a base direction, so a credential or a CONSTRUCT result that has one
is refused (@sec-conversion, @sec-alg-create).

= Appendix A: Vocabulary and context <sec-vocab-defs>

The vocabulary `https://w3id.org/sparq/vcq#` defines every `vcq:` term in RDF. The context
`https://w3id.org/sparq/vcq/v1` maps the JSON-LD terms of @sec-request and @sec-presentation
to those IRIs and to the reused terms of Table 10. It defines `resultGraph` without a
container, and it defines `proofPurpose`, `proofMethod`, `challenge`, `domain` and
`proofValue` for the type `QueryAnswerProof`.

#rid("VCQ-VOC-1")
A conforming document #strong[MUST] use the terms with the IRIs and datatypes of this
appendix. After publication, the content served at the context URL #strong[MUST] stay the
same byte for byte, and its SHA-256 digest is printed here.

#issue(3)[
  The context and vocabulary files are incomplete, so this draft prints no digest of the
  context, and the examples of @sec-examples have yet to be expanded against it. The files
  lack the terms of issuance profiles, of the presentation proof, of the status and validity
  checks and of the error types, and the property `reuseMode`, which the context maps to
  `vcq:reuseMode` with `@vocab` coercion, with the terms `freshProof`, `linkedReuse` and
  `unlinkedReuse` mapped to their `vcq:` IRIs. They define `resultGraph` with a graph
  container and the `issuer` of `holderBinding` as an ordered list. Publication of the
  completed files with their digest, after a test that the list of `reuseMode` in a request
  and its single value in a presentation expand to those IRIs, closes this issue.
]

The SHA-256 digest of `https://www.w3.org/ns/credentials/v2` is
`59955ced6697d61e03f2b2556febe5308ab16842846f5b586d7f1f7adec92734`, as
#cite("VC-DATA-MODEL-2.0") publishes it.

#rid("VCQ-VOC-2")
Each term of the vocabulary #strong[SHOULD] be dereferenceable to its description in RDF.

== Error types <sec-error-types>

Table 8 gives the algorithm and the step that raise each type, where Profile stands for
Obtain Credential Graph. The side is H for a refusal by a
holder service and V for a rejection by a verifier service.

#table(
  columns: (2.6fr, 2.2fr, 0.6fr),
  table.header[Error type][Raised by][Side],
  [`RESOURCE_LIMIT_ERROR`], [Digest 1 and 6, Validate 1 and 4], [H, V],
  [`MALFORMED_REQUEST_ERROR`], [Digest 1 to 5, Validate 3], [H, V],
  [`INVALID_QUERY_ERROR`], [Validate 4], [H, V],
  [`UNSUPPORTED_ISSUER_POLICY_ERROR`], [Validate 5], [H, V],
  [`PROOF_METHOD_NOT_ADMITTED_ERROR`], [Admit 1 and 2], [H, V],
  [`UNSUPPORTED_CREDENTIAL_CHECK_ERROR`], [Admit 2], [H, V],
  [`VERIFICATION_KEY_MISMATCH_ERROR`], [Admit 3], [H, V],
  [`REQUEST_EXPIRED_ERROR`], [Create 2], [H],
  [`NO_ACCEPTABLE_PROOF_METHOD_ERROR`], [Create 3 and 4], [H],
  [`ISSUER_POLICY_ERROR`], [Policy 1 to 3], [H, V],
  [`CREDENTIAL_NOT_ADMITTED_ERROR`], [Profile, Build 1 and 2, `Derive`, `Order`], [H, V],
  [`CREDENTIAL_CHECK_FAILED_ERROR`], [Create 7], [H],
  [`BOUND_EXCEEDED_ERROR`], [Build 3, Create 8 and 14], [H],
  [`RESULT_NOT_PROVABLE_ERROR`], [Create 8 and 12], [H],
  [`INPUT_COMMITMENT_MISMATCH_ERROR`], [Create 4 and 9, Verify 8], [H, V],
  [`CONSENT_REFUSED_ERROR`], [Create 11], [H],
  [`PROOF_CREATION_ERROR`], [Create 12], [H],
  [`BACKEND_UNAVAILABLE_ERROR`], [Create 12, Verify 13], [H, V],
  [`MALFORMED_PRESENTATION_ERROR`], [Verify 1 and 3], [V],
  [`PRESENTATION_SIZE_ERROR`], [Verify 2], [V],
  [`REQUEST_DIGEST_MISMATCH_ERROR`], [Verify 4], [V],
  [`VALIDITY_WINDOW_ERROR`], [Verify 5, Accept 1], [V],
  [`INVALID_CHALLENGE_ERROR`, `INVALID_DOMAIN_ERROR`], [Verify 6], [V],
  [`PROOF_METHOD_NOT_ACCEPTED_ERROR`], [Verify 7], [V],
  [`SIGNATURE_MODE_ERROR`], [Verify 10, Result 4], [V],
  [`REVEALED_SIGNATURE_ERROR`], [Records 1 to 3], [V],
  [`RESULT_FORM_ERROR`], [Result 1 and 2], [V],
  [`RESULT_SIZE_ERROR`], [Result 3], [V],
  [`RESULT_KIND_ERROR`], [Result 4], [V],
  [`METHOD_PROOF_ERROR`], [Verify 13], [V],
  [`ISSUER_DECISION_ERROR`], [Verify 14], [V],
  [`CHALLENGE_REPLAY_ERROR`], [Accept 2], [V],
  [`CHALLENGE_STORE_ERROR`], [Accept, on a failure of the store], [V],
)

Table 8: the error types.

Repeating an operation on the same input can succeed after `BACKEND_UNAVAILABLE_ERROR`, and
after `VALIDITY_WINDOW_ERROR` for a presentation that arrived before `validFrom`. After
every other type the same input with the same choices fails again.

== Terms <sec-vocab-terms>

#table(
  columns: (1.5fr, 3fr),
  table.header[Kind][Terms in the `vcq:` namespace],
  [Classes], [`QueryRequest`, `QueryAnswerPresentation`, `QueryAnswerProof`,
    `TrustRequirement`, `TrustListReference`, `OpenIssuers`, `IssuerKeys`, `SignatureMode`,
    `ReuseMode`, `IssuanceProfile`, `ProcessingError`],
  [Signature modes], [`hidden`, `revealed`, `disclosed`],
  [Credential reuse modes], [`freshProof`, and the reserved `linkedReuse` and
    `unlinkedReuse`],
  [Proof purpose], [`queryAnswer`],
  [Issuance profiles], [`DataIntegrityRdfc`, `DataIntegrityJcs`, `DataIntegritySd`,
    `JoseCose`, `MerkleRoot`, and the reserved `VcSdJwt` and `SdJwtVc`],
  [Properties of a request], [`query`, `trustedIssuers`, `securingMechanism`, `issuer`,
    `trustListUrl`, `trustListDigest`, `signatureMode`, `reuseMode`, `proofMethod`, `method`,
    `verificationKey`, `parameters`, `maxPresentationBytes`, `maxResultSize`,
    `inputCommitment`, `holderBinding`, `statusPolicy`, `acceptedSnapshot`,
    `allowMissingStatus`, `validityTime`, `earliestCreated`],
  [Properties of a presentation], [`requestDigest`, `inputCommitment`, `signatureMode`,
    `reuseMode`, `revealedSignature`, `credentialIndex`, `securingMechanism`,
    `signedMessage`, `signatureValue`, `trustListContent`, `result`, `resultGraph`,
    `proofMethod`],
  [Input dataset], [`verifiedIssuers`, the name of the issuer graph, and `verifiedIssuer`],
  [Error types], [The names of Table 8 other than the two of Data Integrity],
)

Table 9: the terms of the vocabulary.

#table(
  columns: (2fr, 1.6fr, 1.4fr),
  table.header[JSON-LD terms][Namespace][Defined by],
  [`verificationMethod`, `cryptosuite`, `challenge`, `domain`, `proofValue`, `proofPurpose`,
    `proof`], [`https://w3id.org/security#`], [#cite("VC-DATA-INTEGRITY")],
  [`Multikey`, `controller`, `publicKeyMultibase`], [`https://w3id.org/security#`],
    [#cite("CID")],
  [`validFrom`, `validUntil`, `VerifiablePresentation`],
    [`https://www.w3.org/2018/credentials#`], [#cite("VC-DATA-MODEL-2.0")],
)

Table 10: the reused terms. On a query request, `validFrom`, `validUntil`, `challenge` and
`domain` have the meaning that @sec-replay-props gives them.

A time has the datatype `xsd:dateTime`. The two bounds
and `credentialIndex` have `xsd:nonNegativeInteger`, and `allowMissingStatus` has
`xsd:boolean`. `parameters` and `result` are `rdf:JSON` literals, and a `cryptosuite` value
has `sec:cryptosuiteString`. The values of `signatureMode`, `reuseMode`, `securingMechanism`,
`method`, `issuer`, `trustListUrl` and of `proofMethod` on a presentation proof are IRIs.

== Verification result <sec-verification-result>

The output of Verify Answer Presentation (@sec-alg-verify) is a verification result with
these items.

/ `verified`: A boolean.
/ `verifiedDocument`: The presentation without `proof`.
/ `mediaType`: `application/vp`.
/ `errors`, `warnings`: Lists of error types (@sec-errors).
/ `query`, `result`, `resultKind`, `proofMethod`: The query of the stored request, the
  result, its kind and the IRI of the proof method used.
/ `checks`: The credential checks that the stored request requires.
/ `policyForm`, `authorizationSet`: The form of the issuer policy and, for a trust-list
  reference and listed keys, the authorization set. Acceptance means that, for each
  credential, some entry of this set holds the key that secured it.
/ `agreed`: Whether the stored request carried `inputCommitment`.
/ `acceptedRecords`: Under open issuers, the revealed signature records.

When step 16 returns, `verified` is true and both lists are empty. When a step raises an
error, the algorithm returns a result in which `verified` is false, `errors` holds that one
error type, `warnings` is empty and every other item is null.

In the output of the general verification algorithm of #cite("VC-DATA-MODEL-2.0"),
`status` is `verified`, `document` is `verifiedDocument`, and for a rejected presentation
`errors` holds one ProblemDetails object whose `type` is the error type. Its `controller`
and `controlledIdentifierDocument` are null, since a presentation proof has no verification
method.

== Canonical result <sec-canonical-result>

The canonical form of an ASK result is a JSON object with exactly two members: `head`, an
empty object, and `boolean`. The canonical form of a SELECT result is a JSON object with
exactly two members:

- `head`, an object whose one member `vars` lists the variables in the order of the query's
  SELECT clause, or for `SELECT *` the query's in-scope variables sorted by code point;
- `results`, an object whose one member `bindings` lists one object per solution, in a
  canonical row order. A solution's object has one member per bound variable, encoded as
  #cite("SPARQL12-RESULTS-JSON") specifies. A literal of the datatype `xsd:string` is
  written without `datatype`, and a language tag in lower case. Blank nodes are labelled
  `b0`, `b1` and so on at their first occurrence in reading order. That order follows the
  bindings, within a binding the order of `vars`, and within a triple term subject,
  predicate, object.

The #dfn[canonical term order] places a blank node before an IRI, an IRI before a literal,
and a literal before a triple term. It orders two terms of one kind by the code points of
their canonical N-Triples forms #cite("RDF12-N-TRIPLES"), written with every blank node
label left empty. Two blank nodes are therefore tied.

The #dfn[value order] of the values of an order condition places an unbound value first,
then blank nodes, IRIs by the code points of their IRI strings, literals, and triple terms
by the canonical term order. Literals are ordered by group: numeric literals other than
NaN, then `xsd:string`, `xsd:boolean`, `xsd:dateTime` and `xsd:date` literals, then all
others. Only a literal whose lexical form is valid for its datatype belongs to one of the
first five groups. Inside those groups the operator `<` of Definition 2 decides, and the
canonical term order decides where `<` leaves two literals unordered and in the last group.

A #dfn[canonical row order] is an order of the solutions of a result in which each solution
is at or before the next under the following comparison. With `ORDER BY`, the values of the
order conditions are compared first, in turn, by the value order in the direction of each
condition. Then, and without `ORDER BY` from the start, the cells are compared column by
column in the order of `vars`, by the canonical term order, with an unbound cell before
every term. Solutions that stay tied differ in blank nodes alone, and each order of them is
canonical. A result with blank nodes can thus have several canonical forms. The choice of
the solutions that `LIMIT` and `OFFSET` keep stays with #rref("VCQ-ANS-4").

#issue(4)[
  The value order is designed to be total up to blank nodes and to agree with SPARQL 1.2
  wherever SPARQL 1.2 orders two values. Unchecked is that SPARQL 1.2 orders every pair
  inside a group and no pair of literals across groups, notably for `xsd:dateTime` values
  without a time zone and for triple terms. A check against the final
  #cite("SPARQL12-QUERY") with a vector per group closes this. The order under a
  condition outside `vars` whose values `DISTINCT` merges is open too, until a rule or a
  refusal under #rref("VCQ-ANS-6") settles it.
]

The canonical form of a CONSTRUCT result is the value of `resultGraph` with at least one
triple.

The #dfn[canonical result] of a result is the byte sequence `CanonicalResult` of it. For a
SELECT or ASK result it is the JCS serialization of a canonical form. For a CONSTRUCT result
it is the canonical N-Quads of the result graph under RDFC-1.0, taken as a default graph.

== Key conversion <sec-key-conversion>

Table 11 gives the forms of one public key as a Multikey #cite("CID"), a JSON Web Key and a
COSE key, and the algorithm of the `vcq:JoseCose` profile.

#table(
  columns: (0.8fr, 1.5fr, 1.5fr, 1.5fr, 1fr),
  table.header[Key type][Multikey][JSON Web Key][COSE key][Algorithm: JOSE name, COSE
    value],
  [Ed25519], [The 32-byte public key with the Ed25519 header], [`kty` `OKP`, `crv`
    `Ed25519`, `x` the 32 bytes #cite("RFC8037")], [`kty` OKP, `crv` Ed25519, `x` the 32
    bytes #cite("RFC9053")], [`EdDSA`, −8],
  [P-256], [The compressed point with the P-256 header], [`kty` `EC`, `crv` `P-256`, `x`
    and `y` the coordinates of the point #cite("RFC7518")], [`kty` EC2, `crv` P-256, `x` and
    `y` the coordinates #cite("RFC9053")], [`ES256`, −7],
  [P-384], [The compressed point with the P-384 header], [`kty` `EC`, `crv` `P-384`, `x`
    and `y` the coordinates #cite("RFC7518")], [`kty` EC2, `crv` P-384, `x` and `y` the
    coordinates #cite("RFC9053")], [`ES384`, −35],
)

Table 11: key forms and algorithms. A coordinate has the fixed length of its curve, and a
JSON Web Key carries it in base64url without padding.

= Appendix B: Examples <sec-examples>

This section is non-normative. Long values are shortened with `…`. The proof method IRI
`https://method.example/proof/v1` stands for a real one.

== A request with listed keys <sec-ex-over18>

The venue of @sec-overview sends the query of Example 1 with holder binding.

```json
{
  "@context": "https://w3id.org/sparq/vcq/v1",
  "type": "QueryRequest",
  "query": "PREFIX cred: <https://www.w3.org/2018/credentials#>\n… ASK {\n  GRAPH ?licence {\n …",
  "trustedIssuers": [{
    "type": "IssuerKeys",
    "securingMechanism": ["DataIntegrityRdfc"],
    "issuer": "https://licensing.example/",
    "verificationMethod": [{
      "id": "https://licensing.example/keys#2026",
      "type": "Multikey",
      "controller": "https://licensing.example/",
      "publicKeyMultibase": "z6Mk…"
    }]
  }],
  "cryptosuite": ["eddsa-rdfc-2022"],
  "signatureMode": ["hidden"],
  "holderBinding": {},
  "proofMethod": [{
    "method": "https://method.example/proof/v1",
    "verificationKey": "uYc9B…",
    "parameters": { "maxCredentials": 4 }
  }],
  "maxPresentationBytes": 2000000,
  "maxResultSize": 1,
  "challenge": "u3Jd8…",
  "domain": "x509_san_dns:venue.example",
  "validFrom": "2026-12-13T10:00:00Z",
  "validUntil": "2026-12-13T10:05:00Z"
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
  "result": { "head": {}, "boolean": true },
  "proof": {
    "type": "QueryAnswerProof",
    "proofPurpose": "queryAnswer",
    "proofMethod": "https://method.example/proof/v1",
    "challenge": "u3Jd8…",
    "domain": "x509_san_dns:venue.example",
    "proofValue": "uAAEC…"
  }
}
```

The verifier service builds the statement from its stored request, its one entry and the
authorization set with the authority's key, and from the presentation's commitment, the
canonical result of `true`, the mode `hidden`, the result kind of that mode and no records. The witness is the licence
with its issuer proof, the salt, and a holder signature over the request digest.

- S1: the issuer proof of the licence verifies under the listed key, through the profile
  `vcq:DataIntegrityRdfc` and the cryptosuite `eddsa-rdfc-2022`.
- S2: `uq0Lx…` is the commitment of this one licence under the salt.
- S3: `true` is the answer of the query over the dataset of the licence.
- S4: the result has size 1, one credential is within `maxCredentials`, and the key that the
  licence states for its subject signed the request digest.

== A request over an agreed dataset <sec-ex-agreed>

A lender holds the dataset commitment of bank statements that it agreed with an applicant.
These two
members carry the question:

```json
{
  "query": "PREFIX ex: <https://bank.example/terms#>\nASK { GRAPH ?s { ?payment a ex:Payment ; ex:status ex:Returned . } }",
  "inputCommitment": "uq0Lx…"
}
```

The presentation carries `"boolean": false` and the same `inputCommitment`, so the lender
learns that the agreed statements contain no returned payment.

== Open issuers in revealed mode <sec-ex-open>

A request with `"trustedIssuers": [{ "type": "OpenIssuers", "securingMechanism":
["DataIntegrityRdfc"] }]` and `"signatureMode": ["revealed"]` admits any issuer. The
presentation then carries one record per credential:

```json
{
  "signatureMode": "revealed",
  "revealedSignature": [{
    "credentialIndex": 0,
    "securingMechanism": "DataIntegrityRdfc",
    "cryptosuite": "eddsa-rdfc-2022",
    "issuer": "https://university.example/",
    "verificationMethod": { "id": "https://university.example/keys#1", "type": "Multikey",
      "controller": "https://university.example/", "publicKeyMultibase": "z6Mk…" },
    "signedMessage": "uH4sI…",
    "signatureValue": "uMEUC…"
  }]
}
```

== A trust-list reference and credential checks <sec-ex-checks>

```json
{
  "trustedIssuers": [{
    "type": "TrustListReference",
    "securingMechanism": ["DataIntegrityRdfc", "MerkleRoot"],
    "trustListUrl": "https://registry.example/issuers.bin",
    "trustListDigest": "uP7mA…"
  }],
  "statusPolicy": { "acceptedSnapshot": ["uJ9x1…"], "allowMissingStatus": false },
  "validityTime": "2026-12-13T10:00:00Z",
  "earliestCreated": "2026-01-01T00:00:00Z"
}
```

Every credential is secured by a key of the list, has its status bit clear in the named
snapshot, is valid at the stated time, and has an issuer proof
created on or after 1 January 2026.

= Appendix C: Test-vector index <sec-vectors>

This section is non-normative.

Test vectors are files, each keyed to the requirement identifiers that it exercises.
Vectors that involve a method proof belong to the proof method specifications
(#rref("VCQ-MTH-7")). The files will include informative SHACL shapes with the nodes of type
`vcq:QueryRequest` and `vcq:QueryAnswerPresentation` as focus nodes. An implementation
report lists the vectors that it passes per requirement identifier.

#table(
  columns: (1.3fr, 2.7fr, 1.2fr),
  table.header[Set][Content][Exercises],
  [Request digest], [Requests as bytes with their digests], [#rref("VCQ-ALG-2")],
  [Request validation], [Requests that break one requirement each, with the error type],
    [groups DOC and REQ],
  [Issuance], [One credential per issuance profile, with its credential graph and issuer
    record, and credentials that each profile refuses], [group ISS],
  [Result forms], [Canonical results for the three query forms, with rows in canonical
    order, and near misses with the error type], [#rref("VCQ-ALG-10")],
  [String comparison], [Requests and results whose strings differ in Unicode normalization
    or in the case of a language tag], [#rref("VCQ-DOC-11")],
  [Revealed records], [Record sequences that pass and that fail, per form of issuer policy],
    [#rref("VCQ-PRE-5"), #rref("VCQ-PRE-6")],
  [Verification order], [Presentations with two faults each, with the one error type that
    the order of steps yields], [#rref("VCQ-ALG-11")],
  [Acceptance], [Sequences of Accept calls with clock readings and outcomes],
    [#rref("VCQ-ALG-13")],
)

Table 12: the sets of test vectors.

= Appendix D: Requirement index <sec-req-index>

This index is normative (@sec-conformance).

#table(
  columns: (1.3fr, 1fr, 1.3fr, 1fr, 1.3fr, 1fr),
  table.header[Identifier][Classes][Identifier][Classes][Identifier][Classes],
  [#rref("VCQ-CNF-1")], [V, H], [#rref("VCQ-CNF-2")], [V, H], [#rref("VCQ-CNF-3")], [VO],
  [#rref("VCQ-DOC-1")], [QR, AP, V, H], [#rref("VCQ-DOC-2")], [QR, AP], [#rref("VCQ-DOC-3")], [V, H],
  [#rref("VCQ-DOC-4")], [QR, AP, V, H], [#rref("VCQ-DOC-5")], [QR, AP, V, H, M], [#rref("VCQ-DOC-6")], [QR, AP],
  [#rref("VCQ-DOC-7")], [V, H], [#rref("VCQ-DOC-8")], [QR, AP], [#rref("VCQ-DOC-9")], [QR, AP, V, H],
  [#rref("VCQ-DOC-10")], [QR], [#rref("VCQ-DOC-11")], [V, H, M], [#rref("VCQ-DOC-12")], [QR, AP],
  [#rref("VCQ-DOC-13")], [QR, AP], [#rref("VCQ-REQ-1")], [QR], [#rref("VCQ-REQ-2")], [V],
  [#rref("VCQ-REQ-3")], [QR, V, H], [#rref("VCQ-REQ-4")], [QR], [#rref("VCQ-REQ-5")], [QR],
  [#rref("VCQ-REQ-6")], [QR], [#rref("VCQ-REQ-7")], [QR], [#rref("VCQ-REQ-8")], [QR],
  [#rref("VCQ-REQ-9")], [QR], [#rref("VCQ-REQ-10")], [QR], [#rref("VCQ-REQ-11")], [QR],
  [#rref("VCQ-REQ-12")], [QR], [#rref("VCQ-REQ-13")], [QR], [#rref("VCQ-REQ-14")], [QR],
  [#rref("VCQ-REQ-15")], [V], [#rref("VCQ-REQ-16")], [QR], [#rref("VCQ-REQ-17")], [QR, V],
  [#rref("VCQ-REQ-18")], [QR, V], [#rref("VCQ-REQ-19")], [QR], [#rref("VCQ-REQ-20")], [QR, H],
  [#rref("VCQ-REQ-21")], [QR], [#rref("VCQ-REQ-22")], [QR], [#rref("VCQ-REQ-23")], [QR],
  [#rref("VCQ-REQ-24")], [QR], [#rref("VCQ-PRE-1")], [AP], [#rref("VCQ-PRE-2")], [AP],
  [#rref("VCQ-PRE-3")], [AP], [#rref("VCQ-PRE-4")], [V, H], [#rref("VCQ-PRE-5")], [AP],
  [#rref("VCQ-PRE-6")], [AP], [#rref("VCQ-PRE-7")], [AP, H], [#rref("VCQ-PRE-8")], [AP],
  [#rref("VCQ-PRE-9")], [V], [#rref("VCQ-PRE-10")], [AP, V], [#rref("VCQ-PRE-11")], [AP, V, H],
  [#rref("VCQ-ISS-1")], [V, H, M], [#rref("VCQ-ISS-2")], [IP], [#rref("VCQ-ISS-3")], [QR, V, H],
  [#rref("VCQ-ISS-4")], [M], [#rref("VCQ-ISS-5")], [M], [#rref("VCQ-ISS-6")], [V, H, M],
  [#rref("VCQ-DAT-1")], [M], [#rref("VCQ-DAT-2")], [M], [#rref("VCQ-DAT-3")], [M],
  [#rref("VCQ-DAT-4")], [M], [#rref("VCQ-DAT-5")], [H, M], [#rref("VCQ-ANS-1")], [AP, H, M],
  [#rref("VCQ-ANS-2")], [V, M], [#rref("VCQ-ANS-3")], [M], [#rref("VCQ-ANS-4")], [H, M],
  [#rref("VCQ-ANS-5")], [H], [#rref("VCQ-ANS-6")], [M], [#rref("VCQ-AUT-1")], [M],
  [#rref("VCQ-AUT-2")], [V, H], [#rref("VCQ-AUT-3")], [M], [#rref("VCQ-AUT-4")], [M],
  [#rref("VCQ-AUT-5")], [V], [#rref("VCQ-AUT-6")], [V, H], [#rref("VCQ-MOD-1")], [H, M],
  [#rref("VCQ-MOD-2")], [M], [#rref("VCQ-MOD-3")], [M], [#rref("VCQ-CHK-1")], [M],
  [#rref("VCQ-CHK-2")], [M], [#rref("VCQ-CHK-3")], [M], [#rref("VCQ-CHK-4")], [M],
  [#rref("VCQ-CHK-5")], [M], [#rref("VCQ-CHK-6")], [V], [#rref("VCQ-CHK-7")], [M],
  [#rref("VCQ-CHK-8")], [M], [#rref("VCQ-STM-1")], [M], [#rref("VCQ-STM-2")], [M],
  [#rref("VCQ-STM-3")], [M], [#rref("VCQ-STM-4")], [M], [#rref("VCQ-STM-5")], [V],
  [#rref("VCQ-STM-6")], [M], [#rref("VCQ-MTH-1")], [M], [#rref("VCQ-MTH-2")], [M],
  [#rref("VCQ-MTH-3")], [M], [#rref("VCQ-MTH-4")], [M], [#rref("VCQ-MTH-5")], [M],
  [#rref("VCQ-MTH-6")], [M], [#rref("VCQ-MTH-7")], [M], [#rref("VCQ-MTH-8")], [M],
  [#rref("VCQ-MTH-9")], [M], [#rref("VCQ-MTH-10")], [M], [#rref("VCQ-HASH-1")], [M],
  [#rref("VCQ-HASH-2")], [M], [#rref("VCQ-HASH-3")], [V, H], [#rref("VCQ-ALG-1")], [V, H],
  [#rref("VCQ-ALG-2")], [V, H], [#rref("VCQ-ALG-3")], [V, H], [#rref("VCQ-ALG-4")], [V, H],
  [#rref("VCQ-ALG-5")], [H, M], [#rref("VCQ-ALG-6")], [H], [#rref("VCQ-ALG-7")], [H],
  [#rref("VCQ-ALG-8")], [H], [#rref("VCQ-ALG-9")], [H], [#rref("VCQ-ALG-10")], [AP, V],
  [#rref("VCQ-ALG-11")], [V], [#rref("VCQ-ALG-12")], [V], [#rref("VCQ-ALG-13")], [V],
  [#rref("VCQ-ALG-14")], [V, H, M], [#rref("VCQ-ALG-15")], [H], [#rref("VCQ-VOC-1")], [QR, AP, VO],
  [#rref("VCQ-VOC-2")], [VO], [], [], [], [],
)

Table 13: the requirement identifiers and the classes that each binds.

= Appendix E: Carrying protocols <sec-carrying>

This section is non-normative.

A companion document defines the carriage of the two documents by OpenID for Verifiable
Presentations #cite("OPENID4VP"), with these correspondences:

- the request's `challenge` is the protocol's `nonce`;
- the request's `domain` is the verifier's `client_id`.


A carrying protocol authenticates the verifier under the identifier in `domain` and protects
the request and the presentation in transit. It delivers the presentation as the bytes that
the holder service produced, with the media type `application/vp`.

= Appendix F: Proof method specifications <sec-method-specs>

This section is non-normative.

Five proof method documents, written to the requirements of @sec-methods, are released
together with this specification: `zksparql-circuit-method`, `zksparql-zkvm-method`,
`zksparql-zkrdf-method`, `zksparql-disclosure-methods` and `zksparql-tee-method`. Each describes the state of its
implementation. No sparq implementation yet computes the request
digest by the algorithm of @sec-alg-digest.

= Appendix G: Revision history <sec-revisions>

This section is non-normative.

This draft of 14 December 2026 replaces the data-model draft of 10 October 2026
(`zksparql-answers`, "Zero-Knowledge SPARQL Answers: Request and Presentation Data Model"). It
is a rewrite in the form of a W3C specification:

- The title names what the specification covers: SPARQL query answers over verifiable
  credentials, with any proof method.
- Issuance profiles turn each kind of secured credential into an RDF graph before any proof
  method runs, so every method works over the same widely used W3C cryptosuites where its
  construction allows.
- The statement, the input dataset, exact answers and contained results have mathematical
  definitions; requirements carry identifiers and belong to classes of products.
- Proof methods are specified in their own documents, have configurations, and state their
  security properties against a classical and a quantum adversary (@sec-adversaries).
- The canonical row order rests on a total value order (Issue 4), and the profile
  `vcq:JoseCose` is at risk (Issue 5).

= Appendix H: Proof of the monotonicity lemma <sec-lemma-proof>

This section is non-normative.

The proof is an induction over the grammar. A basic graph pattern that matches triples of
$V$ matches their images in $D'$. The cases of Join and Union follow from the semantics of
#cite("PEREZ-2009"), and Graph follows because $sigma$ maps graph names to graph names. For
Filter and Extend, the value or error of $e$ for $mu$ depends on $mu$ alone, also where a
variable of $e$ is unbound, and $e$ treats a blank node only by its identity, which the
injective $sigma$ preserves.

#issue(1)[
  The cases of Filter and Extend rest on the claim that every function and operator of
  SPARQL 1.2 other than `BNODE` gives, for $sigma(mu)$, the image under $sigma$ of its value
  for $mu$. A check of each function of the SPARQL 1.2 function library closes this issue,
  as does a restriction of $e$ to a list of checked functions.
]


= Appendix I: Profile algorithms <sec-profile-algorithms>

This appendix gives the steps of the profiles of Table 4, which Obtain
Credential Graph (@sec-issuance-model) runs in its step 2.

== Data Integrity with RDF canonicalization <sec-profile-rdfc>

The profile `vcq:DataIntegrityRdfc` covers `eddsa-rdfc-2022` #cite("VC-DI-EDDSA") and
`ecdsa-rdfc-2019` #cite("VC-DI-ECDSA") with a P-256 or a P-384 key. Its input is the
credential with its `proof`.

+ Require that `proof` is one map with exactly the members `type`, `cryptosuite`,
  `verificationMethod`, `proofPurpose` and `proofValue`, and optionally `created`. Require
  the type `DataIntegrityProof`, a cryptosuite of this profile and the proof purpose
  `assertionMethod`.
+ Let `verificationMethod` be `proof.verificationMethod` and `publicKey` be `keyFor` of it.
  Require that the key exists and has the key type of the cryptosuite. Refuse an Ed25519 key
  of small order, which #cite("VC-DI-EDDSA") describes.
+ Run the cryptosuite's Verify Proof algorithm with `publicKey` in place of every key that
  it retrieves and with the service's fixed context copies. Require that it returns
  `verified` true.
+ Let `payload` be the `verifiedDocument` that the algorithm returns. Let `signedMessage` be
  the bytes over which the algorithm verifies the signature: the hash of the canonical proof
  configuration followed by the hash of the canonical form of the credential without
  `proof`. The proof configuration is `proof` without `proofValue` and with the `@context`
  of the credential. Let `signatureValue` be the decoded `proof.proofValue`, `created` be
  `proof.created` when present, `coverage` be `whole` and `identifier` be the cryptosuite
  name.

== Data Integrity with JSON canonicalization <sec-profile-jcs>

The profile `vcq:DataIntegrityJcs` covers `eddsa-jcs-2022` #cite("VC-DI-EDDSA"). It runs the
four steps of @sec-profile-rdfc with that name and with the Verify Proof algorithm of that
cryptosuite, which canonicalizes with JCS #cite("RFC8785"). In step 1 the proof also has the
member `@context`, which the cryptosuite adds to the proof of every document with an
`@context` and compares with the beginning of the document's `@context`.

== Data Integrity with selective disclosure <sec-profile-sd>

The profile `vcq:DataIntegritySd` covers the derived proofs of `ecdsa-sd-2023`
#cite("VC-DI-ECDSA") and of `bbs-2023` #cite("VC-DI-BBS") in its baseline feature option.
Its input is a secured view: the credential with selected claims and a derived proof that
the holder derives from the issuer's base proof.

+ Apply step 1 of @sec-profile-rdfc with the two cryptosuite names of this profile, and
  step 2.
+ Run the cryptosuite's Verify Derived Proof algorithm with `publicKey` and the fixed context
  copies. For `ecdsa-sd-2023` this profile fixes the keys, whatever key a step of the
  cryptosuite names: the base signature verifies under `publicKey`, and the signatures over
  the disclosed N-Quads verify under the proof-scoped key that the derived proof carries.
  Require that the algorithm returns `verified` true.
+ Let `payload` be the returned `verifiedDocument`, `coverage` be `view`, `created` be
  `proof.created` when present and `identifier` be the cryptosuite name.

== JOSE and COSE envelopes <sec-profile-jose>

The profile `vcq:JoseCose` covers credentials secured as `application/vc+jwt` or
`application/vc+cose` #cite("VC-JOSE-COSE"). Its input is the bytes of the envelope with
that media type.

+ Decode the envelope as #cite("VC-JOSE-COSE") specifies for the media type. Read the
  algorithm and `kid` from the protected header. Require that `kid` is the absolute IRI of a
  verification method, which a COSE envelope carries in UTF-8. Let `verificationMethod` be
  that IRI.
+ Let `publicKey` be `keyFor(verificationMethod)`. Require that it exists and that the
  algorithm is the one that @sec-key-conversion gives for its key type.
+ Verify the signature of the envelope under `publicKey`, in the key format of
  @sec-key-conversion. Require success.
+ Let `payload` be the decoded payload, a JSON document, and require #rref("VCQ-DOC-1") for
  it. Require that the envelope has neither an `nbf` nor an `aud` claim. Where it has an
  `iss` claim, require that the claim equals `payload.issuer` when that is a string, and
  `payload.issuer.id` when it is a map.
+ Let `created` be the instant of the `iat` claim and `expires` that of the `exp` claim,
  each when present. Let `coverage` be `whole` and `identifier` be the JOSE name of the
  algorithm.

The validity check tests `expires`, before which the envelope is valid, against
`validityTime` (@sec-credential-checks).

#issue(5)[
  No implementation and no test vector exercises this profile. Its treatment of repeated
  claims, of the integer-keyed claims of a COSE envelope and of `JsonWebKey` verification
  methods is open. Steps and vectors for these cases close this issue, as does removal of
  the profile.
]

== Merkle-root cryptosuites <sec-profile-merkle>

The profile `vcq:MerkleRoot` covers the Merkle-root cryptosuites
#cite("ZK-MERKLE-CRYPTOSUITE"). In a hash tree each leaf is the hash of the encoding of one
quad, and each inner node is the hash of its two children, so two sets of quads with one
root give a collision of the hash. The issuer signs a salted message that commits to the roots and to the number of
quads. A proof method authenticates one quad by the sibling hashes on the path from its leaf
to a signed root, from which it computes the root again. The input is the credential with
its `proof`.

+ Apply steps 1 and 2 of @sec-profile-rdfc with the names of the Merkle-root cryptosuites.
+ Run the cryptosuite's Verify Proof algorithm with `publicKey`. Require success.
+ Let `payload` be the credential without `proof`. Let `signedMessage` be the cryptosuite's
  salted message and `signatureValue` its signature. Let `created` be `proof.created` when
  present, `coverage` be `whole` and `identifier` be the cryptosuite name.

== Reserved IRIs <sec-profile-reserved>

`vcq:VcSdJwt` is reserved for credentials secured as `application/vc+sd-jwt`
#cite("VC-JOSE-COSE"), whose disclosures select claims of a JSON-LD credential. Its profile has to define the
processing of disclosures, the coverage and the conversion of the disclosed claims.
`vcq:SdJwtVc` is reserved for the SD-JWT VC format #cite("SD-JWT-VC"), whose claims are JSON
without a JSON-LD context, so that its profile also needs a mapping from claims to RDF.


= References <sec-refs>

== Normative references <sec-refs-normative>

#references((
  ("BCP47", [Phillips, A.; Davis, M. (eds). #emph[Tags for Identifying Languages]. BCP 47,
    RFC 5646, IETF, September 2009. https://www.rfc-editor.org/info/bcp47.]),
  ("CID", [Jones, M. B.; Sporny, M. (eds). #emph[Controlled Identifiers v1.0]. W3C
    Recommendation, 15 May 2025. https://www.w3.org/TR/2025/REC-cid-1.0-20250515/.]),
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
  ("JSON-LD11", [Kellogg, G.; Champin, P.-A.; Longley, D. (eds). #emph[JSON-LD 1.1]. W3C
    Recommendation, 16 July 2020. https://www.w3.org/TR/2020/REC-json-ld11-20200716/.]),
  ("JSON-LD11-API", [Kellogg, G.; Longley, D.; Champin, P.-A. (eds). #emph[JSON-LD 1.1
    Processing Algorithms and API]. W3C Recommendation, 16 July 2020.
    https://www.w3.org/TR/2020/REC-json-ld11-api-20200716/.]),
  ("RDF-CANON", [Longley, D.; Kellogg, G.; Yamamoto, D. (eds). #emph[RDF Dataset
    Canonicalization]. W3C Recommendation, 21 May 2024.
    https://www.w3.org/TR/2024/REC-rdf-canon-20240521/.]),
  ("RDF12-CONCEPTS", [Kellogg, G.; Hartig, O.; Champin, P.-A.; Seaborne, A. (eds).
    #emph[RDF 1.2 Concepts and Abstract Data Model]. W3C Candidate Recommendation Snapshot,
    7 April 2026. https://www.w3.org/TR/2026/CR-rdf12-concepts-20260407/.]),
  ("RDF12-N-TRIPLES", [Kellogg, G.; Tomaszuk, D. (eds). #emph[RDF 1.2 N-Triples]. W3C work
    in progress. https://www.w3.org/TR/rdf12-n-triples/.]),
  ("RDF12-SEMANTICS", [Patel-Schneider, P.; Arndt, D.; Franconi, E. (eds). #emph[RDF 1.2
    Semantics]. W3C Candidate Recommendation Draft, 24 September 2026.
    https://www.w3.org/TR/2026/CRD-rdf12-semantics-20260924/.]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997. https://www.rfc-editor.org/rfc/rfc2119.]),
  ("RFC7518", [Jones, M. #emph[JSON Web Algorithms (JWA)]. RFC 7518, IETF, May 2015.
    https://www.rfc-editor.org/rfc/rfc7518.]),
  ("RFC8037", [Liusvaara, I. #emph[CFRG Elliptic Curve Diffie-Hellman (ECDH) and Signatures
    in JSON Object Signing and Encryption (JOSE)]. RFC 8037, IETF, January 2017.
    https://www.rfc-editor.org/rfc/rfc8037.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174.]),
  ("RFC8259", [Bray, T. (ed). #emph[The JavaScript Object Notation (JSON) Data Interchange
    Format]. RFC 8259, IETF, December 2017. https://www.rfc-editor.org/rfc/rfc8259.]),
  ("RFC8785", [Rundgren, A.; Jordan, B.; Erdtman, S. #emph[JSON Canonicalization Scheme
    (JCS)]. RFC 8785, June 2020. https://www.rfc-editor.org/rfc/rfc8785.]),
  ("RFC9053", [Schaad, J. #emph[CBOR Object Signing and Encryption (COSE): Initial
    Algorithms]. RFC 9053, IETF, August 2022. https://www.rfc-editor.org/rfc/rfc9053.]),
  ("SPARQL12-QUERY", [Hartig, O.; Seaborne, A.; Taelman, R.; Williams, G.; Pellissier Tanon, T.
    (eds). #emph[SPARQL 1.2 Query Language]. W3C Working Draft, 8 October 2026.
    https://www.w3.org/TR/2026/WD-sparql12-query-20261008/.]),
  ("SPARQL12-RESULTS-JSON", [Seaborne, A.; Taelman, R.; Williams, G.; Pellissier Tanon, T.
    (eds). #emph[SPARQL 1.2 Query Results JSON Format]. W3C Working Draft, 13 August 2026.
    https://www.w3.org/TR/2026/WD-sparql12-results-json-20260813/.]),
  ("VC-BITSTRING-STATUS-LIST", [Sporny, M.; Longley, D.; Prorock, M.; Alkhraishi, M. (eds).
    #emph[Bitstring Status List v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-bitstring-status-list-20250515/.]),
  ("VC-CONFIDENCE-METHOD", [Andrieu, J.; Chen, D. (eds). #emph[Verifiable Credential
    Confidence Methods v1.0]. W3C Working Draft, 4 December 2026.
    https://www.w3.org/TR/2026/WD-vc-confidence-method-20261204/.]),
  ("VC-DATA-INTEGRITY", [Sporny, M.; Thibodeau Jr, T.; Herman, I.; Longley, D.; Bernstein, G.
    (eds). #emph[Verifiable Credential Data Integrity 1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-data-integrity-20250515/.]),
  ("VC-DATA-MODEL-2.0", [Sporny, M.; Thibodeau Jr, T.; Herman, I.; Cohen, G.; Jones, M. B.
    (eds). #emph[Verifiable Credentials Data Model v2.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-data-model-2.0-20250515/.]),
  ("VC-DI-BBS", [Bernstein, G.; Sporny, M. (eds). #emph[Data Integrity BBS Cryptosuites
    v1.0]. W3C Candidate Recommendation Draft, 10 September 2026.
    https://www.w3.org/TR/2026/CRD-vc-di-bbs-20260910/.]),
  ("VC-DI-ECDSA", [Sporny, M.; Longley, D.; Bernstein, G. (eds). #emph[Data Integrity ECDSA
    Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-ecdsa-20250515/.]),
  ("VC-DI-EDDSA", [Sporny, M.; Bernstein, G.; Thibodeau Jr, T. (eds). #emph[Data Integrity
    EdDSA Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-eddsa-20250515/.]),
  ("VC-JOSE-COSE", [Jones, M. B.; Prorock, M.; Cohen, G. (eds). #emph[Securing Verifiable
    Credentials using JOSE and COSE]. W3C Recommendation, 13 October 2026.
    https://www.w3.org/TR/2026/REC-vc-jose-cose-20261013/.]),
  ("XMLSCHEMA11-2", [Peterson, D.; Gao, S.; Malhotra, A.; Sperberg-McQueen, C. M.;
    Thompson, H. S. (eds). #emph[W3C XML Schema Definition Language (XSD) 1.1 Part 2:
    Datatypes]. W3C Recommendation, 5 April 2012.
    https://www.w3.org/TR/2012/REC-xmlschema11-2-20120405/.]),
  ("XPATH-FUNCTIONS-31", [Kay, M. (ed). #emph[XPath and XQuery Functions and Operators 3.1].
    W3C Recommendation, 21 March 2017.
    https://www.w3.org/TR/2017/REC-xpath-functions-31-20170321/.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 2026. Published on this site as
    `zk-merkle-cryptosuite`.]),
))

== Informative references <sec-refs-informative>

#references((
  ("BHT", [Brassard, G.; Høyer, P.; Tapp, A. #emph[Quantum cryptanalysis of hash and
    claw-free functions]. LATIN'98: Theoretical Informatics, LNCS 1380, Springer, 1998.
    https://doi.org/10.1007/BFb0054319.]),
  ("GROVER", [Grover, L. K. #emph[A fast quantum mechanical algorithm for database search].
    STOC 1996. https://doi.org/10.1145/237814.237866.]),
  ("OPENID4VP", [Terbu, O.; Lodderstedt, T.; Yasuda, K.; Fett, D.; Heenan, J.
    #emph[OpenID for Verifiable Presentations 1.0]. OpenID Foundation, 9 July 2025.
    https://openid.net/specs/openid-4-verifiable-presentations-1_0.html.]),
  ("PEREZ-2009", [Pérez, J.; Arenas, M.; Gutierrez, C. #emph[Semantics and complexity of
    SPARQL]. ACM Transactions on Database Systems 34(3), 2009.
    https://doi.org/10.1145/1567274.1567278.]),
  ("POSEIDON2", [Grassi, L.; Khovratovich, D.; Schofnegger, M. #emph[Poseidon2: a faster
    version of the Poseidon hash function]. AFRICACRYPT 2023.
    https://eprint.iacr.org/2023/323.]),
  ("SD-JWT-VC", [Terbu, O.; Fett, D.; Campbell, B. #emph[SD-JWT-based Verifiable Credentials
    (SD-JWT VC)]. IETF Internet-Draft, work in progress.
    https://datatracker.ietf.org/doc/draft-ietf-oauth-sd-jwt-vc/.]),
))
