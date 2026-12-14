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
that it defines has no published security proof, and seven open issues are marked in the
text as "Issue" with a number.

The sparq repository holds a prototype under `crates/sparq-zkrdf` and
`proof-methods/answers` that uses the method IRI of this document and predates this text.
@sec-zkrdf-status lists where it differs from this document (Issue 5).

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
credential about the same subject. The verifier receives two lists of triples, the first
from the licence and the second from the employment credential, with the prefixes `rdf:`
and `cred:` of @sec-zkrdf-terms:

```
_:a rdf:type cred:VerifiableCredential .     _:e rdf:type cred:VerifiableCredential .
_:a cred:issuer <https://dmv.example/> .     _:e cred:issuer <https://acme.example/> .
_:b ex:born _:c .                            _:b ex:employer <https://acme.example/> .
```

The blank nodes are labels that the holder made up, and a label has the whole presentation
as its scope: `_:b` is one blank node in both lists. The proof is designed to show that
one term, hidden behind `_:b`, is the subject of both claims, and that the date behind
`_:c` lies before 13 December 2008. The verifier sees neither that term nor the date. The
first two rows of each list name a credential and its issuer.

*One signed number per term.* A BBS signature #cite("BBS-SIGNATURES") is one short
signature over an ordered list of numbers, called messages. Whoever has the signature and
all its messages can compute a _signature proof_, which discloses chosen messages and is
designed to convince a verifier that the issuer's key signed a list with these messages at
these positions. The holder computes it anew for each presentation, from a re-randomized
form of the signature. With one message for a triple and one for each of its terms, a
triple can be shown whole, be withheld, or be shown with its subject or object hidden.

