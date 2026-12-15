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

// A premise identifier of the glossary (@sec-premises), with the anchor prem-<id>.
#let prem(id) = context {
  if target() == "html" {
    html.elem("span", attrs: (class: "prem-id", id: "prem-" + lower(id)))[#id]
  } else { strong(id) }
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

// Property tables generated from the SHACL shapes of @sec-shapes. The JSON is written by
// site/scripts/gen-vcq-shape-tables.py from site/public/ns/vcq/shapes.ttl; do not edit it.
#let vcq-shapes = json("_generated/vcq-shapes.json").shapes
#let vcq-shape(name) = vcq-shapes.find(s => s.shape == name)
#let shape-words = (
  "xsd:string": ("string", "strings"),
  "xsd:nonNegativeInteger": ("non-negative integer", "non-negative integers"),
  "xsd:dateTime": ("time", "times"),
  "xsd:boolean": ("boolean", "booleans"),
  "sec:multibase": ("byte string", "byte strings"),
  "sec:cryptosuiteString": ("cryptosuite name", "cryptosuite names"),
  "rdf:JSON": ("JSON value", "JSON values"),
  "sh:IRI": ("IRI", "IRIs"),
  "sh:BlankNode": ("object", "objects"),
  "sh:BlankNodeOrIRI": ("object", "objects"),
)
#let shape-label(l) = if l.contains(" ") { lower(l.first()) + l.slice(1) } else { l }
#let shape-value(p) = {
  let per = if p.maxCountPerObject != none { p.maxCountPerObject } else { p.maxCount }
  let many = per == none or per > 1
  let vals = p.at("in")
  if p.hasValue != none {
    raw(p.hasValue)
  } else if vals != none {
    let ts(last) = vals.map(raw).join(", ", last: last)
    if vals.len() == 1 { raw(vals.first()) }
    else if many and p.minCount == vals.len() [list of #ts(" and ")]
    else if many [list of one or more of #ts(" and ")]
    else [one of #ts(" or ")]
  } else {
    let key = if p.datatype != none { p.datatype } else if p.nodeKind != none { p.nodeKind } else { "sh:BlankNode" }
    let w = shape-words.at(key, default: (key, key))
    if many [list of #w.at(1)] else [#w.at(0)]
    if p.node != none [ (#shape-label(vcq-shape(p.node).label))]
  }
}
#let shape-desc(p) = {
  let d = if p.description != none { p.description } else if p.comment != none { p.comment } else { "" }
  let stop = p.seeAlso != none and d.ends-with(".")
  if stop { d = d.slice(0, -1) }
  for (i, part) in d.split("`").enumerate() {
    if calc.odd(i) { raw(part) } else {
      let pos = 0
      for m in part.matches(regex("VCQ-[A-Z]+-[0-9]+")) {
        part.slice(pos, m.start)
        rref(m.text)
        pos = m.end
      }
      part.slice(pos)
    }
  }
  if p.seeAlso != none [ (#ref(label(p.seeAlso)))]
  if stop [.]
}
// One table of the members of the named shapes; with several shapes, a row names each.
#let shape-table(..names) = {
  let names = names.pos()
  set text(size: 9pt)
  table(
    columns: (auto, 1.2fr, auto, 2fr),
    table.header[JSON-LD term][Value][Level][Description],
    ..for name in names {
      let s = vcq-shape(name)
      let rows = ()
      if names.len() > 1 {
        rows.push(table.cell(colspan: 4)[#strong(s.label) (#raw(name))])
      }
      for p in s.properties {
        let level = if p.minCount != none and p.minCount >= 1 [REQUIRED] else if p.requiredWhen != none [REQUIRED when #rref(p.requiredWhen) applies] else [OPTIONAL]
        rows += (raw(p.member), shape-value(p), level, shape-desc(p))
      }
      rows
    },
  )
}

#spec-head()

#intro-section("abstract", "Abstract")[
  A verifier sends a SPARQL query and conditions on the credentials that may answer it. The
  holder returns the result and a proof that the result is an answer over verifiable
  credentials that meet those conditions. This specification defines the query request, the
  answer presentation, the conversion of a secured credential to the RDF graph that the query
  reads, the dataset built from those graphs, the statement that a presentation asserts, and
  the verifier's procedure. A proof method, identified by an IRI, produces and verifies the
  proof, as a cryptosuite does for Data Integrity. A proof method either keeps the
  credentials with the holder and proves the answer, in zero knowledge or by attestation, or
  discloses the credentials or selected parts of them to the verifier.
]

#sotd()

This document is written as a proposal that a W3C working group on verifiable credentials
or on trust can take up. In the Merkle-root cryptosuites #cite("ZK-MERKLE-CRYPTOSUITE"), one
family of securing mechanisms, the issuer signs a message that commits to the roots of hash
trees over a credential's triples, each with the graph that holds it.

The implementations of this specification in the sparq repository are research prototypes
that have had no external audit.

Four documents that this draft depends on are in progress at W3C: SPARQL 1.2
#cite("SPARQL12-QUERY"), RDF 1.2 #cite("RDF12-CONCEPTS"), Verifiable Credential Confidence
Methods #cite("VC-CONFIDENCE-METHOD") and the BBS cryptosuites #cite("VC-DI-BBS"). For
holder binding, the credential gives the subject's public key. The holder service obtains a
signature made with the corresponding private key over an encoding of the hash of the whole
canonical request. Four features are at risk: the CONSTRUCT query form, the holder binding
check, the `bbs-2023` cryptosuite in the selective-disclosure profile and the profile
`vcq:JoseCose`. This draft has six open issues: Issue 1, Issue 2 and Issue 4 to Issue 7. A later version
moves the term encoding, the fixed-width numbers for comparing literals
(#link("../zk-merkle-cryptosuite/#sec-mrk-key-what")[comparison keys]) and the Poseidon2 profile of
#cite("ZK-MERKLE-CRYPTOSUITE") to an encodings module and its two Poseidon2 signature
algorithms to a signature-algorithms module, keeping their requirement identifiers as aliases.

Before release, the sparq project registers the `w3id.org` redirect for the vocabulary, the
context and the shapes, serves the context with the digest of @sec-vocab-defs, publishes the test
vectors of @sec-vectors, and asks for the presentation proof (@sec-presentation-proof) to be
listed in the Verifiable Credential Extensions registry, as #cite("VC-DATA-MODEL-2.0")
recommends for securing mechanisms.

= Introduction <sec-intro>

== Overview <sec-overview>

This section is non-normative.

A venue admits people aged 18 or over. It accepts a driving licence from a particular
licensing authority. The venue can ask whether the date of birth on the licence meets
its cutoff and receive a single Boolean value.

Example 1: the venue's query.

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
  GRAPH vcq:verifiedIssuers {
    ?licence vcq:verifiedIssuer <https://licensing.example/> .
  }
  FILTER (?born <= "2008-12-13T00:00:00Z"^^xsd:dateTime)
}
```

The first `GRAPH` pattern reads the subject and birth date from one credential. The second
reads the issuer graph, which links each credential graph's name to its issuer, and
`?licence` joins the two.

+ The venue's software sends a query request with this query. It lists the
  authority's key and asks for a signature by the subject's key.
+ The holder's software converts the chosen credentials to RDF graphs. It proves the result
  with a proof method that the venue accepts and returns the result and the proof in an
  answer presentation.
+ The venue's software checks the presentation against the request it sent. It accepts
  a result at most once for that request.

A #dfn[zero-knowledge proof] of the answer exposes only what the method declares about the
credentials, including the result. An #dfn[attestation] is a signed report
from a hardware-protected environment that it ran the evaluation. A #dfn[disclosure method]
sends credentials or selected claims with their proofs for the verifier to evaluate.

In @sec-ex-over18 the venue accepts `true`: under the method's arguments, a licence secured
by the listed key states a qualifying date, and a party with use of the subject's key signed
for this request. Relating that party to the person at the door is a separate step
(@sec-sec-established).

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

/ #dfn[query], #dfn[result]: The SPARQL query text that a verifier sends, written $Q$, and
  what it returns, written $R$: a solution sequence, a boolean or an RDF graph.
/ #dfn[query request]: A resource of type `vcq:QueryRequest` that carries a query and the
  conditions on an answer to it (@sec-request).
/ #dfn[issuer proof]: The data with which a securing mechanism lets a party check that an
  issuer secured a credential or a part of it, such as a Data Integrity proof or the
  signature of a JOSE or COSE envelope. The #dfn[issuer signature] is the signature under the
  issuer's key that the issuer proof carries or shows knowledge of.
/ #dfn[signed message]: The bytes that a securing mechanism gives to its signature algorithm
  for a credential.
/ #dfn[signature mode]: One of hidden, revealed and disclosed, which say who checks the issuer
  proofs (@sec-modes).
/ #dfn[issuance profile]: For one securing mechanism, the algorithm that checks the issuer
  proof of a secured credential (@sec-issuance). It returns the #dfn[credential graph],
  which is the RDF graph of the credential's claims and metadata, and the
  #dfn[issuer record], which holds values about the issuer proof. A #dfn[revealed signature
  record] carries, in revealed mode, the issuer signature and the signed message of one
  credential with the identifiers needed to check them (@sec-revealed-records).
/ #dfn[view]: A subgraph of a credential graph that an issuer proof authenticates on its
  own. A #dfn[secured view] is the document in which a selective-disclosure mechanism
  carries a view with that issuer proof.
/ #dfn[issuer policy]: The part of a query request that says which keys are acceptable as
  issuer keys (@sec-trust). It consists of #dfn[trust requirements], each giving a source of issuer keys and
  the accepted issuance profiles.
/ #dfn[authorization set]: A set of entries, each with an issuer's IRI, a verification
  method's IRI, a public key and the issuance profiles accepted for that key.
/ #dfn[resolved policy]: What the algorithm of @sec-alg-policy derives from an issuer policy:
  an authorization set, or the value _open_, under which the holder supplies the issuer keys.
/ #dfn[issuer decision]: Under the value _open_, the verifier's decision on the issuers that
  a presentation names (@sec-issuer-auth).
/ #dfn[input dataset]: The RDF dataset that the query is evaluated over, written $D$, built
  from the credential graphs (@sec-input).
/ #dfn[credential check]: One of four conditions that a request can require of every
  credential: holder binding, status, validity and freshness (@sec-credential-checks).
/ #dfn[result kind]: An #dfn[exact answer], which is an answer over whole credentials, or a
  #dfn[contained result], which is an answer over views that extends to the whole
  credentials (@sec-answers).
/ #dfn[statement], #dfn[witness]: The record of public values, written $x$, and the holder's
  values, written $w$, that the relation of @sec-statement connects.
/ #dfn[proof method]: A scheme, identified by an IRI, that produces and verifies a proof that
  a statement has a witness (@sec-methods).
/ #dfn[method proof]: The bytes that a proof method produces for one statement. It
  #dfn[binds] a field of the statement if, except with the probability bounded by the
  method's argument (@sec-binding), any two calls of `Verify` that accept it agree on the
  field.
/ #dfn[presentation proof]: A node of type `vcq:QueryAnswerProof` that names a proof method
  and carries a method proof (@sec-presentation-proof).
/ #dfn[answer presentation]: A verifiable presentation of type `vcq:QueryAnswerPresentation`
  that carries the result of a query request's query and is secured by a presentation proof
  (@sec-presentation).
/ #dfn[verifier service]: The software that creates and stores query requests for a verifier
  and verifies the answer presentations returned for them.
/ #dfn[holder service]: The software that answers query requests for a holder.
/ #dfn[prover], #dfn[verifier component]: The component of a holder service that runs a
  method's `Prove`, and the component of a verifier service that runs its `Verify`.
/ #dfn[stored request]: The bytes of a query request as the verifier service keeps them.
/ #dfn[request digest]: The SHA-256 digest of the canonical N-Quads of a query request,
  written $h$ (@sec-alg-digest).
/ $C$: The sequence $(c_0, ..., c_(n-1))$, with $n >= 0$, of secured credentials or secured
  views over which a proof method evaluates the query (Definition 1).
/ #dfn[configuration]: A named choice of components of a proof method, such as a signature
  suite or a hash function (@sec-method-id).
/ #dfn[dataset commitment]: A digest, written $k$, that a proof method computes from the
  #dfn[committed data] of $C$, an ordered projection of $C$ that the method declares
  (#rref("VCQ-STM-3")). Under one construction and configuration, two sequences with
  different committed data and the same digest give a collision of at least one hash that
  the method uses to encode or digest those data. A random #dfn[salt] $s$ that the verifier
  lacks keeps it from testing a guessed dataset against the digest, under the method's hiding
  premise (@sec-premises).
/ #dfn[agreed dataset commitment]: A dataset commitment that the verifier and the holder
  agree before the request, by means outside this specification, and that the request
  carries as `inputCommitment` (@sec-agreed).
/ #dfn[in-proof hash]: The hash function with which a proof method computes the digests
  that its specification lists under #rref("VCQ-HASH-1"), named by an identifier of
  @sec-in-proof-hash.
/ #dfn[shape]: A set of SHACL constraints #cite("SHACL") on an RDF node (@sec-shapes); a
  closed shape permits only the properties it names.
/ #dfn[refuse], #dfn[reject]: A holder service or a proof method refuses, and a verifier
  service rejects, when its processing ends with an error of @sec-errors. An
  #dfn[accepted presentation] is one for which @sec-alg-verify returns `verified` true.

Prefixes:

#table(
  columns: (auto, 1fr),
  table.header[Prefix][Namespace IRI],
  [`vcq:`], [`https://w3id.org/sparq/vcq#`],
  [`vcqsh:`], [`https://w3id.org/sparq/vcq/shapes#`],
  [`sh:`], [`http://www.w3.org/ns/shacl#`],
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
pairwise different member names, every member name and string consists of Unicode scalar
values after its escapes are decoded, and
every number is an integer of magnitude at most $2^53 - 1$. A receiver #strong[MUST] refuse or reject a document that breaks this rule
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
define, and a receiver #strong[MUST] refuse or reject a document with any other member name.
The JSON values of `result` and `parameters`
are exempt, and so is the value of `resultGraph`, in which each property and type is an
absolute IRI.

#rid("VCQ-DOC-5")
A #dfn[lossless] conversion of a JSON-LD document to RDF preserves the document's data, as
received, through expansion and the deserialization to RDF #cite("JSON-LD11-API").
Outside the values that
the context types as `@json`, every member name that expansion meets, tested before
expansion can drop its member, is a keyword or expands to a keyword or an absolute IRI,
every type is `@json` or expands to an absolute IRI, every other IRI is absolute after
expansion, no member is null, no value has a base direction, and every language tag is
well-formed #cite("BCP47"). A query request and an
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
#cite("FIPS180-4") and is 32 bytes before encoding.

#rid("VCQ-DOC-10")
A time #strong[MUST] have the lexical form of `xsd:dateTimeStamp` #cite("XMLSCHEMA11-2"),
which includes a time zone. A service compares two times as instants.

#rid("VCQ-DOC-11") Outside SPARQL operators, services and methods #strong[MUST] compare
strings and IRIs as sequences of Unicode code points without normalization. They
#strong[MUST] compare language tags after mapping ASCII letters to lower case #cite("BCP47").

#rid("VCQ-DOC-12")
The lexical form of an `rdf:JSON` literal that the context types as `@json`, the value of
`parameters` or of `result`, #strong[MUST] be the serialization of its JSON value under the
JSON Canonicalization Scheme (JCS) #cite("RFC8785"). A literal in a result graph keeps its
lexical form.

#rid("VCQ-DOC-13")
A document #strong[MUST] write each property once, as the member named by its term, with the
JSON kind of its row in the tables generated from the shapes (@sec-shapes): a number for an
integer, a boolean for a boolean, an object for an object, any JSON value for a JSON value,
and a string otherwise, but a revealed signature record's `verificationMethod` is, under open
issuers, the Multikey object of #rref("VCQ-PRE-6"). An `id` #strong[MUST] be an absolute
IRI. A value that a row gives as a term or a choice of terms #strong[MUST] be written as that term. A list
is a JSON array, also when it has one element. The order of
its elements carries no meaning, and they #strong[MUST] be pairwise different, except in the
`issuer` of `holderBinding`. An object #strong[MUST] have only the members of the closed
shape of its kind and, in the top object, `@context`, and #strong[MUST] have its own
REQUIRED members, also where another object describes the same Multikey. The JSON values of `result` and
`parameters` and the value of `resultGraph` are exempt. A receiver #strong[MUST] refuse or
reject a document with any other member, also one whose name the contexts define. The
algorithms of @sec-algorithms read a document as this map from terms to values.

== Query request <sec-request>

#rid("VCQ-REQ-1")
A query request #strong[MUST] conform to the shapes `vcqsh:QueryRequestShape`, from which
Table 1 is generated, and `vcqsh:IssuerPolicyShape` (@sec-shapes).

#shape-table("vcqsh:QueryRequestShape")

Table 1: the properties of a query request.

#rid("VCQ-REQ-2")
A verifier service #strong[MUST] keep the bytes of each query request that it sends until the
request's validity window has ended.

=== Query <sec-query>

#rid("VCQ-REQ-3")
The value of `query` #strong[MUST] be the SPARQL text of the query.

#rid("VCQ-REQ-4")
The query #strong[MUST] be a SPARQL 1.2 query #cite("SPARQL12-QUERY") of the form SELECT, ASK
or CONSTRUCT, evaluated with the semantics of SPARQL 1.2. A `VERSION` declaration, where the
query has one, #strong[MUST] have a label that #cite("SPARQL12-QUERY") assigns to those
semantics. The query is evaluated under simple entailment.

#rid("VCQ-REQ-5")
The query #strong[MUST] be self-contained: each IRI in it is absolute or is resolved by a
`BASE` declaration in the query text, and evaluation uses no other base IRI. An `IRI` or
`URI` call on a relative string that no `BASE` declaration of the query text resolves raises
an expression error.

#rid("VCQ-REQ-6")
The query #strong[MUST] read the input dataset alone. It #strong[MUST NOT] contain `FROM`,
`FROM NAMED` or `SERVICE`. It #strong[MUST NOT] contain `NOW`, `RAND`,
`UUID`, `STRUUID` or `BNODE` without an argument.

=== Issuer policy <sec-trust>

#rid("VCQ-REQ-7") The trust requirements in `trustedIssuers` #strong[MUST] have the same
`type`, from Table 2. This type determines the #dfn[form] of the issuer policy.

#table(columns: (auto, 1fr),
  table.header([*Form*], [*Source of the issuer keys*]),
  [#dfn[Trust-list reference]\ `TrustListReference`], [A list identified by URL and digest, supplied with the answer.],
  [#dfn[Open issuers]\ `OpenIssuers`], [The holder supplies the keys for the issuer decision.],
  [#dfn[Listed keys]\ `IssuerKeys`], [The verifier supplies the keys in the request.],
)

Table 2: forms of issuer policy.

#rid("VCQ-REQ-8") A trust-list reference #strong[MUST] consist of one requirement,
whose `trustListUrl` is an `http` or `https` URL and whose `trustListDigest` is the SHA-256
digest of the list's exact bytes.

#rid("VCQ-REQ-9") For open issuers the request #strong[MUST] have one requirement and
`signatureMode` #strong[MUST] be `["revealed"]`.

#rid("VCQ-REQ-10") Equal Multikey `id` values anywhere in the request #strong[MUST] have
equal `publicKeyMultibase` and `issuer` values. Listing a key in a listed-keys requirement
accepts it as an assertion method of that requirement's issuer.

=== Securing mechanisms, cryptosuites and signature modes <sec-accepted-securing>

#rid("VCQ-REQ-11")
Each IRI in the `securingMechanism` of a trust requirement #strong[MUST] name an issuance
profile: a profile of Table 4 by its term, and a profile that another specification defines
by its absolute IRI.

#rid("VCQ-REQ-12")
A request #strong[MUST] have `cryptosuite` when one of its trust requirements names a profile
whose identifiers are cryptosuite names (Table 4). Its values #strong[MUST] be cryptosuite
names, in the lexical space of `cryptosuiteString` #cite("VC-DATA-INTEGRITY").

#rid("VCQ-REQ-13")
A query request #strong[MUST] meet the constraints of the row of `signatureMode` in Table 1.
@sec-modes defines the modes.

=== Credential reuse modes <sec-reuse>

A #dfn[credential reuse mode] says how a presentation proves the credentials that it uses.
In #dfn[fresh proof] mode (`vcq:freshProof`), each presentation performs the checks of its
credentials that its signature mode assigns (@sec-modes), and no proof cached from another
presentation stands in for one of those checks. The modes `vcq:linkedReuse` and
`vcq:unlinkedReuse` are registered names that a later version defines (Issue 6).

#rid("VCQ-REQ-24")
Under this version the value of `reuseMode` #strong[MUST] contain `freshProof`. A request
without `reuseMode` accepts fresh proof mode alone.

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

A #dfn[proof method entry] names a proof method and fixes for this request the #dfn[verification key] and the parameters with which the verifier
will verify a method proof.

A verification key is the public value against which `Verify` checks a
method proof. For a zero-knowledge method it is derived from the program, often called a
circuit, that checks the credentials and evaluates the query. A #dfn[proof system] supplies
the algorithms for producing and checking proofs. Some systems also derive the verification
key from setup data that a ceremony or a public procedure produces once. For an
attestation method it holds the measurement, a digest of the program that the hardware
reports. A method whose `Verify` evaluates the query over disclosed credentials has an empty
key.

#rid("VCQ-REQ-14")
The `parameters` of an entry #strong[MUST] be a JSON object. The proof method's
specification defines the content of `verificationKey` and `parameters`. Each method IRI
#strong[MUST] occur in at most one entry of a request.

The #dfn[request limits] of an entry are the exact limits that the method applies to this
request, such as a maximum number of credentials. An entry's `parameters` carry the request
limits that the method version leaves open and name the accepted configurations. They are an empty object where the method version fixes both.

#rid("VCQ-REQ-15")
A verifier service #strong[MUST] send a request only after the algorithm of
@sec-alg-validate has returned for its bytes. It #strong[MUST] list an entry only after the
algorithm of @sec-alg-admit has returned ok for the entry and the request, and only when its
verifier component implements every combination of configuration, query form, form of
issuer policy, requested checks, listed signature mode and accepted profile that the method
permits for the entry and the request.

=== Bounds <sec-bounds>

#rid("VCQ-REQ-16")
A query request #strong[MUST] meet the constraints of the rows of its two #dfn[bounds],
`maxPresentationBytes` and `maxResultSize`, in Table 1. The size of the result is the number
of solutions of a SELECT result, the number of triples of a CONSTRUCT result, and 1 for an ASK
result.

=== Challenge, domain and validity window <sec-replay-props>

#rid("VCQ-REQ-17") The verifier service #strong[MUST] generate the #dfn[challenge]
(`challenge`) as the multibase `u` encoding of at least 16 unpredictable random bytes
drawn for this request alone.

#rid("VCQ-REQ-18") The verifier service #strong[MUST] set `domain` to a nonempty
string identifying itself.

#rid("VCQ-REQ-19") `validFrom` #strong[MUST] precede `validUntil`. The #dfn[validity window]
is the interval between these instants, including both ends.

=== Agreed dataset commitment <sec-agreed>

#rid("VCQ-REQ-20")
A request with `inputCommitment` #strong[MUST] list only entries of proof methods that prove
exact answers, whose committed data determine the ordered credential graphs and issuer IRIs
of $C$ up to a renaming of blank nodes, and that compute the commitment by the definition
under which it was agreed.
Every request value that this computation reads (#rref("VCQ-STM-3")) #strong[MUST] equal the
value that the commitment was computed with. Where that computation depends on the signature
mode, the request #strong[MUST] list only modes under which it yields the agreed value. The holder service #strong[MUST] answer
over the credentials that the commitment fixes, with the salt it was computed with.

=== Credential checks <sec-check-props>

#rid("VCQ-REQ-21")
The value of `holderBinding` #strong[MUST] conform to the shape `vcqsh:HolderBindingShape` of
@sec-shapes. Its `issuer` lists issuer IRIs, ignoring order and repeats. The check then
applies to the credentials of those issuers, and without `issuer` to every credential.

A #dfn[status snapshot] is the content of one status list #cite("VC-BITSTRING-STATUS-LIST")
at one time: the URL of its status list credential, its status purposes and its
uncompressed bitstring. #rid("VCQ-REQ-22")
Each value of `acceptedSnapshot` in `statusPolicy` #strong[MUST] be the digest of a status
snapshot (@sec-credential-checks), as the proof method defines that digest. An absent
`allowMissingStatus` counts as false. A request with `statusPolicy` #strong[MUST] list only
entries of proof methods that share one definition of the digest.

#rid("VCQ-REQ-23")
A query request #strong[MUST] meet the constraints of the rows of `validityTime` and
`earliestCreated` in Table 1, whose values are times (#rref("VCQ-DOC-10")).

== Answer presentation <sec-presentation>

#rid("VCQ-PRE-1") An answer presentation #strong[MUST] conform to the shape
`vcqsh:QueryAnswerPresentationShape` of @sec-shapes and #strong[MUST] have each OPTIONAL
property of Table 3 exactly when the condition that its row states holds. `requestDigest`
is $h$, `inputCommitment` is $k$, and `signatureMode` is one mode the request lists.

#shape-table("vcqsh:QueryAnswerPresentationShape")

Table 3: properties of an answer presentation.

=== Result <sec-result>

#rid("VCQ-PRE-2")
The result of a SELECT or ASK query #strong[MUST] be a SPARQL 1.2 Query Results JSON document
#cite("SPARQL12-RESULTS-JSON") in a canonical form of @sec-canonical-result, carried as an
`rdf:JSON` literal in `result`.

#rid("VCQ-PRE-3")
The result of a CONSTRUCT query #strong[MUST] be carried as one RDF graph. The value of
`resultGraph` #strong[MUST] be one JSON object whose single member `@graph` is an array of
one or more JSON-LD node objects.
The value #strong[MUST] convert losslessly (#rref("VCQ-DOC-5"), which excludes `@index`),
and every property and every element of `@graph` in it #strong[MUST] yield a triple.

#rid("VCQ-PRE-4")
A service #strong[MUST] treat a blank node in a result as scoped to that result.

=== Revealed signature records <sec-revealed-records>

#rid("VCQ-PRE-5")
In revealed mode an answer presentation over $n$ credentials #strong[MUST] have exactly $n$
records, each conforming to the shape `vcqsh:RevealedSignatureRecordShape` with the values
of the issuer record that @sec-shapes names. The values of
`credentialIndex` #strong[MUST] be the integers from 0 to $n - 1$, each once,
and record $i$ describes credential $c_i$. Every two records #strong[MUST] differ in
`signedMessage`.

#rid("VCQ-PRE-6")
Under open issuers each record #strong[MUST] also have `issuer`. Its `verificationMethod`
#strong[MUST] then be a Multikey object whose `id` is the issuer record's
`verificationMethod`, whose `publicKeyMultibase` encodes the issuer record's `publicKey`, and
whose `controller` is the controller that the holder states for the key. Two records with
the same `id` #strong[MUST] have the same key and the same `issuer`.

#rid("VCQ-PRE-7")
The value of `signatureValue` #strong[MUST] be the issuer signature alone. Any value of the
issuer proof beyond those that #rref("VCQ-PRE-5") and #rref("VCQ-PRE-6") list, such as the
salt of a hash tree that a proof value carries with the signature, #strong[MUST] stay with
the holder.

=== Presentation proof <sec-presentation-proof>

The presentation proof is an embedded securing mechanism in the sense of
#cite("VC-DATA-MODEL-2.0"), with the verification algorithm of @sec-alg-verify.

#rid("VCQ-PRE-8")
The `proof` of an answer presentation #strong[MUST] conform to the shape
`vcqsh:QueryAnswerProofShape`, with the values that @sec-shapes describes.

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

Each named graph has a blank-node name. Apart from these names, each blank node occurs in
one graph only. Outside the result graph, each node has the triples of the members that
#rref("VCQ-DOC-13") permits for its object, and no others.

= Issuance Profiles <sec-issuance>

== Model <sec-issuance-model>

The issuer record contains the following items:

- `issuer`, the issuer's IRI, and `verificationMethod`, the IRI of the verification method;
- `publicKey`, the key under which the issuer proof verified;
- `profile`, the profile's IRI, and `identifier`, the name of the cryptosuite or algorithm;
- `signedMessage` and `signatureValue`, for the profiles that define them (Table 4);
- `created` and `expires`, the instants that the issuer proof states for its creation and
  its expiry, each when it states one;
- `coverage`, which is `whole` when the issuer proof authenticates the entire credential
  graph and `view` when it authenticates a view.

#rid("VCQ-ISS-1")
A service or a proof method that obtains a credential's graph and issuer record, to admit
its profile or to evaluate it, #strong[MUST] use the following algorithm, or a procedure
that agrees with it on every input under the same profile, `keyFor`, context copies and
limits: the procedure fails exactly where the algorithm fails, and otherwise returns the
same record and, up to a renaming of blank nodes, the same graph. A #dfn[base proof], the
issuer's proof from which a holder derives a secured view, is processed by `Derive`, and the
view that it returns is read by this algorithm or such a procedure.

The #dfn[context loader] of a service returns its fixed copy of a context and retrieves
nothing. It requires that the copy's SHA-256 digest is the one that the proof method in use
declares for the URL (#rref("VCQ-MTH-5")), or for a protocol context that of
#rref("VCQ-DOC-3"), within the limits of #rref("VCQ-ALG-3") on a credential's contexts.
Obtain Credential Graph and the profile steps load every context through it, also one that
a node object, a scoped context or `@import` names. A failure raises
`CREDENTIAL_NOT_ADMITTED_ERROR`.

*Obtain Credential Graph.* Inputs: `profile` (the IRI of an issuance profile);
`securedCredential` (a byte sequence, with its media type where the profile reads one);
`keyFor` (a function from a verification method's IRI to a public key). Output:
`credentialGraph` and `issuerRecord`. Error: `CREDENTIAL_NOT_ADMITTED_ERROR`, which every
failing step raises.

+ Where `securedCredential` is a JSON document, parse it and require #rref("VCQ-DOC-1").
+ Run the profile steps (@sec-profile-algorithms for Table 4), using `keyFor` and the
  context loader.
  Obtain the record items other than `issuer` and `profile`, and either the
  authenticated map `payload` or authenticated `quads`.
+ Run Convert Payload (@sec-conversion) with that output and `coverage`, starting at step 1 for
  `payload` or step 4 for `quads`. Where step 2 returned `signedQuads`, require that the
  graph equals them up to a renaming of blank nodes.
+ Set `issuerRecord.issuer` to `issuer` and `issuerRecord.profile` to `profile`.
  Return the graph and completed record.

== From payload to credential graph <sec-conversion>

*Convert Payload.* Input: `payload` (a map) or `quads` (an RDF dataset), and the profile's
coverage. Output: `credentialGraph` and `issuer` (an IRI).

+ Require that the `@context` of `payload` is an array of strings whose first element is
  `https://www.w3.org/ns/credentials/v2`.
+ Convert `payload` to an RDF dataset with the `toRdf` method of #cite("JSON-LD11-API"),
  with these options: the document loader is the context loader
  (@sec-issuance-model), `base` is null, `produceGeneralizedRdf` is false, and `rdfDirection` is unset.
  Give each `rdf:JSON` literal from a value of expanded type `@json` the JCS serialization
  #cite("RFC8785") of that value as lexical form, and keep every other lexical form.
+ Require that the conversion is lossless (#rref("VCQ-DOC-5")) and that its output is an
  RDF 1.2 dataset #cite("RDF12-CONCEPTS"): a literal of datatype `rdf:langString` has a
  nonempty language tag and no base direction, and one of datatype `rdf:dirLangString` has
  both. Let `quads` be its output.
+ Require that every named graph is empty, that no triple in the default graph has the
  predicate `vcq:verifiedIssuer` or a triple term, and that no literal in it has a base
  direction, which RDFC-1.0 #cite("RDF-CANON") cannot serialize. Write every language tag in
  lower case (#rref("VCQ-DOC-11")).
+ Require that exactly one node of the graph has the type `cred:VerifiableCredential`. This
  node is the #dfn[credential root]. Require that it has exactly one value of `cred:issuer`,
  an IRI, and, where the coverage is `whole`, at least one value of
  `cred:credentialSubject`.
+ Return the default graph as `credentialGraph` and that IRI as `issuer`.

Under the profiles that sign RDF (Table 4), the issuer proof authenticates quads: all
canonical N-Quads through one digest, selected N-Quads one by one, or the leaves of hash
trees. A proof method that starts from those quads applies steps 4 to 6 to them, and the
agreement of #rref("VCQ-ISS-1") covers this shortcut. A method's
#dfn[issuance link] is its procedure for showing that the issuer proof authenticates the
quads it evaluates (#rref("VCQ-ISS-4")).

== Profile registry <sec-profile-registry>

#{
  set text(size: 9pt)
  table(
  columns: (auto, 1.9fr, auto, 1.5fr, auto, 1fr),
  table.header[Profile][Securing mechanism and identifiers][Signs][Signed
    message][Coverage][Signature modes],
  [`vcq:DataIntegrityRdfc`], [Data Integrity proof with `eddsa-rdfc-2022` or
    `ecdsa-rdfc-2019`], [RDF], [The hash of the proof configuration, the proof options that
    the suite authenticates, followed by the hash of the canonical document], [whole], [hidden, revealed, disclosed],
  [`vcq:DataIntegrityJcs`], [Data Integrity proof with `eddsa-jcs-2022`], [JSON], [The same
    two hashes over JCS forms], [whole], [hidden, revealed, disclosed],
  [`vcq:DataIntegritySd`], [Derived proof of `ecdsa-sd-2023` or `bbs-2023`], [RDF],
    [Undefined], [view], [hidden, disclosed],
  [`vcq:JoseCose`], [`application/vc+jwt` or `application/vc+cose`. The identifier is the
    JOSE algorithm name.], [JSON], [Undefined], [whole], [hidden, disclosed],
  [`vcq:MerkleRoot`], [Data Integrity proof with a Merkle-root cryptosuite], [RDF], [The
    suite's signed message], [whole], [hidden, revealed, disclosed],
  )
}

Table 4: the issuance profiles that this specification defines. The identifiers of the four
Data Integrity profiles are cryptosuite names.

#rid("VCQ-ISS-2")
A specification that defines a further issuance profile #strong[MUST] give it an IRI, state
each column of Table 4 for it, and define its steps in the form of @sec-profile-algorithms. The
steps return a payload for Convert Payload or, where the secured data has another format,
the quads of the credential graph, which then meet steps 4 to 6.

== Reserved profiles <sec-profile-sdjwtvc>

The IRIs `vcq:VcSdJwt` and `vcq:SdJwtVc` are reserved (@sec-profile-reserved).

#rid("VCQ-ISS-3") A request #strong[MUST NOT] name either reserved profile.
A service #strong[MUST] refuse or reject a request naming one.

== What a profile establishes <sec-profile-establishes>

When Obtain Credential Graph returns, under the assumptions of its cryptosuite or
algorithm and with the service's context copies (@sec-sec-context), a party with the
private key for `publicKey` signed a message from which the credential
graph follows, or a graph that includes the view. The issuer policy (@sec-issuer-auth)
connects the key to an issuer. Other validation under #cite("VC-DATA-MODEL-2.0") and the truth of the claims stay
with the verifier.

== Link between a proof method and a profile <sec-issuance-link>

#rid("VCQ-ISS-4") For each credential a method #strong[MUST] show that the quads
it evaluates are the profile's credential graph for an input whose issuer proof
verifies, or a view of that graph, for example by repeating the profile's checks inside a
circuit.

#rid("VCQ-ISS-5") A method specification #strong[MUST] take its credential-to-RDF
conversion from an issuance profile.

#rid("VCQ-ISS-6") Services and methods using JOSE or COSE keys #strong[MUST] convert
the Multikey as specified in @sec-key-conversion.

= Input Dataset, Answers and the Statement <sec-semantics>

== Input dataset <sec-input>

*Definition 1 (input dataset).* Take $C$ in the order given by the method's `Order`
operation. For each $c_i$ let $G_i$ be the graph returned by its profile and $iota_i$
the issuer IRI in its record. Rename the blank nodes of each graph to obtain $G'_i$. The renaming is #dfn[injective],
so distinct nodes keep distinct names. Use disjoint sets of blank nodes
for different credentials. Choose pairwise distinct fresh blank nodes $g_0, …, g_(n-1)$.

The dataset $D$ consists of

- the default graph $G'_0 union … union G'_(n-1)$, the RDF merge,
- a named graph $(g_i, G'_i)$ for each $i$, and
- the #dfn[issuer graph] named `vcq:verifiedIssuers`, with one #dfn[verified-issuer triple]
  $(g_i,$ `vcq:verifiedIssuer`, $iota_i)$ per credential.

For $n=0$ the default and issuer graphs are empty.

#rid("VCQ-DAT-1") A proof method #strong[MUST] evaluate over Definition 1. Patterns
outside `GRAPH` match the default graph. `GRAPH ?g` ranges over all credential
graphs and the issuer graph. A method that omits the issuer graph #strong[MUST] refuse queries that read it.

#rid("VCQ-DAT-2") Each $g_i$ #strong[MUST] be `GraphName(request, entry, i)`.

#rid("VCQ-DAT-3") The issuer graph #strong[MUST] contain exactly the verified-issuer
triples, each object using exactly the code points of the issuer record's IRI.

In the merge a `cred:issuer` triple and a claim can come from different credentials.

#rid("VCQ-DAT-4") For an exact answer the method #strong[MUST] use whole graphs,
including triples outside the pattern matches. It #strong[MAY] read fewer quads if the
issuance link shows that the quads read determine the answer.

#rid("VCQ-DAT-5") The holder service #strong[MUST] select pairwise different
credentials and the method #strong[MUST] establish this, rejecting repeats in
`Verify`. Two credentials are the same if their issuer IRIs agree and their graphs after
profile conversion are isomorphic, irrespective of profile and salt. Byte comparisons
canonicalize with RDFC-1.0 and SHA-256 #cite("RDF-CANON"), whatever hash the issuer proof uses. For views, the
method's check of the underlying credentials (#rref("VCQ-MTH-5")) establishes this. Where
that check compares a value of the issuer proof that two issuances of one credential can
make different, the method specification #strong[MUST] state the premise on the issuer
under which the check establishes this requirement and state S1 (Definition 6) as
conditional on it, and
the method #strong[MUST] refuse a combination for which neither that premise nor another
check is available.

#note[Such checks are #link("../zk-merkle-cryptosuite/#sec-mrk-opening")[MRK-35] of
#cite("ZK-MERKLE-CRYPTOSUITE"), on salt-independent content values, and
#link("../zksparql-disclosure-methods/#sec-disc-order")[DISC-12] and
#link("../zksparql-zkrdf-method/#sec-zkrdf-dataset")[ZKRDF-32], which allow one BBS credential
per issuer. For `ecdsa-sd-2023`, DISC-12 compares the public keys generated per base proof.
This check assumes each issuer creates one base proof per credential graph.]

A #dfn[view dataset] $V$ is Definition 1 applied to secured views. A dataset $D'$
#dfn[contains] $V$ under $sigma$ when the following hold.

- $sigma$ maps blank nodes injectively to blank nodes, fixes IRIs and literals, and
  acts componentwise on triple terms, triples, graphs and solution mappings.
- The image of the default graph of $V$ is a subset of the default graph of $D'$.
- For each named graph $(g,G)$ in $V$, a graph named $sigma(g)$ exists in $D'$ and
  contains all of $sigma(G)$, even when $G$ is empty.

The dataset of pairwise different credentials contains that of one view of each, in the
same order, under one map that keeps the graph names.

== Answers <sec-answers>

*Definition 2 (answer).* A result $R$ is an answer for $Q$ over a dataset when SPARQL 1.2
#cite("SPARQL12-QUERY") permits $R$ as the result of $Q$, solution modifiers included, with
that dataset as the active dataset, with the implicit timezone `Z` and with one extension.
The operators `=`, `!=`, `<`, `>`, `<=` and `>=` and `ORDER BY` compare two `xsd:date`
literals through `op:date-equal` and `op:date-less-than` #cite("XPATH-FUNCTIONS-31"). Two results
that differ in the labels of their blank nodes alone are the same answer.

#issue(7)[
  Definition 2 leaves open which datatypes an evaluator recognizes. Under `sameValue`
  #cite("SPARQL12-QUERY") identical terms are equal, whatever their datatype. For two
  distinct literals, an ill-typed literal of a recognized datatype gives an error, two
  well-typed literals of recognized datatypes compare by value, and any other pair gives an
  error. Two evaluators that recognize
  different datatypes can thus return different answers, for example for
  `FILTER("A"^^<urn:example:t> != "B"^^<urn:example:t>)`. One set of recognized datatypes
  with their value spaces in Definition 2, with the outcome for unknown and ill-typed
  operands, closes this issue, with a vector that tells a false comparison from an error
  under negation. Until then, the guarantee of #rref("VCQ-STM-2") and binding hold only among
  evaluators that recognize the same datatypes with the same comparison rules.
]

*Definition 3 (exact answer).* An exact answer is an answer for $Q$ over the input dataset
of $C$ in which every $G_i$ is a whole credential graph.

*Definition 4 (contained result).* An answer $R$ for $Q$ over the input dataset $V$ of views
is a contained result when, for every dataset $D'$ that contains $V$ under a map $sigma$,
$sigma(R)$ is an answer for $Q$ over $D'$. Here $sigma(R)$ replaces every blank node of $R$
by its image.

*Definition 5 (monotone fragment).* A query is in the #dfn[monotone fragment] when the
#dfn[normalized translation] of its graph pattern is a pattern $P$ of the grammar below. That
translation is the SPARQL algebra expression #cite("SPARQL12-QUERY") in which each
`ContextSolution` is replaced by the empty basic graph pattern (BGP) `Z`, and then `Join(Z, A)` and `Join(A, Z)` by
`A`, so that `ASK {}` translates to `Z`.

$ P ::= "BGP" | "Join"(P, P) | "Union"(P, P) | "Graph"(t, P) | "Filter"(e, P) | "Extend"(P, v, e) $

Here $t$ is an IRI or a variable, $v$ is the variable that `Extend` binds, and the
expression $e$ contains neither `EXISTS`,
`NOT EXISTS`, an aggregate, `BNODE`, nor a call of a function that #cite("SPARQL12-QUERY")
does not define.

*Lemma (monotonicity).* Let $P$ be a pattern of the monotone fragment, and let $D'$ contain
$V$ under $sigma$. For every solution $mu$ of $P$ over $V$, $sigma(mu)$ is a solution of $P$
over $D'$. @sec-lemma-proof gives the proof and its open issue.

#rid("VCQ-ANS-1") The holder service and method #strong[MUST] produce, and the
presentation #strong[MUST] carry, an exact answer or a contained result.
#rid("VCQ-ANS-2")
An answer over the input dataset $V$ of views #strong[MUST] be accepted only when the query
is in the monotone fragment and has one of two forms, each without a `VALUES` clause after
its graph pattern. In the first, an ASK query, the grammar production `SolutionModifier`
#cite("SPARQL12-QUERY") is empty and the result is `true`. In the second, `SELECT DISTINCT`
over variables or `*`, it consists of `LIMIT` $ell$ alone, where $ell >= 1$, and the result
has exactly $ell$ pairwise different solutions. By the lemma,
such an answer is a contained result.

#rid("VCQ-ANS-3")
A proof method that works over views #strong[MUST] prove contained results alone and
#strong[MUST] refuse a request that carries `inputCommitment`.

#rid("VCQ-ANS-4") The holder service #strong[MAY] choose among permitted answers,
including which solutions a slice keeps. A method #strong[MAY] fix such a choice,
in which case it #strong[MUST] declare the rule and the holder service #strong[MUST]
follow it.

#rid("VCQ-ANS-5")
When every answer for the query is larger than `maxResultSize` or than the request limits of
every entry allow, the holder service #strong[MUST] refuse the request.

#rid("VCQ-ANS-6")
A proof method #strong[MUST NOT] prove a result other than an answer in the sense of
Definition 2. Its specification #strong[MAY] declare a closed list of cases that the method
leaves unevaluated, such as an operator on a datatype outside its value spaces, an `IN`
whose operands `=` compares by value, or an intermediate result beyond a declared limit.
`Prove` #strong[MUST] refuse with `RESULT_NOT_PROVABLE_ERROR` when $C$ meets a listed case
on credentials, when some evaluation of the query gives the result and every such
evaluation meets a listed case, or when every evaluation of the query meets one. Otherwise, when
no evaluation gives the result, `Prove` fails with another error.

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
IRI, the public key and the signed message of the issuer record. A method #strong[MAY] bind each of
these values directly, or the values of several records through one digest over them,
provided in the latter case that records with equal keys carry equal issuers and
verification methods.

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
(`vcq:revealed`) and #dfn[disclosed mode] (`vcq:disclosed`).

#table(
  columns: (0.8fr, 1.4fr, 1.3fr, 1.7fr),
  table.header[Mode][Who checks the issuer proofs][Who evaluates the query][What the verifier
    receives about the credentials],
  [hidden], [The method proof], [The holder service], [The dataset commitment],
  [revealed], [The verifier service, over the records], [The holder service], [The
    commitment, and each signed message, issuer signature and verification method],
  [disclosed], [`Verify`], [`Verify`, or the holder service where the method withholds terms
    of a view], [The credentials or views, or the method's representation of them],
)

Table 5: the three signature modes.

#rid("VCQ-MOD-1")
In hidden mode, a proof method and a holder service #strong[MUST] disclose none of the
following beyond what the request, the public data of the configuration, the result and the
acceptance of the presentation together imply: each issuer signature and signed message,
each holder key and holder signature, each status index and the snapshot it was tested
against, the entry of the authorization set that secured each credential, and whether a
credential has a property that a check reads.

#rid("VCQ-MOD-2")
In revealed mode, the method proof #strong[MUST] show the correspondence between $C$ and
the revealed signature records that S1 states (@sec-statement).

#rid("VCQ-MOD-3")
In disclosed mode, where the method proof carries the complete input that the issuance
profile reads, `Verify` #strong[MUST] run Obtain Credential Graph on every credential or
secured view and build the dataset as @sec-input defines. It #strong[MUST] then evaluate the
query and accept only a presentation whose result is an answer for the query over that
dataset. Where the method proof carries another representation, such as a view without the
base that the profile reads or with hidden terms, the method #strong[MUST] define the check
that `Verify` runs in place of these two steps. That check #strong[MUST] establish S1 to S4
of @sec-statement for the views with their actual terms.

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
encoding of the whole request digest, which the proof method defines for this purpose alone.
The method specification #strong[MUST] argue, with assurance (#rref("VCQ-MTH-6")) and error bound, that
acceptance entails access to each such signature (@sec-sec-established).

*Status.* #rid("VCQ-CHK-4")
A snapshot digest #strong[MUST] fix the URL, the purposes, the bitstring and its length.
When a request has `statusPolicy`, the following #strong[MUST] hold for every
`cred:credentialStatus` entry on the root of every credential. The entry has the type
`status:BitstringStatusListEntry` and exactly one each of `status:statusListCredential`,
`status:statusListIndex` and `status:statusPurpose`. The purpose is revocation or suspension,
the index is the base-10 string of a non-negative integer, and `status:statusSize` has at
most one value, `"1"^^xsd:integer` or `"1"^^<https://www.w3.org/2001/XMLSchema#integer>`, as
the context of #cite("VC-DATA-MODEL-2.0") spells it. Some snapshot whose digest `acceptedSnapshot` lists has the entry's URL, has the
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
Its root has at most one `cred:validFrom` and at most one `cred:validUntil`, each an
`xsd:dateTime` literal with the lexical form of #rref("VCQ-DOC-10"). Its validity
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

#{
  set text(size: 9.5pt)
  table(columns: (auto, 1fr, 1.75fr),
    table.header([*Field*], [*Source*], [*Content*]),
    [`request`], [Stored request], [Gives $h$, $Q$, accepted profiles and identifiers, `maxResultSize` and checks],
    [`entry`], [Stored request], [Method IRI, verification key and parameters],
    [`policy`], [Stored request and `trustListContent`], [Resolved policy],
    [`inputCommitment`], [Presentation], [$k$],
    [`result`], [Presentation], [The #dfn[canonical result] of $R$: the bytes of its canonical encoding (@sec-canonical-result)],
    [`signatureMode`], [Presentation], [Selected mode],
    [`revealedRecords`], [Presentation], [Records in index order omitting `signatureValue` and `controller`, empty in other modes],
    [`resultKind`], [Entry and mode], [Kind returned by `ResultKind`],
  )
}

Table 6: fields of the statement $x$.

Statements are equal when their fields are equal. Compare `request` values by $h$.

The witness $w$ comprises $C$ with the values its profiles read, $s$ where used,
and the inputs to the checks, including holder signatures and status snapshots.

*Definition 6 (relation).* $cal(R)(x,w)$ holds when all four conditions hold for
the same $C$.

- *S1. Authentic.* The credentials are pairwise different (#rref("VCQ-DAT-5")) and
  satisfy #rref("VCQ-AUT-1"). In revealed mode there is one credential per record
  and conversely. Record $i$ is the projection of the issuer record of $c_i$
  specified by #rref("VCQ-PRE-5"), #rref("VCQ-PRE-6") and Table 6.
- *S2. Committed.* $k$ is the method's commitment to the committed data of $C$
  under the stated policy and mode, with $s$ where used.
- *S3. Answered.* `result` is the canonical result of some $R$ of the stated kind.
  For an exact answer, $R$ answers $Q$ over $D$ of $C$. For a contained result,
  $C$ consists of secured views and $R$ is a contained result meeting #rref("VCQ-ANS-2").
- *S4. Within bounds and checked.* $R$ fits `maxResultSize`, $C$ and its dataset
  meet the request limits, and every requested credential check passes.

#rid("VCQ-STM-1") A method specification #strong[MUST] give a #dfn[soundness]
argument for service acceptance. For a stored request, let a party with the
resources of a named adversary in @sec-adversaries choose a presentation freely.
Under the stated assumptions the probability that the service accepts while
there exists no $w$ satisfying $cal(R)(x,w)$ #strong[MUST] have a stated bound.
The specification #strong[MUST] mark a missing bound as an open issue.

#rid("VCQ-STM-2") The method specification #strong[MUST] establish #dfn[completeness]
under the following premises. Fix a request and entry for which `Supports` and
`EstablishKey` return `ok` at the prover and at the verifier component, a listed signature
mode for which both implement the combination of configuration, query form, form of issuer
policy, profiles of $C$ and requested checks and `ResultKind` returns the same kind, and
context copies with the declared digests. Take any $x,w$ satisfying $cal(R)(x,w)$ in which $C$ is
a sequence that `Order` returns in that mode for credentials that Build Input Dataset
admits and meets no case of the closed list of #rref("VCQ-ANS-6") on credentials, `result` comes from a canonical form that the method
accepts, and $R$ is consistent with #rref("VCQ-ANS-4"), has an evaluation outside that list
and is within the declared limits on proof size and execution. Where the
request has `inputCommitment`, $C$ and $s$ are those that the agreed commitment fixes and
$k$ equals it. The prover and the verifier component evaluate with the same recognized
datatypes and comparison rules (Issue 7). A method #strong[MUST] assign each case of that
list on credentials to one step of @sec-alg-create: to step 6 through `Order` or `Derive`,
as for a time that it cannot represent, to step 8, or to step 12 through `Prove`. A case that it can neither prove nor exclude from these
premises is an open issue (#rref("VCQ-MTH-6")). The method
#strong[MAY] list premises of its own on the evidence that it uses, limited to the
availability, format, clock readings, age and validity of that evidence.

+ `Prove` yields a method proof `Verify` accepts, provided the #dfn[release approval],
  which `decide` returns in step 11 of @sec-alg-create and the prover keeps from the
  verifier, is given where the method takes one (Table 7), the prover is available and the
  method's own premises hold.
+ Create Answer Presentation yields a presentation that Verify Answer Presentation accepts
  when it receives it with the same stored request, provided the holder service makes the
  choices of $x$ and $w$ in steps 4 to 9 and has the inputs that they need, the local limits
  of both services admit the request, the work and the presentation, `reuseMode` is absent
  or includes `freshProof`, the presentation fits `maxPresentationBytes`, the history policy
  and the holder approve, the prover and the verifier component are available, Create runs
  by `validUntil`, the readings of step 5 of Verify and of Accept fall within the validity
  window, the store confirms its operation with the challenge unused, the method's own
  premises hold and any issuer decision accepts.

#rid("VCQ-STM-3") A method specification #strong[MUST] define the committed data as an
ordered projection of $C$ and name each value of $C$ that it omits, such as an issuer
signature, the JSON spelling of a credential or further proof material. It #strong[MUST]
define the commitment's inputs and order, salt length, encoding and admissible values where
used, dependence on signature mode, coverage of whole credentials or views, and each hash
that encodes or digests the committed data (@sec-terminology). Of request-derived
values, `Commit` #strong[MUST] read only the resolved policy, accepted profiles
and identifiers, and `parameters`.

== Binding <sec-binding>

For binding, each call's statement holds that call's `request` and `entry`, which can differ
between the two calls, also in a key that one verifier procedure checks. The argument discharges three obligations. The proof system accepts one method proof for one sequence of public
inputs only, where the public inputs are the values that it verifies against. The encoding
of the statement into the public inputs is injective. Every digest that compresses part of
the statement is collision resistant.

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

#rid("VCQ-MTH-1") A method #strong[MUST] have an IRI. Its specification #strong[MAY]
define configurations (@sec-terminology). Where there is a choice, `parameters` #strong[MUST]
name the accepted configurations. The method proof #strong[MUST] bind the configuration
used. A change to what the verifier checks #strong[MUST] take a new method IRI or
a new configuration name.

== Operations <sec-operations>

A #dfn[plan] is a view method's joint choice of credentials and of what each view
discloses.

#{
  set text(size: 9pt)
  table(columns: (auto, 1fr, 1fr, 1.3fr),
    table.header([*Operation*], [*Further inputs*], [*Output*], [*Purpose*]),
    [`Supports`], [Holder's admission inputs, where declared], [`ok` or error], [Check capabilities],
    [`EstablishKey`], [—], [`ok` or error], [Check that key and parameters enforce the statement],
    [`ResultKind`], [Mode], [Exact, contained or error], [Select guarantee or refuse mode],
    [`DecodeTrustList`], [Bytes], [Authorization set or error], [Interpret list],
    [`Order`], [Mode, admitted credentials], [$C$ or error], [Assign indices],
    [`GraphName`], [Index $i$], [Blank node], [Name credential graph],
    [`Derive`], [Mode, policy, credential or held view, plan], [Secured view or error], [Produce view where used],
    [`Commit`], [Mode, $C$, salt or absent], [$k$ or error], [Fix input],
    [`EncodeResult`], [Canonical result], [Method value or error], [Encode for public inputs where needed],
    [`Prove`], [Statement, witness, release approval (#rref("VCQ-STM-2")) where used], [Method proof or error], [Show existence of witness],
    [`Verify`], [Statement, method proof], [`ok` or error], [Check method proof],
  )
}

Table 7: proof method operations. Every operation takes `request` and `entry`
first. `Commit` also takes the resolved `policy`. `Verify` of a method that reads
the time or local trust material also takes the #dfn[verifier environment]: a separate
reading of `now()` (@sec-alg-verify) when step 13 calls `Verify`, in the method's time
representation, and the local state that the method declares.

#rid("VCQ-MTH-2") The method specification #strong[MUST] define each applicable
operation as an algorithm with named inputs, output and errors. `Supports`
#strong[MUST] return `ok` exactly when the method supports the query, policy form,
bounds and every requested check together with at least one listed mode and named
profile, and, at a holder service, the method's declared admission inputs meet its
conditions. Failing `Derive` or `Order` #strong[MUST] raise `CREDENTIAL_NOT_ADMITTED_ERROR`.

#rid("VCQ-MTH-3") `Verify` #strong[MUST] return `ok` only if the method proof,
together with the service checks preceding the call, establishes the relation for
some witness under the declared trust assumptions and error probability. No trust
assumption may rest on the later issuer decision.

#rid("VCQ-MTH-4") A method #strong[MAY] be #dfn[interactive], exchanging messages
during proving and verification. It then #strong[MUST] define the channel, messages,
additional session state for `Prove` and `Verify`, and contents of `proofValue`.
The #dfn[transcript], the ordered sequence of messages, #strong[MUST] bind $h$.

#rid("VCQ-MTH-10") A method using `EncodeResult` #strong[MUST] define it as a
function of the request, entry and canonical result alone. For fixed request and
entry it #strong[MUST] be injective on canonical results `Verify` accepts, with
stated assurance. `Verify` #strong[MUST] compute it from the statement. The method
#strong[MUST] state the error that a failure of `EncodeResult` raises where its evaluation,
`Prove` and `Verify` call it.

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
  created, and whether acceptance entails access to hidden issuer signatures;
+ the arguments for #rref("VCQ-STM-1"), #rref("VCQ-STM-2") and #rref("VCQ-STM-4"), each
  step with its assurance\;
+ the limits it places on its inputs before expensive work.

#rid("VCQ-MTH-6")
For the assurance of a step, a proof method specification #strong[MUST] use one of four
labels. _Proved_ refers to a mechanised or a published proof, with the theorem, its scope and
its assumptions. _Proved within bounds_ adds the bound. _Tested_ names the kind of test:
exhaustive, differential or conformance. _Assumed_ marks a step that the argument takes as a premise
pending proof or testing, which the specification #strong[MUST] list as an open issue. Where an argument has a tested or an
assumed step, the specification #strong[MUST] state the property as conditional on it.

#rid("VCQ-MTH-7")
A proof method specification #strong[MUST] have Security Considerations and Privacy
Considerations sections, which state for each configuration and each adversary of
@sec-adversaries the properties that hold, with their assumptions and assurance and with a table comparing
both adversaries, and #strong[MUST] provide test vectors that cover each operation.

== In-proof hash functions <sec-in-proof-hash>

Apart from the digests of #rref("VCQ-DOC-9"), the hashes inside an issuer proof belong to
the issuer's cryptosuite, and those inside a proof system's keys and transcript to that
proof system. The registered in-proof hashes, each a function of a byte string $x$, are:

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
- continue with the data of the byte construction after its tags, in their order, the
  committed data packed into field elements by an injective map, and each salt either packed
  whole in the same way or, where the method states the entropy that remains after the
  reduction, read as an unsigned big-endian integer and reduced modulo the field order;
- write its output as 32 bytes, the field element as an unsigned big-endian integer.

The binding of the committed data rests on their injective packing and holds for any salt.
A reduced salt is bound through its residue alone, so the method states binding over the
residue and the committed data.

#rid("VCQ-HASH-2")
The #dfn[effective in-proof hash] of an entry is the value of the member `inProofHash` of its
`parameters`, or `urn:sparq:vcq:hash:sha-256` where the member is absent. A method that offers
more than one in-proof hash #strong[MUST] accept that member. A method #strong[MUST] compute
with the effective in-proof hash of the entry, the configuration that the entry selects
#strong[MUST] have that in-proof hash, and the method proof #strong[MUST] bind it
(#rref("VCQ-MTH-1")). Where a method compares `parameters` with a value of its own, it
#strong[MUST] compare effective in-proof hashes. The request digest covers the
entry as received.

#rid("VCQ-HASH-3")
A holder service and a verifier service #strong[MUST] treat an entry whose `inProofHash` is
outside the table above, in the version of this specification that the service implements,
as not admitted (@sec-alg-admit).

This specification states security properties for the registered values alone
(@sec-sec-agility).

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

#rid("VCQ-MTH-9")
A proof method specification #strong[MUST] define conformance of an implementation relative
to a method IRI, an entry's parameters, a statement and the representation of the method
proof: a conforming prover's output is accepted by `Verify`, and a conforming verifier
component returns ok exactly where `Verify` does with the same verifier environment.

== Method selection <sec-method-selection>

This section is non-normative.

Verifiers screen only public prerequisites. Steps 3 and 4 of @sec-alg-create determine which
pairs of entry and signature mode are #dfn[eligible]. Holders use query form only to
shortlist pairs, then compare actual disclosures, including those declared under
#rref("VCQ-MTH-5"). Two choices disclose the same only if an observer who knows the request,
result, listed keys, issuance profiles and credential schemas cannot distinguish their
presentations. The holder's policy chooses among pairs that no other pair improves on.

The choice is itself observable. Where it depends on a value of a credential, the method that
the presentation names can reveal a predicate of that value, even when the result does not.

= Algorithms <sec-algorithms>

== Conventions <sec-alg-conventions>

In the steps below, Digest, Validate, Admit, Policy, Build, Create, Result, Records
and Verify denote the algorithms in @sec-alg-digest through @sec-alg-verify, respectively.
Monospaced `Verify` denotes the method operation. `request` is a parsed request
with its digest $h$ available, `entry` one of its entries and `methods` the service's
implemented methods.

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
  under the options of @sec-conversion, with a loader that returns the copies of
  #rref("VCQ-DOC-3") alone. Require that the conversion completes.
+ Require that the conversion is lossless (#rref("VCQ-DOC-5")).
+ Give every `rdf:JSON` literal that #rref("VCQ-DOC-12") covers its lexical form.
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
+ If `request` fails #rref("VCQ-DOC-6"), #rref("VCQ-DOC-8"), #rref("VCQ-DOC-10") or
  #rref("VCQ-DOC-13"), does not conform to `vcqsh:QueryRequestShape` (#rref("VCQ-REQ-1")), or fails a
  condition of #rref("VCQ-REQ-12") to #rref("VCQ-REQ-14") and #rref("VCQ-REQ-16") to
  #rref("VCQ-REQ-24") that the content of the request decides, raise
  `MALFORMED_REQUEST_ERROR`. Inside trust requirements, it tests #rref("VCQ-DOC-13") only
  for repeated elements.
+ If the query exceeds a limit, raise `RESOURCE_LIMIT_ERROR`. Parse it as SPARQL 1.2. If
  parsing fails or the query fails #rref("VCQ-REQ-4"), #rref("VCQ-REQ-5") or
  #rref("VCQ-REQ-6"), raise `INVALID_QUERY_ERROR`.
+ If a trust requirement's `type` is not one JSON string naming a form of Table 2, or the
  requirements differ in it (#rref("VCQ-REQ-7")), raise
  `UNSUPPORTED_ISSUER_POLICY_ERROR`. If a trust requirement fails the rest of
  #rref("VCQ-DOC-13"), apart from the presence, count and JSON kind of `trustListUrl` and
  `trustListDigest`, or does not conform to `vcqsh:TrustRequirementShape`, or `request`
  fails #rref("VCQ-REQ-10") or #rref("VCQ-REQ-11"), raise `MALFORMED_REQUEST_ERROR`. If
  `request` does not conform to `vcqsh:IssuerPolicyShape`, fails #rref("VCQ-REQ-8"),
  #rref("VCQ-REQ-9") or #rref("VCQ-ISS-3"), or has a form that the service lacks, raise
  `UNSUPPORTED_ISSUER_POLICY_ERROR`.
+ Return `request` and $h$.

== Admit Proof Method Entry <sec-alg-admit>

A service #dfn[admits] a proof method entry when this algorithm returns ok for it. Inputs:
`request`; `entry`; `methods`. Output: ok.

+ If `entry.method` names no method in `methods`, or the entry names an in-proof hash that
  @sec-in-proof-hash leaves unregistered (#rref("VCQ-HASH-3")), raise
  `PROOF_METHOD_NOT_ADMITTED_ERROR`.
+ Run the method's `Supports(request, entry)`, with the holder's admission inputs where
  declared. If it fails on a credential check, raise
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

+ When `policy` is _open_ and two supplied Multikeys have one `id` and different keys,
  raise `CREDENTIAL_NOT_ADMITTED_ERROR`. For each credential:
  + If no trust requirement names its profile, raise `CREDENTIAL_NOT_ADMITTED_ERROR`.
  + Run Obtain Credential Graph with that profile. Here `keyFor` reads `policy` when it is
    an authorization set and reads the supplied keys when it is _open_.
  + If the credential fails #rref("VCQ-AUT-1"), raise `CREDENTIAL_NOT_ADMITTED_ERROR`.
  + If `ResultKind(request, entry, mode)` is exact answer and the record's `coverage` is
    `view`, raise `CREDENTIAL_NOT_ADMITTED_ERROR`.
+ If two issuer records have one `verificationMethod` and different `issuer` values, raise
  `CREDENTIAL_NOT_ADMITTED_ERROR`. Let $C$ be `Order(request, entry, mode, credentials)`.
  If two credentials of $C$ are the same (#rref("VCQ-DAT-5")), compared for views by the method's check, raise
  `CREDENTIAL_NOT_ADMITTED_ERROR`.
+ Rename the blank nodes of each graph, let $g_i$ be `GraphName(request, entry, i)`, and
  assemble the dataset of Definition 1. If $C$, a graph or the dataset falls outside a
  request limit of `entry`, raise `BOUND_EXCEEDED_ERROR`.
+ Return $C$, the dataset and the issuer records.

== Create Answer Presentation <sec-alg-create>

Inputs: `requestBytes`; `limits`; `methods`; `held` (the holder's secured credentials and
secured views, each with its profile's IRI and the Multikey of its issuer's key); `trustList` (the bytes of a
trust list, or absent); `checkInputs` (the holder's signing function and the status
snapshots); `history`; `now` (the current time);
`decide` (the holder's decision on a proposed release, which returns a refusal or a
release approval); `agreed` (the credentials and salt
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
what the proof method declares that its method proof exposes. It #strong[MUST] release the
presentation only on the holder's approval, given for the single presentation or beforehand
as a rule that covers it, and only when what the presentation discloses fits that approval.

#rid("VCQ-ALG-9")
A holder service #strong[SHOULD] draw a new salt for each presentation over credentials of
its own choosing.

#rid("VCQ-ALG-15")
A holder service #strong[SHOULD] choose in step 4, among the eligible choices, one whose
presentation discloses least to the verifier, and #strong[SHOULD] rank by cost only among
those (@sec-method-selection).

+ Run Validate Query Request to get `request` and $h$.
+ If `now` is later than `validUntil`, raise `REQUEST_EXPIRED_ERROR`.
+ Run Admit Proof Method Entry on each entry of `request`, and set aside each entry for which
  it raises an error. If no entry remains, raise `NO_ACCEPTABLE_PROOF_METHOD_ERROR`.
+ Select the credentials from `held`: with `inputCommitment` those of `agreed`, otherwise
  credentials of the holder's choosing. If the request has `inputCommitment` and `agreed` is
  absent, raise `INPUT_COMMITMENT_MISMATCH_ERROR`. Select a remaining entry `entry` and a
  signature mode `mode` of the request, a pair for which `ResultKind(request, entry, mode)`
  returns a kind and which the method supports for the credentials' profiles, as
  #rref("VCQ-ALG-15") recommends. A method over views #strong[MAY] instead choose the
  credentials in a plan (@sec-operations), by a search over candidate credentials: the
  pair is then tested against the candidates' profiles, and the search keeps a plan or its
  failure for the pair. Where the request has
  `reuseMode`, select `freshProof` (#rref("VCQ-REQ-24"),
  #rref("VCQ-PRE-11")). If no pair qualifies, raise `NO_ACCEPTABLE_PROOF_METHOD_ERROR`.
+ Run Resolve Issuer Policy with `trustList` to get `policy`.
+ Where the method works over views: if the plan search of step 4 failed for the selected
  pair, raise `RESULT_NOT_PROVABLE_ERROR`. Otherwise replace each selected credential by
  `Derive(request, entry, mode, policy, credential, plan)`, with a secured view of `held` as
  `credential` where the configuration admits one, and without a further test of the
  `plan`. Run Build Input Dataset on the
  secured views, or for any other method on the selected credentials.
+ Test each requested check (@sec-credential-checks) on every credential of $C$ with
  `checkInputs`, and make each holder signature with the signing function over the method's
  encoding. If a check fails, raise `CREDENTIAL_CHECK_FAILED_ERROR`.
+ Let $R$ be an answer for the query over the dataset, from the method's evaluation where
  the method fixes the choice. If $C$ meets a case of #rref("VCQ-ANS-6") on credentials that
  the method assigns to this step (#rref("VCQ-STM-2")), or a case of that list on an
  evaluation keeps the method from obtaining $R$, raise `RESULT_NOT_PROVABLE_ERROR`, and if its evaluation fails
  otherwise, raise `PROOF_CREATION_ERROR`. If $R$ exceeds `maxResultSize`,
  raise `BOUND_EXCEEDED_ERROR`. If `ResultKind(request, entry, mode)` is contained result and
  the query and $R$ fail #rref("VCQ-ANS-2"), raise `RESULT_NOT_PROVABLE_ERROR`. Raise it also
  for a CONSTRUCT result that `resultGraph` cannot carry: an empty one, or one with a triple
  term or a literal with a base direction. Let `form` be a canonical form of $R$
  (@sec-canonical-result) that the method accepts. If the canonicalization of a result graph
  exceeds the work limit of `limits`, raise `RESOURCE_LIMIT_ERROR`. A method #strong[MAY]
  compute $k$ here with the salt of step 9, and compares it with `inputCommitment` in step 9
  alone.
+ Let $s$ be a new random salt among the method's admissible values, or the salt of
  `agreed`, or absent where the method's commitment has no salt. Let $k$ be
  `Commit(request, entry, policy, mode, C, s)`. If the request has `inputCommitment`, and
  `Commit` fails or $k$ differs from it, raise `INPUT_COMMITMENT_MISMATCH_ERROR`. If `Commit`
  fails otherwise, raise `PROOF_CREATION_ERROR`.
+ In revealed mode, build one revealed signature record per credential from its issuer
  record (@sec-revealed-records).
+ Where the service keeps `history`, apply the policy of #rref("VCQ-ALG-7"). Call `decide`
  with what #rref("VCQ-ALG-8") names, for this presentation or for a rule that covers the
  evidence that `Prove` can produce. If the policy or the holder declines, raise
  `CONSENT_REFUSED_ERROR`. Otherwise keep the release approval that `decide` returns.
+ Let $x$ be the statement, with the canonical result of `form`, and $w$ the witness
  (@sec-statement). Let `methodProof` be `Prove(request, entry, x, w)`, with the release
  approval where the method takes it (Table 7). If `Prove` refuses under
  #rref("VCQ-ANS-6") or has no proof for $R$, raise `RESULT_NOT_PROVABLE_ERROR`. If it fails
  otherwise, also on a test of the release approval inside the method, raise
  `PROOF_CREATION_ERROR`. If the prover cannot be reached, raise
  `BACKEND_UNAVAILABLE_ERROR`.
+ Assemble the presentation with the properties of Table 3: $h$, $k$, `mode`, the reuse
  mode where the request has `reuseMode`, `form`, the
  records, the trust list, and `proof` with the
  method's IRI, the request's `challenge` and `domain`, and `methodProof` as `proofValue`.
+ If the serialized presentation exceeds `maxPresentationBytes`, raise
  `BOUND_EXCEEDED_ERROR`. If what it discloses falls outside the approval of step 11, raise
  `CONSENT_REFUSED_ERROR`.
+ Return the serialized presentation.

== Check Result <sec-alg-result>

Inputs: `request`; `entry`; `presentation`; `limits`. Output: the canonical result and its
result kind.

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
+ Compute `CanonicalResult` of the result. If the canonicalization of a result graph exceeds
  the work limit of `limits`, raise `RESOURCE_LIMIT_ERROR`. Return it and `kind`.

== Check Revealed Signature Records <sec-alg-records>

Inputs: `request`; `policy`; `presentation`. Output: the records ordered by index. Error:
`REVEALED_SIGNATURE_ERROR`, which every failing step raises unless it names another error.

+ If the presentation's signature mode is other than `revealed`, require that
  `revealedSignature` is absent, and return the empty sequence.
+ If `revealedSignature` is absent, return the empty sequence. If one of its $m$ records, or
  a Multikey object in one, has a member outside its closed shape (#rref("VCQ-DOC-13")), or
  if `policy` is an authorization set and a record has `issuer`, raise
  `MALFORMED_PRESENTATION_ERROR`. Require of each record conformance to
  `vcqsh:RevealedSignatureRecordShape`\; of each record and each Multikey object in it the
  rest of #rref("VCQ-DOC-13") and the members, kinds and spellings of #rref("VCQ-PRE-5")
  and, when `policy` is _open_, of #rref("VCQ-PRE-6"), including the term `Multikey`\;
  values of `credentialIndex` from 0 to $m - 1$, each once\; pairwise
  different `signedMessage` values\; and, when `policy` is _open_, one key and one issuer
  for each `verificationMethod.id`. Order the records by index.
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
  document fails #rref("VCQ-DOC-6"), #rref("VCQ-DOC-8"), #rref("VCQ-DOC-13") apart from the
  inside of each revealed signature record (@sec-alg-records) and the spelling of
  `signatureMode` (step 10),
  #rref("VCQ-PRE-8") or #rref("VCQ-PRE-10"), breaks #rref("VCQ-PRE-11") for `request`,
  lacks a property that Table 3 marks REQUIRED, or has a `type` whose values
  differ from the two of Table 3. Here #rref("VCQ-PRE-10") is
  tested for the structure of the graphs alone: every quad belongs to a part that it lists,
  and its conditions on graph names and blank nodes hold.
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
+ If the presentation's `signatureMode`, as written, is none of the terms in the request's
  list, raise `SIGNATURE_MODE_ERROR`.
+ Run Check Revealed Signature Records to get `records`.
+ Run Check Result with `limits` to get `result` and `kind`.
+ Let $x$ be the statement of Table 6. Run the method's `Verify(request, entry, x, proofValue)`, with
  the verifier environment where the method takes one. If it fails, raise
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

The #dfn[challenge store] is durable state shared by all instances of the verifier
service. It holds a set $U$ of used challenges, initially empty, and has a clock
whose readings never decrease.

#rid("VCQ-ALG-13") A verifier service #strong[MUST] accept only on an `ok` return
from Accept, at most once per challenge across all instances. Given `store`,
`challenge`, `validFrom` and `validUntil`, the store #strong[MUST] perform the
following as one indivisible operation at one clock reading $t$.

+ If $t$ is outside the inclusive window, leave $U$ unchanged and raise `VALIDITY_WINDOW_ERROR`.
+ If `challenge` belongs to $U$, leave $U$ unchanged and raise `CHALLENGE_REPLAY_ERROR`.
+ Add `challenge` to $U$ and return `ok`.

Store failure or an unconfirmed outcome raises `CHALLENGE_STORE_ERROR`. The service
#strong[MUST] reject that presentation. A later Accept uses the state the store
then holds. The store #strong[MAY] drop a challenge once its clock passes the
associated `validUntil`.

#note[A document conformance check of #cite("VC-DATA-MODEL-2.0") §7.1 by the verifier
application leaves the challenge store unchanged.]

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

Under the method's assumptions and error bound, acceptance establishes existence
of a witness meeting S1–S4 (#rref("VCQ-STM-1")). A verifying signature exists for every
message under a valid key, so actual signing also rests on the method's argument of access
to the signature (#rref("VCQ-CHK-3"),
#rref("VCQ-MTH-5")).

Holder binding adds a signature under each distinct in-scope subject key over the
method's holder-binding encoding of this request digest (#rref("VCQ-CHK-3")). With that
argument, an unpredictable challenge, binding of the digest and an unforgeable signature scheme, a party able to use each such
key signed after request creation. Other parties can assemble or deliver the
presentation. Without holder binding, any party with the witness that meets the method's
other proving conditions can produce a presentation.

== Absence of data <sec-sec-cwa>

A result that depends on absence, such as an empty SELECT result, a `false` ASK result,
`NOT EXISTS`, `MINUS` or an aggregate, describes the credentials that the holder chose
(#rref("VCQ-ALG-12")). Acceptance alone leaves open whether any credential exists: over zero
credentials `ASK {}` is `true` and every credential check passes.

== Replay <sec-sec-replay>

Two requests with one digest have the same canonical RDF, short of a collision of SHA-256. Protection against replay rests on
the binding of the digest by the method proof (#rref("VCQ-STM-4")) and on the challenge store (#rref("VCQ-ALG-13")), which also admits one
of two presentations with the same statement (Table 6).

== Request integrity <sec-sec-request>

The holder learns the sender of a request from the carrying protocol alone (@sec-carrying).

== Verification keys <sec-sec-keys>

A verifier service that lists a key without establishing what it enforces accepts whatever
that key's computation accepts (#rref("VCQ-REQ-15"), #rref("VCQ-STM-5")).

== Issuer policy <sec-sec-policy>

With open issuers the holder supplies the key that makes a signature verify.
The issuer decision is the sole check of that key's authority for the issuer.
It depends on how the verifier authenticates controlled identifier documents
(#rref("VCQ-AUT-5")).

== Issuance profiles <sec-sec-issuance>

The profiles admit one proof per credential, a fixed set of proof options and keys that pass
the key checks, so that a signature has one meaning. A proof method that reads credentials
through another conversion can prove statements about another graph (#rref("VCQ-ISS-5")).

== Resource limits <sec-sec-limits>

Each input that the other party controls has a size limit, tested before the work it
guards, and canonicalization a work limit, tested while it runs
(#rref("VCQ-ALG-3"), #rref("VCQ-AUT-2"), #rref("VCQ-REQ-16"), #rref("VCQ-MTH-5")).

== Contexts <sec-sec-context>

A retrieved context can differ from the one that the issuer or the verifier used, so
services hold fixed copies. Under the profiles that sign JSON, services with different copies
obtain different graphs from one credential, so a proof method declares the digests of its
copies (#rref("VCQ-MTH-5")).

== RDF 1.2 and SPARQL 1.2 <sec-sec-rdf12>

Changes to term identity or operator semantics in these drafts can change answers.
Check the SPARQL version and supported fragment in the declaration (#rref("VCQ-MTH-5"))
when updating an evaluator.

== Adversary models <sec-adversaries>

The #dfn[classical adversary] computes in
probabilistic polynomial time on classical computers. The #dfn[quantum adversary] also has
a large fault-tolerant quantum computer and, against a privacy property, can record a
presentation now and analyse it later (harvest now, decrypt later).

== Algorithm agility <sec-sec-agility>

A verifier withdraws a profile, a cryptosuite, a proof method or a configuration by leaving
it out of its requests.

For an ideal function with $N$ outputs, a generic search takes about $N$ classical
evaluations and $sqrt(N)$ quantum queries for a preimage #cite("GROVER"), and about $sqrt(N)$
evaluations and $N^(1\/3)$ queries for a collision #cite("BHT"). @sec-premises applies them
to each hash and to hiding with a salt; a concrete salted commitment needs its own
analysis (#rref("VCQ-HASH-1")).

== Shared premises <sec-premises>

Bounds are the costs of known generic attacks (@sec-sec-agility) and
no lower bound for a concrete function or group, whose resistance is assumed. #dfn[Collision resistance] means that finding two
distinct inputs with the same output is computationally infeasible. A #dfn[random oracle]
models a hash. A random oracle assigns each distinct input an independently and uniformly
chosen output and returns that same output on every repeat; the quantum adversary can query
it on a superposition of inputs. A #dfn[discrete logarithm] is the scalar that generates a
given group element from a known base. The classical estimates below use Pollard's rho
method, which finds one in about $sqrt(n)$ operations in a group of prime order $n$
#cite("RFC6090").
Shor's
algorithm #cite("SHOR") computes discrete logarithms in every group named below, so a premise
that rests on one has no quantum guarantee. A #dfn[pairing] maps two source groups into a
target group, linearly in each input, and is #dfn[symmetric] when they are equal. Under the
$q$-#dfn[strong Diffie–Hellman] assumption for a symmetric pairing, given elements of its
source group with exponents $a, a^2, ..., a^q$ for a secret $a$, finding a
$c$ and the element with exponent $1\/(a+c)$ is infeasible (#cite("KZG"), Definition 3).

/ #prem("CR-SHA256"): Collision resistance of SHA-256 #cite("FIPS180-4"): about $2^128$
  classical evaluations, about $2^85$ quantum queries with quantum memory of that order.
/ #prem("CR-SHA384"): Collision resistance of SHA-384 #cite("FIPS180-4"): about $2^192$
  classical, about $2^128$ quantum.
/ #prem("CR-P2"): Collision resistance of the Poseidon2 hash $P$ of MRK-19
  #cite("ZK-MERKLE-CRYPTOSUITE"), including in the in-proof hash `poseidon2-bn254`. Its output is an element of the
  BN254 scalar field, of order $r$ near $2^254$: about $2^127$ classical, about $2^84$
  quantum. Its algebraic cryptanalysis is younger than that of SHA-256
  #cite("POSEIDON2"), and no quantum cryptanalysis is cited.
/ #prem("PRE-P2"): Preimage resistance of $P$, the infeasibility of finding an input with a
  given output: for one target about $2^254$ classical, about $2^127$ quantum.
/ #prem("RF-SHA256"): SHA-256 as a random oracle. Hiding needs a secret salt drawn
  independently of the committed input, used once, with high entropy after any reduction
  (#rref("VCQ-HASH-1")). Given an independent test of a guess, finding a uniform $b$-byte
  salt takes about $2^(8b)$ classical evaluations, $2^(4b)$ quantum queries.
/ #prem("RF-P2"): $P$ as a random oracle, with the salt conditions of RF-SHA256, and its
  estimates for a byte salt that MRK-19 packs whole. A uniform field element takes about
  $2^254$ classical, $2^127$ quantum; a residue modulo $r$ keeps the entropy that the method
  states.
/ #prem("EUF-CMA"): Existential unforgeability under chosen-message attack: given a public
  key and signatures on messages of its choice, an efficient adversary has negligible
  probability of forging a signature that verifies under that key on a message it never
  submitted.
/ #prem("KS"): Knowledge soundness: from any efficient prover that makes the verifier
  accept, an efficient extractor obtains a witness, except with the #dfn[knowledge error],
  the permitted probability of acceptance without successful extraction. For a
  hash-based system, the proof system's analysis gives the quantum knowledge error. Where no
  analysis is cited, that error is assumed.
/ #prem("DL-Ed25519"): Discrete logarithms in the prime-order subgroup generated by the
  Ed25519 base point: about $2^126$ classical. For the variants it analyses with strict
  verification, #cite("BRENDEL-ED25519") derives EUF-CMA under DL-Ed25519 with SHA-512 as a
  random oracle. Merkle premise DLE #cite("ZK-MERKLE-CRYPTOSUITE") assumes that MRK-31
  matches one of those variants.
/ #prem("DL-P256"): Discrete logarithms in P-256: about $2^128$ classical.
  #cite("BROWN-2005") proves EUF-CMA of ECDSA with SHA-256 in the #dfn[generic group model],
  where parties use group elements only through group operations and equality tests, under
  conditions on the hash, on the #dfn[nonce] (each signature's secret scalar) and on the
  #dfn[conversion function] from its curve point to a signature integer.
/ #prem("DL-P384"): As DL-P256, over P-384 with SHA-384: about $2^192$ classical.
/ #prem("DL-BJJ"): Discrete logarithms in the prime-order subgroup of Baby Jubjub: about
  $2^125$ classical. EUF-CMA of the Schnorr signature of MRK-23
  #cite("ZK-MERKLE-CRYPTOSUITE") from it and RF-P2 is assumed; no proof is cited.
/ #prem("DL-BLS12"): Discrete logarithms in the groups of BLS12-381: about $2^127$ classical
  by generic search, less in the target group of the pairing by number field sieve
  variants #cite("BD-2019")\; #cite("CFRG-PAIRING") estimates about $2^126$ for BLS12-381.
  #cite("TESSARO-ZHU-2023") (Theorem 1) proves EUF-CMA of BBS for a fixed message count,
  sampled generators and a uniformly sampled signature scalar $e$ under its two-group $q$-strong
  Diffie–Hellman assumption (Figure 2), $q$ the maximum number of signing queries: given
  $g_1, g_1^a, ..., g_1^(a^q), g_2, g_2^a$, for generators $g_1$, $g_2$ of the two source
  groups, finding $c != -a$ and $g_1^(1\/(a+c))$ is infeasible. CoreSign in
  #cite("CFRG-BBS") derives $e$ by hashing. EUF-CMA for that scheme is assumed.
/ #prem("DL-BN254"): Discrete logarithms in the groups of BN254: about $2^127$ classical by
  generic search, less in the target group, as #cite("BD-2019") estimates for other BN
  curves. Kate–Zaverucha–Goldberg (KZG) polynomial commitments bind under the $t$-strong
  Diffie–Hellman assumption for a symmetric pairing, $t$ the degree bound (#cite("KZG"),
  Theorem 1). For BN254, whose KZG parameters also give $g_2^a$ as in DL-BLS12, binding under
  the two-group challenge of DL-BLS12 with $q = t$ is assumed. Groth16 rests on the
  #dfn[generic bilinear group model], the generic group model with the pairing, in which
  #cite("GROTH16") proves Groth16 knowledge sound (Theorem 2). KS that rests on either has no
  quantum guarantee.
/ #prem("MLD"): EUF-CMA of ML-DSA-44 against both adversaries, the design target of its
  security category 2 #cite("FIPS204").
/ #prem("ZK"): Zero knowledge, in the model that the proof system states: for every true
  statement, an efficient simulator without the witness produces, from the public inputs and
  the declared disclosures, proofs distributed as real ones. For a system with setup data, it
  also generates the public parameters with secret simulation data, and the joint
  distributions of parameters and proofs agree: identically (perfect), within negligible
  statistical distance (statistical) or indistinguishably for the classical adversary
  (computational). Only the first two
  protect stored proofs from the quantum adversary.

= Privacy Considerations <sec-privacy>

This section is non-normative.

== What a presentation exposes <sec-priv-exposed>

The verifier learns the result, in which several matches of a CONSTRUCT query can yield
one triple, and the dataset commitment,
the proof method, the trust list of a trust-list reference, and what the signature mode
releases (Table 5). In hidden mode it learns that a key of the authorization set secured
each credential under the argument of @sec-sec-established, and a set with one entry names the only issuer that can have done so. An
unsalted signed message lets a verifier confirm a guess of the credential.

== Reusable evidence <sec-priv-reusable>

#dfn[Reusable evidence] is issuer-signed data another party can check against
the issuer key and carry into an answer to a request with a different digest.
Whole credentials with their issuer proofs under full disclosure, `ecdsa-sd-2023` derived
proofs and revealed records verify independently of $h$. The method states what producing a
new method proof from them requires (#rref("VCQ-MTH-5")). A `bbs-2023` view, whose randomized
`bbsProof` hides the issuer signature, verifies only with its presentation header, which the disclosure method sets to $h$
(#link("../zksparql-disclosure-methods/#sec-disc-verify")[DISC-18]), and its
#link("../zksparql-disclosure-methods/#sec-disc-priv-learns")[proof values] can aid
correlation.

== Correlation <sec-priv-correlation>

#cite("VC-DATA-MODEL-2.0") requires authors to design a securing mechanism to avoid leaking
information that lets verifiers correlate a holder across presentations to different
verifiers.

Verifiers that see a value recur in presentations of the same credentials can link those
presentations. Such values are the issuer signatures
and signed messages of revealed mode, the credentials of disclosed mode, an agreed dataset
commitment, a commitment computed without a salt or with a reused one
(#rref("VCQ-ALG-9")), the result itself, and what a method places in `proofValue`. Fresh proof mode (@sec-reuse) adds no recurring
credential-specific value to those of the signature mode.

#issue(2)[
  Revealed mode, disclosed mode and agreed dataset commitments release values that recur
  across verifiers by design, at the verifier's request and with the holder's approval.
  Hidden mode with a new salt does not settle the question alone: attestation evidence can
  carry platform identifiers, such as an instance or a project identifier, that recur across
  verifiers, and a deployment can associate that infrastructure with a holder. Whether a
  securing mechanism that offers these configurations meets that requirement is open.
  Closing it needs, per configuration, an assessment of the values that recur and of whether
  they link to a holder or to infrastructure alone, and then either a conformance claim
  limited to the configurations that pass or a separate profile for the linkable ones.
]

== Consent <sec-priv-consent>

Query text alone can be difficult to assess. Showing the result and released
values lets the holder see which identifiers a join will expose
(#rref("VCQ-ALG-8")).

== Query history <sec-priv-history>

Successive comparisons with different cutoffs can narrow a birth date to one
day. A history spanning verifiers helps detect such sequences (#rref("VCQ-ALG-7")).
The history itself can identify the holder's activities.

== Choice of proof method and mode <sec-priv-choice>

A request that lists only revealed or disclosed mode leaves the holder that release or a
refusal (@sec-method-selection).

== Third parties <sec-priv-third>

A credential can state claims about people other than the holder, and a result can release
them. Under open issuers the verifier needs each issuer's controlled identifier document,
and from a retrieval at verification time the document's host, which can be the issuer, can
infer that a credential of that issuer was presented.

== Errors <sec-priv-errors>

An error type can tell the verifier about the holder's credentials, for example that a
credential check failed (#rref("VCQ-ALG-14")).

== Retention <sec-priv-retention>

Retaining a revealed or disclosed presentation preserves issuer-signed data.
Consider keeping only the application decision and the challenge state where
those suffice.

= Internationalization Considerations <sec-i18n>

This section is non-normative.

Conversion writes language tags in lower case (@sec-conversion). Outside SPARQL operators,
services compare strings by code point without normalization (#rref("VCQ-DOC-11")). A
credential or a CONSTRUCT result with a base direction is refused (@sec-conversion,
@sec-alg-create).

#counter(heading).update(0)
#set heading(numbering: "A.1.", supplement: [Appendix])

= Vocabulary and context <sec-vocab-defs>

The vocabulary `https://w3id.org/sparq/vcq#` defines every `vcq:` term in RDF. The context
`https://w3id.org/sparq/vcq/v1` maps the terms of Table 9 to those IRIs and the terms of
Table 10 to the reused IRIs, except `proof` and `VerifiablePresentation`, which a
presentation takes from the credentials context. It defines `resultGraph` without a
container, and it defines `proofPurpose`, `proofMethod`, `challenge`, `domain` and
`proofValue` for the type `QueryAnswerProof`. The vocabulary and the shapes of @sec-shapes are
normative for the structure of a query request and an answer presentation.

#rid("VCQ-VOC-1")
A conforming document #strong[MUST] use the terms with the IRIs and datatypes of this
appendix. After publication, the content served at the context URL #strong[MUST] stay the
same byte for byte, and its SHA-256 digest is printed here.

The SHA-256 digest of `https://w3id.org/sparq/vcq/v1` is
`7930fe6cf640bf7507fac259a1358a47c9588d13934914433b7484a80a73a41f`.

The SHA-256 digest of `https://www.w3.org/ns/credentials/v2` is
`59955ced6697d61e03f2b2556febe5308ab16842846f5b586d7f1f7adec92734`, as
#cite("VC-DATA-MODEL-2.0") publishes it.

#rid("VCQ-VOC-2")
Each term of the vocabulary #strong[SHOULD] be dereferenceable to its description in RDF.

== Error types <sec-error-types>

#{
  set text(size: 9pt)
  table(columns: (auto, 1fr, auto), inset: 3pt,
    table.header([*Error type*], [*Raised by*], [*Side*]),
    [`RESOURCE_LIMIT_ERROR`], [Digest 1, 6, Validate 1, 4, Create 8 and Result 5], [H V],
    [`MALFORMED_REQUEST_ERROR`], [Digest 1–5 and Validate 3, 5], [H V],
    [`INVALID_QUERY_ERROR`], [Validate 4], [H V],
    [`UNSUPPORTED_ISSUER_POLICY_ERROR`], [Validate 5], [H V],
    [`PROOF_METHOD_NOT_ADMITTED_ERROR`], [Admit 1, 2], [H V],
    [`UNSUPPORTED_CREDENTIAL_CHECK_ERROR`], [Admit 2], [H V],
    [`VERIFICATION_KEY_MISMATCH_ERROR`], [Admit 3], [H V],
    [`REQUEST_EXPIRED_ERROR`], [Create 2], [H],
    [`NO_ACCEPTABLE_PROOF_METHOD_ERROR`], [Create 3, 4], [H],
    [`ISSUER_POLICY_ERROR`], [Policy 1–3], [H V],
    [`CREDENTIAL_NOT_ADMITTED_ERROR`], [Profile, Build 1, 2, `Derive`, `Order`], [H V],
    [`CREDENTIAL_CHECK_FAILED_ERROR`], [Create 7], [H],
    [`BOUND_EXCEEDED_ERROR`], [Build 3, Create 8, 14], [H],
    [`RESULT_NOT_PROVABLE_ERROR`], [Create 6, 8, 12], [H],
    [`INPUT_COMMITMENT_MISMATCH_ERROR`], [Create 4, 9 and Verify 8], [H V],
    [`CONSENT_REFUSED_ERROR`], [Create 11, 14], [H],
    [`PROOF_CREATION_ERROR`], [Create 8, 9, 12], [H],
    [`BACKEND_UNAVAILABLE_ERROR`], [Create 12 and Verify 13], [H V],
    [`MALFORMED_PRESENTATION_ERROR`], [Verify 1, 3 and Records 2], [V],
    [`PRESENTATION_SIZE_ERROR`], [Verify 2], [V],
    [`REQUEST_DIGEST_MISMATCH_ERROR`], [Verify 4], [V],
    [`VALIDITY_WINDOW_ERROR`], [Verify 5 and Accept 1], [V],
    [`INVALID_CHALLENGE_ERROR`], [Verify 6], [V],
    [`INVALID_DOMAIN_ERROR`], [Verify 6], [V],
    [`PROOF_METHOD_NOT_ACCEPTED_ERROR`], [Verify 7], [V],
    [`SIGNATURE_MODE_ERROR`], [Verify 10 and Result 4], [V],
    [`REVEALED_SIGNATURE_ERROR`], [Records 1–3], [V],
    [`RESULT_FORM_ERROR`], [Result 1, 2], [V],
    [`RESULT_SIZE_ERROR`], [Result 3], [V],
    [`RESULT_KIND_ERROR`], [Result 4], [V],
    [`METHOD_PROOF_ERROR`], [Verify 13], [V],
    [`ISSUER_DECISION_ERROR`], [Verify 14], [V],
    [`CHALLENGE_REPLAY_ERROR`], [Accept 2], [V],
    [`CHALLENGE_STORE_ERROR`], [Accept, store failure or uncertain outcome], [V],
  )
}

Table 8: error types. Profile denotes Obtain Credential Graph. H and V indicate
the service on which the error can arise.

Retry can succeed after `BACKEND_UNAVAILABLE_ERROR` or an early arrival yielding
`VALIDITY_WINDOW_ERROR`. Other failures repeat for identical inputs, state and choices. The
state includes clock readings, local trust material such as pinned keys and attestation
roots, and the transient availability of components.

== Terms <sec-vocab-terms>

#{
  set text(size: 9.5pt)
  table(columns: (auto, 1fr),
    table.header([*Kind*], [*Local names*]),
    [Classes], [`QueryRequest`, `QueryAnswerPresentation`, `QueryAnswerProof`, `TrustRequirement`, `TrustListReference`, `OpenIssuers`, `IssuerKeys`, `SignatureMode`, `ReuseMode`, `IssuanceProfile`, `ProcessingError`],
    [Signature modes], [`hidden`, `revealed`, `disclosed`],
    [Reuse modes], [`freshProof`, reserved `linkedReuse` and `unlinkedReuse`],
    [Proof purpose], [`queryAnswer`],
    [Issuance profiles], [`DataIntegrityRdfc`, `DataIntegrityJcs`, `DataIntegritySd`, `JoseCose`, `MerkleRoot`, reserved `VcSdJwt` and `SdJwtVc`],
    [Request properties], [`query`, `trustedIssuers`, `securingMechanism`, `issuer`, `trustListUrl`, `trustListDigest`, `signatureMode`, `reuseMode`, `proofMethod`, `method`, `verificationKey`, `parameters`, `maxPresentationBytes`, `maxResultSize`, `inputCommitment`, `holderBinding`, `statusPolicy`, `acceptedSnapshot`, `allowMissingStatus`, `validityTime`, `earliestCreated`],
    [Presentation properties], [`requestDigest`, `inputCommitment`, `signatureMode`, `reuseMode`, `revealedSignature`, `credentialIndex`, `securingMechanism`, `issuer`, `signedMessage`, `signatureValue`, `trustListContent`, `result`, `resultGraph`, `proofMethod`],
    [Input dataset], [`verifiedIssuers`, `verifiedIssuer`],
    [Error types], [Table 8 names except the two `sec:` types in @sec-errors],
  )
}

Table 9: vocabulary terms in the `vcq:` namespace.

#table(columns: (auto, 1fr),
  table.header([*Source*], [*Terms*]),
  [`sec:` #cite("VC-DATA-INTEGRITY")], [`verificationMethod`, `cryptosuite`, `challenge`, `domain`, `proofValue`, `proofPurpose`, `proof`],
  [`sec:` #cite("CID")], [`Multikey`, `controller`, `publicKeyMultibase`],
  [`cred:` #cite("VC-DATA-MODEL-2.0")], [`validFrom`, `validUntil`, `VerifiablePresentation`],
)

Table 10: reused terms.

The shapes of @sec-shapes give the datatype or node kind of each property. Times have the
lexical restriction of #rref("VCQ-DOC-10").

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
  reference and listed keys, the authorization set.
/ `agreed`: Whether the stored request carried `inputCommitment`.
/ `acceptedRecords`: Under open issuers, the revealed signature records.

When step 16 returns, `verified` is true and both lists are empty. When a step raises an
error, the algorithm returns a result in which `verified` is false, `errors` holds that one
error type, `warnings` is empty and every other item is null.

This output maps in part to the input of the general verification process of
#cite("VC-DATA-MODEL-2.0"): `verified` gives the status, `verifiedDocument` the document and
`mediaType` the media type, and an error type can be reported as the `type` of a
ProblemDetails object. A presentation proof names no verification method, so the
service gives no controller items.

== Canonical result <sec-canonical-result>

The canonical form of an ASK result is a JSON object with exactly two members: `head`, an
empty object, and `boolean`. The canonical form of a SELECT result is a JSON object with
exactly two members:

- `head`, an object whose one member `vars` lists each variable of the query's SELECT clause
  once, in the order of first occurrence, an expression counting as its alias, or for `SELECT *` the query's in-scope variables sorted by code point;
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
label left empty and no `UCHAR` escape in any IRI.

The #dfn[value order] of the values of an order condition places an unbound value first,
then blank nodes, IRIs by the code points of their IRI strings, literals, and triple terms
by the canonical term order. Literals are ordered by group: numeric literals other than
NaN, then `xsd:string`, `xsd:boolean`, `xsd:dateTime` and `xsd:date` literals, then all
others. Only a literal whose lexical form is valid for its datatype belongs to one of the
first five groups. Numeric literals are ordered by their exact mathematical values, with
`-INF` first and `INF` last. Inside the other four groups the operator `<` of Definition 2
decides. The canonical term order decides where these leave two literals unordered and in
the last group.

A #dfn[canonical row order] is an order of the solutions of a result in which each solution
is at or before the next under the following comparison. With `ORDER BY`, the values of the
order conditions are compared first, in turn, by the value order in the direction of each
condition. Then, and without `ORDER BY` from the start, the cells are compared column by
column in the order of `vars`, by the canonical term order, with an unbound cell before
every term. Solutions that stay tied differ in blank nodes alone, and each order of them is
canonical.

#issue(4)[
  The value order is designed to be total up to blank nodes and to agree with SPARQL 1.2
  wherever SPARQL 1.2 orders two values. Comparison by `<` with promotion, with ties broken
  by the cells, can form a cycle. Take this query.
  ```sparql
  PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
  SELECT ?rank ?x WHERE {
    VALUES (?rank ?x) { (2 "1.00000001"^^xsd:decimal) (0 "+1.00000002"^^xsd:decimal)
                        (1 "1.0"^^xsd:float) }
  } ORDER BY ?x
  ```
  Here `<` puts the first decimal before the second, and the float equals both under
  promotion, so `?rank` puts the second decimal before the float and the float before the
  first decimal. Unchecked is that SPARQL 1.2 orders every pair inside a group and no pair of
  literals across groups, notably for `xsd:dateTime` values without a time zone and for
  triple terms. A check against the final
  #cite("SPARQL12-QUERY") with a vector per group closes this. The order under a
  condition outside `vars` whose values `DISTINCT` merges is open too, until a rule or a
  refusal under #rref("VCQ-ANS-6") settles it.
]

The canonical form of a CONSTRUCT result is the value of `resultGraph`.

For SELECT or ASK, `CanonicalResult` returns the JCS serialization of a canonical form.
For CONSTRUCT it returns the canonical N-Quads of the result graph under RDFC-1.0, taken as a default graph
after every language tag is written in lower case, encoded as
UTF-8.

== Key conversion <sec-key-conversion>

#table(
  columns: (0.8fr, 1.5fr, 1.5fr, 1.5fr, 1fr),
  table.header[Key type][Multikey #cite("CID")][JSON Web Key][COSE key][Algorithm: JOSE name, COSE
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

Table 11: key forms, and the algorithms of the profile `vcq:JoseCose`. A coordinate has the fixed length of its curve, and a
JSON Web Key carries it in base64url without padding. #cite("RFC9864") has since deprecated
the JOSE name `EdDSA` and the COSE values −8, −7 and −35 in favour of fully specified
algorithms. This version keeps them, with the key type fixing the curve.

== Shapes <sec-shapes>

The shapes graph `https://w3id.org/sparq/vcq/shapes` states in SHACL #cite("SHACL") the
structure of a query request (`vcqsh:QueryRequestShape`, and `vcqsh:IssuerPolicyShape` for
its issuer policy, which applies `vcqsh:TrustRequirementShape` to each trust requirement), an answer presentation
(`vcqsh:QueryAnswerPresentationShape`), its proof (`vcqsh:QueryAnswerProofShape`) and the
objects inside them: the closed set of members of each kind of object, the number of values
of each member, and their datatypes, node kinds and permitted values. The shapes are normative
for this structure. A #dfn[property shape] constrains the values reached from a node along a
specified path (#cite("SHACL") §2.3). Tables 1 and 3 and the two tables below are generated
from the shapes. Each property row comes from a direct `sh:property` of the tabulated node
shape and uses that property shape's `sh:description`. The trust-list URL and digest rows
also include the constraints of `vcqsh:TrustListReferencePolicyShape`. An `id` row describes
the node identifier. An object conforms to a shape when
SHACL conformance checking (#cite("SHACL") §3.5) of its node against the shape, over the RDF
of its document, returns true, and a document conforms when its top object does. The RDF of
a query request is here that of a copy without its top-level `id`, so its top object is a
blank node. The copy keeps every Multikey `id`, so that objects describing one key share a
node. #rref("VCQ-DOC-13") applies to the request as received, and Compute Request Digest reads
the whole request. A request meets the constraints of a property row of Table 1 when
conformance checking of its node against the property shape of that row returns true. The
RDF of an answer presentation is here the union of its graphs except the
result graph. Table 1 gives the condition for `cryptosuite` in Level. Table 3 and the record
table give presence conditions in Description. Verify Answer Presentation checks each property
of Table 3 whose row names no other algorithm. A row of a Multikey bounds the values in each object that describes the key.

The objects inside a query request have these members:

#shape-table("vcqsh:IssuerKeysShape", "vcqsh:TrustListReferenceShape",
  "vcqsh:OpenIssuersShape", "vcqsh:MultikeyShape", "vcqsh:ProofMethodEntryShape",
  "vcqsh:HolderBindingShape", "vcqsh:StatusPolicyShape")

The objects inside an answer presentation have these members:

#shape-table("vcqsh:RevealedSignatureRecordShape", "vcqsh:QueryAnswerProofShape")

The steps of @sec-algorithms and the rules of @sec-common govern what the shapes cannot
express: the JSON kinds, the spelling of terms, an absolute IRI as `id`, the members of each
object that describes a Multikey, empty arrays and repeated elements (#rref("VCQ-DOC-6"), #rref("VCQ-DOC-13")),
duplicate members, member names that the contexts do not define, the
place of `@context`, the conditions that depend on the request, and the cryptographic
checks.

= Examples <sec-examples>

This section is non-normative.

The examples shorten long values with `…`. The IRI `https://method.example/proof/v1`
stands for a method supporting the illustrated request.

#show raw.where(block: true): set text(size: 9pt)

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
canonical result of `true`, the mode `hidden`, the result kind of that mode and no records.
The witness is the licence with its issuer proof, the salt, and a holder signature over the
method's holder-binding encoding of the request digest.

- S1: the issuer proof of the licence verifies under the listed key, through the profile
  `vcq:DataIntegrityRdfc` and the cryptosuite `eddsa-rdfc-2022`.
- S2: `uq0Lx…` is the commitment of this one licence under the salt.
- S3: `true` is the answer of the query over the dataset of the licence.
- S4: the result has size 1, one credential is within `maxCredentials`, and the holder
  signature of #rref("VCQ-CHK-3") verifies under the key that the licence states for its
  subject.

== A request over an agreed dataset <sec-ex-agreed>

A lender lists a bank's key and supplies `"inputCommitment": "uvJ…"` agreed
over a set of bank statements. It asks

```sparql
PREFIX ex: <https://bank.example/terms#>
ASK { GRAPH ?s { ?payment a ex:Payment ; ex:status ex:Returned . } }
```

An accepted presentation with `"boolean": false` and that same commitment
establishes absence of a matching returned payment in the agreed statements.

== Open issuers in revealed mode <sec-ex-open>

A request fragment and its record show the key supplied for the issuer
decision.

```json
{
  "trustedIssuers": [
    { "type": "OpenIssuers", "securingMechanism": ["DataIntegrityRdfc"] }
  ],
  "cryptosuite": ["eddsa-rdfc-2022"], "signatureMode": ["revealed"]
}
```

```json
{
  "revealedSignature": [{
    "credentialIndex": 0, "issuer": "https://university.example/",
    "securingMechanism": "DataIntegrityRdfc", "cryptosuite": "eddsa-rdfc-2022",
    "verificationMethod": {
      "type": "Multikey", "id": "https://university.example/keys#1",
      "controller": "https://university.example/", "publicKeyMultibase": "z6Mk…"
    },
    "signedMessage": "uAX…", "signatureValue": "uQ7…"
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
  "cryptosuite": ["eddsa-rdfc-2022", "eddsa-sha256-merkle-2026"],
  "statusPolicy": { "acceptedSnapshot": ["uJ9x1…"], "allowMissingStatus": false },
  "validityTime": "2026-12-13T10:00:00Z",
  "earliestCreated": "2026-01-01T00:00:00Z"
}
```

= Test-vector index <sec-vectors>

This section is non-normative.

Test vectors are files, each keyed to the requirement identifiers that it exercises.
The implementation report #cite("ZKSPARQL-IMPL") describes the sets of Table 12 and
identifies gaps in coverage. The informative vector files exercise the shapes of @sec-shapes.

#table(
  columns: (1fr, 2fr),
  table.header[Set][Exercises],
  [Request digest], [#rref("VCQ-ALG-2")],
  [Request validation], [groups DOC and REQ],
  [Entry listing], [#rref("VCQ-REQ-15")],
  [Evaluation], [#rref("VCQ-REQ-5")],
  [Issuance], [group ISS],
  [Result forms], [#rref("VCQ-ALG-10"), #rref("VCQ-PRE-3"), #rref("VCQ-ANS-2")],
  [Status], [#rref("VCQ-CHK-4")],
  [Validity], [#rref("VCQ-CHK-7")],
  [String comparison], [#rref("VCQ-DOC-11")],
  [Revealed records], [#rref("VCQ-PRE-5"), #rref("VCQ-PRE-6")],
  [Verification order], [#rref("VCQ-ALG-11"), #rref("VCQ-DOC-13")],
  [Creation order], [#rref("VCQ-ALG-5"), #rref("VCQ-ALG-6"), #rref("VCQ-ANS-6"), #rref("VCQ-DAT-5")],
  [Acceptance], [#rref("VCQ-ALG-13")],
)

Table 12: the sets of test vectors.

= Requirement index <sec-req-index>

#table(
  columns: (1.3fr, 1fr, 1.3fr, 1fr, 1.3fr, 1fr),
  table.header[Identifier][Classes][Identifier][Classes][Identifier][Classes],
  [#rref("VCQ-CNF-1")], [V, H], [#rref("VCQ-CNF-2")], [V, H], [#rref("VCQ-CNF-3")], [VO],
  [#rref("VCQ-DOC-1")], [QR, AP, V, H], [#rref("VCQ-DOC-2")], [QR, AP], [#rref("VCQ-DOC-3")], [V, H],
  [#rref("VCQ-DOC-4")], [QR, AP, V, H], [#rref("VCQ-DOC-5")], [QR, AP, V, H, M], [#rref("VCQ-DOC-6")], [QR, AP],
  [#rref("VCQ-DOC-7")], [V, H], [#rref("VCQ-DOC-8")], [QR, AP], [#rref("VCQ-DOC-9")], [QR, AP, V, H],
  [#rref("VCQ-DOC-10")], [QR], [#rref("VCQ-DOC-11")], [V, H, M], [#rref("VCQ-DOC-12")], [QR, AP],
  [#rref("VCQ-DOC-13")], [QR, AP, V, H], [#rref("VCQ-REQ-1")], [QR], [#rref("VCQ-REQ-2")], [V],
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

= Carrying protocols <sec-carrying>

This section is non-normative.

A carrying protocol authenticates the verifier under `domain`, protects both
documents in transit and delivers the holder's exact presentation bytes as
`application/vp`. A carrier that embeds the presentation as a JSON object has to recover
those bytes, or `maxPresentationBytes` applies to a serialization that it defines. The
#link("../zksparql-answers-oid4vp/")[OpenID4VP companion] maps `challenge` to `nonce`, and
`domain` to the verifier's `client_id` or, over the Digital Credentials API, to its origin
with the prefix `origin:` #cite("OPENID4VP").

= Proof method specifications <sec-method-specs>

This section is non-normative.

Five documents released with this specification define six methods.

- #link("../zksparql-circuit-method/#sec-circ-config")[Circuit Proof Method]
  (CIRC-34, #link("../zksparql-circuit-method/#sec-circ-pq")[Tables 9 and 10]).
- #link("../zksparql-zkvm-method/#sec-zkvm-queries")[zkVM Proof Method]
  (ZKVM-4, #link("../zksparql-zkvm-method/#sec-zkvm-pq")[Table 13]).
- #link("../zksparql-zkrdf-method/#sec-zkrdf-profile")[zkRDF Proof Method]
  (ZKRDF-15, #link("../zksparql-zkrdf-method/#sec-zkrdf-table")[Table 13]).
- #link("../zksparql-disclosure-methods/#sec-disc-queries")[Disclosure Proof Methods],
  full and selective (DISC-4, #link("../zksparql-disclosure-methods/#sec-disc-sec-table")[Table 7]).
- #link("../zksparql-tee-method/#sec-tee-platforms")[Trusted Execution Proof Method]
  (TEE-6, #link("../zksparql-tee-method/#sec-tee-pq")[Table 9]).

The implementation report #cite("ZKSPARQL-IMPL") gives the status of the sparq
implementations.

= Revision history <sec-revisions>

This section is non-normative.

This draft of 14 December 2026 replaces the data-model draft of 10 October 2026
(`zksparql-answers`, "Zero-Knowledge SPARQL Answers: Request and Presentation Data Model"). It
is a rewrite in the form of a W3C specification:

- The title covers any proof method.
- Issuance profiles determine the RDF graphs over which proof methods evaluate a query.
- The statement, the input dataset, exact answers and contained results have mathematical
  definitions; requirements carry identifiers and belong to classes of products.
- Proof methods are specified in their own documents, have configurations, and state their
  security properties against a classical and a quantum adversary (@sec-adversaries).
- SHACL shapes (@sec-shapes) are normative for the structure of a request and a
  presentation, and the property tables are generated from them.

= Proof of the monotonicity lemma <sec-lemma-proof>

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
  for $mu$, the same error where it raises one, and no value where it leaves one unbound,
  also inside triple terms. Definition 5 excludes calls of functions that SPARQL 1.2 does
  not define. A check of each function of the SPARQL 1.2 function library closes this issue,
  as does a restriction of $e$ to a list of checked functions with a test of the refusal of
  the rest.
]

= Profile algorithms <sec-profile-algorithms>

== Data Integrity with RDF canonicalization <sec-profile-rdfc>

The profile `vcq:DataIntegrityRdfc` covers `eddsa-rdfc-2022` #cite("VC-DI-EDDSA") and
`ecdsa-rdfc-2019` #cite("VC-DI-ECDSA") with a P-256 or a P-384 key. Its input is the
credential with its `proof`.

+ Require that `proof` is one map with exactly the members `type`, `cryptosuite`,
  `verificationMethod`, `proofPurpose` and `proofValue`, and optionally `created` in the
  lexical space of `xsd:dateTimeStamp` #cite("XMLSCHEMA11-2"). Require
  the type `DataIntegrityProof`, a cryptosuite of this profile and the proof purpose
  `assertionMethod`.
+ Let `verificationMethod` be `proof.verificationMethod` and `publicKey` be `keyFor` of it.
  Require that the key exists and has the key type of the cryptosuite. Refuse an Ed25519 key
  of small order, which #cite("VC-DI-EDDSA") describes.
+ Run the cryptosuite's Verify Proof algorithm with `publicKey` in place of every key that
  it retrieves and with the context loader (@sec-issuance-model). Its conversion to RDF
  applies the lexical-form rule of step 2 of Convert Payload and writes every language tag
  in lower case before canonicalization. In this profile the proof configuration is `proof`
  without `proofValue` and with the `@context` of the credential. Under `ecdsa-rdfc-2019`
  the hashing step takes the configuration that the suite's Proof Configuration algorithm
  returns, and the signature check takes the proof options. Require that it returns `verified`
  true.
+ Let `signedQuads` be the quads that it canonicalizes for the document,
  `payload` the `verifiedDocument` that it returns, and `signedMessage`
  the bytes over which it verifies the signature: the hash of the canonical proof
  configuration followed by the hash of the canonical document, the credential without
  `proof`. Let
  `signatureValue` be the decoded `proof.proofValue`, `created` be the instant that
  `proof.created` denotes when present, `coverage` be `whole` and `identifier` be the cryptosuite
  name.

== Data Integrity with JSON canonicalization <sec-profile-jcs>

For `vcq:DataIntegrityJcs` run the four steps of @sec-profile-rdfc with
`eddsa-jcs-2022`, its Verify Proof and JCS canonical forms #cite("VC-DI-EDDSA"), without a
conversion to RDF or `signedQuads`.
In step 1 the proof also has `@context`, added by the suite for documents with
`@context`. The suite requires it to begin the document's `@context`, gives the document
that `@context`, and builds the proof configuration from the proof options.

== Data Integrity with selective disclosure <sec-profile-sd>

The profile `vcq:DataIntegritySd` covers the derived proofs of `ecdsa-sd-2023`
#cite("VC-DI-ECDSA") and of `bbs-2023` #cite("VC-DI-BBS").
Its input is a secured view.

+ Apply step 1 of @sec-profile-rdfc with the two cryptosuite names of this profile, and
  step 2. For `bbs-2023`, require that the derived proof uses the baseline feature option.
+ Run the cryptosuite's Verify Derived Proof algorithm with `publicKey`, the context
  loader and the conversion of step 3 of @sec-profile-rdfc. Pass the view without `proof` for statement
  canonicalization and the removed `proof` for proof data and options. For `ecdsa-sd-2023` this profile fixes the keys, whatever key a step of the
  cryptosuite names: the base signature verifies under `publicKey`, and the signatures over
  the disclosed N-Quads verify under the proof-scoped key that the derived proof carries.
  Require that the algorithm returns `verified` true.
+ Let `signedQuads` be the quads whose N-Quads it verifies, `payload` the returned
  `verifiedDocument`, `coverage` be `view`, `created` be the
  instant of `proof.created` when present and `identifier` be the cryptosuite name.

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
  `payload.issuer.id` when it is a map. Require that it has no `vc` and no `vp` claim
  #cite("VC-JOSE-COSE").
+ Let `created` be the instant of the `iat` claim and `expires` that of the `exp` claim,
  each when present, each an integer number of seconds after 1970-01-01T00:00:00Z. Let
  `coverage` be `whole` and `identifier` be the JOSE name of the algorithm.

This profile authenticates the envelope alone and applies no current-time test to `iat` or
`exp`. A verifier application can test a token's acceptance under #cite("RFC7519") with its own
clock and allowed skew.

#issue(5)[
  Neither an implementation nor a test vector exercises this profile. Its treatment of
  repeated claims, of the integer-keyed claims of a COSE envelope, of `JsonWebKey`
  verification methods and of registered JWT claims such as `jti`, which the context
  `https://www.w3.org/ns/credentials/v2` leaves unmapped so that Convert Payload refuses the payload, is
  open, as are vectors at the expiry boundary. Steps and vectors for these cases close this issue, as does removal of
  the profile.
]

== Merkle-root cryptosuites <sec-profile-merkle>

The profile `vcq:MerkleRoot` covers the Merkle-root cryptosuites
#cite("ZK-MERKLE-CRYPTOSUITE"). Each member defines its leaves, which are plain or salted
hashes of encoded quads, the shape and padding of its trees, and the signed message, which
commits to the roots, the number of quads and further metadata
(#link("../zk-merkle-cryptosuite/#sec-mrk-hashing")[Hashing]). For a fixed member, tree salt
and count, two sets of quads with one signed message give a collision of the member's hash.
Every member
supports the whole-tree opening
(#link("../zk-merkle-cryptosuite/#sec-mrk-opening")[Whole-tree opening]). Only
`schnorr-poseidon2-merkle-pos-2026` adds path and range openings
(#link("../zk-merkle-cryptosuite/#sec-mrk-partial")[Path and range openings]), by which a
proof method can show selected quads, each starting at the member's leaf calculation with
its position and salt. The input is the credential with its `proof`.

+ Apply steps 1 and 2 of @sec-profile-rdfc with the names of the Merkle-root cryptosuites.
+ Run the cryptosuite's Verify Proof algorithm with `publicKey`, and let `result` be its
  return value. Require that `result.verified` is true.
+ Let `payload` be `result.verifiedDocument`, `signedMessage` be `result.signedMessage` and
  `signatureValue` be `result.signatureValue`. Let `created` be the instant of
  `proof.created` when present, `coverage` be `whole` and `identifier` be the cryptosuite name.

== Reserved IRIs <sec-profile-reserved>

`vcq:VcSdJwt` is reserved for credentials secured as `application/vc+sd-jwt`
#cite("VC-JOSE-COSE"), whose disclosures select claims of a JSON-LD credential.
`vcq:SdJwtVc` is reserved for the SD-JWT VC format #cite("SD-JWT-VC"), whose claims are JSON
without a JSON-LD context, so that its profile needs a mapping from claims to RDF.

#set heading(numbering: none, supplement: auto)

= References <sec-refs>

== Normative references <sec-refs-normative>

#references((
  ("BCP47", [Phillips, A.; Davis, M. (eds). #emph[Tags for Identifying Languages]. BCP 47,
    RFC 5646, IETF, September 2009. https://www.rfc-editor.org/rfc/rfc5646.html.]),
  ("CID", [Sporny, M.; Jones, M. B. (eds). #emph[Controlled Identifiers v1.0]. W3C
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
  ("RDF12-N-TRIPLES", [Kellogg, G.; Tomaszuk, D. (eds). #emph[RDF 1.2 N-Triples]. W3C Working
    Draft, 22 November 2026. https://www.w3.org/TR/2026/WD-rdf12-n-triples-20261122/.]),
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
  ("SHACL", [Knublauch, H.; Kontokostas, D. (eds). #emph[Shapes Constraint Language
    (SHACL)]. W3C Recommendation, 20 July 2017. https://www.w3.org/TR/2017/REC-shacl-20170720/.]),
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
  ("BD-2019", [Barbulescu, R.; Duquesne, S. #emph[Updating Key Size Estimations for
    Pairings]. Journal of Cryptology 32, 2019. https://doi.org/10.1007/s00145-018-9280-5.]),
  ("BHT", [Brassard, G.; Høyer, P.; Tapp, A. #emph[Quantum cryptanalysis of hash and
    claw-free functions]. LATIN'98: Theoretical Informatics, LNCS 1380, Springer, 1998.
    https://doi.org/10.1007/BFb0054319.]),
  ("BRENDEL-ED25519", [Brendel, J.; Cremers, C.; Jackson, D.; Zhao, M. #emph[The Provable
    Security of Ed25519: Theory and Practice]. IEEE Symposium on Security and
    Privacy, 2021. https://doi.org/10.1109/SP40001.2021.00042.]),
  ("BROWN-2005", [Brown, D. R. L. #emph[Generic Groups, Collision Resistance, and ECDSA].
    Designs, Codes and Cryptography 35, 2005. https://doi.org/10.1007/s10623-003-6154-z.]),
  ("CFRG-BBS", [Looker, T.; Kalos, V.; Whitehead, A.; Lodder, M.; Bernstein, G. M.
    #emph[The BBS Signature Scheme]. IRTF Internet-Draft draft-irtf-cfrg-bbs-signatures,
    work in progress. https://datatracker.ietf.org/doc/draft-irtf-cfrg-bbs-signatures/.]),
  ("CFRG-PAIRING", [Sakemi, Y.; Kanno, S.; Wahby, R. S. #emph[Pairing-Friendly Curves]. IRTF
    Internet-Draft draft-irtf-cfrg-pairing-friendly-curves, work in progress.
    https://datatracker.ietf.org/doc/draft-irtf-cfrg-pairing-friendly-curves/.]),
  ("FIPS204", [NIST. #emph[Module-Lattice-Based Digital Signature Standard]. FIPS 204,
    August 2024. https://csrc.nist.gov/pubs/fips/204/final.]),
  ("GROTH16", [Groth, J. #emph[On the Size of Pairing-Based Non-interactive Arguments].
    EUROCRYPT 2016. https://eprint.iacr.org/2016/260.]),
  ("GROVER", [Grover, L. K. #emph[A fast quantum mechanical algorithm for database search].
    STOC 1996. https://doi.org/10.1145/237814.237866.]),
  ("KZG", [Kate, A.; Zaverucha, G. M.; Goldberg, I. #emph[Constant-Size Commitments to
    Polynomials and Their Applications]. ASIACRYPT 2010, LNCS 6477, Springer, 2010.
    https://doi.org/10.1007/978-3-642-17373-8_11.]),
  ("OPENID4VP", [Terbu, O.; Lodderstedt, T.; Yasuda, K.; Fett, D.; Heenan, J.
    #emph[OpenID for Verifiable Presentations 1.0]. OpenID Foundation, 9 July 2025.
    https://openid.net/specs/openid-4-verifiable-presentations-1_0.html.]),
  ("PEREZ-2009", [Pérez, J.; Arenas, M.; Gutierrez, C. #emph[Semantics and complexity of
    SPARQL]. ACM Transactions on Database Systems 34(3), 2009.
    https://doi.org/10.1145/1567274.1567278.]),
  ("POSEIDON2", [Grassi, L.; Khovratovich, D.; Schofnegger, M. #emph[Poseidon2: a faster
    version of the Poseidon hash function]. AFRICACRYPT 2023.
    https://eprint.iacr.org/2023/323.]),
  ("RFC7519", [Jones, M.; Bradley, J.; Sakimura, N. #emph[JSON Web Token (JWT)]. RFC 7519,
    IETF, May 2015. https://www.rfc-editor.org/rfc/rfc7519.]),
  ("RFC9864", [Jones, M. B.; Steele, O. #emph[Fully-Specified Algorithms for JSON Object
    Signing and Encryption (JOSE) and CBOR Object Signing and Encryption (COSE)]. RFC 9864,
    IETF, October 2025. https://www.rfc-editor.org/rfc/rfc9864.]),
  ("RFC6090", [McGrew, D.; Igoe, K.; Salter, M. #emph[Fundamental Elliptic Curve Cryptography
    Algorithms]. RFC 6090, IETF, February 2011. https://www.rfc-editor.org/rfc/rfc6090.]),
  ("SD-JWT-VC", [Terbu, O.; Fett, D.; Campbell, B. #emph[SD-JWT-based Verifiable Digital
    Credentials (SD-JWT VC)]. IETF Internet-Draft draft-ietf-oauth-sd-jwt-vc-28, work in
    progress. https://datatracker.ietf.org/doc/draft-ietf-oauth-sd-jwt-vc/28/.]),
  ("SHOR", [Shor, P. W. #emph[Polynomial-Time Algorithms for Prime Factorization and
    Discrete Logarithms on a Quantum Computer]. SIAM Journal on Computing 26(5), 1997.
    https://doi.org/10.1137/S0097539795293172.]),
  ("TESSARO-ZHU-2023", [Tessaro, S.; Zhu, C. #emph[Revisiting BBS Signatures].
    EUROCRYPT 2023. https://doi.org/10.1007/978-3-031-30589-4_24.]),
  ("ZKSPARQL-IMPL", [The sparq project.
    #link("../zksparql-implementation-report/")[#emph[Implementation Report for SPARQL Query
    Answers over Verifiable Credentials]]. Non-normative report, 2026. Published on this
    site as `zksparql-implementation-report`.]),
))
