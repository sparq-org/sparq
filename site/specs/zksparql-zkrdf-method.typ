// zkRDF proof method for SPARQL query answers: the proof method
// urn:sparq:vcq:method:zkrdf:v1 and the issuance profile through which its credentials are
// read. One BBS signature covers every triple and every term of a credential. The holder
// shows chosen triples with chosen terms hidden, and the verifier evaluates the query over
// what it receives. This document fills the declaration that the main specification
// requires of every proof method.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "zkRDF Proof Method for SPARQL Query Answers")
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

// A reference to a requirement identifier of this document.
#let rref(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "req-ref", href: "#req-" + lower(id)))[#id]
  } else { text(id) }
}

// A reference to a section of the main specification, by its label.
#let msec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-answers/#" + name))[#raw(name)]
  } else [#cite("ZKSPARQL-ANSWERS") #raw("<" + name + ">")]
}

// A reference to a requirement of the main specification, by its identifier.
#let mreq(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-answers/#req-" + lower(id)))[#id]
  } else { text(id) }
}

// A row number of the declaration, with the anchor decl-<n> in HTML.
#let decl(n) = context {
  if target() == "html" {
    html.elem("span", attrs: (id: "decl-" + n))[#n]
  } else { text(n) }
}

// An open issue (W3C style), in the form of the main specification. Local fallback with the
// look of `note`, until `_lib/spec.typ` provides `issue`.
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

// A line break inside an identifier, for display in the PDF only, so that the HTML text
// of the identifier copies whole.
#let dbr = context { if target() == "html" { [] } else { linebreak() } }

// Smaller type for the wide tables in the PDF.
#let compact(body) = context {
  if target() == "html" { body } else { text(size: 8.5pt, body) }
}

#spec-head()

#intro-section("abstract", "Abstract")[
  This specification defines the proof method `urn:sparq:vcq:method:zkrdf:v1` for the answer
  presentations of #cite("ZKSPARQL-ANSWERS"), and the issuance profile through which the
  method reads credentials. An issuer signs an RDF graph with one BBS signature that covers
  every triple and, as separate messages, the subject, the predicate and the object of every
  triple. For each credential that a holder uses, the holder sends chosen triples of it,
  with chosen subjects and objects replaced by blank nodes, and a proof. The proof is
  designed to show three things: the issuer signed triples that agree with what is shown,
  blank nodes with one label stand for one term, across credentials, and a hidden integer
  or date lies in an interval that the query's filters give. The verifier evaluates an ASK
  query over the triples it received. Its conclusion, that the query is true over the
  holder's credentials, is conditional on a security argument whose open parts the issues
  of this document name.
]

#sotd()

#cite("ZKSPARQL-ANSWERS") is called the main specification below. This document describes
a research prototype that has had no external security audit. The composition of proofs
that it defines has no published security proof, and nine open issues are marked in the
text as "Issue" with a number.

The sparq repository holds a prototype under `crates/sparq-zkrdf` and
`proof-methods/answers` that uses the method IRI of this document and predates this text.
@sec-zkrdf-status describes it and how its differences from this document are tracked
(Issue 5).