*A hash in the place of the verifier's question.* In a proof of knowledge of a secret
number $m$, the prover first sends a value that fixes a random number $t$ of its choice,
the mask. The verifier asks a random number $c$, and the prover answers with the response
$t + m c$, which the verifier checks against the first value. One response tells nothing
about $m$, because $t$ is random. The argument for knowledge is a thought experiment:
whoever could run the prover twice from one first value, with two numbers $c$ and $c'$,
could compute $m$ from the two responses $z$ and $z'$ as $(z - z') slash (c - c')$. In
this method the proof challenge $c$ is a hash of the first values of all proofs of a
presentation, of the request and of the public values that @sec-zkrdf-challenge lists, so
the holder computes it alone, once its first values are fixed. Whether the thought
experiment carries over to all proofs under this one hash is Issue 1.

*Equal hidden terms.* A signature proof has one mask and one response for each hidden
message. It carries three points of the
curve. From them, the responses and $c$, the verifier computes two further points, one of
which combines the masks of all hidden messages of the credential, and requires that the
hash over these points gives $c$ again. A holder that uses one mask for two hidden messages
with equal values sends two equal responses, and the verifier requires equal responses for
equal labels. In Example 1, `_:b` hides the subject message of the `ex:born` row in one
credential and of the `ex:employer` row in the other, and their responses are equal. That equal
responses under one challenge establish equal messages is the aim of the design, and
Issue 1 says what its proof still needs.

*Intervals for hidden numbers.* The issuer signs an integer or a date as a number that
grows with its value, shifted by a constant so that it is positive. To show that a hidden
number $m$ lies between two limits, the holder shows that $m$ minus the lower limit and the
upper limit minus $m$ can each be written with $w$ binary digits, where $w$ is the number
of digits of the difference of the limits. For each digit the holder sends a commitment, a
point that fixes the digit and hides it, and a proof that the point opens as 0 or as 1.
That proof has two branches, one for each value. The branch of the digit's value takes
an opening of the point. The holder prepares the other branch backwards, from a challenge
and a response of its choice to the first value that fits them, and it can do so for one
branch only, because the two branch challenges have to add up to $c$. The weighted sum of the
digit commitments is a commitment to the difference, and one further response ties it to
the mask of $m$ in the signature proof.

#table(
  columns: (1.3fr, 1.6fr, 1.6fr),
  table.header[Proof][Made by, from][Verified by],
  [The BBS signature of a credential], [The issuer, from the graph], [The holder service,
    with the profile of @sec-zkrdf-profile],
  [Method proof: the shown triples, one signature proof for each credential and the
    range proofs], [The holder, from the signatures and their messages], [`Verify` of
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
credential root, issuer record, authorization set, view, input dataset, contained result,
proof method entry (shortened to _entry_), request digest, dataset commitment, statement,
witness and in-proof hash (#msec("sec-in-proof-hash")), and the prefixes `cred:`, `vcq:`,
`rdf:` and `xsd:`.

/ #dfn[configuration]: The pair of a row of the suite table, Table 3, which gives the BBS
  ciphersuite under which the credentials of a method proof are signed with the values that
  this method derives from it, and an in-proof hash that @sec-zkrdf-config lists. The entry
  names both (#rref("ZKRDF-10")).
/ #dfn[ground triple]: An RDF triple #cite("RDF12-CONCEPTS") whose subject is an IRI, whose
  predicate is an IRI and whose object is an IRI or a literal without a base direction. A
  #dfn[ground graph] is a set of ground triples.
/ #dfn[line]: The text of one ground triple in canonical N-Triples
  #cite("RDF12-N-TRIPLES"), ending in a line feed (@sec-zkrdf-messages).
/ #dfn[signed list]: The triples of a ground graph in ascending order of their lines. The
  #dfn[index] of a triple is its position in the signed list, counted from 0.
/ #dfn[comparable literal]: A literal with the datatype `xsd:integer` or `xsd:date` in a
  lexical form of @sec-zkrdf-numeric. Its #dfn[kind] is integer or date, and its
  #dfn[value] is an integer.
/ #dfn[scalar]: An integer from 0 to $r - 1$, where $r$ is the prime order of the groups
  of the configuration. Scalars are added and multiplied modulo $r$.
/ #dfn[point]: An element of $bb(G)_1$, the first of the two groups of the configuration.
  A public key is an element of the second group, $bb(G)_2$.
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
/ #dfn[view form]: A base form together with a masked view of it and the range keys of
  that view's labels, which the holder keeps (@sec-zkrdf-profile).
/ #dfn[masked graph]: The RDF graph of all filled rows of the masked views of one method
  proof. Its blank nodes are the placeholders.
/ #dfn[mask]: A random scalar that the holder draws for a scalar that it hides.
/ #dfn[proof challenge]: The scalar $c$ of a method proof, a hash over the values that the
  proofs fix first and over the public values of the presentation (@sec-zkrdf-challenge).
/ #dfn[response]: The scalar $t + m c$ for a hidden scalar $m$ and its mask $t$, or a
  scalar of the same linear form that an algorithm names.
/ #dfn[signature proof]: For one masked view, three points, one response for each message
  that the masked view hides and three further responses (@sec-zkrdf-sigproof).
/ #dfn[interval]: For a variable of the query, a kind and two integers `lo` and `hi`,
  computed from the filters (@sec-zkrdf-intervals). A variable with an interval is a
  #dfn[compared variable].
/ #dfn[range key], #dfn[range proof]: A pair of a placeholder's label and a compared
  variable, and the proof that the term behind the placeholder is a comparable literal of
  the interval's kind with a value from `lo` to `hi` (@sec-zkrdf-range).
/ #dfn[transcript]: The byte string that one signature proof or one range proof contributes
  to the proof challenge.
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
the algorithm of @sec-zkrdf-algorithms returns for that input under some permitted draw or
choice, or fail as the algorithm fails. A method proof that it returns #strong[MUST] be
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
    graph.], [@sec-zkrdf-prove],
  [#decl("3")], [Who can verify], [Anyone who has the stored request, the statement and the
    method proof. The holder produces the method proof alone.], [@sec-zkrdf-verify],
  [#decl("4")], [Queries], [Table 4: ASK over one basic graph pattern with comparisons of
    variables with integer and date constants, in SPARQL 1.2. Refused cases: R1 and R2.],
    [@sec-zkrdf-queries],
  [#decl("5")], [Result kind], [Contained result in disclosed mode, with the result `true`],
    [@sec-zkrdf-queries],
  [#decl("6")], [What the verifier has to trust], [@sec-zkrdf-trust and Table 13],
    [@sec-zkrdf-trust],
  [#decl("7")], [What the verifier learns], [Every filled row with its index, the length of every signed list,
    every key position, which placeholders are equal, and the range keys],
    [@sec-zkrdf-learns],
  [#decl("8a")], [Compatibility table], [Table 6. The profile reads N-Triples lines, so the
    method holds no context copies.], [@sec-zkrdf-suites],
  [#decl("8b")], [Dataset], [Views, in the holder's order. Graph names are `g0`, `g1` and so
    on. A query reads the default graph. At most one view per issuer, on both sides
    (#rref("ZKRDF-32")).], [@sec-zkrdf-dataset],
  [#decl("8c")], [Issuer policy and signature mode], [Listed keys, disclosed mode.
    `DecodeTrustList` fails for every input.], [@sec-zkrdf-suites],
  [#decl("8d")], [Credential checks, status snapshot], [`Supports` fails for a request with
    a credential check, so the method defines no snapshot digest.], [@sec-zkrdf-supports],
  [#decl("8e")], [Request limits], [Table 8, fixed by the method version],
    [@sec-zkrdf-entry],
  [#decl("9")], [`verificationKey` and `parameters`], [The empty byte string, and the object
    of Table 7, which names the configuration. `EstablishKey` compares both.],
    [@sec-zkrdf-entry],
  [#decl("10")], [Fixed choices among permitted results], [The supported queries permit one
    result that the method proves, `true`.], [@sec-zkrdf-queries],
  [#decl("11")], [Public inputs and binding], [The inputs of Compute Challenge, in its
    order: the transcripts, then the binding digest, the dataset commitment, the result
    constant and the range keys. Table 12.], [@sec-zkrdf-statement],
  [#decl("12")], [Dataset commitment], [The in-proof hash over the serialization of the
    masked views, without a salt. It covers views and fixes what the verifier receives (Issue 3).],
    [@sec-zkrdf-commit],
  [#decl("13")], [`proofValue`], [A JSON text with seven members, of at most
    `maxPresentationBytes` bytes], [@sec-zkrdf-proof],
  [#decl("14")], [Issuance link], [The signature proof ties the messages of every filled
    row to the issuer's signature at the row's positions.], [@sec-zkrdf-link],
  [#decl("15")], [Possession after the request was created], [Knowledge of the signatures by the
    party that computed the method proof, on the conditions of @sec-zkrdf-binding],
    [@sec-zkrdf-binding],
  [#decl("16")], [Entry points], [One: `Verify` with the stored request. Table 14 describes
    the prototype.], [@sec-zkrdf-status],
  [#decl("17")], [Soundness and completeness], [Written arguments with an assurance for
    each step. Every step is _assumed_ (Issue 1).],
    [@sec-zkrdf-soundness],
  [#decl("18")], [Limits before expensive work], [Table 8, with the place of each test],
    [@sec-zkrdf-limits],
  [], [Test vectors], [None yet (Issue 7)], [@sec-zkrdf-vectors],
)

Table 2: the declaration of the method.

== Configurations <sec-zkrdf-config>

An entry names its configuration in its `parameters` (#rref("ZKRDF-10")): a row of the
suite table, Table 3, by the member `suite`, and its effective in-proof hash
(#mreq("VCQ-HASH-2")) by the member `inProofHash`. Every credential of a method proof is
signed under the ciphersuite of that row.

#compact[#table(
  columns: (1.1fr, 1.2fr, 1.3fr, 1.7fr, 1.5fr, 0.9fr),
  table.header[`suite`][Curve][Hash][Interface identifier `API`][Issuance profile, and
    `HEADER`][Issuer key, as a Multikey],
  [`zkrdf-bbs-sha256-v1`], [BLS12-381, with the groups, the pairing and the encodings of
    the ciphersuite BLS12-381-SHA-256 of #cite("BBS-SIGNATURES")], [SHA-256, expanded with
    `expand_message_xmd` #cite("RFC9380")],
    [`BBS_BLS12381G1_XMD:SHA-256_SSWU_RO_ZKRDF_V1_`],
    [`urn:sparq:vcq:zkrdf:ground-statements:v1`, whose ASCII bytes are `HEADER`],
    [An element of $bb(G)_2$ under the Multikey header `0xeb 0x01` (#rref("ZKRDF-7"))],
)]

Table 3: the suite table, with the registered values of `suite`.

The algorithms of @sec-zkrdf-algorithms read a configuration through the names of
@sec-zkrdf-notation alone. A configuration supplies:

- two groups $bb(G)_1$ and $bb(G)_2$ of one prime order $r$ with a pairing, their
  generators and the point `P1`;
- the encodings `ser` of a scalar, of a point and of a public key, each with a fixed
  length and one encoding for each value, and the Multikey header of a public key;
- `hash_to_scalar`, with the length to which it expands, `hash_to_curve_g1` and
  `create_generators`, over its hash;
- the strings `API` and `HEADER`, the IRI of its issuance profile, which selects the row
  for a credential, and the domain separation tag of the point `H`;
- the in-proof hash, through the name `iph`.

The in-proof hash is one of these two values of the registry of the main specification
(#msec("sec-in-proof-hash")), with SHA-256 as the default:

/ `urn:sparq:vcq:hash:sha-256`: SHA-256 #cite("FIPS180-4"). The member `inProofHash` holds this
  identifier or is absent from `parameters`.
/ `urn:sparq:vcq:hash:poseidon2-bn254`: Poseidon2 over the scalar field of the curve BN254,
  applied to a byte string as the main specification defines it, with an output of 32
  bytes. The member `inProofHash` holds this identifier.

#rid("ZKRDF-33")
The in-proof hash computes two digests, the dataset commitment (`Commit`,
#rref("ZKRDF-23")) and the binding digest (#rref("ZKRDF-24")), each with the same input
under either value (#mreq("VCQ-HASH-1")). A prover and a verifier component #strong[MUST]
compute both with the effective in-proof hash of the entry.

The other hashes are fixed elsewhere. The SHA-256 digest of `public` in Compute Challenge
is part of the transcript of #rref("ZKRDF-25"), which the method version fixes.
`hash_to_scalar`, which maps the transcripts and that digest to the proof challenge, the
Messages (@sec-zkrdf-messages), the generators of #rref("ZKRDF-16") and the point `H`
belong to the ciphersuite of the row of Table 3 #cite("BBS-SIGNATURES"). The request digest
$h$ is SHA-256 by #mreq("VCQ-DOC-9"). Poseidon2 over
BN254 serves a deployment that checks the dataset commitment or the binding digest later
inside a circuit over BN254, where Poseidon2 is the cheaper hash. A verifier component
computes both digests natively, which costs little under either value.

The proof binds the in-proof hash through the request digest (#mreq("VCQ-HASH-2")). The
entry, with the member `inProofHash` or its absence, is part of the request, so the
request digest $h$ covers it (#msec("sec-alg-digest")). $h$ is a member of the input of the binding digest, and the
binding digest is the first element of `public` in Compute Challenge, so it enters the
proof challenge (#rref("ZKRDF-25")). The verifier computes the binding digest and the
dataset commitment with the effective in-proof hash of the entry, and a method proof
computed under the other value fails the comparisons of steps 3 and 4 of `Verify`, unless
it carries a cross-hash match for each of the two digests (@sec-zkrdf-binding).

Every other encoding is a constant of the method version. A later version of this
specification adds a row with a new `suite` value once the following is shown for it,
each point with an assurance of #mreq("VCQ-MTH-6"). Existing rows, and what a verifier
checks under them, stay unchanged (#mreq("VCQ-MTH-1")).

- BBS signatures of its ciphersuite, as Issue Credential computes them, are unforgeable
  under chosen-message attack.
- The composition of this document is knowledge sound over its groups and hash, hides
  what @sec-zkrdf-learns leaves out, and binds the statement (@sec-zkrdf-binding).
- Computing discrete logarithms in $bb(G)_1$ is infeasible. `BP1`, `P1`, `H` and the
  generators of #rref("ZKRDF-16") are other than the identity and are outputs of a hash
  or fixed by the ciphersuite, so that no party is expected to know a relation among them.
- $2^66 slash r$, the chance that one hash value lies in a range of `Encode`
  (@sec-zkrdf-messages), is below $2^(-128)$.
- Its columns of Table 13 are stated for both adversaries.

@sec-zkrdf-trust and Table 13 state these points for `zkrdf-bbs-sha256-v1`, with the open
parts marked as issues. The
ciphersuite BLS12-381-SHAKE-256 of #cite("BBS-SIGNATURES") is a candidate for a further
row.

#rid("ZKRDF-30")
`Supports` #strong[MUST] fail for an entry whose `suite` value is outside Table 3, and
this specification makes no claim about such a value.

== Supported queries and results <sec-zkrdf-queries>

#rid("ZKRDF-4")
`Supports` (@sec-zkrdf-supports) #strong[MUST] return ok for a query only when the query is
built from the constructs of Table 4 alone and Compute Intervals (@sec-zkrdf-intervals)
returns intervals for it.

#table(
  columns: (1fr, 3.2fr),
  table.header[Part of the query][Supported],
  [Query form], [ASK],
  [`WHERE` clause], [One group graph pattern that contains one or more triple patterns and
    any number of `FILTER` elements. It reads the default graph.],
  [Triple patterns], [Each position holds an IRI, a literal without a base direction, or a
    variable, as the SPARQL grammar admits them at that position. Prefixed names, relative
    IRIs under a `BASE` declaration and the keyword `a` are read as the IRIs they stand
    for.],
  [`FILTER` expressions], [A comparison, or comparisons joined by `&&`, with parentheses. A
    comparison has a variable on one side, a constant on the other and one of the operators
    `<`, `<=`, `=`, `>=`, `>`. Every variable of a filter occurs in a triple pattern.],
  [Constants of filters], [A comparable literal: an integer literal in the short form of
    the grammar, such as `18` or `-5`, or a typed literal such as `"18"^^xsd:integer` or
    `"2008-12-13"^^xsd:date`, in each case with a lexical form that Table 5 admits],
  [Entailment], [Simple entailment (#mreq("VCQ-REQ-4"))],
)

Table 4: the queries that the method supports, as SPARQL 1.2 #cite("SPARQL12-QUERY").

=== Comparable literals <sec-zkrdf-numeric>

#table(
  columns: (0.7fr, 2.6fr, 1.5fr),
  table.header[Kind][Lexical form][Value],
  [integer], [Datatype `xsd:integer`, in the canonical form of #cite("XMLSCHEMA11-2"): `0`,
    or decimal digits of which the first is other than `0`, with or without a leading `-`. The
    value lies from $-2^63$ to $2^63 - 1$.], [The integer],
  [date], [Datatype `xsd:date`: exactly ten characters `YYYY-MM-DD` that name a day of the
    proleptic Gregorian calendar in the years 0001 to 9999, without a time zone], [The
    number of days from 1970-01-01 to the day, negative for an earlier day],
)

Table 5: comparable literals.

Two comparable literals of one kind compare as their values do. For integers this is the
numeric comparison of SPARQL 1.2. For dates it is the comparison of Definition 2 of the
main specification (#msec("sec-answers")), under which two dates without a time zone
compare as their days do.

=== Intervals <sec-zkrdf-intervals>

*Compute Intervals.* Input: `query`. Output: `intervals`, a map from variables to triples
(`kind`, `lo`, `hi`), or a failure. The integers of this algorithm are unbounded.

+ Let `intervals` be empty. For each comparison of each filter:
  + Let `v` be its variable and (`kind`, `x`) the kind and the value of its constant. If
    the constant is on the left, mirror the operator, so that the comparison reads
    `v op x`.
  + If `intervals` has no entry for `v`, add (`kind`, $-2^63$, $2^63 - 1$). If the entry
    has another kind, fail.
  + For `>`: if `x` is $2^63 - 1$, fail; otherwise set `lo` to the larger of `lo` and
    `x + 1`. For `<`: if `x` is $-2^63$, fail; otherwise set `hi` to the smaller of `hi`
    and `x - 1`. For `>=` set `lo` to the larger of `lo` and `x`. For `<=` set `hi` to the
    smaller of `hi` and `x`. For `=` do both of the last two.
+ If an entry has `lo` greater than `hi`, fail.
+ Return `intervals`.

The outcome is the same for every order of the comparisons. A solution of the triple
patterns over a graph is a #dfn[provable solution] when it binds every compared variable
`v` to a comparable literal of the kind of `intervals[v]` whose value lies from `lo` to
`hi`. A provable solution satisfies every filter of the query.

#rid("ZKRDF-5")
`ResultKind` #strong[MUST] return _contained result_ for the disclosed mode.

#rid("ZKRDF-6")
`Verify` #strong[MUST] count a solution of the triple patterns over the masked graph as a
solution of the query exactly when the solution binds every compared variable `v` either
to a comparable literal of the kind of `intervals[v]` with a value from `lo` to `hi`, or
to a placeholder whose label forms, with `v`, a range key of the method proof. A verifier
component keeps the label of each placeholder through the evaluation.

The method leaves two cases unevaluated (#mreq("VCQ-ANS-6")). Each is a property of a
witness, the view forms $C$ with their views and range keys.

/ R1: The query is true over the views, and none of its solutions over them is a provable
  solution. Each solution then binds a compared variable with an interval of the kind
  integer to a literal of another numeric datatype, which SPARQL 1.2 compares by its
  value, such as `"4.2"^^xsd:decimal` under `?v > 3`.
/ R2: The views have a provable solution, and the masked graph has no solution that
  #rref("ZKRDF-6") counts for the range keys of $C$. The selection then hides a term that
  a join or a constant of the query needs shown, or it lacks a range key.

R2 depends on the selection alone: for the same credentials, the selection of Choose
Selection (@sec-zkrdf-dataset) lies outside it.

#rid("ZKRDF-31")
`Prove` #strong[MUST] refuse when the masked graph of the witness has no solution that
#rref("ZKRDF-6") counts for its range keys, as in the cases R1 and R2
(#msec("sec-alg-create"), step 12).

== Issuance profiles, issuer policy, signature modes <sec-zkrdf-suites>

Table 6 is the compatibility table (#mreq("VCQ-MTH-8")) over the profile registry of the
main specification (#msec("sec-profile-registry")) and the profile of this document. The
columns "In sparq" and "Test vector" describe the sparq repository at commit `93c687c` on
13 December 2026.

#compact[#table(
  columns: (1.7fr, 1.5fr, 0.7fr, 0.8fr, 0.8fr, 1fr, 1fr, 0.8fr, 0.4fr),
  table.header[Profile][Identifier][Specified][Issuer policy][Signature mode][Entry
    point][In sparq][Test vector][Note],
  [`urn:sparq:vcq:zkrdf:ground-statements:v1` (@sec-zkrdf-profile)],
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
  [`vcq:MerkleRoot`], [`schnorr-poseidon2-merkle-2026`], [No], [], [], [], [No], [None],
    [(d)],
  [`vcq:MerkleRoot`], [`mldsa44-sha256-merkle-2026`], [No], [], [], [], [No], [None], [(d)],
)]

Table 6: compatibility with the issuance profiles. This method takes each term as a
signed message of its own. Each note names what the issuer signature of its rows covers
and one construction that would support them.

/ (a): The hash of the proof configuration with the hash of the whole credential, or the
  signing input of an envelope around the credential. Support: a proof, in a
  general-purpose proof system, that hidden bytes hash to the signed value, that the
  signature verifies and that the bytes convert to the shown triples.
/ (b): The hashes of the proof configuration and of the mandatory statements with the
  proof-scoped public key, and under that key each further statement as a whole
  #cite("VC-DI-ECDSA"). A statement is the unit that is shown. Support for hidden terms:
  the construction of (a).
/ (c): A BBS header with the hashes of the proof configuration and of the mandatory
  statements, and each further statement as one BBS message #cite("VC-DI-BBS"). A
  statement is the unit that is shown. Support: a configuration whose rows are whole
  statements, which reads such a credential with neither hidden terms nor intervals.
/ (d): A salted message that commits to the roots of hash trees over the quads and to the
  number of quads (#msec("sec-profile-merkle")). Support: a proof about a leaf, its path
  and the terms of its quad, in a general-purpose proof system.

A trust requirement names the profile of this document by its absolute IRI in
`securingMechanism` (#mreq("VCQ-REQ-11")). The profile's identifiers are the `suite`
values of Table 3, which the entry names, and the request's `cryptosuite` list concerns
the names of Data Integrity (#mreq("VCQ-REQ-12")).

#rid("ZKRDF-7")
A public key of the configuration `zkrdf-bbs-sha256-v1` #strong[MUST] be a point of
$bb(G)_2$, the second group of BLS12-381, other than the identity, in the 96-byte
compressed encoding of #cite("BBS-SIGNATURES"). Its Multikey encoding #cite("CID") is the
letter `z` followed by the base58-btc encoding of the two bytes `0xeb 0x01` and the 96
bytes.

#rid("ZKRDF-8")
The key table of a request and an entry #strong[MUST] be computed from the resolved policy
as follows. The set has one element for each verification method IRI
(#msec("sec-alg-policy")). Take each element whose issuance profiles include the profile
of the configuration and whose key, as a Multikey, decodes to the header of the
configuration followed by a key of its length. Order them by ascending verification method IRI, compared as #mreq("VCQ-DOC-11") says.
Each is a key record, and its key position is its place in this order.

#rid("ZKRDF-28")
`Supports` #strong[MUST] fail when the key table is empty or exceeds row 3 of Table 8,
when a key fails #rref("ZKRDF-7"), or when two key records have the same key. With
pairwise different keys, a key position fixes the issuer and the verification method.

== Proof method entry <sec-zkrdf-entry>

#rid("ZKRDF-9")
The `verificationKey` of an entry #strong[MUST] be the empty byte string, whose encoding is
`u`. #rid("ZKRDF-10")
The `parameters` of an entry #strong[MUST] be a JSON object with exactly the members of
Table 7 and their values: the five members other than `inProofHash` always, and
`inProofHash` optionally, with an identifier of @sec-zkrdf-config.

#table(
  columns: (1fr, 1.6fr, 2.6fr),
  table.header[Member][Value][Meaning],
  [`disclosure`], [`"maskedStatements"`], [What the method proof carries],
  [`mode`], [`"disclosed"`], [The signature mode],
  [`parameters`], [`{}`], [An empty object, reserved],
  [`profile`], [`"positiveDisclosed"`], [A label of the query fragment of Table 4],
  [`suite`], [A `suite` value of Table 3], [The ciphersuite of the configuration],
  [`inProofHash`], [An identifier of @sec-zkrdf-config], [The effective in-proof hash of
    the configuration, SHA-256 without the member (#mreq("VCQ-HASH-2"))],
)

Table 7: the members of `parameters`.

The method version fixes every request limit, so `parameters` names the configuration
beside four constants (#msec("sec-entries")).

#table(
  columns: (0.4fr, 3.2fr, 1fr),
  table.header[\#][Quantity][Limit],
  [1], [Triples of one signed list, and rows of one masked view], [1 to 256],
  [2], [Masked views of a method proof], [1 to 4],
  [3], [Key records of a key table], [1 to 64],
  [4], [Prefix bound: for the triple patterns $p_1, ..., p_m$ in the order of the query
    text, the number of solutions of $p_1, ..., p_j$ over the masked graph, for each $j$],
    [100,000],
)

Table 8: the request limits.

#rid("ZKRDF-11")
A prover #strong[MUST] refuse, and a verifier component #strong[MUST] reject, an input that
exceeds a limit of Table 8. A sequence $C$ exceeds a request limit, in the sense of
#msec("sec-alg-dataset"), when it has more view forms than row 2 allows or when the masked
graph of its masked views exceeds row 4 for the query.

== Proof representation <sec-zkrdf-proof>

#rid("ZKRDF-12")
The method proof #strong[MUST] be the byte string `json(v)` of a JSON value `v`
#cite("RFC8259") that is an object with exactly the seven members of Table 9. `Verify`
#strong[MUST] reject a byte string that differs from `json` of the value it reads, so one
value has one accepted encoding.

#table(
  columns: (1.1fr, 3.6fr),
  table.header[Member][Value],
  [`request_digest`], [The binding digest (@sec-zkrdf-statement): an array of 32 integers
    from 0 to 255],
  [`input_commitment`], [The dataset commitment (@sec-zkrdf-commit), in the same form],
  [`view`], [An array of masked views, in the order of the credentials. A masked view is an
    object with `issuer` (a key position) and `statements` (an array of rows). A withheld
    row is `null`. A filled row is an array of exactly three term objects (Table 10):
    subject, predicate, object.],
  [`result`], [The object `{"Ask":true}`, a constant],
  [`signatures`], [An array with one signature proof for each masked view, in the same
    order. A signature proof is an object with `a`, `b`, `d` (points), `e`, `r1`, `r3`
    (scalars) and `hidden` (an array of scalars).],
  [`ranges`], [An array of range proofs. A range proof is an array of two elements. The
    first, its range key, is an object with `node` (an object whose one member `value` is
    the label of a placeholder) and `variable` (the name of a variable without its leading
    `?` or `$`). The second is an array of two sides, lower then upper. A side is an object
    with `bits` (an array of objects with `commitment` (a point), `c0` (a scalar) and `z`
    (an array of two scalars)) and `response` (a scalar).],
  [`challenge`], [The proof challenge $c$: a scalar],
)

Table 9: the members of a method proof, in serialization order.

Six member names keep a word that this document uses for another value. `request_digest`
holds the binding digest. In the binding digest's input, `challenge` holds the request
digest $h$ and `cryptosuite` the `suite` value (@sec-zkrdf-statement). `challenge` in
Table 9 holds the proof challenge. `statements` holds rows, `issuer` holds a key position,
and `profile` in Table 7 holds a label of a query fragment.

#table(
  columns: (1fr, 3.6fr),
  table.header[Term][Term object, with its members in serialization order],
  [IRI], [`type`: the string `uri`. `value`: the IRI.],
  [Placeholder], [`type`: the string `bnode`. `value`: the label.],
  [Literal with a language tag], [`type`: the string `literal`. `value`: the lexical form.
    `language`: the tag in lower case.],
  [Other literal], [`type`: the string `literal`. `value`: the lexical form. For a datatype
    other than `xsd:string`, `datatype`: the datatype IRI.],
)

Table 10: term objects.

The serialization `json(v)` is the UTF-8 encoding of the JSON text of `v` with the members
of every object in the order of Tables 9 and 10 and of @sec-zkrdf-statement, without white
space, with each string as #cite("RFC8785") serializes a string, and with each integer in
decimal digits without a sign or a leading zero. In a method proof a scalar `s` is the
string `hex(ser(s))` and a point `P` is the string `hex(ser(P))`, where `hex` writes each
byte as two lower-case hexadecimal digits.

#rid("ZKRDF-13")
The label of a placeholder #strong[MUST] be a string of 1 to 32 lower-case hexadecimal
digits. For each term that it hides in a method proof, a prover #strong[MUST] draw 128
bits uniformly at random and use their 32 hexadecimal digits as the label, and
#strong[MUST] draw again when two terms would share a label.

== Notation and primitives <sec-zkrdf-notation>

The names of this section refer to the configuration of the entry. For
`zkrdf-bbs-sha256-v1` the groups $bb(G)_1$ and $bb(G)_2$ are those of the curve BLS12-381,
of prime order $r$, and every operation is that of the ciphersuite BLS12-381-SHA-256 of
#cite("BBS-SIGNATURES"). The pairing `pair(P, Q)` maps a point `P` and an element `Q` of
$bb(G)_2$ into a third group, with `pair(P * s, Q) = pair(P, Q * s)` for every scalar `s`,
through which a verifier checks an equation about the issuer's secret key with the public
key. The byte lengths, the hash to $bb(G)_1$ and the tag of `H` below are those of this
configuration.

/ `P + Q`, `P - Q`, `P * s`: Addition and subtraction in a group, and the multiplication of
  an element by a scalar. The _identity_ is the element `P - P`.
/ `BP1`, `BP2`: The fixed generators of $bb(G)_1$ and $bb(G)_2$ in #cite("BBS-SIGNATURES").
/ `P1`: The fixed point of the ciphersuite that #cite("BBS-SIGNATURES") gives under this
  name. It differs from `BP1`.
/ `ser(P)`, `ser(s)`: The compressed encoding of a point, of 48 bytes, and the big-endian
  encoding of a scalar, of 32 bytes, as in #cite("BBS-SIGNATURES").
/ `I2OSP(n, 8)`: The 8-byte big-endian encoding of a non-negative integer.
/ `frame(b)`: `I2OSP(length of b, 8) ‖ b` for a byte string `b`, where `‖` joins byte
  strings.
/ `hash_to_scalar(m, dst)`: The operation of that name in #cite("BBS-SIGNATURES"). It
  expands `m` under the domain separation tag `dst` to 48 bytes and reduces the result
  modulo $r$.
/ `hash_to_curve_g1(m, dst)`: The hash to $bb(G)_1$ of the suite
  `BLS12381G1_XMD:SHA-256_SSWU_RO_` #cite("RFC9380").
/ `API`, `HEADER`: The two ASCII strings of Table 3.
/ `H`: The point
  `hash_to_curve_g1("blinding", "SPARQ_ZKRDF_V1_PEDERSEN_BLS12381G1_XMD:SHA-256_SSWU_RO_")`.
/ `sha256(b)`: The SHA-256 digest #cite("FIPS180-4") of a byte string.
/ `iph(b)`: The 32-byte output of the effective in-proof hash of the entry for a byte
  string `b` (@sec-zkrdf-config).

A #dfn[commitment] to a scalar `m` with the random scalar `s` is the point
`BP1 * m + H * s`. Two openings of one commitment to different scalars give the scalar
`x` with `H = BP1 * x`. For `s` drawn as #rref("ZKRDF-14") says, the point is uniform
among the points other than `BP1 * m`, so the commitments to two scalars differ by a
statistical distance of $1 slash (r - 1)$.

#rid("ZKRDF-14")
A random scalar of this method #strong[MUST] be drawn uniformly from 1 to $r - 1$, from a
source fit for generating keys, anew for every method proof and for every draw that an
algorithm names.

== The zkRDF issuance profile <sec-zkrdf-profile>

A credential of the profile is a ground graph with one BBS signature over its messages.
The signature is the issuer proof of the profile, and the base form is its one
serialization. How an issuer arrives at the graph lies outside the profile. From a
verifiable credential #cite("VC-DATA-MODEL-2.0") it can run steps 1 to 3 of Convert
Payload (#msec("sec-conversion")) and replace each blank node with an IRI that it uses for
no other node of any credential.

#table(
  columns: (1.9fr, 1.7fr, 0.6fr, 0.9fr, 1.1fr, 1fr),
  table.header[Profile][Securing mechanism and identifier][Signs][Signed
    message][Coverage][Signature modes],
  [`urn:sparq:vcq:zkrdf:ground-statements:v1`], [One BBS signature over the messages of a
    ground graph. Identifier: a `suite` value of Table 3.], [RDF], [Undefined], [whole for
    a base form, view for a view form], [disclosed],
)

Table 11: the issuance profile of this document (#mreq("VCQ-ISS-2")).

#rid("ZKRDF-15")
The graph of a credential of this profile #strong[MUST] be a ground graph of 1 to 256
triples that passes steps 4 to 6 of Convert Payload (#msec("sec-conversion")) for the
coverage `whole`, in which
exactly one triple has the predicate `cred:issuer` and every literal with the datatype
`xsd:integer` or `xsd:date` is a comparable literal.

#rid("ZKRDF-29")
With a key that it publishes for this profile, an issuer #strong[MUST] sign under `API`
and `HEADER` only the message lists that Issue Credential (@sec-zkrdf-issue) computes.
The soundness argument takes this rule as a premise: under it the four messages of an
index belong to one triple of a graph of the profile (@sec-zkrdf-soundness, step 3).

A base form is a JSON object with exactly these members, each a string:

/ `triples`: The lines of the signed list, one after the other.
/ `verificationMethod`: The IRI of the issuer's verification method.
/ `signature`: The bytes `ser(A) ‖ ser(e)` of the BBS signature (`A`, `e`), encoded as
  #mreq("VCQ-DOC-8") says.

A view form is a JSON object with exactly the members `base` (a base form), `maskedView`
(a masked view, as Table 9 describes it) and `rangeKeys` (an array of range keys, as
Table 9 describes them). The steps of the profile read the JSON text of either form,
which stays with the holder. The #dfn[root rows] of
a masked view are its rows at the indices of two triples of the signed list: the type
triple, with the predicate `rdf:type` and the object `cred:VerifiableCredential`, whose
subject is the credential root, and the issuer triple, with the predicate `cred:issuer`. A
masked view is #dfn[well formed] for a signed list of $n$ triples when it meets these
conditions:

- It has $n$ rows. Each filled row has the predicate of the triple of its index, and in
  its subject and object positions that triple's term or a placeholder.
- One label stands for one term.
- Both root rows are filled, with their objects shown. Their subject, the root, is shown
  in both or has one label in both.
- Every filled row with the predicate `rdf:type` shows its object.

=== Lines and messages <sec-zkrdf-messages>

The line of a ground triple is the subject, a space, the predicate, a space, the object, a
space, a full stop and a line feed (U+000A), where each term has its canonical N-Triples
form #cite("RDF12-N-TRIPLES"): an IRI between `<` and `>`, and a literal as its lexical
form between double quotes, followed by `@` and the language tag in lower case, or by `^^`
and the datatype IRI for a datatype other than `xsd:string`. Lines are compared as
#mreq("VCQ-DOC-11") says.

*Term Message.* Input: a term `t` (an IRI or a literal). Output: a scalar, or a failure.

+ If `t` is a literal with the datatype `xsd:integer` or `xsd:date`: if it is no
  comparable literal, fail. Otherwise return `Encode(kind, x)` for its kind and its value
  `x`.
+ Otherwise return `hash_to_scalar(u, API ‖ "MAP_MSG_TO_SCALAR_AS_HASH_")`, where `u` is
  the UTF-8 encoding of the canonical N-Triples form of `t`.

`Encode(integer, x)` is $x + 2^63 + 1$, a scalar from 1 to $2^64$. `Encode(date, x)` is
$x + 2^63 + 1 + 2^64$, a scalar from $2^64 + 1$ to $2^65$. The two kinds occupy separate
ranges, and within a kind the order of the scalars is the order of the values.

*Messages.* Input: a signed list of $n$ triples. Output: $4n$ scalars, or a failure.

+ For the triple with index $j$ and the terms `s`, `p`, `o`: let message $4j$ be
  `hash_to_scalar(u, API ‖ "MAP_MSG_TO_SCALAR_AS_HASH_")`, where `u` is the UTF-8 encoding
  of the triple's line, and let the messages $4j + 1$, $4j + 2$ and $4j + 3$ be the Term
  Messages of `s`, `p` and `o`. If a Term Message fails, fail.
+ Return the messages in the order of their positions.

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

#rid("ZKRDF-17")
A prover #strong[MUST] read a credential of this profile with the steps below for its
form, as the steps of the profile in Obtain Credential Graph (#msec("sec-issuance-model")),
which applies steps 4 to 6 of Convert Payload to the quads that they return. An issuer
component #strong[MUST] return only base forms for which the base-form steps and those
steps 4 to 6 succeed.

*Base-form steps.* Inputs: `securedCredential` (a base form); `keyFor`.

+ Require that `securedCredential` is a JSON object with exactly the members of a base
  form. The names of @sec-zkrdf-notation refer to the row of Table 3 that has this
  profile. Split `triples` into lines. Require 1 to 256 lines, each the line of a ground triple, in
  strictly ascending order. Require that `signature` decodes (#mreq("VCQ-DOC-8")) to the
  encodings of a point `A` other than the identity and of a scalar `e` from 1 to $r - 1$.
+ Let `publicKey` be `keyFor(verificationMethod)`. Require that it exists and meets
  #rref("ZKRDF-7").
+ Let `msgs` be the Messages of the triples. Require that (`A`, `e`) is a valid signature
  on `msgs` under `publicKey`, and that exactly one triple has the predicate
  `cred:issuer`.
+ Let `quads` be the triples in a default graph, `coverage` be `whole`, `profile` be the
  profile's IRI and `identifier` be the `suite` value. The record has the items
  `verificationMethod`, `publicKey`, `profile`, `identifier` and `coverage`.

*View-form steps.* Inputs: `securedCredential` (a view form); `keyFor`.

+ Run the base-form steps on `base`, and steps 4 to 6 of Convert Payload on their `quads`
  for the coverage `whole`.
+ Require that `maskedView` is well formed for the triples of `base`, and that each range
  key of `rangeKeys` has a label of `maskedView`.
+ Let `quads` be the triples of `base` at the indices that `maskedView` fills, and
  `coverage` be `view`. The other items are those of step 1.

A failing step raises `CREDENTIAL_NOT_ADMITTED_ERROR`, as Obtain Credential Graph says.

= Algorithms <sec-zkrdf-algorithms>

This section defines the operations of #msec("sec-operations") and the issuer's algorithm
of the profile. Every operation of that section takes `request` and `entry`, and the
names of @sec-zkrdf-notation refer to the configuration that `entry.parameters` names: the
row of Table 3 of its `suite` and its effective in-proof hash. Each such operation names
the step of the main specification that calls it, and that step gives the error type for a failure. `h` is the request digest of `request`
(#msec("sec-alg-digest")), and `query` is its query. Every "require" fails when its
condition is false.

== Issue Credential <sec-zkrdf-issue>

The issuer runs this algorithm. Inputs: a configuration of Table 3, to which the names
of @sec-zkrdf-notation refer\; `SK` (the issuer's secret key, a scalar from 1 to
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

+ If `entry.verificationKey` is another value than the empty byte string, fail.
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
terms different labels (#rref("ZKRDF-13"))\; and the list `rangeKeys`. The credentials are
its choice in step 4 of #msec("sec-alg-create"). The other items are inputs of `Derive`
in step 6, after step 5 has resolved the policy.

*Derive.* Called from step 6 of #msec("sec-alg-create"). Inputs: `mode`; `credential` (a
base form, with `filled`, `labels` and `rangeKeys` of the selection). Output: a view form.
Error: `CREDENTIAL_NOT_ADMITTED_ERROR`.

+ If `mode` is other than `disclosed`, raise the error.
+ Let `position` be the key position of the key record whose verification method is
  `credential.verificationMethod`. If there is none, raise the error.
+ For each index $j$ of the signed list: if $j$ is outside `filled`, the row is withheld.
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
A prover #strong[MAY] use any selection for which `Derive` and `Order` succeed. Against
Choose Selection it #strong[MAY] fill further rows and #strong[MAY]
show a term at all of that term's positions.

#rid("ZKRDF-22")
A prover #strong[SHOULD] use the selection of Choose Selection, which fills the rows of one
solution and the root rows alone.

*Choose Selection.* Inputs: `request`; the resolved policy; the holder's credentials of
this profile that step 1 of #msec("sec-alg-dataset") admits under that policy, as base
forms with their credential graphs. Output: a selection, or a failure, after which the
holder service raises `RESULT_NOT_PROVABLE_ERROR`, as step 8 of #msec("sec-alg-create")
does for a dataset without a provable result.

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

*Order.* Called from step 2 of #msec("sec-alg-dataset"). Inputs: `credentials` (the
admitted view forms with their issuer records). Output: the sequence $C$. Error:
`CREDENTIAL_NOT_ADMITTED_ERROR`.

+ If an issuer record has another profile than that of the configuration, or another
  coverage than `view`, raise the error.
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
A holder service #strong[MUST] refuse, and `Verify` #strong[MUST] reject, two view forms
whose issuer records have equal `issuer` values. A signature proof is unlinkable to the
signature it derives from, and the root of a view can be hidden, so the verifier cannot tell
two masked views of one credential from views of two credentials of one issuer. One view per
issuer makes the views pairwise different credentials, as #mreq("VCQ-DAT-5") requires.
`Order` tests it on the holder's side, and step 6 of `Verify` on the verifier's. The #dfn[range keys of $C$] are the range keys
of its view forms, each once, in the order of their first occurrence.

*GraphName.* Called from step 3 of #msec("sec-alg-dataset"). Input: `i`. Output: the blank
node whose label is `g` followed by the decimal digits of `i`, which is the label of no
placeholder (#rref("ZKRDF-13")).

=== Issuance link <sec-zkrdf-link>

The issuance link of the method (#mreq("VCQ-ISS-4")) is the signature proof. For every
masked view it is to show that the holder knows a valid signature, under the key at the
view's key position, on a list of messages that has the message of every shown term and
of every shown triple at its position (@sec-zkrdf-sigproof). @sec-zkrdf-soundness argues,
with the assurance of each step, that the filled rows with every placeholder replaced by
its term are then a view of a credential of the profile, whose conversion to RDF is the
profile's (#mreq("VCQ-ISS-5")).

== Commit <sec-zkrdf-commit>

*Commit.* Called from step 9 of #msec("sec-alg-create"). Inputs: `policy`; `mode`; $C$
(view forms); `salt`, which is absent. Output: $k$, 32 bytes.

+ Let `views` be the array of the masked views of $C$ in order, each as Table 9 describes
  it.
+ Return `iph(json(views))`.

#rid("ZKRDF-23")
The dataset commitment #strong[MUST] be the output of this algorithm. It covers the masked
views in the order of $C$: each key position, every row with its index, and the labels. It
is, for a fixed in-proof hash, a function of the masked views alone, the same for every
policy and every signature mode, and its salt is absent (#mreq("VCQ-STM-3")).

== Binding digest, EncodeResult and proof challenge <sec-zkrdf-statement>

*Binding Digest.* Inputs: `request`; `entry`; `h`; `keyTable`. Output: 32 bytes.

+ Let `declaration` be the JSON object with these members in this order: `method`, the
  string `urn:sparq:vcq:method:zkrdf:v1`; `signature_mode`, the string `disclosed`;
  `cryptosuite`, the string of `entry.parameters.suite`; `evidence`, the string
  `selectively disclosed credentials`; `publicly_verifiable`, `true`; `complete`, `false`.
+ Let `binding` be the JSON object with these members in this order: `query`, the string
  of the request's `query`; `trusted_issuers`, an array with one string for each key
  record of `keyTable` in order, `hex(ser(PK))` of its key; `domain`, the string of the
  request's `domain`; `challenge`, an array of the 32 bytes of `h` as integers;
  `max_result_size`, the request's `maxResultSize`; `max_presentation_bytes`, the
  request's `maxPresentationBytes`.
+ Return `iph(json([declaration, binding]))`.

#rid("ZKRDF-24")
A verifier component #strong[MUST] compute the binding digest from the `request` that it
is given, which the verifier service read from its stored request, and a prover from the
request that it answers.

*EncodeResult.* Called from `Prove` and from step 2 of `Verify`. Input: the canonical
result (#msec("sec-canonical-result")). Output: a JSON value, or a failure.

+ If the input is the byte string `{"boolean":true,"head":{}}`, return the object
  `{"Ask":true}`. Otherwise fail.

`Verify` accepts one canonical result, on which the function is injective
(#mreq("VCQ-MTH-10")), by this written argument. @sec-zkrdf-binding gives the argument
for Table 12.

#table(
  columns: (1.3fr, 3.2fr),
  table.header[Field of the statement][Bound through],
  [`request`], [`h`, a member of `binding`, beside the query, the domain and the two
    bounds. The binding digest enters the proof challenge.],
  [`entry`], [`h`, which covers the entry. `EstablishKey` fixed its content, and the method
    IRI and the `suite` value are members of `declaration`.],
  [`policy`], [The keys of the key table, members of `binding`. For the issuers and the
    verification methods the argument rests on `h` and is open (Issue 3).],
  [`inputCommitment`], [Recomputed from the masked views and compared. It enters the proof
    challenge.],
  [`result`], [`EncodeResult` of it, which enters the proof challenge],
  [`signatureMode`], [`Verify` requires `disclosed`, a member of `declaration`.],
  [`revealedRecords`], [`Verify` requires an empty list.],
  [`resultKind`], [`Verify` requires contained result.],
)

Table 12: the binding of each field of the statement (#mreq("VCQ-STM-4")).

=== Proof challenge <sec-zkrdf-challenge>

*Compute Challenge.* Inputs: `b` (the binding digest); `k` (the dataset commitment);
`transcripts` (those of the signature proofs in the order of the masked views, then those
of the range proofs in the order of the member `ranges`); `keys` (the range keys in that
order, as Table 9 describes them). Output: a scalar.

+ Let `public` be the JSON array of four elements: the 32 bytes of `b` as an array of
  integers; the 32 bytes of `k` likewise; the object `{"Ask":true}`; and the array `keys`.
+ Let `m` be `frame(t)` for each `t` of `transcripts` in order, followed by
  `sha256(json(public))`.
+ Return `hash_to_scalar(m, "SPARQ_ZKRDF_COMPOSITE_V1_")`.

#rid("ZKRDF-25")
A method proof #strong[MUST] have one proof challenge, computed with this algorithm over
the transcripts of all of its signature proofs and range proofs.

== Signature proof <sec-zkrdf-sigproof>

*Layout.* Input: `rows` (the $n$ rows of a masked view). Output: for each position from 0
to $4n - 1$, either a _disclosed_ scalar or the mark _hidden_ with at most one label; or a
failure.

+ If $n$ is outside 1 to 256, or no row is filled, fail.
+ For the row with index $j$, exactly one of three cases applies:
  + It is withheld: mark the positions $4j$ to $4j + 3$ hidden, without a label.
  + It is shown: if it is no ground triple, fail. Disclose its line message at $4j$ and
    the Term Messages of its terms at $4j + 1$ to $4j + 3$. If a Term Message fails, fail.
  + It is masked: if its predicate is no IRI, or its subject or object is neither a
    placeholder nor a term that a ground triple admits there, fail. Mark $4j$ hidden
    without a label. For each of the three terms in order, mark its position hidden with
    the label when the term is a placeholder, and otherwise disclose its Term Message. If
    a Term Message fails, fail.
+ Return the positions.

*Transcript.* Inputs: the layout; the points `Abar`, `Bbar`, `D`, `T1`, `T2`; `dom`.
Output: the following bytes, where $R$ is the number of disclosed positions.

```
I2OSP(R, 8)
‖ for each disclosed position i, ascending: I2OSP(i, 8) ‖ ser(msg_i)
‖ ser(Abar) ‖ ser(Bbar) ‖ ser(D) ‖ ser(T1) ‖ ser(T2) ‖ ser(dom)
```

*Init Signature Proof* (prover). Inputs: `PK`; a valid signature (`A`, `e`) on `msgs`;
the layout of the masked view; `masks` (a map from every label of the method proof to a
scalar). Output: a state and a transcript.

+ Let `B` be `B(msgs)` and `dom` the scalar of #rref("ZKRDF-16"), for the $L$ messages.
+ Draw the random scalars `r1`, `r2`, `eT`, `r1T` and `r3T`. For each hidden position $i$,
  let `mT_i` be `masks[label]` when the position has a label, and a new random scalar
  otherwise.
+ Let `D` be `B * r2`, `Abar` be `A * (r1 * r2)` and `Bbar` be `D * r1 - Abar * e`.
+ Let `T1` be `Abar * eT + D * r1T`, and `T2` be `D * r3T` plus the sum of
  `H_(i+1) * mT_i` over the hidden positions $i$.
+ Return the state (`Abar`, `Bbar`, `D`, `e`, `r1`, `r3` as the inverse of `r2`, `eT`,
  `r1T`, `r3T`, and the pair (`mT_i`, `msgs[i]`) for each hidden position ascending) and
  the Transcript of the layout, `Abar`, `Bbar`, `D`, `T1`, `T2` and `dom`.

*Finish Signature Proof* (prover). Inputs: a state; the proof challenge $c$. Output: a
signature proof.

+ Return the object with `a` = `Abar`, `b` = `Bbar`, `d` = `D`, the responses
  `e` = `eT + e * c`, `r1` = `r1T - r1 * c` and `r3` = `r3T - r3 * c`, where each left
  side is a member name and each right side reads the state, and `hidden`, the responses
  `mT_i + msgs[i] * c` for the hidden positions ascending.

*Verify Signature Proof.* Inputs: `PK`; `rows`; a signature proof, whose three response
members are written `eHat`, `r1Hat` and `r3Hat` here; $c$. Output: a transcript and `links`
(pairs of a label and a response); or a failure.

+ Let the layout be Layout of `rows`. If the number of scalars in `hidden` differs from
  the number of hidden positions, fail. Assign the scalars to the hidden positions in
  ascending order.
+ Compute `Q_1`, the `H_i` and `dom` for $L = 4n$ (#rref("ZKRDF-16")).
+ If `a`, `b` or `d` is the identity, or $c$, `eHat`, `r1Hat`, `r3Hat` or a scalar of
  `hidden` is 0, fail.
+ If `pair(a, PK)` differs from `pair(b, BP2)`, fail.
+ Let `T1` be `b * c + a * eHat + d * r1Hat`.
+ Let `Bv` be `P1 + Q_1 * dom` plus the sum of `H_(i+1) * msg_i` over the disclosed
  positions. Let `T2` be `Bv * c + d * r3Hat` plus the sum of `H_(i+1) * hidden_i` over the
  hidden positions.
+ Return the Transcript of the layout, `a`, `b`, `d`, `T1`, `T2` and `dom`, and as `links`
  the pair of the label and the response of every hidden position that has a label.

For a signature proof that Finish Signature Proof made, `T1` and `T2` of the verifier
equal those of the prover, since `Bbar = D * r1 - Abar * e` and `D * r3 = B`. The pairing
equation holds since `Abar * SK = Bbar`. The points and the first three responses are
those of the proof protocol of #cite("BBS-SIGNATURES"); this method replaces that
protocol's own challenge by the proof challenge.

== Range proof <sec-zkrdf-range>

A range proof concerns a hidden message `m`, which is `Encode(kind, x)` for a comparable
literal of value `x`, and an interval (`kind`, `lo`, `hi`). Its #dfn[width] $w$ is the
number of binary digits of `hi - lo`, and 1 when `hi` equals `lo`; it is at most 64. The
lower side shows that `m - Encode(kind, lo)` is a sum of $w$ binary digits, and the upper
side shows the same for `Encode(kind, hi) - m`.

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

+ If a side has another number of digits than $w$, fail.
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
statements `K = H * s` and `K - BP1 = H * s`, under which `K` is a commitment to 0 or to
1. The prover computes the branch of its digit `v` forwards, from `q`, and the other
branch backwards, from `cs` and `zs`. The branch challenges `c0` and `c - c0` add up to
$c$, so one of them is outside the prover's choice. In the last element of a side's
transcript, `S` cancels when `V` is a commitment to `m` with the random scalar `S` on the
lower side and `-S` on the upper side, and `resp` is the response of `m` in the signature
proof. That an accepted range proof implies knowledge of such openings is _assumed_
(@sec-zkrdf-soundness, step 4). Given the openings, both differences lie below
$2^w$, and their sum is `hi - lo` modulo $r$. Since $2^65$ is far below $r$, the sum is `hi - lo` as an integer, and `m` lies from
`Encode(kind, lo)` to `Encode(kind, hi)`.

== Prove <sec-zkrdf-prove>

*Prove.* Called from step 12 of #msec("sec-alg-create"). Inputs: `statement`; `witness`
(the view forms $C$). Output: a method proof; or a refusal
(#rref("ZKRDF-31")), for which that step raises `RESULT_NOT_PROVABLE_ERROR`; or a failure,
for which it raises `PROOF_CREATION_ERROR`.

+ If `statement` fails step 2 of `Verify`, fail.
+ Let `keyTable` be the key table of `statement.policy` and `b` the Binding Digest. Let
  `views` be the masked views of $C$ and `k` be `Commit` of $C$. If `k` differs from
  `statement.inputCommitment`, fail.
+ Let `intervals` be Compute Intervals of the query and `rangeKeys` the range keys of
  $C$. If `views` exceeds a limit of Table 8, or $C$ fails a test of `Order`, fail.
+ If the triple patterns have no solution over the masked graph that #rref("ZKRDF-6")
  counts for `rangeKeys`, refuse.
+ Draw one random scalar for each label, as the map `masks`.
+ For each view form in order, run Init Signature Proof with its key, signature, messages
  and layout, and `masks`.
+ For each range key in order, run Init Range Proof with `intervals[v]`, the value of the
  term behind the label, and the label's mask.
+ Let $c$ be Compute Challenge of `b`, `k`, the transcripts and `rangeKeys`.
+ Run Finish Signature Proof and Finish Range Proof on every state with $c$. If $c$ or a
  scalar that step 3 of Verify Signature Proof tests is 0, return to step 5.
+ Return `json` of the object with `request_digest` = `b`, `input_commitment` = `k`,
  `view` = `views`, `result` = `{"Ask":true}`, the signature proofs, the range proofs with
  their range keys, and `challenge` = $c$.

== Verify <sec-zkrdf-verify>

*Verify.* Called from step 13 of #msec("sec-alg-verify"), which raises
`METHOD_PROOF_ERROR` for a failure. Inputs: `statement` (as that algorithm builds it from
the stored request and the presentation); `methodProof`. Output: ok, or a failure.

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
  and that each label is the label of a hidden position of a layout.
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

Steps 5 to 11 are the check that this method defines in the place of Obtain Credential
Graph and of the evaluation over the dataset (#mreq("VCQ-MOD-3")). A method proof carries
no base form, also for a view that shows every term. Step 5 applies steps 4 to 6 of
Convert Payload for the coverage `view`, #mreq("VCQ-AUT-1") and #mreq("VCQ-DAT-3") to
what the verifier sees. @sec-zkrdf-soundness gives the argument that the steps establish S1 to S4 for the
views with their hidden terms in place, and names its open parts.

*Parse.* Inputs: a byte string; `maxRanges`. Output: a value `v`, or a failure.

+ Require that the bytes are the UTF-8 encoding of one JSON text whose value is an object
  with exactly the seven members of Table 9, in which every object has exactly the members
  and every array the form that Tables 9 and 10 and #rref("ZKRDF-13") give. Require the
  limits of rows 1 and 2 of Table 8, as many signature proofs as masked views, at most
  `maxRanges` range proofs, and at most 64 digits in a side.
+ Require that every scalar is below $r$, that every point decodes to an element of
  $bb(G)_1$, that every integer is a JSON number without fraction and exponent, that every
  IRI is absolute, and that every literal is a literal of RDF 1.2 without a base direction
  whose language tag is in lower case.
+ Require that `json(v)` equals the bytes (#rref("ZKRDF-12")).
+ Return `v`.

= Security Considerations <sec-zkrdf-security>

This section is non-normative.

== What the verifier has to trust <sec-zkrdf-trust>

- The issuers behind the listed keys: for the content of their credentials, for the
  secrecy of their keys, and for signing under this profile only what Issue Credential
  computes (#rref("ZKRDF-29")).
- That BBS signatures of the configuration are unforgeable and that computing discrete
  logarithms in $bb(G)_1$ is infeasible. Table 13 states both for each adversary.
- That SHA-256, inside `hash_to_scalar` and `hash_to_curve_g1`, behaves as a random
  function, on which the use of a hash as the proof challenge rests, and is collision
  resistant\; that the in-proof hash of the entry is collision resistant\; and, under
  Poseidon2-BN254, that a cross-hash match is infeasible to find (@sec-zkrdf-binding).
- The composition of this document, whose security argument is incomplete (Issues 1
  and 4).
- Its own verifier component: the checks of @sec-zkrdf-verify and the matching of basic
  graph patterns.

A query of Table 4 reads the default graph, in which a triple of any listed issuer matches
any pattern. A verifier therefore lists the issuers that it believes for every pattern of
its query.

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
/ Step 3, terms: The signature of step 1 is one that the issuer computed, if BBS
  signatures as Issue Credential computes them are unforgeable. #cite("TESSARO-ZHU")
  proves unforgeability under the $q$-strong Diffie-Hellman assumption for a fixed number
  of messages, sampled generators and a random `e`. For the hash-derived `e` and
  generators and the varying message counts of this profile it is _assumed_. By
  #rref("ZKRDF-29") the signed messages are the Messages of a graph of the profile.
  Equal term messages then mean equal terms, and a message in a range of
  `Encode` means a comparable literal of that kind, unless two inputs of `hash_to_scalar`
  collide or a hash value falls into such a range. For a random function, $q$ evaluations
  reach the two ranges with a probability below $q dot 2^66 slash r$. _Assumed_: the
  argument is informal.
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
/ Step 6, the other conditions: Let $C$ have, for each masked view, a view form of the
  graph of step 3 with the received masked view. Steps 1 to 3 and step 5 of `Verify` make
  each masked view well formed for its signed list, so the steps of the profile accept
  each view form, and the issuer, the verification method and the key are those of one
  element of the authorization set that names the profile. Step 6 makes the issuers
  pairwise different, so the views are pairwise different credentials (S1).
  `Verify` recomputes $k$ from these masked views in step 4 (S2). The result has the
  size 1, Parse and step 8 keep the limits, and the request has no credential check (S4).
  _Assumed_: a written argument.

#issue(1)[
  Steps 1 to 4 have no proof for this composition: several signature proofs and range
  proofs under one proof challenge, with one mask for all occurrences of a term and for
  its range proofs, over signatures with a hash-derived `e`. This document therefore
  states no bound on the probability that an accepted presentation lacks a witness
  (#mreq("VCQ-STM-1")). A written proof with a bound, in the random-oracle model under the
  assumptions of @sec-zkrdf-trust, or a mechanised one, closes this issue, with a proof of
  steps 5 and 6 and of completeness.
]

#issue(2)[
  #rref("ZKRDF-32") establishes #mreq("VCQ-DAT-5") by admitting one view per issuer, which
  rules out a query over two credentials of one issuer. A proof that two signed lists under
  one key differ, analysed with Issue 1, would let a later version admit such queries.
]

*Completeness* (#mreq("VCQ-STM-2")). Let a request have an entry that the method admits,
and let $C$ be view forms that `Order` returns, within Table 8 and outside the cases R1
and R2, such that the query is true over their views. Then the masked graph has a solution
that #rref("ZKRDF-6") counts for the range keys of $C$, `Prove` returns a method proof,
and `Verify` returns ok for it: each value that the verifier recomputes equals the
prover's (@sec-zkrdf-sigproof, @sec-zkrdf-range), a well-formed masked view passes step 5
of `Verify`, and step 9 of `Prove` removes the zero values that `Verify` rejects. The
premises of #mreq("VCQ-STM-2") apply, and a method proof
has no size limit other than `maxPresentationBytes`. Assurance: _assumed_ (Issue 1). The
equations were checked by hand, and no test covers them in the form of this document
(@sec-zkrdf-vectors).

== Binding, freshness and possession <sec-zkrdf-binding>

*Binding* (#mreq("VCQ-STM-4")), in the three parts of the main specification.

+ Input binding. `Verify` accepts a method proof only when Compute Challenge returns its
  `challenge` for the values that `Verify` recomputed. `frame` prefixes a length, and
  `json` writes each value in one way. Two different inputs with one proof challenge
  therefore give a collision of `hash_to_scalar`, of SHA-256 or of the in-proof hash, or,
  between entries with different in-proof hashes, a #dfn[cross-hash match]: byte strings
  $x$ and $y$ for which SHA-256 of $x$ equals Poseidon2-BN254 of $y$
  (#msec("sec-in-proof-hash")). Two requests with different $h$ can give equal binding
  digests and dataset commitments under the two functions, so a cross-hash match is no
  collision of either. Its infeasibility is a separate assumption (Issue 3).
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
  Three parts of binding are open. First, the dataset commitment fixes the masked views,
  which the verifier receives. Sequences of credentials whose serialized masked views
  coincide give one dataset commitment, also when they differ in a hidden term or a withheld
  triple, whereas the main specification defines a dataset commitment as fixing $C$. A
  hiding commitment to the messages of each credential, opened by the signature proof,
  closes this part. Until then S2 holds as a recomputation, and $k$ identifies no
  credential. Second, the binding digest covers the keys of the policy. No argument shows
  that the canonical RDF of a request determines the IRIs of the issuers and of the
  verification methods as the main specification compares them, which also depends on
  its Issue 3. Members of `binding` for the two IRIs of each key record, or that argument
  with a probability bound, close this part. Third, binding between entries with
  different in-proof hashes assumes that a cross-hash match is infeasible to find, which no
  analysis covers. An argument for that assumption, or an input of Compute Challenge that
  names the effective in-proof hash in a later version, closes this part.
]

*Freshness.* `Verify` accepts a method proof any number of times, and the challenge store
of the main specification admits one acceptance (#msec("sec-alg-accept")).

*Possession.* The request digest covers the request's challenge, which the verifier
service draws at random, so a party can compute the proof challenge only once it has that
challenge. On the conditions of Issue 1, the party that computed an accepted method proof
then knew, for each masked view, a valid issuer signature and its messages. Who holds the
base forms stays open: that party can act with a holder's help, a later presenter can
forward the bytes, and the method binds no holder key.

== Security by configuration, classical and quantum <sec-zkrdf-table>

Table 13 states, for each registered configuration (the row of Table 3 with each in-proof
hash of @sec-zkrdf-config), whether each property holds against the classical and the quantum adversary of the
main specification (#msec("sec-adversaries")). Only the rows of statement binding and of
the dataset commitment depend on the in-proof hash.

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
  [The party that computed the method proof knew issuer signatures, once it had the
    request's challenge (@sec-zkrdf-binding)], [A1], [Q], [A1], [Q],
)]

Table 13: security properties by configuration and adversary.

/ A1: Holds if BBS signatures as Issue Credential computes them are unforgeable and the
  issuers follow #rref("ZKRDF-29"), on steps 1 and 3 of @sec-zkrdf-soundness. _Assumed_
  (Issue 1).
/ A2: Holds on the conditions of A1, if discrete logarithms in $bb(G)_1$ are infeasible,
  if SHA-256 behaves as a random function inside `hash_to_scalar`, and if the verifier
  component matches patterns as SPARQL 1.2 defines. _Assumed_ (Issue 1).
/ Q: Does not hold. Shor's algorithm #cite("SHOR-1997") computes discrete logarithms in
  the groups of the curve, which is _proved_. It gives an issuer's secret key from its
  public key and opens a commitment to any value. An acceptance recorded before such a
  computer existed keeps its meaning. A presentation verified afterwards, a stored one
  included, establishes nothing about the issuers.
/ H: Holds if SHA-256 #cite("FIPS180-4") is collision resistant, with a generic search of
  about $2^128$ evaluations. _Assumed_.
/ Hq: As H with a smaller margin. The generic quantum search of #cite("BHT-1997") takes
  about $2^85$ oracle queries, the cost of one attack and no lower bound. _Assumed_.
/ B: Holds on the argument of @sec-zkrdf-binding if SHA-256 and `hash_to_scalar` are
  collision resistant and a cross-hash match is infeasible to find, except for the open
  part of `policy`. _Assumed_ (Issue 3).
/ Bq: As B with the margin of Hq. _Assumed_. Under Q, acceptance establishes nothing about
  the credentials.
/ H2: Holds if Poseidon2 over BN254, applied to byte strings as the main specification
  defines it, is collision resistant. Its output is one field element of about 254 bits,
  so a generic search takes about $2^127$ evaluations, and the algebraic cryptanalysis of
  Poseidon2 #cite("POSEIDON2") is younger than that of SHA-256. _Assumed_.
/ H2q: As H2 with a smaller margin. The generic quantum search of #cite("BHT-1997") takes
  about $2^84$ oracle queries, the cost of one attack and no lower bound. _Assumed_.
/ B2: As B, with Poseidon2 over BN254 in the place of SHA-256 for the binding digest and
  the dataset commitment, and SHA-256 inside Compute Challenge and for $h$, and if a
  cross-hash match is infeasible to find (@sec-zkrdf-binding). _Assumed_ (Issue 3).
/ B2q: As B2 with the margins of Hq and H2q. _Assumed_. Under Q, acceptance establishes
  nothing about the credentials.
/ N: Does not hold, by the construction of `Commit`: an unsalted digest of values that
  the verifier receives (Issue 3).
/ Z: Expected to hold. _Assumed_ (Issue 4). Published simulators exist for the proof of
  one BBS signature #cite("TESSARO-ZHU") and for the prepared branch of a digit proof
  #cite("CDS94"), each with a challenge and draws of its own, and none for the draws and
  the joint transcript of this method.
/ Zq: As Z, also for a stored method proof, since the expected hiding is statistical. The
  literature has no result for this construction against an adversary with quantum access
  to the hash. _Assumed_.
/ L: Does not hold, by construction: values recur across presentations
  (@sec-zkrdf-correlation).

#issue(4)[
  No simulator is written for a method proof. The published arguments behind code Z take
  an independent, uniform mask for each hidden value. This method shares one mask among
  the occurrences of a term and its range proofs, draws scalars from 1 to $r - 1$, draws
  again when a tested value is 0, and releases values of a prepared branch, which are
  never 0, beside values that can be 0. A simulator for the whole method proof, given what
  @sec-zkrdf-learns lists, with a bound on its statistical distance from a prover's
  output, closes this issue.
]

== Resource exhaustion <sec-zkrdf-limits>

A verifier component meets its bounds in this order, with the pairings last:

- the key table (`Supports`, before the request is sent);
- the bytes of the presentation, and so of the method proof (#msec("sec-alg-verify"),
  step 2, before `Verify`);
- the form of the method proof and the numbers of masked views, rows, range proofs and
  digits, before the decoding of points and the comparison of the canonical bytes
  (Parse);
- the root tests, the issuer test and the range keys (`Verify`, steps 5 to 7);
- the prefix bound (`Verify`, step 8, and on the holder's side Build Input Dataset before
  a proof is computed).

The prefix bound limits every intermediate result of an evaluation that joins the patterns
in the order of the query text. A holder service bounds its search for a selection with
limits of its own.

== Keys, parameters and agility <sec-zkrdf-keys>

The issuers' keys reach the verifier component through the policy of the stored request,
and a key that arrives with a presentation is input to no check (#mreq("VCQ-STM-5")). A
signature proof names its key by position, and the key table gives that position one
issuer and the verification method IRI under which the request lists the key
(#rref("ZKRDF-28")). No signature covers that IRI.

A verifier withdraws a ciphersuite, with every configuration over it, by leaving its
`suite` value out of its requests (#msec("sec-sec-agility")), and a single configuration
by leaving out the entries that pair that `suite` value with its in-proof hash. Another
curve or ciphersuite hash is a new row of Table 3, and a credential moves to it through a
new signature. The in-proof hash changes no signature: a verifier chooses it for each
entry, and a later version of this document admits a
further value of the registry of the main specification by adding it to
@sec-zkrdf-config with its columns of Table 13. The properties with the code Q in Table 13
take a signature scheme with proofs of this kind that is designed for the quantum adversary, and
none is registered.

#issue(5)[
  The prototype in the sparq repository answers to the method IRI and to the `parameters`
  of this document with another verifier behaviour (@sec-zkrdf-status), which
  #mreq("VCQ-MTH-1") rules out for one IRI. Before release, either the prototype is brought
  to this text, or the method of this document takes the IRI
  `urn:sparq:vcq:method:zkrdf:v2`. The choice is the maintainer's.
]

= Privacy Considerations <sec-zkrdf-privacy>

This section is non-normative.

== What the verifier learns <sec-zkrdf-learns>

Beyond the statement, the verifier learns from a method proof:

- every shown triple, and of every masked row the predicate and each shown term;
- of every credential used, its type triple and its issuer, with the root shown or
  hidden;
- the number of triples of each credential and the index of every filled row, which is
  the rank of its line among the lines of the credential;
- each key position, and so the issuer and the verification method;
- which placeholders have one label, and so which hidden terms are equal; from a prover
  that follows @sec-zkrdf-dataset, different labels also mean different terms;
- for each range key, that a hidden term is an integer or a date within the interval of a
  variable. With `=`, or an interval of one value, this is the value itself.

Under Choose Selection, a constant of a triple pattern, a predicate and a type of a filled
row are shown wherever they occur in a filled row, and a term that only a filter names
can stay hidden.

== What stays hidden <sec-zkrdf-hiding>

The method proof is designed to show nothing more about withheld triples and hidden terms
than @sec-zkrdf-learns lists (Issue 4). The line message of a masked row stays hidden (@sec-zkrdf-sigproof): it is a hash of
the whole triple, with which a verifier could test guesses of a hidden term.

== Correlation <sec-zkrdf-correlation>

In each method proof the points and responses of the proofs are computed anew, and so
are the labels and, for a view with a label, the dataset commitment. Other values can
recur when the same credential is used, and two verifiers, or one verifier at two times,
can compare them:

- the length of the signed list, in every presentation of the credential;
- the indices of the filled rows, where two selections fill the same rows, which this
  mechanism adds to what the claims themselves disclose;
- the issuer and every shown term, among them the root's IRI, which a query that names
  it forces into view;
- the dataset commitment, when all views show every term and agree in rows, order and key
  positions.

The method therefore offers no unlinkability across presentations of one credential, also
with a hidden root: a credential with an unusual length or an unusual set of predicates
is recognised. An issuer reduces the signal by issuing credentials of one type with one
length.

#issue(6)[
  #cite("VC-DATA-MODEL-2.0") requires that a securing mechanism leak no information that
  lets verifiers correlate a holder across presentations (#msec("sec-priv-correlation")).
  The length of a signed list and the indices of its filled rows are such information.
  Padding every list to one length removes the first. A permutation fixed at issuance
  leaves the indices recurring, so this issue closes with a profile version whose
  signature proof hides which positions it opens. The same specification asks a securing
  mechanism for a media type and a verification interface, which the profile of
  @sec-zkrdf-profile has yet to define.
]

== The holder's choices <sec-zkrdf-choices>

Before release (#mreq("VCQ-ALG-8")), a holder service shows the holder the masked views
and the range keys with their intervals, which is what the method proof exposes. The
choice among several solutions, and among several credentials that hold the same triple,
is the holder's (#msec("sec-alg-create"), steps 4 and 6), and the filled rows show it.

== Third parties <sec-zkrdf-third>

`Verify` takes every key from the stored request and specifies no retrieval. A party that
operates the holder service for the holder sees the base forms. A credential can state
claims about other people, and a shown row releases them (#msec("sec-priv-third")).

= Appendix A: Test vectors <sec-zkrdf-vectors>

This section is non-normative.

#issue(7)[
  Vectors in the form of this specification are still to be published, so
  #mreq("VCQ-MTH-7") is open for the method. The planned set has, with fixed keys and fixed
  random scalars: base forms; a query request as JSON-LD with its canonical N-Quads and
  its digest; one accepted exchange with every intermediate value, from the selection and
  the N-Quads of the dataset through the transcripts and the statement to the method
  proof and the verification result of the service; one failing input for each step of `Derive`,
  `Order`, `Prove`, `Verify`, Parse, `Supports` and `EstablishKey`, for each row of
  Table 8 and for each condition of a well-formed masked view; and a witness of each of R1
  and R2 with its refusal. Vectors, and a differential test of the evaluation against a
  second implementation of SPARQL 1.2, give the assurance _tested_ for the cases that they
  cover and close no argument of Issues 1, 3 and 4.
]

The tests of the prototype at commit `93c687c` draw keys and scalars at run time. The one
test with fixed inputs, `draft_sha256_known_answers`, covers the byte interface of
#cite("BBS-SIGNATURES") without the interface identifier and the messages of this profile.

= Appendix B: Implementation status <sec-zkrdf-status>

This section is non-normative. It describes the sparq repository at commit `93c687c` on
13 December 2026, together with the two differences that are common to the sparq
implementations (#msec("sec-method-specs")). The prototype has two entry points, and both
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

= Appendix C: Requirement index <sec-zkrdf-req-index>

The classes are those of @sec-zkrdf-conformance, and "the issuer" is the party of
#rref("ZKRDF-29"). ZKRDF-18, ZKRDF-26 and ZKRDF-27 belonged
to the first draft and are retired.

#table(
  columns: (0.8fr, 3.4fr, 0.7fr, 1.3fr),
  table.header[Identifier][Subject][Binds][Section],
  [ZKRDF-1], [A prover returns what the algorithms return], [P], [@sec-zkrdf-conformance],
  [ZKRDF-2], [A verifier component returns what the algorithms return], [V],
    [@sec-zkrdf-conformance],
  [ZKRDF-3], [An issuer component returns what Issue Credential returns], [I],
    [@sec-zkrdf-conformance],
  [ZKRDF-4], [Queries outside Table 4 fail in `Supports`], [V], [@sec-zkrdf-queries],
  [ZKRDF-5], [Result kind], [V], [@sec-zkrdf-intervals],
  [ZKRDF-6], [Which solutions over the masked graph count], [P, V], [@sec-zkrdf-intervals],
  [ZKRDF-7], [Encoding of a public key], [I, P, V], [@sec-zkrdf-suites],
  [ZKRDF-8], [The key table], [P, V], [@sec-zkrdf-suites],
  [ZKRDF-9], [`verificationKey` is empty], [E], [@sec-zkrdf-entry],
  [ZKRDF-10], [`parameters` has the members of Table 7], [E], [@sec-zkrdf-entry],
  [ZKRDF-11], [Request limits], [P, V], [@sec-zkrdf-entry],
  [ZKRDF-12], [One accepted encoding of a method proof], [MP, P, V], [@sec-zkrdf-proof],
  [ZKRDF-13], [Labels of placeholders], [MP, P], [@sec-zkrdf-proof],
  [ZKRDF-14], [Random scalars], [P], [@sec-zkrdf-notation],
  [ZKRDF-15], [The graph of a credential of the profile], [I], [@sec-zkrdf-profile],
  [ZKRDF-16], [Signature parameters and validity], [I, P, V], [@sec-zkrdf-bbs],
  [ZKRDF-17], [Steps of the profile], [I, P], [@sec-zkrdf-profile-steps],
  [ZKRDF-19], [Order of masked views and signature proofs], [P], [@sec-zkrdf-dataset],
  [ZKRDF-20], [Other selections], [P], [@sec-zkrdf-dataset],
  [ZKRDF-21], [Well-formed masked views], [P], [@sec-zkrdf-dataset],
  [ZKRDF-22], [The selection of one solution], [P], [@sec-zkrdf-dataset],
  [ZKRDF-23], [The dataset commitment], [P, V], [@sec-zkrdf-commit],
  [ZKRDF-24], [Source of the binding digest], [P, V], [@sec-zkrdf-statement],
  [ZKRDF-25], [One proof challenge], [MP, P, V], [@sec-zkrdf-challenge],
  [ZKRDF-28], [A valid key table], [V], [@sec-zkrdf-suites],
  [ZKRDF-29], [What an issuer signs under the profile], [The issuer],
    [@sec-zkrdf-profile],
  [ZKRDF-30], [Registered configurations], [V], [@sec-zkrdf-config],
  [ZKRDF-31], [Refused cases], [P], [@sec-zkrdf-intervals],
  [ZKRDF-32], [One view per issuer], [P, V], [@sec-zkrdf-dataset],
  [ZKRDF-33], [The in-proof hash of the entry], [P, V], [@sec-zkrdf-config],
)

Table 15: the requirements of this specification.

= Appendix D: Revision history <sec-zkrdf-revisions>

This section is non-normative.

- 14 December 2026: first version, written as a proof method specification of
  #cite("ZKSPARQL-ANSWERS"). The method was a row of an informative implementation
  companion before.

= References <sec-zkrdf-refs>

== Normative references <sec-zkrdf-refs-normative>

#references((
  ("BBS-SIGNATURES", [Looker, T.; Kalos, V.; Whitehead, A.; Lodder, M.; Bernstein, G.
    #emph[The BBS Signature Scheme]. IRTF Internet-Draft
    `draft-irtf-cfrg-bbs-signatures-15`, work in progress.
    https://datatracker.ietf.org/doc/html/draft-irtf-cfrg-bbs-signatures-15.]),
  ("CID", [Jones, M. B.; Sporny, M. (eds). #emph[Controlled Identifiers v1.0]. W3C
    Recommendation, 15 May 2025. https://www.w3.org/TR/2025/REC-cid-1.0-20250515/.]),
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
  ("RDF12-CONCEPTS", [Kellogg, G.; Hartig, O.; Champin, P.-A.; Seaborne, A. (eds).
    #emph[RDF 1.2 Concepts and Abstract Data Model]. W3C Candidate Recommendation Snapshot,
    7 April 2026. https://www.w3.org/TR/2026/CR-rdf12-concepts-20260407/.]),
  ("RDF12-N-TRIPLES", [Kellogg, G.; Tomaszuk, D. (eds). #emph[RDF 1.2 N-Triples]. W3C
    work in progress. https://www.w3.org/TR/rdf12-n-triples/.]),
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
    LNCS 14008, Springer. https://doi.org/10.1007/978-3-031-30589-4_24.]),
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