The BBS operations follow revision 15 of #cite("BBS-SIGNATURES"), an Internet-Draft. A
query request for this method names the issuance profile of this document in
`securingMechanism`, a term that the context file of the main specification gains when its
Issue 3 is closed (#msec("sec-vocab-defs")).

= Introduction <sec-zkrdf-intro>

== Overview <sec-zkrdf-overview>

This section is non-normative.

Example 1: a query over two credentials.

```sparql
PREFIX ex:  <https://vocab.example/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ASK { ?p ex:born ?d ; ex:employer <https://acme.example/> .
      FILTER (?d < "2008-12-13"^^xsd:date) }
```

The holder has a licence that states its subject's date of birth and an employment
credential about the same subject. The lists below are the triples of each that the
verifier receives, with chosen subjects and objects replaced by blank nodes; the first two
name the credential and its issuer. Withheld triples, among them each
`cred:credentialSubject` triple, and the index of the issuer's key are left out. The
prefixes are those of @sec-zkrdf-terms, and short labels stand for the 32 hexadecimal
digits that a prover writes when the holder chooses what to show (#rref("ZKRDF-13")).

```
_:a rdf:type cred:VerifiableCredential .
_:a cred:issuer <https://dmv.example/> .
_:b ex:born _:c .
```

```
_:e rdf:type cred:VerifiableCredential .
_:e cred:issuer <https://acme.example/> .
_:b ex:employer <https://acme.example/> .
```

The holder assigns labels to the blank nodes in the method proof. In both lists, `_:b`
denotes the same blank node. The proof is designed to show that
one term, hidden behind `_:b`, is the subject of both claims, and that the date behind
`_:c` lies before 13 December 2008. For the date the holder sends the range key that pairs
the label `c` with the variable `?d`. The verifier sees neither that term nor the date.
In the terms of @sec-zkrdf-terms the lists are masked views and the received triples
their filled rows; the first two are the root rows of @sec-zkrdf-profile.

*One signed number per term.* A BBS signature #cite("BBS-SIGNATURES") is one short
signature over an ordered list of numbers, called messages. Whoever has the signature and
all its messages can compute a _signature proof_, which discloses chosen messages and is
designed to convince a verifier that the issuer's key signed a list with these messages at
these positions. The holder computes it anew for each presentation, from a re-randomized
form of the signature. With one message for a triple and one for each of its terms, a
triple can be shown whole, be withheld, or be shown with its subject or object hidden.

*A hash in the place of the verifier's question.* Numbers below are added, multiplied and
divided modulo the prime number of elements of the group in which the proofs compute. To
prove knowledge of a secret number $m$, the prover first sends a value that fixes a random
number $t$, the mask. The verifier asks a random number $c$, and the prover answers with
the response $t + m c$, which the verifier checks against the first value. A uniform $t$
makes the response uniform whatever $m$ is. This method draws its masks from the nonzero
numbers (#rref("ZKRDF-14")) and draws again when a tested value is zero, so its hiding
needs an argument of its own (Issue 4). For knowledge, whoever could run the prover twice
from one first value, with two different numbers $c$ and $c'$, could compute $m$ from the
two responses $z$ and $z'$ as $(z - z') slash (c - c')$. In this method $c$ is a hash of
the first values of all proofs, of the request and of the public values of
@sec-zkrdf-challenge, so the holder computes it alone. Whether this thought experiment
carries over to all proofs under one hash is Issue 1.

*Equal hidden terms.* The holder uses a private mask to compute each hidden message's
response. The signature proof carries those responses, three further responses and three
points, elements of that group. The verifier uses them and $c$ to reconstruct the first
values, one of which combines the masks of all hidden messages of the credential, and
requires that the hash gives $c$ again. A holder that
uses one mask for two hidden messages with equal values sends equal responses, and the
verifier requires equal responses for equal labels, as for `_:b` in Example 1. That equal
responses under one challenge establish equal messages is the aim of the design (Issue 1).

*Range proofs for hidden numbers.* The issuer signs an integer or a date as a number that
grows with its value, shifted by a constant so that it is positive. To show that a hidden
number $m$ lies between two limits, the holder shows that $m$ minus the lower limit and the
upper limit minus $m$ can each be written with $w$ binary digits, where $w$ is the number
of digits of the difference of the limits. For each digit the holder sends a commitment, a
point that fixes the digit and hides it, and a proof that the point opens as 0 or as 1.
That proof has two branches, one for each value, and the holder can prepare only one of
them backwards, from a challenge of its choice (@sec-zkrdf-range). The weighted sum of the
digit commitments is a commitment to the difference, and one further response ties it to
the mask of $m$ in the signature proof.

#table(
  columns: (1.3fr, 1.6fr, 1.6fr),
  table.header[Proof][Made by, from][Verified by],
  [The BBS signature of a credential], [The issuer, from the graph], [The holder service,
    with the profile of @sec-zkrdf-profile],
  [Method proof: the ordered masked views, one signature proof for each credential and
    the range proofs], [The holder, from the signatures and their messages], [`Verify` of
    this method (@sec-zkrdf-verify)],
  [Presentation proof], [The holder service, around the method proof], [The verifier service,
    with the algorithm of #msec("sec-alg-verify")],
)

Table 1: the proofs of an exchange.

The approach is that of zkRDF #cite("ZKRDF"), which builds on an RDF-based semantics of
selective disclosure #cite("ZKRDF-SEM"). This
method takes from zkRDF the signing of terms as separate messages, the blank nodes that
stand in for hidden terms, and the proof of an interval in the place of a filter.

== Terminology <sec-zkrdf-terms>

This document uses the terms of the main specification (#msec("sec-terminology"),
#msec("sec-method-conformance")) with their meaning there, among them credential graph,
issuer record, authorization set, view, input dataset, contained result,
proof method entry (#msec("sec-entries"), shortened to _entry_), request digest, configuration, dataset
commitment, committed data, statement, witness, in-proof hash
(#msec("sec-in-proof-hash")), credential root (#msec("sec-conversion")), plan and verifier
environment (#msec("sec-operations")), and the prefixes `cred:`, `vcq:`, `rdf:` and `xsd:`.

/ configuration: For this method, the pair of a row of the suite table, Table 3, and the
  effective in-proof hash (@sec-zkrdf-config). The row gives the BBS ciphersuite of the credentials of
  a method proof. The entry names both (#rref("ZKRDF-10")).
/ #dfn[ground triple]: An RDF triple #cite("RDF12-CONCEPTS") whose subject is an IRI, whose
  predicate is an IRI and whose object is an IRI or a literal without a base direction. A
  #dfn[ground term] is a term of one of these forms, and a #dfn[ground graph] is a set of
  ground triples.
/ #dfn[line]: The text of one ground triple in the N-Triples form of
  @sec-zkrdf-messages, ending in a line feed.
/ #dfn[signed list]: The triples of a ground graph in ascending order of their lines. The
  #dfn[index] of a triple is its position in the signed list, counted from 0.
/ #dfn[comparable literal]: A literal that meets the datatype, the lexical form and the
  value range of one row of Table 5 (@sec-zkrdf-numeric). Its #dfn[kind] is that row,
  integer or date, and its #dfn[value] is an integer.
/ #dfn[scalar]: An integer from 0 to $r - 1$, where $r$ is the prime order of the groups
  of the configuration. Scalars are added and multiplied modulo $r$.
/ #dfn[point]: An element of $G_1$, the first of the two groups of the configuration.
  A public key is an element of the second group, $G_2$.
/ #dfn[message]: A scalar in the list that a BBS signature covers. The triple with index
  $j$ has four messages at the positions $4j$ to $4j + 3$: its #dfn[line message], then the
  #dfn[term messages] of its subject, predicate and object.
/ #dfn[base form]: A credential of the profile as the issuer hands it to the holder: the
  lines of the signed list, the IRI of the issuer's verification method and the BBS
  signature (@sec-zkrdf-profile).
/ #dfn[placeholder]: A blank node that stands for one term of a credential that the holder
  hides. Its label has the method proof as its scope.
/ #dfn[masked triple]: A triple made from a ground triple by putting a placeholder in the
  place of its subject, of its object, or of both.
/ #dfn[key record], #dfn[key table], #dfn[key position]: An issuer's IRI, the IRI of a
  verification method and its BBS public key; the ordered list of the key records that a
  request admits for this method; and the place of a key record in that list, counted
  from 0 (@sec-zkrdf-suites).
/ #dfn[masked view]: For one credential, the key position of its issuer's key and a list
  with one #dfn[row] for each triple of the signed list. A row is #dfn[shown] (it is the
  triple), #dfn[masked] (it is a masked triple made from the triple) or #dfn[withheld] (it
  is empty). A row that is shown or masked is #dfn[filled].
/ #dfn[interval]: For a variable of the query, a kind and two integers `lo` and `hi`,
  computed from the filters (@sec-zkrdf-intervals). A variable with an interval is a
  #dfn[compared variable].
/ #dfn[range key], #dfn[range proof]: A pair of a placeholder's label and a compared
  variable, and the proof that the term behind the placeholder is a comparable literal of
  the interval's kind with a value from `lo` to `hi` (@sec-zkrdf-range).
/ #dfn[view form]: A base form together with a masked view of it and the range keys of
  that view's labels, which the holder keeps (@sec-zkrdf-profile). The
  #dfn[range keys of $C$], for a sequence $C$ of view forms, are the range keys of its view
  forms, each once, in the order of their first occurrence.
/ #dfn[masked graph]: The RDF graph of all filled rows of the masked views of one method
  proof. Its blank nodes are the placeholders.
/ #dfn[mask]: A random scalar that the holder draws for a scalar that it hides.
/ #dfn[proof challenge]: The scalar $c$ of a method proof, a hash over the values that the
  proofs fix first and over the public values of the presentation (@sec-zkrdf-challenge).
/ #dfn[response]: The scalar $t + m c$ for a hidden scalar $m$ and its mask $t$, or a
  scalar of the same linear form that an algorithm names.
/ #dfn[signature proof]: For one masked view, three points, one response for each message
  that the masked view hides and three further responses (@sec-zkrdf-sigproof).
/ #dfn[transcript]: The byte contribution of one signature proof or one range proof to
  Compute Challenge (@sec-zkrdf-challenge).
/ #dfn[binding digest]: The digest under the in-proof hash that ties a method proof to the
  request digest and to the values of the request that this method reads (@sec-zkrdf-statement).

== Conformance <sec-zkrdf-conformance>

The Abstract, the Status of This Document, the sections marked as non-normative, and all
examples, notes and issues in this specification are non-normative. Everything else is
normative.

The key words #strong[MAY], #strong[MUST] and #strong[SHOULD] in this document are to be
interpreted as described in BCP 14 #cite("RFC2119") #cite("RFC8174") when, and only when,
they appear in all capitals, as shown here.

Each requirement is a passage with BCP 14 key words that begins with its identifier, of the
form `ZKRDF-<n>`, in brackets. @sec-zkrdf-req-index assigns each identifier to the classes
of products that it binds. A product conforms relative to the method IRI and one
configuration when it meets every requirement assigned to its class
(#mreq("VCQ-MTH-9")).

/ Conforming entry (E): A proof method entry whose `method` is the method IRI.
/ Conforming method proof (MP): A byte sequence for which `Verify` (@sec-zkrdf-verify)
  returns ok, relative to a request, an entry and a statement.
/ Conforming prover (P): Software that implements the steps of the profile
  (@sec-zkrdf-profile-steps), `Derive`, `Order`, `GraphName`, `Commit` and `Prove`.
/ Conforming verifier component (V): Software that implements `Supports`, `EstablishKey`,
  `ResultKind`, `DecodeTrustList`, `EncodeResult` and `Verify`.
/ Conforming issuer component (I): Software that implements Issue Credential
  (@sec-zkrdf-issue).

A holder service uses a prover together with `Supports`, `EstablishKey` and `ResultKind`
of a verifier component.

#rid("ZKRDF-1")
For every input of an operation of its class, a prover #strong[MUST] return an output that
the steps of the profile (@sec-zkrdf-profile-steps) or the algorithm of
@sec-zkrdf-algorithms return for that input under some permitted draw or choice, or fail
as they fail. A method proof that it returns #strong[MUST] be
conforming for the given request, entry and statement.

#rid("ZKRDF-2")
For every input of an operation of its class, a verifier component #strong[MUST] return
the output of the algorithm of @sec-zkrdf-algorithms, and #strong[MUST] fail exactly when
the algorithm fails, in the way that the algorithm names.

#rid("ZKRDF-3")
For every input of Issue Credential, an issuer component #strong[MUST] return the base
form that the algorithm returns, and #strong[MUST] fail exactly when the algorithm fails.

#rref("ZKRDF-29") binds an issuer, the party that controls a key, and the soundness
argument takes it as a premise.

= Data Model <sec-zkrdf-data>

== Declaration <sec-zkrdf-declaration>

Items 1 to 17 of #mreq("VCQ-MTH-5") are, in order, rows 1 and 2, 3, 4, 5, 6, 7, 8a and 14,
8b, 8c and 8d, 9 and 8e, 10, 11, 12, 13, 15, 17 and 18 of Table 2.

#table(
  columns: (0.45fr, 1.5fr, 3.2fr, 1fr),
  table.header[\#][Item][Value][Section],
  [#decl("1")], [IRI], [`urn:sparq:vcq:method:zkrdf:v1`], [this row],
  [#decl("2")], [Kind of proof], [For each credential a masked view with a signature proof,
    and range proofs for hidden numbers. `Verify` evaluates the query over the masked
    graph.], [@sec-zkrdf-prove, @sec-zkrdf-verify],
  [#decl("3")], [Who can verify], [Anyone who has the stored request, the statement and the
    method proof. The holder produces the method proof alone.], [@sec-zkrdf-verify],
  [#decl("4")], [Queries], [Table 4: ASK over one basic graph pattern with comparisons of
    variables with integer and date constants, in SPARQL 1.2. Refused cases: R1 and R2.],
    [@sec-zkrdf-queries],
  [#decl("5")], [Result kind], [Contained result in disclosed mode, with the result `true`],
    [@sec-zkrdf-queries],
  [#decl("6")], [What the verifier has to trust], [@sec-zkrdf-trust and Table 13],
    [@sec-zkrdf-trust],
  [#decl("7")], [What the verifier learns], [The ordered array `view`, every label string
    included, and the range key objects in the order of `ranges`],
    [@sec-zkrdf-learns, @sec-zkrdf-correlation],
  [#decl("8a")], [Compatibility table], [Table 6. Base forms and view forms supply quads directly.
    The set of context URLs and digests is empty.], [@sec-zkrdf-suites],
  [#decl("8b")], [Dataset], [Views, in the holder's order. Graph names are `g0`, `g1` and so
    on. A query reads the default graph. At most one view per issuer, on both sides
    (#rref("ZKRDF-32")).], [@sec-zkrdf-dataset],
  [#decl("8c")], [Issuer policy and signature mode], [Listed keys, disclosed mode.
    `DecodeTrustList` fails for every input.], [@sec-zkrdf-suites, @sec-zkrdf-supports],
  [#decl("8d")], [Credential checks, status snapshot], [`Supports` fails for a request with
    a credential check, so the method defines no snapshot digest.], [@sec-zkrdf-supports],
  [#decl("8e")], [Request limits], [Table 8, fixed by the method version],
    [@sec-zkrdf-entry],
  [#decl("9")], [`verificationKey` and `parameters`], [Empty `verificationKey`, `parameters` object of Table 7 naming the configuration, checked by `EstablishKey`],
    [@sec-zkrdf-entry],
  [#decl("10")], [Fixed choices among permitted results], [The supported queries permit one
    result that the method proves, `true`.], [@sec-zkrdf-queries],
  [#decl("11")], [Public inputs and binding], [The inputs of Compute Challenge, in its
    order: the transcripts, then the binding digest, the dataset commitment, the result
    constant and the range keys. Table 12.], [@sec-zkrdf-statement],
  [#decl("12")], [Dataset commitment], [The in-proof hash over the serialization of the
    masked views, without a salt. #rref("ZKRDF-23") states the committed data.],
    [@sec-zkrdf-commit],
  [#decl("13")], [`proofValue`], [A JSON text with seven members, of at most
    `maxPresentationBytes` bytes], [@sec-zkrdf-proof],
  [#decl("14")], [Issuance link], [The signature proof ties the messages of every filled
    row to the issuer's signature at the row's positions.], [@sec-zkrdf-link],
  [#decl("15")], [Possession after the request was created; access to hidden issuer
    signatures], [The method proof carries a signature proof for each view.
    Under soundness step 1 (_assumed_, Issue 1), the producer knew a valid signature and its
    messages for each view. @sec-zkrdf-binding gives the conditions tying that knowledge to
    the fresh request. Possession of the original base forms remains open.],
    [@sec-zkrdf-binding],
  [#decl("16")], [Entry points], [One: `Verify` with the stored request. Table 14 describes
    the prototype.], [@sec-zkrdf-verify, @sec-zkrdf-status],
  [#decl("17")], [Soundness, completeness and binding], [Written arguments with an assurance
    for each step. Every step is _assumed_ (Issues 1, 3 and 8).],
    [@sec-zkrdf-soundness, @sec-zkrdf-binding],
  [#decl("18")], [Limits before expensive work], [Table 8, with the place of each test],
    [@sec-zkrdf-limits],
  [], [Test vectors], [None yet (Issue 7)], [@sec-zkrdf-vectors],
)

Table 2: the declaration of the method.

== Configurations <sec-zkrdf-config>

`parameters.suite` selects one row of Table 3 for all the credentials of a method proof. `parameters.inProofHash` selects the other component of the configuration (#mreq("VCQ-HASH-2")). Issuance uses the suite alone. Proving and verification use the pair.

#block(breakable: false)[
#compact[
  #table(
    columns: (10.4em, 1fr, 6.9em, 9.8em, 9.5em, 6em), inset: 2.5pt,
    table.header([*`suite`*], [*Curve*], [*Hash*], [*Interface identifier `API`*], [*Issuance profile and `HEADER`*], [*Issuer key as Multikey*]),
    [`zkrdf-bbs-sha256-v1`],
    [BLS12-381. Groups, pairing and encodings of BLS12-381-SHA-256],
    [SHA-256 with `expand_`#dbr`message_xmd`],
    [`BBS_BLS12381G1_`#dbr`XMD:SHA-256_SSWU_`#dbr`RO_ZKRDF_V1_`],
    [`urn:sparq:vcq:`#dbr`zkrdf:ground-`#dbr`statements:v1`, in ASCII for `HEADER`],
    [$G_2$ under header `0xeb 0x01`],
  )
]
Table 3: the suite table, with the registered values of `suite`. Line breaks inside identifiers are for display.
]

The operations of @sec-zkrdf-notation use the following interface.

- Two groups $G_1$ and $G_2$ of prime order $r$, each with its #dfn[identity], the element whose addition leaves every element unchanged, and a #dfn[generator] `BP1` or `BP2`, an element that has every element of its group among its multiples; their #dfn[pairing] `pair`, which combines an element of $G_1$ and one of $G_2$ in a third group; and the ciphersuite's fixed point `P1` in $G_1$.
- A unique fixed-length encoding `ser` for each of scalars, points and public keys, and the Multikey header for public keys.
- `hash_to_scalar` and its expansion length, `hash_to_curve_g1` and `create_generators`.
- `API`, `HEADER`, the profile IRI that selects the row for a credential, and the #dfn[domain separation tag] for `H`, the second generator of $G_1$ for commitments. A domain separation tag is a byte string identifying a particular use of a hash function.
- `iph`, the byte-string function for the effective in-proof hash.

The two choices from #msec("sec-in-proof-hash") both return 32 bytes.

/ `urn:sparq:vcq:hash:sha-256`: SHA-256 #cite("FIPS180-4"). This is the effective value both for an absent member and for this explicit identifier.
/ `urn:sparq:vcq:hash:poseidon2-bn254`: Poseidon2 over the BN254 scalar field. For bytes $x$ use `B(d, x)` of #link("../zk-merkle-cryptosuite/#req-mrk-19")[MRK-19] (#link("../zk-merkle-cryptosuite/#sec-mrk-poseidon")[Poseidon2 profile]) of #cite("ZK-MERKLE-CRYPTOSUITE"), with $d$ the domain of `VCQDIGST`. Write the resulting field element as an unsigned big-endian integer. The entry names this choice explicitly.

#rid("ZKRDF-33") The prover and verifier component #strong[MUST] use the entry's effective in-proof hash for exactly the dataset commitment (#rref("ZKRDF-23")) and the binding digest (#rref("ZKRDF-24")), applying either function to the same respective byte constructions (#mreq("VCQ-HASH-1")).

The method version fixes SHA-256 for the prehash of the array `public` of public inputs in Compute Challenge (@sec-zkrdf-challenge). The suite fixes the hash operations for converting that prehash and the transcripts to a scalar, for Messages, for the generators in #rref("ZKRDF-16") and for `H`. #mreq("VCQ-DOC-9") fixes SHA-256 for the request digest $h$.

Compute Request Digest (#msec("sec-alg-digest")) covers the entry as received, including the presence or absence of `inProofHash`. The binding input includes $h$, and the binding digest comes first in `public`. A #dfn[cross-hash match] is a pair of byte strings $x,y$ with `SHA-256(x) = Poseidon2-BN254(y)`. Reusing a proof across these choices requires such a match for each digest to pass steps 3 and 4 of `Verify`.

A later version can register a suite under a fresh identifier, keeping existing rows and their checks fixed (#mreq("VCQ-MTH-1")). BLS12-381-SHAKE-256 is a candidate. Admission calls for the following evidence, with an assurance under #mreq("VCQ-MTH-6") for each item.

+ An argument for BBS #dfn[unforgeability under chosen-message attack] as used by Issue Credential. This property bounds the chance that a party obtaining signatures on lists of its choice can produce a valid signature on a new list.
+ Arguments for knowledge of the signed messages and signatures in the combined proof, hiding beyond @sec-zkrdf-learns and binding as in @sec-zkrdf-binding.
+ An assessment of the difficulty of finding a #dfn[discrete logarithm], the multiplier relating two points in $G_1$. Check that `BP1`, `P1`, `H` and the generators (@sec-zkrdf-notation) are non-identity suite or hash outputs with no known discrete logarithm relations.
+ A calculation giving $2^66 / r < 2^(-128)$.
+ Columns for both adversaries of Table 13 for each resulting configuration.

For the row of Table 3, @sec-zkrdf-trust and Table 13 assess items 1, 2 and 5. For item 4, the order $r$ of BLS12-381 exceeds $2^254$, so $2^66 / r < 2^(-188)$. For item 3, `BP1` and `P1` are constants of the ciphersuite, and `H` and the generators are outputs of `hash_to_curve_g1` and `create_generators`. That none of them is the identity and that no relation among them is known is _assumed_ (Issue 1).

#rid("ZKRDF-30") `Supports` #strong[MUST] fail for a `suite` outside Table 3. The security assessment covers registered values only.

== Supported queries and results <sec-zkrdf-queries>

#rid("ZKRDF-4") `Supports` #strong[MUST] return ok only for a query built entirely from Table 4 for which Compute Intervals succeeds.

#block(breakable: false)[
#table(
  columns: (1fr, 3.6fr),
  table.header([*Construct*], [*Permitted form*]),
  [Query], [ASK, optionally preceded by `BASE` and `PREFIX` declarations, with the graph pattern as its final clause],
  [`WHERE`], [One group matching the default graph. It contains one or more triple patterns and any number of `FILTER`s.],
  [Triple pattern], [An IRI, literal without base direction, or variable in each position that admits it. Resolve prefixed names, relative IRIs under `BASE`, and `a` to IRIs.],
  [`FILTER`], [One comparison or a conjunction using `&&`, with optional parentheses. Each comparison has a variable on one side and a constant on the other. Operators are `<`, `<=`, `=`, `>=` and `>`. Each filter variable occurs in a triple pattern.],
  [Filter constant], [A comparable literal in short integer syntax (such as `18` or `-5`) or typed literal syntax (such as `"18"^^xsd:integer` or `"2008-12-13"^^xsd:date`)],
  [Entailment], [Simple (#mreq("VCQ-REQ-4"))],
)
Table 4: supported constructs of SPARQL 1.2 #cite("SPARQL12-QUERY").
]

Read triple patterns after expansion of predicate and object lists, retaining their order in the text. Match terms by RDF term equality. Only the default graph participates, so `Supports` fails for every `GRAPH` pattern, including one reading `vcq:verifiedIssuers`.

=== Comparable literals <sec-zkrdf-numeric>

#block(breakable: false)[
#table(
  columns: (1fr, 2.5fr, 1.6fr),
  table.header([*Kind*], [*Datatype and lexical form*], [*Value*]),
  [Integer], [`xsd:integer` in canonical form #cite("XMLSCHEMA11-2"). Either `0` or a sequence of digits beginning with a nonzero digit, optionally preceded by `-` in the latter case.], [The integer, from $-2^63$ through $2^63 - 1$],
  [Date], [`xsd:date` in exactly ten characters `YYYY-MM-DD`, a proleptic Gregorian date in years 0001 through 9999 with absent time zone.], [Signed count of days from 1970-01-01, which has value 0],
)
Table 5: comparable literals.
]

Integers compare as SPARQL 1.2 numeric values. Definition 2 of #msec("sec-answers") governs dates. Two dates of Table 5 compare in the order of their day counts.

=== Intervals <sec-zkrdf-intervals>

*Compute Intervals* takes the parsed `query` and returns a map from compared variables to triples `(kind, lo, hi)`, or fails. `Supports`, `Order`, `Prove` and `Verify` use this map. Perform the following steps with unbounded integer arithmetic.

+ Start with the empty map.
+ Take the next comparison in the filters. If none remains, go to step 6. Fail if the constant is not a comparable literal, an integer outside the range of Table 5 included. Put the variable $v$ on the left. When swapping the operands interchange `<` and `>`, and `<=` and `>=`. Keep `=`. Let $x$ be the constant's value.
+ On the first occurrence of $v$ enter the constant's kind and limits $-2^63$ and $2^63-1$. On later occurrences require the same kind.
+ Intersect the current limits with the condition on $x$.
  - For `>` fail if $x = 2^63 - 1$. Otherwise raise `lo` to $max("lo",x+1)$.
  - For `<` fail if $x = -2^63$. Otherwise lower `hi` to $min("hi",x-1)$.
  - For `>=` set `lo` to $max("lo",x)$. For `<=` set `hi` to $min("hi",x)$. For `=` perform both updates.
+ Fail if $"lo" > "hi"$. Return to step 2.
+ Return the map. Intersection gives the same limits in every comparison order.

A #dfn[provable solution] matches the triple patterns and binds every compared variable to a comparable literal of the interval's kind whose value lies between its limits, inclusive. Such a solution satisfies every filter.

#rid("ZKRDF-5") `ResultKind` #strong[MUST] return contained result for disclosed mode.

#rid("ZKRDF-6") `Verify` #strong[MUST] preserve placeholder labels during evaluation. It #strong[MUST] count a solution of the triple patterns over the masked graph exactly when each compared variable is bound to one of the following.

- A comparable literal of the required kind within the variable's interval.
- A placeholder whose label paired with that variable occurs among the range keys.

Call such a match a #dfn[counted solution]. For a witness $C$ with ASK `true` over its views, the following cases of a solution of the query over the views form the closed list of #mreq("VCQ-ANS-6").

/ *R1*: The solution binds at least one compared variable outside its required kind or interval. For example, `"4.2"^^xsd:decimal` satisfies `?v > 3` by numeric comparison, but Table 5 admits only integers and dates.
/ *R2*: The solution is provable, but no counted solution of the masked graph for the range keys of $C$ becomes it when each placeholder is replaced by its term. For example, the views might hide a constant needed for a match, break a join or omit a required range key.

Every counted solution becomes a provable solution over the views under that replacement, since `Order` admits only range keys whose terms lie in their intervals. The masked graph therefore has no counted solution exactly when every solution of the query over the views meets R1 or R2.

#rid("ZKRDF-31") For a witness that passes steps 1 to 3 of `Prove`, `Prove` #strong[MUST] refuse with `RESULT_NOT_PROVABLE_ERROR` exactly when the witness's masked graph has no counted solution for the range keys of $C$.

The method assigns R1 and R2 to step 8 of #msec("sec-alg-create") (#mreq("VCQ-STM-2")), whose evaluation is this test on $C$, before `decide`; step 4 of `Prove` applies it to a direct call.

== Issuance profiles, issuer policy, signature modes <sec-zkrdf-suites>

Table 6 is the compatibility table (#mreq("VCQ-MTH-8")) over the profile registry of the
main specification (#msec("sec-profile-registry")) and the profile of this document. The
columns "In sparq" and "Test vector" describe the sparq repository at commit `93c687c` on
13 December 2026.

#compact[#table(
  columns: (2.1fr, 2fr, 0.85fr, 0.8fr, 0.9fr, 1fr, 1.05fr, 0.75fr, 0.5fr), inset: 3pt,
  table.header[Profile][Identifier][Specified][Issuer policy][Signature mode][Entry
    point][In sparq][Test vector][Note],
  [`urn:sparq:vcq:`#dbr`zkrdf:ground-`#dbr`statements:v1` (@sec-zkrdf-profile)],
    [`zkrdf-bbs-sha256-v1`], [Yes], [Listed keys], [Disclosed], [`Verify` with the stored
    request], [A prototype that differs (@sec-zkrdf-status)], [None (Issue 7)], [],
  [`vcq:DataIntegrityRdfc`], [`eddsa-rdfc-2022`], [No], [], [], [], [No], [None], [(a)],
  [`vcq:DataIntegrityRdfc`], [`ecdsa-rdfc-2019`, with a P-256 or a P-384 key], [No], [], [],
    [], [No], [None], [(a)],
  [`vcq:DataIntegrityJcs`], [`eddsa-jcs-2022`], [No], [], [], [], [No], [None], [(a)],
  [`vcq:DataIntegritySd`], [`ecdsa-sd-2023`], [No], [], [], [], [No], [None], [(b)],
  [`vcq:DataIntegritySd`], [`bbs-2023`], [No], [], [], [], [No], [None], [(c)],
  [`vcq:JoseCose`], [`EdDSA`, in either envelope], [No], [], [], [], [No], [None], [(a)],
  [`vcq:JoseCose`], [`ES256`, in either envelope], [No], [], [], [], [No], [None], [(a)],
  [`vcq:JoseCose`], [`ES384`, in either envelope], [No], [], [], [], [No], [None], [(a)],
  [`vcq:MerkleRoot`], [`eddsa-sha256-merkle-2026`], [No], [], [], [], [No], [None], [(d)],
  [`vcq:MerkleRoot`], [`eddsa-sha256-merkle-salted-2026`], [No], [], [], [], [No], [None],
    [(d)],
  [`vcq:MerkleRoot`], [`schnorr-poseidon2-merkle-2026`], [No], [], [], [], [No], [None],
    [(d)],
  [`vcq:MerkleRoot`], [`mldsa44-sha256-merkle-2026`], [No], [], [], [], [No], [None], [(d)],
  [`vcq:MerkleRoot`], [`schnorr-poseidon2-merkle-pos-2026` (provisional, at risk)], [No],
    [], [], [], [No], [None], [(d)],
)]

Table 6: compatibility with the issuance profiles. This method takes each term as a
signed message of its own. Each note names what the issuer signature of its rows covers
and one construction that would support them. Line breaks inside identifiers are for
display.

/ (a): The hash of the proof configuration with the hash of the whole credential, or the
  signing input of an envelope around the credential. Support: a proof, in a
  general-purpose proof system, that hidden bytes hash to the signed value, that the
  signature verifies and that the bytes convert to the shown triples.
/ (b): Under the issuer's key, `proofHash ‖ publicKey ‖ mandatoryHash`: the hash of the
  proof configuration, the proof-scoped public key and the hash of the mandatory
  statements #cite("VC-DI-ECDSA"). The proof-scoped private key signs each further
  statement as a whole. A statement is the unit that is shown. Support for hidden terms:
  the construction of (a).
/ (c): A BBS header with the hashes of the proof configuration and of the mandatory
  statements, and each further statement as one BBS message #cite("VC-DI-BBS"). A
  statement is the unit that is shown. Support: a configuration whose rows are whole
  statements, which reads such a credential with neither hidden terms nor intervals.
/ (d): A salted message that commits to the roots of hash trees over the quads and to the
  number of quads (#msec("sec-profile-merkle")). For the indexed member the message
  commits to the roots of both of its trees and to the issuer's IRI
  (#link("../zk-merkle-cryptosuite/#sec-mrk-index")[indexed member] of
  #cite("ZK-MERKLE-CRYPTOSUITE")). Support for `schnorr-poseidon2-merkle-pos-2026`: a
  proof, in a general-purpose proof system, about a leaf, its Merkle path and the terms of
  its quad by the member's path openings
  (#link("../zk-merkle-cryptosuite/#req-mrk-54")[MRK-54],
  #link("../zk-merkle-cryptosuite/#req-mrk-56")[MRK-56]). The other four members define no
  partial opening. Support for them: a proof that reconstructs the whole tree from all
  quads (#link("../zk-merkle-cryptosuite/#req-mrk-50")[MRK-50]), or a further member that
  defines partial openings (#link("../zk-merkle-cryptosuite/#req-mrk-57")[MRK-57]).

A trust requirement names the profile of this document by its absolute IRI in
`securingMechanism` (#mreq("VCQ-REQ-11")). The profile's identifiers are the `suite`
values of Table 3, which the entry names, and the request's `cryptosuite` list concerns
the names of Data Integrity (#mreq("VCQ-REQ-12")).

#rid("ZKRDF-7")
A public key of the suite `zkrdf-bbs-sha256-v1` #strong[MUST] be an element of
$G_2$, the second group of BLS12-381, other than the identity, in the 96-byte
compressed encoding of #cite("BBS-SIGNATURES"). Its Multikey encoding #cite("CID") is the
letter `z` followed by the base58-btc encoding of the two bytes `0xeb 0x01` and the 96
bytes.

#rid("ZKRDF-8")
The key table of a request and an entry #strong[MUST] be computed from the resolved policy
as follows. The set has one element for each verification method IRI
(#msec("sec-alg-policy")). Take each element whose issuance profiles include the profile
of the configuration and whose key, as a Multikey, decodes to the Multikey header of the
selected suite followed by a key of the suite's length. Order them by ascending
verification method IRI, compared as #mreq("VCQ-DOC-11") says, and keep of each its
issuer, verification method and key as its key record.

#rid("ZKRDF-28")
`Supports` #strong[MUST] fail when the key table is empty or exceeds row 3 of Table 8,
when a key fails #rref("ZKRDF-7"), or when two key records have the same key. With
pairwise different keys, a key position fixes the issuer and the verification method.

== Proof method entry <sec-zkrdf-entry>

#rid("ZKRDF-9") The entry's `verificationKey` #strong[MUST] be the empty byte string, encoded as `u` under #mreq("VCQ-DOC-8").

#rid("ZKRDF-10") The entry's `parameters` #strong[MUST] be a JSON object with exactly the members and values of Table 7. The first five members #strong[MUST] occur. The member `inProofHash` #strong[MAY] occur.

#block(breakable: false)[
#compact[
  #table(
    columns: (1fr, 1.6fr, 1.65fr),
    table.header([*Member*], [*Value*], [*Meaning*]),
    [`disclosure`], [`"maskedStatements"`], [Send masked views],
    [`mode`], [`"disclosed"`], [Signature mode],
    [`parameters`], [`{}`], [Reserved empty object],
    [`profile`], [`"positiveDisclosed"`], [Label of the Table 4 fragment],
    [`suite`], [A `suite` string of Table 3], [Ciphersuite for all credentials],
    [`inProofHash`], [An identifier string of @sec-zkrdf-config], [Effective in-proof hash, default SHA-256],
  )
]
Table 7: members of `parameters`.
]

This version fixes every method request limit (#msec("sec-entries")), leaving the configuration and four constants in `parameters`.

#block(breakable: false)[
#table(
  columns: (auto, 1fr, auto),
  table.header([*\#*], [*Quantity*], [*Limit*]),
  [1], [Triples per signed list and rows per masked view], [1 to 256],
  [2], [Masked views per method proof], [1 to 4],
  [3], [Key records per key table], [1 to 64],
  [4], [Solutions for each prefix of the triple patterns], [100,000],
)
Table 8: request limits.
]

For triple patterns $p_1, …, p_m$ in query-text order, the #dfn[prefix bound] in row 4 applies to the number of solutions of $p_1, …, p_j$ over the masked graph for every $j$ from 1 to $m$, before filtering.

#rid("ZKRDF-11") Each limit of Table 8 #strong[MUST] be tested by the operations named here, and each of them #strong[MUST] fail for an input above a limit that it tests: row 1 by the steps of the profile (@sec-zkrdf-profile-steps) and by Parse; rows 2 and 4 by Build Input Dataset (#msec("sec-alg-dataset")) after `Order`, and by Parse (row 2) and step 8 of `Verify` (row 4); row 3 by `Supports` (#rref("ZKRDF-28")); and rows 1, 2 and 4 by step 3 of `Prove`. In Build Input Dataset, $C$ exceeds a request limit if its number of view forms exceeds row 2 or its masked graph exceeds row 4 for the query. `Order` and `Commit` fail only as their steps say.

== Proof representation <sec-zkrdf-proof>

The function #dfn[`json(v)`] produces the UTF-8 bytes of one JSON text #cite("RFC8259"). Write only the members specified, in the order given by Tables 9 and 10 and @sec-zkrdf-statement, with no whitespace between tokens. Serialize strings as in #cite("RFC8785") and integers as unsigned decimal, using `0` for zero and starting positive integers with a nonzero digit. Serialize a scalar or point $x$ as the string `hex(ser(x))`. The function #dfn[`hex`] writes two lower-case hexadecimal digits per byte, high digit first.

#rid("ZKRDF-12") The method proof #strong[MUST] be `json(v)` for an object `v` with exactly the seven members of Table 9. `Verify` #strong[MUST] reject input bytes that differ from `json` of the parsed value. The presentation carries these bytes as `proofValue` under #mreq("VCQ-DOC-8").

#block(breakable: false)[
#compact[
  #table(
    columns: (11em, 1fr),
    table.header([*Member*], [*Value, with nested members in order*]),
    [`request_digest`], [Binding digest, an array of 32 integers from 0 through 255],
    [`input_commitment`], [Dataset commitment in the same form],
    [`view`], [Array of masked views in credential order. Each object contains `issuer` (key position, an unsigned integer) and `statements` (array of rows). A withheld row is `null`. A filled row is an array of three term objects in subject, predicate, object order (Table 10).],
    [`result`], [`{"Ask":true}`],
    [`signatures`], [An array with one signature proof for each masked view, in the same order. Members `a`, `b`, `d` are points. Members `e`, `r1`, `r3` are scalar responses. Member `hidden` is an array of scalar responses in hidden position order.],
    [`ranges`], [Array of two-element arrays. First comes a range key, an object with `node` (an object with `value` equal to the label) and `variable` (the variable name string after removing its leading `?` or `$`). Second comes an array of two sides, lower then upper. A side has `bits` (an array in increasing digit order) and `response` (a scalar). Each digit object has `commitment` (a point), `c0` (a scalar) and `z` (an array of two scalars, branch 0 then branch 1).],
    [`challenge`], [Proof challenge, a scalar],
  )
]
Table 9: method proof members in serialization order.
]

In the binding input of @sec-zkrdf-statement, `challenge` carries the request digest $h$ and `cryptosuite` carries `suite`, whereas Table 9's `challenge` is the proof challenge.

In disclosed mode (#msec("sec-modes")), the masked views are the representation that this method defines in the place of the credentials or secured views, also when a masked view shows every term, and `Verify` runs the check that #mreq("VCQ-MOD-3") lets a method define in the place of Obtain Credential Graph and the evaluation. The base forms and view forms stay with the holder.

#block(breakable: false)[
#table(
  columns: (1.2fr, 2.8fr),
  table.header([*Term*], [*Members in order*]),
  [IRI], [`type` = `"uri"`, `value` = absolute IRI string],
  [Placeholder], [`type` = `"bnode"`, `value` = label string without `_:`],
  [Language-tagged literal], [`type` = `"literal"`, `value` = lexical form, `language` = lower-case language tag],
  [Other literal], [`type` = `"literal"`, `value` = lexical form, then `datatype` = datatype IRI string exactly when the datatype differs from `xsd:string`],
)
Table 10: term objects. Literal lexical forms and language tags are strings. The four forms are exclusive.
]

#rid("ZKRDF-13") A placeholder label #strong[MUST] contain 1 to 32 lower-case hexadecimal digits. When a prover assigns the labels of a new selection, the holder's plan of what to disclose (@sec-zkrdf-dataset), by Choose Selection or under #rref("ZKRDF-20"), it #strong[MUST] draw 128 uniform random bits for each distinct term to hide, write all 32 hexadecimal digits and redraw on a clash with a label already assigned in this selection. `Prove` #strong[MUST] keep the labels of the witness that it receives.

== Notation and primitives <sec-zkrdf-notation>

Names below refer to the entry's configuration. For `zkrdf-bbs-sha256-v1` the groups are those of BLS12-381 and the operations those of BLS12-381-SHA-256 in #cite("BBS-SIGNATURES"). The lengths, hash to $G_1$ and tag for `H` below apply to that row.

Within a group, `P + Q` adds elements, `P - Q` subtracts them and `P * s` multiplies an element by a scalar, as in repeated addition, so `P - P` is the identity. The pairing is bilinear: `pair(P * s, Q) = pair(P, Q * s)`, a check that needs only the multiples.

The symbol `‖` concatenates byte strings. In equations written as code, `*` denotes scalar multiplication or multiplication of a group element by a scalar. Quoted text in a byte expression denotes ASCII. A #dfn[frame] prefixes a byte string with its byte count.

- `ser(P)` is the 48-byte compressed encoding of a point. `ser(PK)` is the 96-byte compressed public key. `ser(s)` writes a scalar as a 32-byte unsigned big-endian integer.
- `I2OSP(n, 8)` writes $n$ as an eight-byte unsigned big-endian integer. For bytes `b`, `frame(b) = I2OSP(length(b), 8) ‖ b`.
- `hash_to_scalar(m, dst)` expands the bytes `m` with `expand_message_xmd`, SHA-256 and domain separation tag `dst` to 48 bytes, then reduces the unsigned big-endian integer modulo $r$. `hash_to_curve_g1` uses `BLS12381G1_XMD:SHA-256_SSWU_RO_` #cite("RFC9380").
- Read the interface identifier `BBS_BLS12381G1_XMD:SHA-256_SSWU_RO_ZKRDF_V1_` and the profile IRI of Table 3 as ASCII bytes for `API` and `HEADER` respectively. The second generator for commitments is `H = hash_to_curve_g1("blinding", dst)` with `dst` equal to `"SPARQ_ZKRDF_V1_PEDERSEN_BLS12381G1_XMD:SHA-256_SSWU_RO_"`.
- `sha256(b)` applies SHA-256. `iph(b)` applies the effective in-proof hash.

An #dfn[opening] of a #dfn[Pedersen commitment] `K` is a pair of scalars `(m, s)` such that `K = BP1 * m + H * s`. Two openings to different messages would give the discrete logarithm $x = (m - m') / (s' - s)$ in `H = BP1 * x`. With $s$ drawn as below, $K$ is uniform on all points except `BP1 * m`. For two different messages the resulting distributions differ at the two excluded points. Their #dfn[statistical distance], the largest difference in probability assigned to any event, is $1 / (r - 1)$.

#rid("ZKRDF-14") For every named random scalar draw the prover #strong[MUST] sample uniformly from 1 through $r - 1$ using a source suitable for key generation, afresh for each draw in each method proof. A step referring to the same named draw uses its saved value.

== The zkRDF issuance profile <sec-zkrdf-profile>

A #dfn[zkRDF credential] consists of a ground graph and one BBS signature on the graph's messages. The signature is the profile's issuer proof. The base form is the profile's serialization of that credential.

The issuer chooses how to obtain the graph. For example, starting with a verifiable credential, the issuer can run steps 1 through 3 of Convert Payload (#msec("sec-conversion")) and replace each blank node consistently with a fresh IRI used for that node alone across all credentials.

#block(breakable: false)[
#compact[
  #table(
    columns: (9.4em, 1fr, 4em, 6em, 8.5em, 5.8em), inset: 2.8pt,
    table.header([*Profile*], [*Mechanism and identifier*], [*Signs*], [*Signed message*], [*Coverage*], [*Mode*]),
    [`urn:sparq:vcq:`#dbr`zkrdf:ground-`#dbr`statements:v1`],
    [One BBS signature over a ground graph’s messages, identified by a Table 3 `suite`], [RDF], [Undefined], [`whole` for a base form, `view` for a view form], [Disclosed],
  )
]
Table 11: issuance profile registry row under #mreq("VCQ-ISS-2"). The signed message column concerns the issuer record for revealed mode.
]

#rid("ZKRDF-15") An issuer component #strong[MUST] accept for signing only a graph of 1 through 256 ground triples that passes steps 4 through 6 of Convert Payload with coverage `whole`, has exactly one triple with predicate `cred:issuer` in the graph, and has comparable literals at every occurrence of `xsd:integer` or `xsd:date` literals.

#rid("ZKRDF-29") Under `API` and `HEADER`, an issuer using a key it publishes for this profile #strong[MUST] sign only lists of messages computed by Issue Credential. Step 3 of the soundness argument relies on the four messages at an index belonging to one triple.

The base form is a JSON object with exactly three string members.

- `triples` contains the lines of the signed list concatenated in order.
- `verificationMethod` contains the absolute IRI of the issuer's verification method.
- `signature` is `ser(A) ‖ ser(e)`, for the point `A` and the scalar `e` of the BBS
  signature, encoded as a multibase string under #mreq("VCQ-DOC-8").

The view form is a JSON object with exactly `base` (a base form), `maskedView` (a masked view as in Table 9) and `rangeKeys` (an array of range key objects as in Table 9). The profile reads JSON text for both forms on the holder side.

The #dfn[root rows] are the rows for the credential root's `rdf:type cred:VerifiableCredential` triple and its `cred:issuer` triple. A masked view is #dfn[well formed] for a base form exactly when all these conditions hold.

- There is one row per signed index, in order.
- At each filled index the row keeps the predicate. At subject and object it gives the original term or a placeholder for that term.
- Each label stands for one term throughout the view.
- Both root rows are filled and show their objects. Their subjects are both the root IRI or both placeholders with the same label.
- Every filled row with predicate `rdf:type` shows its object.

The issuer's graph contains a `cred:credentialSubject` triple on the root under `whole` coverage. The two root rows suffice for the root tests under `view` coverage.

=== Lines and messages <sec-zkrdf-messages>

The #dfn[term form] of a ground term is its canonical N-Triples form #cite("RDF12-N-TRIPLES") with one choice that the draft leaves open: an IRI, a datatype IRI included, is written as its own Unicode code points, without escapes, between `<` and `>`. A literal is its lexical form, quoted and escaped as Canonical N-Triples requires within `STRING_LITERAL_QUOTE`, followed by `@` and a lower-case tag for a language-tagged literal, and for the remaining literals by `^^` and the datatype IRI exactly when the datatype differs from `xsd:string`.

*Line* takes a ground triple and returns the term forms of subject, predicate and object, each followed by one space (U+0020), then `.` and LF (U+000A). Compare lines by #mreq("VCQ-DOC-11").

*Encode* shifts the value $x$ in the signed 64-bit interval into a range specific to the kind.

$ "Encode"("integer", x) &= x + 2^63 + 1 \
  "Encode"("date", x) &= x + 2^63 + 1 + 2^64 $

The first range runs from 1 through $2^64$ and the second from $2^64 + 1$ through $2^65$. The ranges are disjoint and each preserves order. The formulas also encode interval endpoints.

*Term Message* takes a ground term and returns a scalar or fails.

+ For a literal with datatype `xsd:integer` or `xsd:date`, require that it is comparable, so that an integer outside the range of Table 5 fails before `Encode`. Return `Encode(kind, x)` for its kind and value.
+ Otherwise let `u` be the UTF-8 bytes of its term form. Return `hash_to_scalar(u, API ‖ "MAP_MSG_TO_SCALAR_AS_HASH_")`.

*Messages* takes a signed list and returns an array `msgs` of four scalars per index. For each index $j$ in order, perform these steps, propagating any failure.

+ Let `u` be the UTF-8 bytes of the entire line including LF. Append `hash_to_scalar(u, API ‖ "MAP_MSG_TO_SCALAR_AS_HASH_")` at position $4j$.
+ Append the Term Messages of subject, predicate and object in that order.

=== Signature parameters <sec-zkrdf-bbs>

#rid("ZKRDF-16")
For a list `msgs` of $L$ messages and a public key `PK`, the following values
#strong[MUST] be used.

- `Q_1`, `H_1`, …, `H_L` are the points that `create_generators` of #cite("BBS-SIGNATURES")
  returns for the count $L + 1$ and the interface identifier `API`. The message at position
  $i$, counted from 0, belongs to `H_(i+1)`.
- `dom` is `hash_to_scalar(d, API ‖ "H2S_")`, where `d` is `ser(PK)`
  `‖ I2OSP(L, 8) ‖ ser(Q_1) ‖ ser(H_1) ‖ … ‖ ser(H_L) ‖ API ‖ I2OSP(length of HEADER, 8) ‖ HEADER`.
  This is `calculate_domain` of #cite("BBS-SIGNATURES") for the header `HEADER`. The
  request's `domain` is another value.
- `B(msgs)` is `P1 + Q_1 * dom + H_1 * msgs[0] + … + H_L * msgs[L-1]`.
- A pair (`A`, `e`) of a point and a scalar is a #dfn[valid signature] on `msgs` under `PK`
  when `e` lies from 1 to $r - 1$, `A` and `B(msgs) - A * e` are other than the identity,
  and `pair(A, PK) = pair(B(msgs) - A * e, BP2)`.

=== Steps of the profile <sec-zkrdf-profile-steps>

#rid("ZKRDF-17") A prover #strong[MUST] use the steps below as the profile steps of Obtain Credential Graph (#msec("sec-issuance-model")). An issuer component #strong[MUST] return only base forms passing the base-form steps and steps 4 through 6 of Convert Payload.

The inputs are the parsed `securedCredential` and the function `keyFor` from verification method IRIs to keys. Obtain Credential Graph checks JSON under #mreq("VCQ-DOC-1") before these steps. On any failure raise `CREDENTIAL_NOT_ADMITTED_ERROR`. The output supplies default-graph quads and issuer record items to Obtain Credential Graph, which runs Convert Payload from step 4 for the returned coverage and records the issuer and profile IRIs.

*Base-form steps*

+ Require exactly the base-form members and types. Select the Table 3 row by profile IRI. Split `triples` at line feeds, retaining each terminator. Require 1 to 256 strictly ascending lines, each equal to Line of the ground triple it expresses. Decode `signature` under #mreq("VCQ-DOC-8") as exactly a non-identity point $A$ and a scalar $e$ from 1 through $r-1$.
+ Let `publicKey = keyFor(verificationMethod)`. Require that the key exists and meets #rref("ZKRDF-7").
+ Compute Messages on the lines. Require a valid signature under `publicKey`, a `B(msgs)` other than the identity, and exactly one triple with predicate `cred:issuer`.
+ Return all the triples as default-graph quads. Supply `verificationMethod`, `publicKey`, the profile IRI, `identifier` equal to the suite string and `coverage` equal to `whole`.

*View-form steps*

+ Require exactly the view-form members and their specified types. Run the base-form steps on `base` with `keyFor`, then steps 4 through 6 of Convert Payload on all the returned quads with coverage `whole`.
+ Require `maskedView` to be well formed for `base` and every label of `rangeKeys` to occur in `maskedView`.
+ Return the original triples at the filled indices as default-graph quads. Keep the base record items with `coverage` changed to `view`.

= Algorithms <sec-zkrdf-algorithms>

This section defines the operations of #msec("sec-operations") and the issuer's algorithm
of the profile. Every operation of that section takes `request` and `entry`, and the
names of @sec-zkrdf-notation refer to the configuration that `entry.parameters` names: the
row of Table 3 of its `suite` and its effective in-proof hash. Each such operation names
the step of the main specification that calls it, and that step gives the error type for a failure. `h` is the request digest of `request`
(#msec("sec-alg-digest")), and `query` is its query. Every "require" fails when its
condition is false.

== Issue Credential <sec-zkrdf-issue>

The issuer runs this algorithm. Inputs: a suite row of Table 3, to which the names of
@sec-zkrdf-notation refer\; `SK` (the issuer's secret key, a scalar from 1 to
$r - 1$ that the key generation of #cite("BBS-SIGNATURES") produced); `verificationMethod`
(the IRI under which the issuer publishes `PK`, which is `BP2 * SK`); `graph` (a set of
triples). Output: a base form, or a failure.

+ If `graph` fails #rref("ZKRDF-15"), fail.
+ Let `triples` be the signed list of `graph` and `msgs` its Messages
  (@sec-zkrdf-messages), with $L$ messages.
+ Let `e` be `hash_to_scalar(ser(SK) ‖ ser(msgs[0]) ‖ … ‖ ser(msgs[L-1]) ‖ ser(dom), API ‖ "H2S_")`,
  with `dom` and `B` of #rref("ZKRDF-16"). If `e` or `SK + e` is 0, fail.
+ Let `A` be `B(msgs) * (1 / (SK + e))`, with the inverse taken modulo $r$. If `A` is the
  identity, fail.
+ Return the base form with the lines of `triples`, `verificationMethod` and the encoded
  signature `ser(A) ‖ ser(e)`.

Steps 3 and 4 are the signing operation of #cite("BBS-SIGNATURES") for these messages.

== Supports, EstablishKey, ResultKind, DecodeTrustList <sec-zkrdf-supports>

*Supports.* Called from step 2 of #msec("sec-alg-admit"). Output: ok, or a failure, which
is "on a credential check" where step 3 says so.

+ If `entry.parameters.suite` names no row of Table 3, fail (#rref("ZKRDF-30")).
+ If the implementation lacks the configuration that `entry.parameters` names, fail.
+ If `request` has `holderBinding`, `statusPolicy`, `validityTime` or `earliestCreated`,
  fail on a credential check.
+ If the issuer policy has another form than listed keys, `signatureMode` lacks
  `disclosed`, or `maxResultSize` is 0, which is below the size of the result `true`,
  fail.
+ If `request` has `inputCommitment`, fail (#mreq("VCQ-ANS-3")).
+ Compute the key table (#rref("ZKRDF-8")) from the authorization set of the listed keys.
  If it fails #rref("ZKRDF-28"), fail.
+ If the query has a construct outside Table 4, or Compute Intervals fails for it, fail
  (#rref("ZKRDF-4")).
+ Return ok.

*EstablishKey.* Called from step 3 of #msec("sec-alg-admit"). Output: ok, or a failure.

+ If `entry.verificationKey` is nonempty, fail.
+ If `entry.parameters` fails #rref("ZKRDF-10"), fail.
+ Return ok.

*ResultKind.* Called from #msec("sec-alg-create") and #msec("sec-alg-result"). Inputs:
`mode`. Output: a result kind, or a failure.

+ If `mode` is `disclosed`, return _contained result_. Otherwise fail.

*DecodeTrustList.* Called from #msec("sec-alg-policy"). Inputs: `bytes`. Output: a failure,
for every input, since `Supports` admits listed keys alone.

== Selection, Derive, Order and GraphName <sec-zkrdf-dataset>

For a presentation the holder service fixes a #dfn[selection]: the credentials that it
uses and, for each of them, the set `filled` of indices\; one map `labels` from terms to
labels, shared by all credentials, which names the terms to hide and gives different
terms different labels (#rref("ZKRDF-13"))\; and the list `rangeKeys`. The selection is the
plan (#msec("sec-operations")) that step 4 of #msec("sec-alg-create") keeps for the pair of
an entry of this method and the mode `disclosed`, and `Derive` receives it in step 6, after
step 5 has resolved the policy. Planning has two outcomes: a selection, or a failed search
for one. For this method step 6 of Create raises `RESULT_NOT_PROVABLE_ERROR` exactly when
the search finds no selection for the selected pair. A selection that the holder service
fixes, by Choose Selection or under #rref("ZKRDF-20"), goes to `Derive`. Build Input
Dataset receives the resulting views and can raise `BOUND_EXCEEDED_ERROR`
(#rref("ZKRDF-11")). If Build succeeds, step 8 tests R1 and R2 on its output
(#rref("ZKRDF-31")).

*Derive.* Called from step 6 of #msec("sec-alg-create"). Inputs: `mode`; `policy`;
`credential` (a base form, since this method admits no held view form in its place);
`plan` (a selection that uses the credential). Output: a view form. Error:
`CREDENTIAL_NOT_ADMITTED_ERROR`.

+ If `mode` is other than `disclosed`, raise the error.
+ Let `position` be the key position, in the key table of `policy` (#rref("ZKRDF-8")), of
  the key record whose verification method is `credential.verificationMethod`. If there is
  none, raise the error.
+ Take `filled` of `plan` for the credential, and its `labels` and `rangeKeys`. For each
  index $j$ of the signed list: if $j$ is outside `filled`, the row is withheld.
  Otherwise the row is the triple with index $j$, in which the subject and the object are
  each replaced by the placeholder with the label `labels[t]` when `labels` has the term
  `t`.
+ If the masked view of `position` and these rows fails to be well formed
  (@sec-zkrdf-profile), raise the error.
+ Return the view form of the base form, the masked view and the range keys whose label
  occurs in the masked view.

#rid("ZKRDF-21")
Every masked view of a method proof that a prover returns #strong[MUST] be well formed for
the signed list of its credential.

#rid("ZKRDF-20")
A prover #strong[MAY] use any selection for which `Derive` and `Order` succeed, for
example one that fills more rows than Choose Selection, or one that shows a term at all of
that term's positions.

#rid("ZKRDF-22")
A prover #strong[SHOULD] use the selection of Choose Selection, which fills the rows of one
solution and the root rows alone.

*Choose Selection.* The holder service runs it in step 4 of #msec("sec-alg-create") to
compute the plan for a candidate entry with the mode `disclosed`. Inputs: `request`; the
key table that `Supports` computed from the listed keys of the request; the holder's
credentials of this profile for which Obtain Credential Graph (#mreq("VCQ-ISS-1")) succeeds
on the base form with `keyFor` read from that table, with the graphs that it returns.
Output: a selection, or a failure, which step 6 of Create reports
(#mreq("VCQ-ALG-1")). Policy resolution, `Derive` and Build Input Dataset remain the
checks of record.

+ Let `patterns` be the triple patterns of the query. Find a provable solution $mu$
  (@sec-zkrdf-intervals) of `patterns` over the union of the credential graphs and, for
  each pattern, one credential that holds the triple that $mu$ makes of the pattern, with
  no more credentials in all than row 2 of Table 8 allows and at most one credential per
  issuer (#rref("ZKRDF-32")). If the search finds none, fail.
+ Use the picked credentials. For each of them, `filled` has the indices of the triples
  picked for it, of its type triple and of its issuer triple.
+ Let `visible` be the set of these terms: every IRI and literal that occurs in
  `patterns`; the predicate of every triple with an index in `filled`; the object of every
  such triple whose predicate is `rdf:type`; and the issuer's IRI of each credential used.
+ Let `labels` map each subject and object of a triple with an index in `filled` that is
  outside `visible` to a new label.
+ Let `rangeKeys` hold the pair (`labels[t]`, `v`) for each compared variable `v` that
  $mu$ binds to a term `t` of `labels`.
+ Return the selection.

The masked views of this selection are well formed, and a term that they hide is shown
at none of its subject and object positions. Their masked graph has the solution that
binds each variable to the term of $mu$ or to its placeholder, and #rref("ZKRDF-6")
counts it for `rangeKeys`.

*Order.* Called from step 2 of #msec("sec-alg-dataset"). Inputs: `mode`; `credentials`
(the admitted view forms with their issuer records). Output: the sequence $C$. Error:
`CREDENTIAL_NOT_ADMITTED_ERROR`.

+ If `mode != disclosed`, or if an issuer record has a profile other than that of the
  configuration or has `coverage != view`, raise the error.
+ If the key position of a masked view differs from the key position of the key record
  whose verification method is that of its base form, raise the error.
+ If, over all masked views, a label stands for two terms, raise the error.
+ Let `intervals` be Compute Intervals of the query. If a range key has a variable
  outside `intervals`, or a label behind which the term is other than a comparable
  literal of the kind of its variable's interval with a value from `lo` to `hi`, or if
  two different range keys have one variable, raise the error.
+ If two view forms have issuer records with equal `issuer` values, raise the error
  (#rref("ZKRDF-32")).
+ Return the view forms in the sequence in which the holder service supplied them.

#rid("ZKRDF-19")
The masked views in the member `view` of a method proof, and its signature proofs,
#strong[MUST] be in the order of $C$.

#rid("ZKRDF-32")
`Order` #strong[MUST] raise `CREDENTIAL_NOT_ADMITTED_ERROR` for two view forms whose issuer
records have equal `issuer` values, and `Verify` #strong[MUST] reject two masked views
whose key records have equal `issuer` values, also at different key positions. The root of
a view can be hidden, and the points and responses of a signature proof are computed anew
for each proof, so a masked view carries no reliable identifier of its credential: two
masked views with compatible disclosures can come from one credential or from two
credentials of one issuer. One view
per issuer makes the views pairwise different credentials, as #mreq("VCQ-DAT-5") requires,
with no premise about the issuer, since two issuances of one credential share the issuer
IRI.

*GraphName.* Called from step 3 of #msec("sec-alg-dataset"). Input: `i`. Output: the blank
node with the label `g` followed by the decimal digits of `i`. The initial `g`
distinguishes graph names from hexadecimal placeholder labels (#rref("ZKRDF-13")).

=== Issuance link <sec-zkrdf-link>

The signature proof is the issuance link of #mreq("VCQ-ISS-4"). For each view it is designed to show knowledge of a valid signature under the key at the view's position, on a message list that holds, at the positions of each filled row, the term message of every shown term and, for a shown row, its line message. @sec-zkrdf-soundness gives the conditional argument that restoring the hidden terms yields a view of a credential with the RDF conversion of @sec-zkrdf-profile-steps (#mreq("VCQ-ISS-5")).

== Commit <sec-zkrdf-commit>

Step 9 of #msec("sec-alg-create") calls `Commit` with the resolved `policy`, `mode`, $C$ and `salt`, which is absent because `Supports` refuses a request with `inputCommitment`. It returns 32 bytes, or a failure.

+ If `salt` is present, fail.
+ Let `views` be the array of masked views of $C$ in order, as for `view` in Table 9.
+ Return `iph(json(views))`.

#rid("ZKRDF-23") The prover and verifier component #strong[MUST] use that output as the dataset commitment $k$. The committed data (#mreq("VCQ-STM-3")) are the masked views of $C$ in order, with their key positions, the row indices implicit in the arrays and the placeholder labels. They omit the base forms, and so the withheld triples, the terms behind placeholders, the BBS signatures and the verification method IRIs, which the key positions fix through the key table; the range keys, which the proof challenge covers (@sec-zkrdf-challenge); and the JSON spelling of the view forms. For a fixed in-proof hash the computation is unsalted and independent of policy and mode. The one hash that digests the committed data is the effective in-proof hash, and `json` writes each masked view in one way, so two different committed data with one $k$ give a collision of that hash.

== Binding digest, EncodeResult and proof challenge <sec-zkrdf-statement>

*Binding Digest* takes `request`, `entry`, $h$ and `keyTable` and returns 32 bytes. `Prove` and `Verify` use it to bring the request and the issuer keys into the proof challenge.

+ Form `declaration` with these members in order, substituting the string `entry.parameters.suite` for `suite`.
  ```
  {
    "method": "urn:sparq:vcq:method:zkrdf:v1",
    "signature_mode": "disclosed",
    "cryptosuite": suite,
    "evidence": "selectively disclosed credentials",
    "publicly_verifiable": true,
    "complete": false
  }
  ```
+ Form `binding` with these members in order. Let `keys` be the array of `hex(ser(PK))` strings for the public keys in key-table order. Let `digestBytes` be the 32 integers of $h$ in byte order.
  ```
  {
    "query": request.query,
    "trusted_issuers": keys,
    "domain": request.domain,
    "challenge": digestBytes,
    "max_result_size": request.maxResultSize,
    "max_presentation_bytes": request.maxPresentationBytes
  }
  ```
+ Return `iph(json([declaration, binding]))`.

The flag `complete` is false because the result asserts only the existence of a match in the selected views.

#rid("ZKRDF-24") The verifier component #strong[MUST] compute the binding digest from the request supplied by the verifier service from storage. The prover #strong[MUST] compute it from the request it answers.

*`EncodeResult`* takes the canonical result of #msec("sec-canonical-result") in `Prove` and step 2 of `Verify`. For the UTF-8 bytes of `{"boolean":true,"head":{}}` return the JSON object `{"Ask":true}`. Fail for every other input. The method's evaluation in step 8 of Create does not call it. A failure fails step 1 of `Prove`, with `PROOF_CREATION_ERROR`, or step 2 of `Verify`, for which step 13 of #msec("sec-alg-verify") raises `METHOD_PROOF_ERROR`. A function is #dfn[injective] on a set when different inputs in that set have different outputs. The accepted set here has one element, so `EncodeResult` is injective on it (#mreq("VCQ-MTH-10")). Assurance: _assumed_, with this written argument as its rationale, until the vectors of Issue 7 test the one accepted input, which makes it _tested_ (exhaustive).

#block(breakable: false)[
#compact[
  #table(
    columns: (11em, 1fr),
    table.header([*Statement field*], [*Bound through*]),
    [`request`], [$h$ in `binding`, together with the query, domain and both bounds. The binding digest enters the proof challenge.],
    [`entry`], [$h$ covers the entry, `EstablishKey` checks its contents and `declaration` includes the method IRI and `suite`.],
    [`policy`], [`trusted_issuers` gives the keys of the key table in order. The other components of the authorization set rest on $h$: the issuer and verification method IRIs, the accepted profiles of each element, and the elements that #rref("ZKRDF-8") drops. Their binding is open (Issue 3).],
    [`inputCommitment`], [Recomputation and comparison of $k$, which enters the challenge],
    [`result`], [`EncodeResult` supplies the result constant in the challenge.],
    [`signatureMode`], [Required to be `disclosed` and included in `declaration`],
    [`revealedRecords`], [Required to be empty],
    [`resultKind`], [Required to be contained result],
  )
]
Table 12: how `Verify` checks the fields of the statement (#msec("sec-binding")). @sec-zkrdf-binding assesses the argument for each path.
]

=== Proof challenge <sec-zkrdf-challenge>

*Compute Challenge* takes binding digest $b$, dataset commitment $k$, `transcripts` and `keys`. List the signature proof transcripts in view order, then the range proof transcripts in `ranges` order. List the range key objects of Table 9 in that same `ranges` order in `keys`. The output is a scalar.

+ Form the JSON array `public = [b, k, {"Ask":true}, keys]`, representing $b$ and $k$ as arrays of 32 integers each.
+ Concatenate `frame(t)` for every transcript `t` in order, then append `sha256(json(public))`. Let `m` be the resulting bytes.
+ Return `hash_to_scalar(m, "SPARQ_ZKRDF_COMPOSITE_V1_")`.

#rid("ZKRDF-25") A method proof #strong[MUST] have one proof challenge. The prover and verifier component #strong[MUST] compute it by Compute Challenge over all the signature and range proof transcripts.

== Signature proof <sec-zkrdf-sigproof>

Each signature proof has a first step that produces a transcript and private state, and a final step that uses the common proof challenge. The verifier reconstructs the transcript from the disclosed messages, the three transmitted points and the responses. It also recovers the responses attached to placeholders.

*Layout* takes the $n$ rows of one masked view. It returns, for each position from 0 through $4n-1$, either a disclosed scalar or a hidden position with at most one label.

+ Require $1 <= n <= 256$ and at least one filled row.
+ For each index $j$ assign its four positions, line first and then subject, predicate and object.
  - For a withheld row mark all four hidden and unlabelled.
  - For a shown row require a ground triple. Disclose its line message and all three term messages.
  - For a masked row require an IRI predicate and at subject and object either a placeholder or a term allowed there in a ground triple. Mark the line message hidden and unlabelled. Mark each placeholder position hidden with its label. Disclose the Term Message at every other term position.
+ Fail on any message computation failure. Return the layout.

*Signature transcript.* Let $R$ be the number of disclosed positions. Given the layout and the values below, concatenate in order

+ `I2OSP(R, 8)`,
+ `I2OSP(i, 8) ‖ ser(msgs[i])` for each disclosed $i$ in ascending order, and
+ `ser(Abar) ‖ ser(Bbar) ‖ ser(D) ‖ ser(T1) ‖ ser(T2) ‖ ser(dom)`.

*Init Signature Proof* takes `PK`, a valid signature $(A,e)$ on `msgs`, the layout and a map `masks` from labels to scalars shared across the method proof. It returns the signature transcript and state for Finish Signature Proof.

+ Compute `B = B(msgs)` and `dom` by #rref("ZKRDF-16"). Draw `r1`, `r2`, `eT`, `r1T` and `r3T`.
+ For each hidden $i$ set `mT[i]` to `masks[label]` if the position has a label, and to a new draw otherwise.
+ Compute the following, summing over hidden positions.
  ```
  D    = B * r2
  Abar = A * (r1 * r2)
  Bbar = D * r1 - Abar * e
  T1   = Abar * eT + D * r1T
  T2   = D * r3T + Σ H_(i+1) * mT[i]
  ```
+ Return the transcript and retain `Abar`, `Bbar`, `D`, `e`, `r1`, `r3` (the scalar inverse of `r2`), `eT`, `r1T`, `r3T` and the pairs `(mT[i], msgs[i])` in ascending hidden position order.

*Finish Signature Proof* takes that state and the proof challenge `c`. Return the signature object of Table 9.

+ Set `a = Abar`, `b = Bbar` and `d = D`.
+ Set the wire members `e`, `r1` and `r3` to the respective responses
  ```
  eHat  = eT  + e  * c
  r1Hat = r1T - r1 * c
  r3Hat = r3T - r3 * c
  ```
+ Set `hidden` to the array of `mT[i] + msgs[i] * c` for the retained pairs in order.

*Verify Signature Proof* takes `PK`, the rows, the signature proof and `c`. Read its first three scalar responses as `eHat`, `r1Hat` and `r3Hat`. It returns a transcript and `links`, or fails.

+ Compute Layout. Require the length of `hidden` to equal the number of hidden positions. Associate its elements in order to those positions, writing `z[i]` for the response at hidden position $i$.
+ Compute the generators and `dom` for `PK` and $L = 4n$.
+ Require `a`, `b` and `d` to be non-identity and `c`, `eHat`, `r1Hat`, `r3Hat` and every `z[i]` to be nonzero.
+ Require `pair(a, PK) = pair(b, BP2)`.
+ Compute `T1 = b * c + a * eHat + d * r1Hat`.
+ Compute `Bv` using the disclosed positions and `T2` using the hidden positions.
  ```
  Bv = P1 + Q_1 * dom + Σ H_(i+1) * msgs[i]
  T2 = Bv * c + d * r3Hat + Σ H_(i+1) * z[i]
  ```
+ Return the signature transcript with `a`, `b` and `d` in the places of `Abar`, `Bbar` and `D`, and `links` containing `(label, z[i])` for every labelled position.

#note[
  Substitution into `T1` cancels the terms in `c` because `Bbar = D * r1 - Abar * e`. In `T2` the disclosed and hidden contributions in `c` sum to `B * c` and cancel against `D * r3 * c`. The pairing holds since `Abar * SK = Bbar`. The points and first three responses follow the BBS proof protocol with its challenge replaced by the common proof challenge.
]

== Range proof <sec-zkrdf-range>

A range proof concerns a hidden message `m`, which is `Encode(kind, x)` for a comparable
literal of value `x`, and an interval (`kind`, `lo`, `hi`). Its #dfn[width] $w$ is the
number of binary digits of `hi - lo`, and 1 when `hi` equals `lo`; it is at most 64. The
lower side shows that `m - Encode(kind, lo)` has a binary representation in at most $w$
digits, padded to $w$ digits for the proof, and the upper side shows the same for
`Encode(kind, hi) - m`.

*Init Range Proof* (prover). Inputs: the interval; `x`; `mask` (the mask of the
placeholder). Output: a state and a transcript, or a failure.

+ If `x` is outside `lo` to `hi`, fail.
+ For the lower side let `delta` be `x - lo`, and for the upper side `hi - x`. For each
  side, lower first, with an empty byte string `t`:
  + For each digit position $i$ from 0 to $w - 1$, with the digit `v` of `delta` at $2^i$:
    + Draw the random scalars `s`, `q`, `cs` and `zs`. Let `K` be `H * s + BP1 * v`.
    + Let `Y_0` be `K` and `Y_1` be `K - BP1`. Let `t_v` be `H * q`, and let the other of
      `t_0` and `t_1`, with the index `u = 1 - v`, be `H * zs - Y_u * cs`.
    + Append `ser(K) ‖ ser(t_0) ‖ ser(t_1)` to `t`.
  + Let `S` be the sum of `s_i * 2^i` over the digits. Draw the random scalar `N`. Append
    `ser(BP1 * mask + H * N)` to `t`.
+ Return the state (for each side its digits with `K`, `v`, `s`, `q`, `cs`, `zs`, and `N`
  and `S`) and the transcript: `t` of the lower side followed by `t` of the upper side.

*Finish Range Proof* (prover). Inputs: a state; $c$. Output: the two sides, lower then
upper.

+ For each digit: let `cr` be `c - cs`. Let `z_v` be `q + s * cr` and the other of `z_0`
  and `z_1` be `zs`. Let `c0` be `cr` when `v` is 0, and `cs` when `v` is 1. The digit's
  object has `commitment` = `K`, `c0` and `z` = (`z_0`, `z_1`).
+ Return the lower side, with its digit objects in order and the `response` `N + c * S`,
  and the upper side, with its digit objects and the `response` `N - c * S`.

*Verify Range Proof.* Inputs: the interval; the two sides; `resp` (the response linked to
the placeholder); $c$. Output: a transcript, or a failure.

+ If `length(bits) != w` for a side, fail.
+ For each side, lower first, with an empty byte string `t`:
  + For each digit in order, with `K`, `c0`, `z_0` and `z_1`: let `t_0` be
    `H * z_0 - K * c0` and `t_1` be `H * z_1 - (K - BP1) * (c - c0)`. Append
    `ser(K) ‖ ser(t_0) ‖ ser(t_1)` to `t`.
  + Let `Sum` be the sum of `K_i * 2^i` over the digits. For the lower side let `V` be
    `BP1 * Encode(kind, lo) + Sum`, and for the upper side `BP1 * Encode(kind, hi) - Sum`.
  + Append `ser(BP1 * resp + H * response - V * c)` to `t`.
+ Return `t` of the lower side followed by `t` of the upper side.

`Verify` tests a range proof through the proof challenge: Verify Range Proof recomputes
the first values from the responses, and Compute Challenge has to return $c$ for them.
Each digit carries a proof with two branches, in the manner of #cite("CDS94"), for the
statements `K = H * s` and `K - BP1 = H * s`, under which `K` is a commitment to 0 or to 1.
The prover computes the branch of its digit `v` forwards, from `q`, and the other
branch backwards, from `cs` and `zs`. The branch challenges `c0` and `c - c0` add up to
$c$, so one of them is outside the prover's choice. In the last element of a side's
transcript, `S` cancels when `V` is a commitment to `m` with the random scalar `S` on the
lower side and `-S` on the upper side, and `resp` is the response of `m` in the signature
proof. That an accepted range proof implies knowledge of such openings is _assumed_
(@sec-zkrdf-soundness, step 4). Given the openings, both differences lie below
$2^w$, and their sum is `hi - lo` modulo $r$. Since $2^65$ is far below $r$, the sum is `hi - lo` as an integer, and `m` lies from
`Encode(kind, lo)` to `Encode(kind, hi)`.

== Prove <sec-zkrdf-prove>

Step 12 of #msec("sec-alg-create") calls `Prove(request, entry, statement, witness)`. The witness is $C$, the view forms with their base forms and range keys. The output is the method proof bytes. The first failing step determines the outcome: a refusal gives `RESULT_NOT_PROVABLE_ERROR`, any other failure `PROOF_CREATION_ERROR`. Within Create, `Supports` has tested row 3 of Table 8, Build Input Dataset has admitted each view form and tested rows 1, 2 and 4, and step 8 of Create has established the answer `true` with a counted solution, so steps 3 and 4 of `Prove` fail only for a direct call.

+ Require the statement to pass step 2 of `Verify`, including `EncodeResult`.
+ Construct the key table from `statement.policy`. Compute the binding digest $b$ and the ordered array `views` of masked views. Compute $k$ by `Commit` with that policy, `statement.signatureMode`, $C$ and absent salt. Require it to equal `statement.inputCommitment`.
+ Compute Intervals and take the range keys of $C$. For each view form, run Obtain Credential Graph (#mreq("VCQ-ISS-1")) with the profile of Table 11 and `keyFor` read from `statement.policy`, or, called from Create, reuse the result of Build Input Dataset for the same inputs. Require that each completed issuer record meets #mreq("VCQ-AUT-1") under `statement.policy`, as in step 1 of Build. An error that Obtain Credential Graph raises is a failure of this step. Apply the tests of `Order` to the view forms with these completed records, and the tests of rows 1, 2 and 4 of Table 8 (#rref("ZKRDF-11")), row 4 only on the masked graph. Fail on any violation. Fail also if the query over the views, with their terms, gives `false` under Definition 2 of #msec("sec-answers"), since no evaluation then gives the result of the statement (#mreq("VCQ-ANS-6")).
+ Refuse if the masked graph has no counted solution for these keys (#rref("ZKRDF-31")).
+ Draw one mask for each distinct placeholder label across `views`.
+ For each view form in order run Init Signature Proof with the selected public key, the base signature and messages, Layout of the rows and the shared map of masks.
+ For each range key of $C$ in order run Init Range Proof with its variable's interval, the value behind the label and that label's mask.
+ Compute the proof challenge $c$ from $b$, $k$, the transcripts and the range keys by @sec-zkrdf-challenge.
+ Run Finish Signature Proof and Finish Range Proof on their respective states with $c$. If $c$ or any response tested in step 3 of Verify Signature Proof is zero, discard all proof states and go back to step 5.
+ Return `json` of the Table 9 object with $b$, $k$, `views`, the encoded result, the signature proofs, the range keys paired with their two sides, and $c$, in that order.

== Verify <sec-zkrdf-verify>

*Verify.* Called from step 13 of #msec("sec-alg-verify"), which raises
`METHOD_PROOF_ERROR` for a failure. Inputs: `statement` (as that algorithm builds it from
the stored request and the presentation); `methodProof`. `Verify` reads neither the time
nor local trust material, so it takes no verifier environment. Output: ok, or a failure.

+ Let `intervals` be Compute Intervals of the query. Run Parse on `methodProof` and the
  number of compared variables. Let `v` be its value.
+ Require that `statement.signatureMode` is `disclosed`, that `statement.revealedRecords`
  is empty, that `statement.resultKind` is contained result, that `statement.policy` is an
  authorization set, and that `EncodeResult` of `statement.result` returns a value.
+ Let `keyTable` be the key table of `statement.policy` (#rref("ZKRDF-8")). Let `b` be the
  Binding Digest of `request`, `entry`, `h` and `keyTable`. Require that
  `v.request_digest` is `b`.
+ Let `k` be `iph(json(v.view))`. Require that `v.input_commitment` and
  `statement.inputCommitment` both equal `k`.
+ For each masked view, in order:
  + Let (`issuer`, `verificationMethod`, `PK`) be the key record at the view's key
    position. Require that it exists, and that Layout of the view's rows returns.
  + Require that exactly one filled row has the predicate `rdf:type` and the object
    `cred:VerifiableCredential`, and that no filled row with the predicate `rdf:type`
    has a placeholder as its object. Let `root` be the subject of that row.
  + Require that exactly one filled row has the predicate `cred:issuer`, that its
    subject is `root`, the same IRI or the placeholder with the same label, and that its
    object is the IRI `issuer`, code point for code point.
  + Require that no filled row has the predicate `vcq:verifiedIssuer`.
+ Require that no two masked views have key records with equal `issuer` values
  (#rref("ZKRDF-32")).
+ Require that the range keys of
  `v.ranges` have pairwise different variables, that each variable is a compared variable,
  and that each label is the label of a hidden position of a layout. Require that the
  `hidden` array of each signature proof has as many elements as its view's layout has
  hidden positions, and that each side of each range proof has as many digits as the width
  of its variable's interval.
+ Build the masked graph. Require that it is within row 4 of Table 8, and that the triple
  patterns have a solution over it that #rref("ZKRDF-6") counts for the range keys of
  `v.ranges`.
+ Let $c$ be `v.challenge`. For each masked view, in order, run Verify Signature Proof on
  the `PK` of its key record, the view's rows, its signature proof and $c$. Require that it returns a transcript
  and links. Require that all links with one label, over all masked views, have the same
  response.
+ For each range proof, in order, run Verify Range Proof on the interval of its variable,
  its two sides, the response linked to its label and $c$. Require that it returns a
  transcript.
+ Require that Compute Challenge of `b`, `k`, the transcripts and the range keys of
  `v.ranges` returns $c$.
+ Return ok.

In step 5, the last test is that of step 4 of Convert Payload (#msec("sec-conversion")),
and the root and issuer tests are those of its step 5 for the coverage `view`; steps 5 to
11 together are the check of #mreq("VCQ-MOD-3") that @sec-zkrdf-proof names. The key record at the view's position and the
signature proof of step 9 serve #mreq("VCQ-AUT-1"). The evaluation of step 8 reads the
default graph alone (#mreq("VCQ-DAT-1")); the issuer graph of #mreq("VCQ-DAT-3") is the
one that Build Input Dataset assembles on the holder's side.

*Parse.* Inputs: a byte string; `maxRanges`. Output: a value `v`, or a failure.

+ Require that the bytes are the UTF-8 encoding of one JSON text whose value is an object
  with exactly the seven members of Table 9, in which, recursively, every object has
  exactly the members, every member the type, value and bounds, and every array the form
  that Tables 9 and 10 and #rref("ZKRDF-13") give, constants such as `result` included.
  Require the limits of rows 1 and 2 of Table 8, as many signature proofs as masked views,
  at most four times as many elements in each `hidden` array as rows in its view, at most
  `maxRanges` range proofs, and at most 64 digits in a side.
+ Require that every scalar is below $r$, that every point decodes to an element of
  $G_1$, that every integer is a JSON number without fraction and exponent, that every
  IRI is absolute, and that every literal is a literal of RDF 1.2 without a base direction
  whose language tag is in lower case.
+ Require that `json(v)` equals the bytes (#rref("ZKRDF-12")).
+ Return `v`.

With step 2 of `Verify`, step 1 makes `v.result` equal to `EncodeResult(statement.result)`.

= Security Considerations <sec-zkrdf-security>

This section is non-normative.

The following assessment uses the assurances of #mreq("VCQ-MTH-6"). An assumed step makes the conclusion conditional. The issues identify what evidence would settle each open claim.

== What the verifier has to trust <sec-zkrdf-trust>

- Each issuer behind a listed key is trusted for the claims it signs, protection of the secret key and compliance with #rref("ZKRDF-29").
- The argument relies on BBS unforgeability and the difficulty of discrete logarithms in $G_1$ for the adversary in question (Table 13).
- The analysis models SHA-256 in `hash_to_scalar` and `hash_to_curve_g1` as a #dfn[random oracle], a function that gives an independent uniform output for each new input and repeats that output on subsequent calls. It assumes #dfn[collision resistance], the difficulty of finding two different inputs with the same output, for SHA-256 and the effective in-proof hash. Binding across the Poseidon2-BN254 and SHA-256 choices also assumes the difficulty of finding a cross-hash match.
- The signature proofs and range proofs share a challenge and masks. Their joint guarantees depend on Issues 1 and 4.
- The verifier relies on its own component for every check in @sec-zkrdf-verify, including correct SPARQL basic graph pattern matching.

In the default graph, any admitted issuer may supply a matching triple for a given pattern. A verifier using this fragment therefore lists only issuers it trusts for every pattern.

== Soundness and completeness <sec-zkrdf-soundness>

*Soundness* (#mreq("VCQ-STM-1")). Let #msec("sec-alg-verify") return `verified` true for a
stored request and a presentation that selects an entry of this method, and let $x$ be
their statement. The claim is that a witness exists: view forms $C$, one for each masked
view, with $cal(R)(x, w)$. The argument covers a classical adversary
(#msec("sec-adversaries")) that knows no issuer's secret key, and it is conditional on
every step marked _assumed_.

/ Step 1, signatures: For each masked view, the party that computed the method proof knew
  a valid signature under the key at the view's key position, on messages that agree with
  every disclosed scalar, and knew for each hidden position a message that explains its
  response. #cite("TESSARO-ZHU") proves the property behind the thought experiment of
  @sec-zkrdf-overview for the interactive proof protocol of BBS with sampled generators.
  For this method, with generators from a hash, one hash as the challenge of several
  proofs and the draws of #rref("ZKRDF-14"), the step is _assumed_.
/ Step 2, labels: Hidden positions with one label have equal messages, within a view and
  across views. The verifier sees equal responses. That they come from equal messages
  needs an extractor that obtains every message from the responses to two challenges for
  the same first values. _Assumed_.
/ Step 3, terms: The issuer previously signed the message list of step 1, if BBS
  signatures as Issue Credential computes them are unforgeable under chosen-message attack
  (@sec-zkrdf-config). The signature of step 1 itself can be a new one on that list.
  That issuance gives the non-identity `B(msgs)` of base-form step 3, whatever signature
  step 1 yields: an identity `B(msgs)` gives an identity `A`, which fails step 4 of Issue Credential.
  #cite("TESSARO-ZHU") proves unforgeability under the $q$-strong Diffie-Hellman
  assumption for a fixed number of messages, sampled generators and a random `e`. For the
  hash-derived `e` and generators and the varying message counts of this profile it is
  _assumed_. By #rref("ZKRDF-29") the list is the Messages of a graph of the profile, the
  #dfn[graph of step 3]. Equal term messages then mean equal terms, and a message in a
  range of `Encode` means a comparable literal of that kind, unless two inputs of
  `hash_to_scalar` collide or a hash value falls into such a range. For a random function,
  $q$ evaluations reach the two ranges with a probability below $q dot 2^66 slash r$,
  which for Table 3 is below $q dot 2^(-188)$. This bound covers only the second event and
  is informal. _Assumed_ (Issue 1).
/ Step 4, intervals: A verified range proof for a label and a variable means that the
  message behind the label lies from `Encode(kind, lo)` to `Encode(kind, hi)`, given
  openings of the digit commitments and of `V` (@sec-zkrdf-range). A commitment binds if
  discrete logarithms are infeasible (@sec-zkrdf-notation). #cite("CDS94") gives the
  technique of two branches for an interactive protocol. That an accepted range proof of
  this method implies knowledge of the openings is _assumed_.
/ Step 5, result: Let $sigma$ replace each placeholder by its term, which steps 2 and 3
  make well defined. It maps the masked graph onto the union of the views. A solution that
  #rref("ZKRDF-6") counts becomes, under $sigma$, a provable solution over the default
  graph of the input dataset of the views, so `true` is an answer for the query over that
  dataset. The query is in the monotone fragment and has the form of #mreq("VCQ-ANS-2"),
  so `true` is a contained result (S3). The lemma is the main specification's
  (#msec("sec-lemma-proof")). That a verifier component matches basic graph patterns as
  SPARQL 1.2 defines is _assumed_.
/ Step 6, the other conditions: Build $C$ in received order. For each masked view, the
  view form consists of the graph of step 3 with the valid signature of soundness step 1 as
  its base form, the received masked view, whose labels soundness step 2 makes consistent,
  and the received range keys whose labels occur in it. With these soundness steps, the
  public checks of `Verify` steps 5 to 8 make each masked view well formed for its signed
  list, so the steps of the profile accept each view form, and the issuer, the
  verification method and the key are those of one element of the authorization set that
  names the profile. `Verify` step 6 makes the issuers pairwise different, so the views are
  pairwise different credentials (S1). `Verify` step 4 recomputes $k$ from these masked
  views, the committed data of $C$ (#rref("ZKRDF-23")), so S2 holds. The result has
  the size 1, Parse and `Verify` steps 7 and 8 keep the limits, and the request has no
  credential check (S4). _Assumed_ (Issue 1), with this written argument as its rationale.

#issue(1)[
  Steps 1 to 4 have no proof for this composition: several signature proofs and range
  proofs under one proof challenge, with one mask for each distinct label, shared by all
  occurrences of the label and by its range proofs (a witness of a direct call can give
  one term two labels, and so two masks), over signatures with a hash-derived `e`. This
  document therefore
  states no bound on the probability that an accepted presentation lacks a witness
  (#mreq("VCQ-STM-1")). A written proof with a bound, in the random-oracle model under the
  assumptions of @sec-zkrdf-trust, or a mechanised one, closes this issue, with a proof of
  steps 5 and 6 and of completeness, and with the check of item 3 of suite admission for
  the points of Table 3 (@sec-zkrdf-config).
]

#issue(2)[
  #rref("ZKRDF-32") establishes #mreq("VCQ-DAT-5") by admitting one view per issuer, which
  rules out a query over two credentials of one issuer. A proof that the signed lists of
  two views of one issuer differ, under one key or under different keys of that issuer,
  analysed with Issue 1, would let a later version admit such queries.
]

*Completeness* (#mreq("VCQ-STM-2")). Let a request and an entry meet the premises of
#mreq("VCQ-STM-2") at the prover and at the verifier component with the mode `disclosed`,
for which `ResultKind` returns contained result at both (#rref("ZKRDF-5")), and let $C$ be
view forms that `Order` returns, within Table 8, such that the query has a
solution over their views that meets neither R1 nor R2. Then the masked graph has a solution
that #rref("ZKRDF-6") counts for the range keys of $C$, `Prove` returns a method proof,
and `Verify` returns ok for it: each value that the verifier recomputes equals the
prover's (@sec-zkrdf-sigproof, @sec-zkrdf-range), a well-formed masked view passes step 5
of `Verify`, and step 9 of `Prove` removes the zero values that `Verify` rejects. The
points `a` and `b` are non-identity, since a valid signature has non-identity `A` and
`B(msgs) - A * e` and the draws `r1` and `r2` are nonzero (#rref("ZKRDF-14")), and so is
`d = B(msgs) * r2`, since step 3 of the base-form steps requires a non-identity `B(msgs)`.
Among those premises is evaluation with the same recognized
datatypes (Issue 7 of the main specification). With term equality of
@sec-zkrdf-queries and the tests of #rref("ZKRDF-6"), a counted solution becomes a
provable solution over the views by substitution, so the ASK of `Prove` step 3 is true. The method lists no premises of its own, and a method proof has no size limit other than
`maxPresentationBytes`. Assurance: _assumed_ (Issue 1). The
equations were checked by hand, and no test covers them in the form of this document
(@sec-zkrdf-vectors). This is the first conclusion of #mreq("VCQ-STM-2"). The second, that
Create Answer Presentation yields an accepted presentation, holds for a $C$ whose masked
views `Derive` produces from a selection (Issue 8).

#issue(8)[
  `Order` and `Prove` admit a masked view that shows a term at some of its subject and
  object positions and hides it at others (@sec-zkrdf-profile), whereas `Derive` replaces
  every subject and object occurrence of a term that `labels` maps. Create therefore cannot
  produce every witness that `Prove` accepts, and the difference can decide whether any
  selection succeeds. Take one credential with its root rows on a separate root and the
  claims `ex:s ex:p 7` and `ex:s ex:q 7`, with the prefix of Example 1, and an ASK with the
  17 patterns `ex:s ?p1 ?o1` to `ex:s ?p17 ?o17`, each with fresh variables, followed by
  `?x ex:p 7` and `?y ex:q 7`. Showing `ex:s` in the first claim and hiding it in the
  second gives one solution for every prefix and a counted solution. Hiding it in both
  claims leaves the first pattern without a match, and showing it in both gives two
  matches for each of the 17 patterns, so that a prefix exceeds row 4 of Table 8. The
  search of Choose Selection also leaves the prefix bound out. `Order` and `Prove` also
  admit two labels for one term, which `Derive` never produces: with the same claims, the
  labels `a` and `b` for the two objects, the query
  `ASK { ex:s ex:p ?u . ex:s ex:q ?v . FILTER (?u > 3 && ?v > 3) }` and the range keys
  (`a`, `?u`) and (`b`, `?v`) give a counted solution. Closing this issue needs a
  decision on how a selection relates to what `Order` admits, including whether one term
  can have two labels, for example a selection
  that names the subject and object positions to hide, with one label for repeated hidden
  occurrences and term-wide replacement as the recommended default, together with a
  search that respects the prefix bound, a vector for this case, and a restatement of
  both conclusions of #mreq("VCQ-STM-2").
]

== Binding, freshness and possession <sec-zkrdf-binding>

*Binding* (#mreq("VCQ-STM-4")), in the three parts of the main specification.

+ Input binding. `Verify` accepts a method proof only when Compute Challenge returns its
  `challenge` for the values that `Verify` recomputed. `frame` prefixes a length, and
  `json` writes each value in one way. Two different inputs with one proof challenge
  therefore give a collision of `hash_to_scalar`, of SHA-256 or of the in-proof hash, or,
  between entries with different in-proof hashes, a cross-hash match
  (#msec("sec-in-proof-hash"), Issue 3).
+ Injective encoding. The input of the binding digest determines the method IRI, the
  mode, the `suite` value, the query, the keys of the key table, the domain, the two
  bounds and $h$. `Verify` admits one value each of `result`, `signatureMode`,
  `revealedRecords` and `resultKind`, and it compares `inputCommitment` with $k$.
+ Collision resistance. Short of a collision of SHA-256, $h$ determines the canonical RDF
  of the request (#msec("sec-sec-replay")), and with it the entry and its in-proof hash
  (@sec-zkrdf-config).

For `policy` the argument is incomplete (Issue 3). Assurance: _assumed_, and this document
states no probability bound for binding.

#issue(3)[
  Two parts of binding are open. First, #mreq("VCQ-AUT-3") requires binding of the whole
  authorization set, and the
  binding digest covers only the keys of the key table, which #rref("ZKRDF-8") filters by
  profile and projects onto issuer, verification method and key. The issuer and
  verification method IRIs, the accepted profiles of each element and the elements that
  the filter drops rest on $h$. For example, a second accepted profile for a listed key
  changes the policy and leaves the key table unchanged. No argument shows that the
  canonical RDF of a request determines the whole resolved set as the main specification
  compares it, which also depends on its Issue 3. That argument with a probability bound,
  or a binding input of a later version that encodes the whole authorization set with its
  elements and their profile IRIs in a deterministic order, closes this part. The filtered
  key table keeps its role of selecting the signing keys. Second, binding between entries with
  different in-proof hashes assumes that a cross-hash match is infeasible to find, which no
  analysis covers. An argument for that assumption, or an input of Compute Challenge that
  names the effective in-proof hash in a later version, closes this part. The collision
  resistance of SHA-256 and of Poseidon2 over BN254 behind codes H, Hq, H2 and H2q of
  Table 13 is likewise assumed, with the generic search costs as the only stated
  margins.
]

*Freshness.* `Verify` accepts a method proof any number of times, and the challenge store
of the main specification admits at most one acceptance (#msec("sec-alg-accept")).

*Possession.* Item 15 of #mreq("VCQ-MTH-5") has a conditional answer. The verifier service
draws the request's challenge at random, $h$ covers it, and the binding digest in the
proof challenge covers $h$. If that challenge is unpredictable, binding holds (Issue 3)
and soundness steps 1 and 3 hold (Issue 1), then whoever produced an accepted method proof
knew, for each masked view, a valid issuer signature and its messages while producing a
proof tied to this request. The method does not show which party received the challenge:
a helper given $h$ or the binding digest computes the proof challenge without the
challenge bytes. Who holds the base forms stays open as well: the producer can act with a
holder's help, a later presenter can forward the bytes, and the method binds no holder
key.

== Security by configuration, classical and quantum <sec-zkrdf-table>

Table 13 states, for each registered configuration (the row of Table 3 with each in-proof
hash of @sec-zkrdf-config), whether each property holds against the classical and the quantum adversary of the
main specification (#msec("sec-adversaries")). Only the rows of statement binding, of
the dataset commitment and of knowledge of issuer signatures, which rests on binding,
depend on the in-proof hash.

#compact[#table(
  columns: (3fr, 0.7fr, 0.7fr, 0.7fr, 0.7fr),
  table.header(
    [Property], table.cell(colspan: 4)[`zkrdf-bbs-sha256-v1`, in-proof hash],
    [], table.cell(colspan: 2)[`sha-256`], table.cell(colspan: 2)[`poseidon2-bn254`],
    [], [Classical], [Quantum], [Classical], [Quantum],
  ),
  [Issuer authenticity of every filled row (S1)], [A1], [Q], [A1], [Q],
  [`true` holds over the views: equal labels and intervals (S3)], [A2], [Q], [A2], [Q],
  [Statement binding], [B], [Bq], [B2], [B2q],
  [The dataset commitment fixes the masked views (S2)], [H], [Hq], [H2], [H2q],
  [The dataset commitment fixes the hidden terms, or hides the views], [N], [N], [N], [N],
  [Hiding of the withheld triples and the hidden terms], [Z], [Zq], [Z], [Zq],
  [Unlinkable presentations], [L], [L], [L], [L],
  [Knowledge of issuer signatures while a proof tied to the fresh request is produced
    (@sec-zkrdf-binding)], [P], [Q], [P], [Q],
)]

Table 13: security properties by configuration and adversary.

/ A1: Holds if BBS signatures as Issue Credential computes them are unforgeable and the
  issuers follow #rref("ZKRDF-29"), on steps 1 to 3 and 6 of @sec-zkrdf-soundness: the
  signatures, the labels, the terms, and the label and view checks of `Verify` steps 5 to 8.
  _Assumed_ (Issue 1).
/ P: Holds on steps 1 and 3 of @sec-zkrdf-soundness, with the unforgeability and the
  issuer premise of A1, on the conditions of the column's binding code, B or B2, and if
  the request's challenge is unpredictable. _Assumed_ (Issues 1 and 3).
/ A2: Holds on the conditions of A1 and on steps 4 and 5 of @sec-zkrdf-soundness, the
  openings of the digit commitments of an accepted range proof and the substitution of
  the hidden terms, if discrete logarithms in $G_1$ are infeasible,
  if SHA-256 behaves as a random function inside `hash_to_scalar`, and if the verifier
  component matches patterns as SPARQL 1.2 defines. _Assumed_ (Issue 1).
/ Q: Does not hold. Shor's algorithm #cite("SHOR-1997") computes discrete logarithms in
  the groups of the curve, which is _proved_. It gives an issuer's secret key from its
  public key and opens a commitment to any value. An acceptance recorded before such a
  computer existed keeps its meaning. A presentation verified afterwards, a stored one
  included, establishes nothing about the issuers.
/ H: Holds if SHA-256 #cite("FIPS180-4") is collision resistant, with a generic search of
  about $2^128$ evaluations. _Assumed_ (Issue 3).
/ Hq: As H with a smaller margin. The generic quantum search of #cite("BHT-1997") takes
  about $2^85$ oracle queries, the cost of one attack and no lower bound. _Assumed_
  (Issue 3).
/ B: Holds on the argument of @sec-zkrdf-binding if SHA-256 and `hash_to_scalar` are
  collision resistant and a cross-hash match is infeasible to find, except for the open
  part of `policy`. _Assumed_ (Issue 3).
/ Bq: As B with the margin of Hq. _Assumed_ (Issue 3). Under Q, acceptance establishes nothing about
  the credentials.
/ H2: Holds if Poseidon2 over BN254, applied to byte strings as the main specification
  defines it, is collision resistant. Its output is one field element of about 254 bits,
  so a generic search takes about $2^127$ evaluations, and the algebraic cryptanalysis of
  Poseidon2 #cite("POSEIDON2") is younger than that of SHA-256. _Assumed_ (Issue 3).
/ H2q: As H2 with a smaller margin. The generic quantum search of #cite("BHT-1997") takes
  about $2^84$ oracle queries, the cost of one attack and no lower bound. _Assumed_
  (Issue 3).
/ B2: As B, with Poseidon2 over BN254 in the place of SHA-256 for the binding digest and
  the dataset commitment, and SHA-256 inside Compute Challenge and for $h$. _Assumed_
  (Issue 3).
/ B2q: As B2 with the margins of Hq and H2q. _Assumed_ (Issue 3). Under Q, acceptance establishes
  nothing about the credentials.
/ N: Does not hold: `Commit` is an unsalted digest of values that the verifier receives,
  and its committed data leave out the hidden terms (#rref("ZKRDF-23")). _Assumed_
  (Issue 7), with this written argument as its rationale, until the vector of Issue 7 for
  two witnesses with equal committed data makes it _tested_.
/ Z: Expected to hold. _Assumed_ (Issue 4). A #dfn[simulator] reproduces the distribution of a proof from the statement and the disclosures of @sec-zkrdf-learns, the ordered array `view` with its label strings and the range key objects in `ranges` order. Published simulators exist for the proof of
  one BBS signature (#cite("TESSARO-ZHU"), Appendix B of the full version) and for the
  prepared branch of a digit proof #cite("CDS94"), each with a challenge and draws of its
  own, and none for the draws and the joint transcript of this method. The simulator for
  BBS also receives a random point with its multiple by the issuer's secret key. A valid
  signature `(A, e)` together with its message list `msgs` gives such a pair,
  `(A, B(msgs) - A * e)`, under the public parameters (#cite("BBS-SIGNATURES"), Section
  3.3.7), and multiplying both points by one fresh uniform nonzero scalar makes it a
  random sample. Neither the statement nor @sec-zkrdf-learns supplies it.
/ Zq: As Z, also for a stored method proof, since the expected hiding is statistical. The
  literature has no result for this construction against an adversary with quantum access
  to the hash. _Assumed_ (Issue 4).
/ L: Does not hold: values recur across presentations (@sec-zkrdf-correlation).
  _Assumed_ (Issue 6), with these values as the rationale.

#issue(4)[
  No simulator is written for a method proof. The published arguments behind code Z take
  an independent, uniform mask for each hidden value. This method shares one mask among
  the occurrences of a label and its range proofs, also where two labels hide one term,
  draws scalars from 1 to $r - 1$, draws
  again when a tested value is 0, and releases values of a prepared branch, which are
  never 0, beside values that can be 0. The simulator of #cite("TESSARO-ZHU") for one
  signature proof also takes a random point `U` with `U * SK`, for the issuer's secret key
  `SK`. The points `a` and `b` of every accepted signature proof satisfy the same
  relation, and the public key, an element of $G_2$, does not give such a pair. Simulation with that input is weaker than
  simulation from the statement and the disclosures of @sec-zkrdf-learns alone. A simulator for
  the whole method proof, with a bound on its statistical distance from a prover's output,
  closes this issue, together with either an argument that derives the pair from the
  declared disclosures or an account of the pair as leakage of each signature proof in
  @sec-zkrdf-learns and in code Z.
]

== Resource exhaustion <sec-zkrdf-limits>

A verifier component meets its bounds in this order, with the pairings last:

- the key table (`Supports`, before the request is sent);
- the bytes of the presentation, and so of the method proof (#msec("sec-alg-verify"),
  step 2, before `Verify`);
- the form of the method proof and the numbers of masked views, rows, hidden responses,
  range proofs and digits, before the decoding of points and the comparison of the
  canonical bytes (Parse);
- the root tests, the issuer test, the range keys and the exact numbers of hidden
  responses and digits for every view and range proof (`Verify`, steps 5 to 7);
- the prefix bound (`Verify`, step 8, and on the holder's side Build Input Dataset before
  a proof is computed).

The prefix bound limits every intermediate result of an evaluation over the masked graph
that joins the patterns in the order of the query text. A holder service bounds its search for a selection with
limits of its own.

== Keys, parameters and agility <sec-zkrdf-keys>

The policy of the stored request supplies the keys (#mreq("VCQ-STM-5")). A signature proof uses the key at the view's position, and the key table assigns that key its issuer and verification method IRI (#rref("ZKRDF-28")), from policy alone.

A verifier can withdraw a suite and all its configurations by omitting its `suite` value from requests (#msec("sec-sec-agility")). To withdraw a single configuration it omits entries pairing that suite with the particular in-proof hash. Changing the curve or ciphersuite hash takes a new suite row and new signatures. The in-proof hash is chosen per entry, so the same credentials serve either choice. Restoring the Q-coded properties requires a quantum-resistant signature scheme supporting the proofs, an open choice for a future suite.

#issue(5)[
  The prototype and this document use the same method IRI and parameters with different verifier behaviour (#mreq("VCQ-MTH-1")). @sec-zkrdf-status says how the differences are tracked. Before release the maintainer can bring the prototype into conformance or assign this specification `urn:sparq:vcq:method:zkrdf:v2`.
]

= Privacy Considerations <sec-zkrdf-privacy>

This section is non-normative.

The disclosures below apply to both in-proof hashes, with listed keys and disclosed mode. Table 13 assesses hiding and correlation against both adversaries.

== What the verifier learns <sec-zkrdf-learns>

Beyond the statement, a method proof discloses the ordered array `view`, every label string
included, and the range key objects in the order of `ranges`. From them the verifier
learns:

- every shown triple, and of every masked row the predicate and each shown term;
- of every credential used, its type triple and its issuer, with the root shown or
  hidden;
- the number of triples of each credential and the index of every filled row, which is
  the rank of its line among the lines of the credential;
- each key position, and so the issuer and the verification method;
- which placeholders have one label, and so which hidden terms are equal. Different
  labels mean different terms only in a selection whose labels `Derive` took from one map
  `labels` (@sec-zkrdf-dataset), and acceptance does not show that a prover used such a
  map;
- for each range key, that a hidden term is an integer or a date within the interval of a
  variable. With `=`, or an interval of one value, this is the value itself.

Under Choose Selection, a constant of a triple pattern, a predicate and a type of a filled
row are shown wherever they occur in a filled row, and a term that only a filter names
can stay hidden.

== What stays hidden <sec-zkrdf-hiding>

The aim is to hide the contents of withheld rows and the terms behind placeholders beyond the information in @sec-zkrdf-learns. In particular Layout hides the line message of each masked triple. With that message a verifier could fill in a guess, hash the completed line and test for equality. Issue 4 covers what the combined transcript might disclose.

== Correlation <sec-zkrdf-correlation>

In each method proof the points and responses of the proofs are computed anew. For a
newly generated selection the labels are drawn anew as well, and so, for a view with a
label, is the dataset commitment. Other values can
recur when the same credential is used, and two verifiers, or one verifier at two times,
can compare them:

- the length of the signed list, in every presentation of the credential;
- the indices of the filled rows, where two selections fill the same rows, which this
  mechanism adds to what the claims themselves disclose;
- the issuer and every shown term, among them the root's IRI, which a query that names
  it forces into view;
- the dataset commitment, when no filled row of any view has a placeholder and the views
  agree in rows, order, key positions and in-proof hash, withheld rows included.

The method therefore offers no unlinkability across presentations of one credential, also
with a hidden root: a credential with an unusual length or an unusual set of predicates
can be recognised. Such a value does not by itself show that one holder made the
presentations, since a presentation can be forwarded. An issuer
reduces the signal by issuing credentials of one type with one length.

#issue(6)[
  #link("https://www.w3.org/TR/2025/REC-vc-data-model-2.0-20250515/#zero-knowledge-proofs")[Section 5.7]
  of #cite("VC-DATA-MODEL-2.0") forbids authors of securing mechanisms to design them so
  that they leak information that would enable the verifier to correlate a holder across
  multiple presentations to different verifiers (#msec("sec-priv-correlation")). The
  length of a signed list, the indices of its filled rows and, for views without
  placeholders, the dataset commitment recur in presentations of one credential, so
  verifiers can link those presentations (@sec-zkrdf-correlation). Padding every list to one length removes the first value. A permutation fixed at
  issuance leaves the indices recurring, and hiding which positions a signature proof
  opens leaves the length and the commitment. A profile version that addresses each of
  these values, with a test of every recurring value of @sec-zkrdf-correlation, closes
  this issue.
]

#issue(9)[
  #link("https://www.w3.org/TR/2025/REC-vc-data-model-2.0-20250515/#securing-mechanism-specifications")[Section 5.13]
  of #cite("VC-DATA-MODEL-2.0") asks a securing mechanism specification for a verification
  algorithm whose interface receives a media type and input data and whose result has at
  least the items `verified`, `verifiedDocument` and `mediaType`. The profile of
  @sec-zkrdf-profile defines no media type for its base form and view form and no such
  algorithm. Both, with the steps of @sec-zkrdf-profile-steps as the basis of the
  algorithm, close this issue.
]

== The holder's choices <sec-zkrdf-choices>

The holder chooses among solutions and among credentials containing the same triple in step 4 of #msec("sec-alg-create"), and the holder service derives the selected views in step 6. The filled rows expose that choice. For the release decision under #mreq("VCQ-ALG-8"), the holder service shows the holder the actual masked views and the range keys with their intervals. The holder can then see, for example, when an interval identifies a single date. The choice among eligible methods also affects exposure (#mreq("VCQ-ALG-15")).

== Third parties <sec-zkrdf-third>

`Verify` uses the keys in the stored request and performs all checks locally. An operator running the holder service for the holder sees the base forms. Filled rows can also disclose claims about other people (#msec("sec-priv-third")).

#counter(heading).update(0)
#set heading(numbering: "A.", supplement: [Appendix])

= Test vectors <sec-zkrdf-vectors>

This section is non-normative.

#issue(7)[
  Publication of test vectors under #mreq("VCQ-MTH-7") is open. For each configuration the planned set covers every operation and includes the following material.

  - Fixed issuer keys, random draws and labels, signed lists, messages, base forms and view forms.
  - A JSON-LD request, entry, canonical request N-Quads and request digest. Include cases for both spellings of the SHA-256 choice.
  - An accepted exchange with every intermediate value, including the selection, key table, input dataset in N-Quads, intervals, canonical result, statement, commitment, binding digest, transcripts, challenge, responses, method proof bytes, presentation and expected service result.
  - Failing inputs for each fallible step of `Derive`, `Order`, `Prove`, `Verify`, Parse, `Supports` and `EstablishKey`, each limit in Table 8 and each condition of well-formedness. Include witnesses for R1 and R2 and the expected refusal, a method proof that differs from an accepted one only in the Boolean of `result`, and a count of hidden responses that fails only for the last view. For inputs that reach `Prove` and for inputs of Create, record the first error and whether `decide` is called.
  - For Create, one credential with its root rows on a separate root and the claims `ex:s ex:p 7` and `ex:s ex:q 8`, an ASK with the 17 patterns `ex:s ?p1 ?o1` to `ex:s ?p17 ?o17`, each with fresh variables, followed by `ex:s ex:p ?v` and `FILTER (?v > 3)`, and a plan that fills both claims and the root rows, shows `ex:s`, hides `7` and has no range key. The expected first error is `BOUND_EXCEEDED_ERROR` of Build Input Dataset. With one initial pattern in the place of the 17 it is `RESULT_NOT_PROVABLE_ERROR` of step 8. In neither case is `decide` called.
  - A direct call of `Prove` with a witness whose labels are shorter than 32 digits, which `Prove` keeps (#rref("ZKRDF-13")), and one with the two labels for one term of Issue 8, for which `Prove` draws two masks.
  - A view at the key position of a key that the request lists for issuer B alone, whose credential is signed under that key and names issuer A: a direct call of `Prove` fails with `PROOF_CREATION_ERROR` in step 3, and Create fails with `CREDENTIAL_NOT_ADMITTED_ERROR` of Build Input Dataset. With a credential that names issuer B, a direct call of `Prove` returns a method proof.
  - A direct call of `Prove` for `ASK { ?s <urn:missing> ?o }` with the claimed result `true` over one admitted view that has no predicate `urn:missing`: `PROOF_CREATION_ERROR` in step 3. As control, a true ASK whose view hides a matching object constant: `RESULT_NOT_PROVABLE_ERROR` in step 4 (R2). As R1 controls, `FILTER (?v > 3)` on the sole object `"4.2"^^xsd:decimal`: refusal in step 4; on `"2.2"^^xsd:decimal`: failure in step 3.
  - A direct call of `Prove` for the mixed view of Issue 8 with the last pattern `ex:s ex:q 7`: one solution per prefix over the masked graph, beyond row 4 of Table 8 at the 17th prefix over the views, a true ASK over the views, and refusal in step 4 (R2).
  - The integers $-2^63 - 1$ and $2^63$ as a filter constant (`Supports` fails), in a graph for issuance (Issue Credential fails) and in a base form (the base-form steps fail), with $-2^63$ and $2^63 - 1$ as accepted controls.
  - A signed list with the IRIs `<https://example.org/é>` and `<https://example.org/z>`, in the order of their lines, with base forms shown as JSON source. The base-form steps accept `<https://example.org/é>` and `<https://example.org/\u00E9>` inside `triples` for the same line, since JSON parsing decodes the escape (#cite("RFC8259"), Section 7), and reject `<https://example.org/\\u00E9>`, which leaves an N-Triples escape in the decoded string.
  - The two orders of the range keys of the two-label example of Issue 8, both accepted, whose method proofs begin `ranges` with different keys.
  - Two witnesses whose credentials differ in a hidden term and whose masked views, labels included, are equal, with equal dataset commitments and the recomputation of $k$ from the received masked views alone (code N of Table 13).
  - A differential test comparing matches and answers to SPARQL 1.2 evaluation with the main specification's date comparisons.

  Publishing the vectors with their expected outcomes and running the tests would support the assurance _tested_ for the covered cases. Issues 1, 3 and 4 require separate arguments.
]

The prototype tests at `93c687c` draw keys and scalars at run time. The fixed-input test `draft_sha256_known_answers` exercises the standard BBS byte interface. The profile-specific interface identifier and RDF messages remain to be covered by fixed inputs.

= Implementation status <sec-zkrdf-status>

This section is non-normative. It describes the sparq repository at commit `93c687c` on
13 December 2026, together with the work that #msec("sec-method-specs") names for all
sparq implementations. The prototype has two entry points, and both
use local forms of the request and the presentation. The crate computes the messages, the
signature parameters, the proofs, the proof challenge and the dataset commitment as this
document does, and the adapter offers the entry of @sec-zkrdf-entry. The code implements
only the SHA-256 value of the in-proof hash.

#table(
  columns: (1.3fr, 3.6fr),
  table.header[Entry point][Capabilities],
  [`crates/sparq-zkrdf`], [`issue`, `prove` and `verify`, with its own request of a query,
    a list of keys, a domain, a 32-byte challenge and two bounds. Issues over ground graphs
    whose `xsd:integer` and `xsd:date` literals are comparable, keeps the base form in
    memory, and proves ranges for compared variables.],
  [`proof-methods/answers`], [The adapter that offers the crate under the method IRI, with
    a local RDF form of the request that names a suite for each key and a key table from
    the keys that its request marks for this method.],
)

Table 14: the two entry points of the prototype.

The code does not yet meet every requirement of this draft. The sparq project records each
place where the code differs from this draft as an implementation task, named by the
requirement identifiers of this document.

= Requirement index <sec-zkrdf-req-index>

The classes are those of @sec-zkrdf-conformance, and "the issuer" is the party of
#rref("ZKRDF-29"). ZKRDF-18, ZKRDF-26 and ZKRDF-27 belonged
to the first draft and are retired.

#table(
  columns: (0.8fr, 3.4fr, 0.7fr, 1.3fr),
  table.header[Identifier][Subject][Binds][Section],
  [ZKRDF-1], [Permitted prover outputs and failures], [P], [@sec-zkrdf-conformance],
  [ZKRDF-2], [Verifier outputs and failures], [V],
    [@sec-zkrdf-conformance],
  [ZKRDF-3], [Issuer component output and failure], [I],
    [@sec-zkrdf-conformance],
  [ZKRDF-4], [Query fragment and interval computation], [V], [@sec-zkrdf-queries],
  [ZKRDF-5], [Result kind for disclosed mode], [V], [@sec-zkrdf-intervals],
  [ZKRDF-6], [Counted solutions and label preservation], [V], [@sec-zkrdf-intervals],
  [ZKRDF-7], [Issuer public key and Multikey encoding], [I, P, V], [@sec-zkrdf-suites],
  [ZKRDF-8], [Key table selection and order], [P, V], [@sec-zkrdf-suites],
  [ZKRDF-9], [Empty verification key], [E], [@sec-zkrdf-entry],
  [ZKRDF-10], [Parameter object and hash default], [E], [@sec-zkrdf-entry],
  [ZKRDF-11], [Request limits], [P, V], [@sec-zkrdf-entry],
  [ZKRDF-12], [Canonical method proof bytes], [MP, V], [@sec-zkrdf-proof],
  [ZKRDF-13], [Label syntax and random assignment], [MP, P], [@sec-zkrdf-proof],
  [ZKRDF-14], [Random scalar draws], [P], [@sec-zkrdf-notation],
  [ZKRDF-15], [Graph admitted for issuance], [I], [@sec-zkrdf-profile],
  [ZKRDF-16], [BBS parameters and validity equation], [I, P, V], [@sec-zkrdf-bbs],
  [ZKRDF-17], [Reading the base and view forms], [I, P], [@sec-zkrdf-profile-steps],
  [ZKRDF-19], [Order of views and signature proofs], [P], [@sec-zkrdf-dataset],
  [ZKRDF-20], [Permitted selections], [P], [@sec-zkrdf-dataset],
  [ZKRDF-21], [Well-formedness of returned masked views], [P], [@sec-zkrdf-dataset],
  [ZKRDF-22], [Recommended selection], [P], [@sec-zkrdf-dataset],
  [ZKRDF-23], [Dataset commitment], [P, V], [@sec-zkrdf-commit],
  [ZKRDF-24], [Source of binding digest inputs], [P, V], [@sec-zkrdf-statement],
  [ZKRDF-25], [Common proof challenge], [MP, P, V], [@sec-zkrdf-challenge],
  [ZKRDF-28], [Key table size, validity and distinctness], [V], [@sec-zkrdf-suites],
  [ZKRDF-29], [Lists signed under the profile], [The issuer],
    [@sec-zkrdf-profile],
  [ZKRDF-30], [Refusal of unregistered suites], [V], [@sec-zkrdf-config],
  [ZKRDF-31], [Refusal in the absence of a counted solution], [P], [@sec-zkrdf-intervals],
  [ZKRDF-32], [One view at most per issuer], [P, V], [@sec-zkrdf-dataset],
  [ZKRDF-33], [Effective hash for the two digests], [P, V], [@sec-zkrdf-config],
)

Table 15: the requirements of this specification.

= Revision history <sec-zkrdf-revisions>

This section is non-normative.

*14 December 2026.* First version as a proof method specification for #cite("ZKSPARQL-ANSWERS"). The method previously appeared as a row in an informative implementation companion.

#set heading(numbering: none)

= References <sec-zkrdf-refs>

== Normative references <sec-zkrdf-refs-normative>

#references((
  ("BBS-SIGNATURES", [Looker, T.; Kalos, V.; Whitehead, A.; Lodder, M.; Bernstein, G.
    #emph[The BBS Signature Scheme]. IRTF Internet-Draft
    `draft-irtf-cfrg-bbs-signatures-15`, work in progress.
    https://datatracker.ietf.org/doc/html/draft-irtf-cfrg-bbs-signatures-15.]),
  ("CID", [Sporny, M.; Jones, M. B. (eds). #emph[Controlled Identifiers v1.0]. W3C
    Recommendation, 15 May 2025. https://www.w3.org/TR/2025/REC-cid-1.0-20250515/.]),
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
  ("RDF12-CONCEPTS", [Kellogg, G.; Hartig, O.; Champin, P.-A.; Seaborne, A. (eds).
    #emph[RDF 1.2 Concepts and Abstract Data Model]. W3C Candidate Recommendation Snapshot,
    7 April 2026. https://www.w3.org/TR/2026/CR-rdf12-concepts-20260407/.]),
  ("RDF12-N-TRIPLES", [Kellogg, G.; Tomaszuk, D. (eds). #emph[RDF 1.2 N-Triples]. W3C
    Working Draft, 22 November 2026.
    https://www.w3.org/TR/2026/WD-rdf12-n-triples-20261122/.]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997. https://www.rfc-editor.org/rfc/rfc2119.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174.]),
  ("RFC8259", [Bray, T. (ed). #emph[The JavaScript Object Notation (JSON) Data Interchange
    Format]. RFC 8259, IETF, December 2017. https://www.rfc-editor.org/rfc/rfc8259.]),
  ("RFC8785", [Rundgren, A.; Jordan, B.; Erdtman, S. #emph[JSON Canonicalization Scheme
    (JCS)]. RFC 8785, June 2020. https://www.rfc-editor.org/rfc/rfc8785.]),
  ("RFC9380", [Faz-Hernandez, A.; Scott, S.; Sullivan, N.; Wahby, R. S.; Wood, C. A.
    #emph[Hashing to Elliptic Curves]. RFC 9380, IRTF, August 2023.
    https://www.rfc-editor.org/rfc/rfc9380.]),
  ("SPARQL12-QUERY", [Hartig, O.; Seaborne, A.; Taelman, R.; Williams, G.; Pellissier Tanon, T.
    (eds). #emph[SPARQL 1.2 Query Language]. W3C Working Draft, 8 October 2026.
    https://www.w3.org/TR/2026/WD-sparql12-query-20261008/.]),
  ("XMLSCHEMA11-2", [Peterson, D.; Gao, S.; Malhotra, A.; Sperberg-McQueen, C. M.;
    Thompson, H. S. (eds). #emph[W3C XML Schema Definition Language (XSD) 1.1 Part 2:
    Datatypes]. W3C Recommendation, 5 April 2012.
    https://www.w3.org/TR/2012/REC-xmlschema11-2-20120405/.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 2026. Published on this site as
    `zk-merkle-cryptosuite`.]),
  ("ZKSPARQL-ANSWERS", [The sparq project. #emph[SPARQL Query Answers over Verifiable
    Credentials]. Unofficial Proposal Draft, 14 December 2026. Published on this site as
    `zksparql-answers`.]),
))

== Informative references <sec-zkrdf-refs-informative>

#references((
  ("BHT-1997", [Brassard, G.; Høyer, P.; Tapp, A. #emph[Quantum Cryptanalysis of Hash and
    Claw-Free Functions]. ACM SIGACT News 28(2), 1997.
    https://doi.org/10.1145/261342.261346.]),
  ("CDS94", [Cramer, R.; Damgård, I.; Schoenmakers, B. #emph[Proofs of partial knowledge and
    simplified design of witness hiding protocols]. CRYPTO 1994, LNCS 839, Springer.
    https://doi.org/10.1007/3-540-48658-5_19.]),
  ("POSEIDON2", [Grassi, L.; Khovratovich, D.; Schofnegger, M. #emph[Poseidon2: A Faster
    Version of the Poseidon Hash Function]. AFRICACRYPT 2023.
    https://doi.org/10.1007/978-3-031-37679-5_8.]),
  ("SHOR-1997", [Shor, P. W. #emph[Polynomial-Time Algorithms for Prime Factorization and
    Discrete Logarithms on a Quantum Computer]. SIAM Journal on Computing 26(5), 1997.
    https://doi.org/10.1137/S0097539795293172.]),
  ("TESSARO-ZHU", [Tessaro, S.; Zhu, C. #emph[Revisiting BBS signatures]. EUROCRYPT 2023,
    LNCS 14008, Springer. https://doi.org/10.1007/978-3-031-30589-4_24. Full version:
    Cryptology ePrint Archive, Paper 2023/275. https://eprint.iacr.org/2023/275.]),
  ("VC-DATA-MODEL-2.0", [Sporny, M.; Thibodeau Jr, T.; Herman, I.; Cohen, G.; Jones, M. B.
    (eds). #emph[Verifiable Credentials Data Model v2.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-data-model-2.0-20250515/.]),
  ("VC-DI-BBS", [Bernstein, G.; Sporny, M. (eds). #emph[Data Integrity BBS Cryptosuites
    v1.0]. W3C Candidate Recommendation Draft, 10 September 2026.
    https://www.w3.org/TR/2026/CRD-vc-di-bbs-20260910/.]),
  ("VC-DI-ECDSA", [Sporny, M.; Longley, D.; Bernstein, G. (eds). #emph[Data Integrity ECDSA
    Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-ecdsa-20250515/.]),
  ("ZKRDF", [Braun, C. H.-J.; Wright, J.; Käfer, T. #emph[Proving Soundness of SPARQL Query
    Results Using Selective Disclosure of RDF Datasets and Zero-Knowledge Proofs]. ESWC 2026,
    LNCS 16549, pp. 297–318, Springer, 2026. https://doi.org/10.1007/978-3-032-25156-5_16.]),
  ("ZKRDF-SEM", [Braun, C. H.-J.; Käfer, T. #emph[RDF-Based Semantics for Selective
    Disclosure and Zero-Knowledge Proofs on Verifiable Credentials]. ESWC 2025, LNCS 15718,
    Springer, 2025. https://doi.org/10.1007/978-3-031-94575-5_21.]),
))
