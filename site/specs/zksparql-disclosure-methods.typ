// Disclosure proof methods for SPARQL query answers over verifiable credentials: the proof
// methods full-disclosure:v1 and selective-disclosure:v1 of the main specification
// (zksparql-answers). The method proof carries credentials, or credentials derived from them,
// and the verifier checks each issuer proof, builds the dataset and evaluates the query.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "Disclosure Proof Methods for SPARQL Query Answers")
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

// A reference to a requirement identifier of this specification.
#let rref(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "req-ref", href: "#req-" + lower(id)))[#id]
  } else { text(id) }
}

// A section of the main specification, cited by its stable label, and a requirement of the
// main specification, cited by its identifier. All method specifications share this form.
#let msec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-answers/#" + name))[#raw(name)]
  } else [#cite("ZKSPARQL-ANSWERS") #raw("<" + name + ">")]
}
#let mreq(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-answers/#req-" + lower(id)))[#id]
  } else { text(id) }
}
// A requirement of the Merkle cryptosuite specification: a link in HTML, the identifier
// with the citation in PDF.
#let mrk(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-merkle-cryptosuite/#req-" + lower(id)))[#id]
  } else [#id #cite("ZK-MERKLE-CRYPTOSUITE")]
}

// A row number of the declaration table, with a stable anchor.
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

// Smaller type for the two wide tables in the PDF.
#let compact(body) = context {
  if target() == "html" { body } else { text(size: 8.5pt, body) }
}

#spec-head()

#intro-section("abstract", "Abstract")[
  This specification defines two proof methods for the answer presentations of
  #cite("ZKSPARQL-ANSWERS"). In both, the method proof carries the holder's credentials, whole or as
  secured views, and the verifier checks each issuer proof, builds the dataset and evaluates
  the query itself.
  `urn:sparq:vcq:method:full-disclosure:v1` carries whole credentials secured with
  `eddsa-rdfc-2022` or `ecdsa-rdfc-2019` and establishes an exact answer to an ASK or SELECT
  query, also over a dataset that the verifier and the holder agreed beforehand.
  `urn:sparq:vcq:method:selective-disclosure:v1` carries credentials derived under
  `ecdsa-sd-2023` or `bbs-2023`. Each shows the statements that the issuer made mandatory
  and those selected at derivation, and the method establishes that an ASK query over
  positive patterns is true. Both methods answer requests that list the issuers' keys, in
  the disclosed signature mode. Each configuration pairs a cryptosuite with a hash
  function, and a table states which security properties hold for each configuration
  against a classical and against a quantum adversary.
]

#sotd()

#cite("ZKSPARQL-ANSWERS") is called the main specification below. The two methods are
implemented in the sparq repository, in `proof-methods/answers`, as a research prototype
without an external audit (@sec-disc-status).

= Introduction <sec-disc-intro>

== Overview <sec-disc-overview>

This section is non-normative.

A #dfn[disclosure proof method] proves an answer (#msec("sec-statement")) by handing the
verifier the credentials: `Verify` checks each issuer proof, builds the input dataset and
evaluates the query.

*Full disclosure* (FD), short for `urn:sparq:vcq:method:full-disclosure:v1`, carries each
credential whole, so its result is an exact answer over the selected credentials, including
about data absent from them.

*Selective disclosure* (SD), short for `urn:sparq:vcq:method:selective-disclosure:v1`, carries
views. Under `ecdsa-sd-2023` #cite("VC-DI-ECDSA") and `bbs-2023` #cite("VC-DI-BBS") an
issuer signs the N-Quads of a credential so that a view can show some of them: those that
the issuer requires in every presentation and those selected at derivation. For the
queries of its column of Table 3, `true` over the views is `true` over every dataset that
contains them (#msec("sec-answers")), which @sec-disc-sec-soundness relates to the whole
credentials.

== Terminology <sec-disc-terminology>

This document uses the terms and prefixes of #msec("sec-terminology"), the credential graphs
of #msec("sec-conversion") and the canonical results of #msec("sec-canonical-result"),
including the symbols $h$ and $k$. A #dfn[JSON pointer] identifies a value in a JSON
document as specified in #cite("RFC6901"). The entry is the proof method entry
(#msec("sec-entries")) of the request for the method.

A #dfn[suite row] is a row of Table 2. It gives the method IRI, issuance profile,
cryptosuite identifier and issuer key type. A #dfn[configuration] is a pair of a suite row
and an effective in-proof hash (@sec-disc-hash). The entry selects the row and the hash
separately, so the four suite rows give eight configurations.

A #dfn[disclosed credential] is a whole credential or a secured view carried in the method
proof, including its `proof`.

The #dfn[canonical document] is the UTF-8 encoding of the canonical N-Quads of the credential
graph. Its #dfn[canonical labels] are the blank node labels assigned by RDFC-1.0
#cite("RDF-CANON"). The #dfn[canonical proof configuration] is the same encoding for the
proof options that the cryptosuite canonicalizes.

The #dfn[document hash] and the #dfn[proof-configuration hash] are the SHA-256 digests of
the canonical document and the canonical proof configuration, respectively. Full
disclosure admits a credential only if its issuer record's `signedMessage` is its
proof-configuration hash followed by its document hash (#rref("DISC-17")).

The #dfn[view hash] is the digest of a view's canonical document under the entry's effective
in-proof hash.

In selective disclosure a #dfn[base proof] secures the whole credential. Its mandatory
pointers select the #dfn[mandatory N-Quads] that appear in every view. Add Derived Proof
takes the credential, its base proof and a list of JSON pointers that the holder service
chooses. It produces a #dfn[derived credential] showing the mandatory and selected N-Quads,
with a #dfn[derived proof] that lets the verifier check that the issuer authenticated them.
The #dfn[label key] is the secret key of a hash-based message authentication code (HMAC)
with which the cryptosuite assigns blank node labels in views. The base proof carries it to the holder.

For `ecdsa-sd-2023`, the issuer generates a P-256 #dfn[proof-scoped key pair] per base
proof. Its private key signs each non-mandatory N-Quad. Its #dfn[proof-scoped public key]
appears in the base proof and every derived proof. The issuer's #dfn[base signature] authenticates that public key,
the proof configuration and the mandatory N-Quads #cite("VC-DI-ECDSA").

For `bbs-2023`, the issuer signs a sequence of messages, one per non-mandatory N-Quad,
together with a #dfn[BBS header]
(`bbsHeader`), the hash of the canonical proof configuration followed by the hash of the
mandatory N-Quads. G1 holds signature points and G2 public keys, groups of equal prime
order. Before it generates a proof, #cite("CFRG-BBS") (Section 3.5.3) maps
the messages to #dfn[message scalars], one integer modulo the group order per message.
A #dfn[BBS proof] shows knowledge of the signature and the message
scalars while revealing selected messages. The #dfn[presentation header]
(`presentationHeader`) is a byte string bound into this proof at derivation.
The #dfn[proof value header] is the first three bytes of the decoded `proofValue`,
`d9 5d 02` in a baseline base proof and `d9 5d 03` in a baseline derived proof
(#cite("VC-DI-BBS"), Tables 2 and 4).

Where the suite row defines one, a #dfn[base-proof identity] lets the verifier
recognize a common base proof by comparing a value carried through every derivation.

To form the #dfn[key table] for full disclosure, take the trust requirements naming the
configuration's profile and select their keys of its key type. Include one entry per
verification method IRI, with its issuer and public key (#mreq("VCQ-AUT-6")). Sort the
entries by the UTF-8 bytes of that IRI in ascending order.

A #dfn[disclosure frame] is the JSON object carrying the request digest, disclosed
credentials and salt in the method proof (@sec-disc-proof).

In byte constructions, `a ‖ b` concatenates byte strings. `u32le(n)` and `u64le(n)` encode
an unsigned integer in four and eight bytes respectively, least significant byte first.
`lp(b)` is `u64le(len(b)) ‖ b`, with `len` counting bytes. Quoted strings stand for the
ASCII bytes between the quotes and `0x00` for one zero byte. Byte strings compare at the
first differing byte as unsigned values. A proper prefix precedes its extensions.

== Conformance <sec-disc-conformance>

The Abstract, the Status of This Document, sections marked non-normative, examples, notes
and issues are non-normative. All other material is normative. The key word #strong[MUST]
in this document is to be interpreted as described in BCP 14 #cite("RFC2119")
#cite("RFC8174") when, and only when, it appears in all capitals, as shown here.

Conformance is relative to a method IRI and a configuration, which includes the effective
in-proof hash (#mreq("VCQ-MTH-9")). A requirement begins with its identifier `DISC-<n>` in brackets.
@sec-disc-req-index assigns each requirement to one or more of the following classes.
A product conforms when it meets all requirements for its class.

- *E.* A #dfn[conforming entry] is a proof method entry meeting #rref("DISC-8") and
  #rref("DISC-9").
- *MP.* A #dfn[conforming method proof] for a request, entry and statement is a byte
  sequence meeting #rref("DISC-11") for which `Verify` returns `ok` on those inputs.
- *P.* A prover (#msec("sec-terminology")) that also implements every other
  operation of @sec-disc-algorithms for the method.
- *V.* A verifier component (#msec("sec-terminology")) that also implements the
  operations that `Verify` calls.

#rid("DISC-1") For every input of each operation, a prover #strong[MUST] return an output
the specified algorithm permits or, where the algorithm fails, signal the specified
failure or raise the specified error.

#rid("DISC-2") For every input that step 13 of Verify Answer Presentation
(#msec("sec-alg-verify")) can supply, a verifier component #strong[MUST] return `ok`
exactly when `Verify` returns `ok`.

= Data Model <sec-disc-data-model>

== Declaration <sec-disc-declaration>

Items 1 to 17 of #mreq("VCQ-MTH-5") are, in order, rows 1 and 2, 3, 4, 5, 6, 7, 8a and 14,
8b, 8c and 8d, 9 and 8e, 10, 11, 12, 13, 15, 17 and 18 of Table 1.

#table(
  columns: (0.45fr, 1.3fr, 2fr, 2fr),
  table.header[\#][Item][Full disclosure][Selective disclosure],
  [#decl("1")], [IRI], [`urn:sparq:vcq:method:full-disclosure:v1`],
    [`urn:sparq:vcq:method:selective-disclosure:v1`],
  [#decl("2")], [Kind of proof], [The whole credentials and a salt, from which `Verify`
    recomputes the statement], [The derived credentials and a salt],
  [#decl("3")], [Who can verify], table.cell(colspan: 2)[Anyone who has the stored request,
    the statement, the method proof and the fixed copies of the contexts],
  [#decl("4")], [Queries], table.cell(colspan: 2)[Table 3, SPARQL 1.2. Refused cases of
    #mreq("VCQ-ANS-6"): none for full disclosure, two for selective disclosure
    (@sec-disc-queries)],
  [#decl("5")], [Result kind], [Exact answer, in disclosed mode], [Contained result, in
    disclosed mode: `true` for an ASK query],
  [#decl("6")], [What the verifier has to trust], table.cell(colspan: 2)[@sec-disc-sec-trust
    and Table 7],
  [#decl("7")], [What the verifier learns], [The whole credentials and the salt], [The views, the
    derived proofs and the salt (@sec-disc-priv-learns)],
  [#decl("8a")], [Compatibility], table.cell(colspan: 2)[Table 4 (@sec-disc-suites). The
    conversion loads contexts through the context loader (#msec("sec-issuance-model")).
    This version declares no copy beyond the protocol contexts of #mreq("VCQ-DOC-3"), so
    Obtain Credential Graph refuses a credential that names another context anywhere.
    Further copies are part of Issue 4.],
  [#decl("8b")], [Dataset], [Whole credentials, in ascending order of document hash], [Views,
    in ascending order of view hash, at most one per base proof (@sec-disc-order,
    @sec-disc-names)],
  [#decl("8c")], [Issuer policy and modes], table.cell(colspan: 2)[Listed keys, disclosed
    mode. `Supports` fails for every other form of issuer policy.],
  [#decl("8d")], [Credential checks], table.cell(colspan: 2)[`Supports` fails for a request
    with a credential check (@sec-disc-suites).],
  [#decl("8e")], [Request limits], table.cell(colspan: 2)[Table 6, fixed by the method
    version (@sec-disc-entry)],
  [#decl("9")], [Entry], table.cell(colspan: 2)[An empty `verificationKey` and the
    `parameters` of Table 5, which name the suite row and the in-proof hash and so the
    configuration. `EstablishKey` compares both
    (@sec-disc-establish).],
  [#decl("10")], [Fixed choices among permitted results], [The order of the solutions
    (#rref("DISC-5")) and the implicit timezone (#rref("DISC-19"))], [The implicit timezone],
  [#decl("11")], [Public inputs and binding], table.cell(colspan: 2)[@sec-disc-verify, steps 3, 7 and
    8, and @sec-disc-sec-binding],
  [#decl("12")], [Dataset commitment], table.cell(colspan: 2)[@sec-disc-commit, under the
    in-proof hash (@sec-disc-hash)],
  [#decl("13")], [`proofValue`], table.cell(colspan: 2)[The disclosure frame as JSON,
    without a size limit of its own (@sec-disc-proof)],
  [#decl("14")], [Issuance link], table.cell(colspan: 2)[Recomputation by the verifier
    (@sec-disc-suites)],
  [#decl("15")], [Possession after the request was created], table.cell(colspan: 2)[Stays
    open for whoever assembled the frame. Only `bbs-2023` hides the issuer signature. Under
    the assumptions of @sec-disc-sec-binding, whoever generated the derived proof for $h$
    knew that signature and its message scalars.],
  [#decl("16")], [Entry points], table.cell(colspan: 2)[One: `Verify` with the stored
    request. @sec-disc-status describes the implementation.],
  [#decl("17")], [Soundness and completeness], table.cell(colspan: 2)[@sec-disc-sec-soundness],
  [#decl("18")], [Limits before expensive work], table.cell(colspan: 2)[Table 6 and
    @sec-disc-sec-resources],
  [], [Test vectors], table.cell(colspan: 2)[@sec-disc-vectors],
)

Table 1: the declaration of the two methods.

== Configurations <sec-disc-configurations>

The `suite` member of `entry.parameters` selects one suite row of Table 2 for all
credentials in the frame. Each full disclosure row supplies a profile of coverage `whole`, a tag and a
fixed-length encoding of the issuer key. Each selective disclosure row supplies a profile
of coverage `view`, a test for repeated use of a base proof, and a rule for binding a
derived proof to a request.

#table(
  columns: (1.12fr, 0.75fr, 1.95fr, 1.1fr, 2.06fr), inset: 3pt,
  table.header([*`suite`*], [*Method*], [*Profile and identifier*],
    [*Issuer key as a Multikey*], [*What the row supplies*]),
  [`eddsa-rdfc-2022`], [FD],
    [`vcq:DataIntegrityRdfc` \ `eddsa-rdfc-2022` #cite("VC-DI-EDDSA")],
    [Ed25519 \ `z6Mk…`], [Tag A. Key bytes are the 32-byte public key.],
  [`ecdsa-rdfc-2019`], [FD],
    [`vcq:DataIntegrityRdfc` \ `ecdsa-rdfc-2019` #cite("VC-DI-ECDSA")],
    [P-256 \ `zDna…`], [Tag B. Key bytes are the 33-byte compressed point.],
  [`ecdsa-sd-2023`], [SD],
    [`vcq:DataIntegritySd` \ `ecdsa-sd-2023` #cite("VC-DI-ECDSA")],
    [P-256 \ `zDna…`],
    [Base-proof identity is the 35 bytes of the proof-scoped public key in the derived proof value
     (Multikey header `0x8024` followed by the compressed point). Request binding is _none_.],
  table.cell(breakable: false)[`bbs-2023`], [SD],
    table.cell(breakable: false)[`vcq:DataIntegritySd` \ `bbs-2023` #cite("VC-DI-BBS"), baseline feature option,
     BLS12-381-SHA-256 ciphersuite #cite("CFRG-BBS")],
    [BLS12-381 G2, header `0xeb01`],
    table.cell(breakable: false)[Base-proof identity is _none_. One credential per issuer (#rref("DISC-12")). Request
     binding is _presentation header_, with value $h$ (#rref("DISC-18")).],
)
Table 2: registered suite rows. `Commit` uses the following ASCII tags.

- *Tag A* `eddsa-rdfc-2022:rdfc-1.0:sha-256:ed25519-strict:assertionMethod`
- *Tag B* `ecdsa-rdfc-2019:rdfc-1.0:sha-256:p256:assertionMethod`

A later version registers a suite row by adding it with a new `suite` value and the
information above. Registration gives an assurance level under #mreq("VCQ-MTH-6") for
each of the following properties.

- The signature scheme provides #dfn[unforgeability under chosen-message attack]
  (EUF-CMA). Even a party that obtains signatures on messages it chooses has only a
  negligible probability of producing a valid signature on a new message.
- A proof that verifies under this suite row verifies under no other.
- For selective disclosure, the N-Quads of a verified view are authenticated together
  by one base proof. All derived proofs of that base proof share a base-proof identity,
  or the suite row admits at most one credential per issuer.

The registration also gives, for each in-proof hash, the two adversary columns of
Table 7 with the grounds and assurance for each assessment. The security claims apply only to registered
configurations.

== In-proof hash <sec-disc-hash>

An entry names its effective in-proof hash (#mreq("VCQ-HASH-2")) in the member
`inProofHash` of its `parameters` (Table 5), by an identifier of the registry of the main
specification (#msec("sec-in-proof-hash")). Two values are registered, each with an output
of 32 bytes:

/ `urn:sparq:vcq:hash:sha-256`: SHA-256 #cite("FIPS180-4"), the effective in-proof hash of
  an entry without the member `inProofHash`.
/ `urn:sparq:vcq:hash:poseidon2-bn254`: The Poseidon2 hash over the scalar field of BN254
  #cite("POSEIDON2") that the main specification defines for a byte string.

Under both values the in-proof hash computes these digests from the same inputs:

- full disclosure: `policyDigest`, the digest of the suite tag, dataset rule, limits and key
  table, and the dataset commitment $k$ (@sec-disc-commit)\;
- selective disclosure: the view hash, which also begins the key by which `Order` sorts views
  (@sec-disc-order), and the dataset commitment $k$ (@sec-disc-commit).

Every other hash is fixed. The document hash and the proof-configuration hash are SHA-256,
because they are the two halves of the signed message of `eddsa-rdfc-2022` and
`ecdsa-rdfc-2019`\; full disclosure sorts by the document hash and commits to both
hashes. `ecdsa-sd-2023`, `bbs-2023` and every other issuer cryptosuite fix the hashes
inside them. The request digest $h$ and the other digests of the main specification are
SHA-256 (#mreq("VCQ-DOC-9")).

#rid("DISC-20")
A prover and a verifier component #strong[MUST] compute every digest of the list above with
the effective in-proof hash of the entry, and every other digest with the function that this
specification, the main specification or the cryptosuite fixes for it.

The verifier binds the hash choice: `Verify` requires that the statement's entry has the
`parameters` of the entry and computes the listed digests with the value that they name
(@sec-disc-verify, steps 3, 5 and 7). Admit Proof Method Entry refuses an unregistered
value (#mreq("VCQ-HASH-3")).

== Supported queries and results <sec-disc-queries>

The SPARQL 1.2 translation of a group starts from the expression `ContextSolution`
#cite("SPARQL12-QUERY"), which evaluates to the one contextual solution mapping. That
mapping is empty except inside the pattern of an `EXISTS` or `NOT EXISTS`. Here the
#dfn[normalized translation] of a query is that of Definition 5 in #msec("sec-answers"),
except that it keeps `ContextSolution` inside `EXISTS` and `NOT EXISTS`, so that their
contextual bindings remain. Thus `ASK { ?s ?p ?o }` normalizes to one basic graph pattern
(BGP).

#rid("DISC-3") The prover and verifier component #strong[MUST] test the normalized
translation of the query against the method's column of Table 3 and fail `Supports`
if it falls outside that column. The table names constructs by the syntax that produces them. For example,
a property path that translates to triple patterns is admitted as those patterns.
For selective disclosure, `FILTER` is admitted only over #dfn[certainly bound variables],
the members of the set `cb(P)` that the rules below compute for the filtered pattern `P`.

#table(
  columns: (1fr, 2.25fr, 1.85fr), inset: 4pt,
  table.header([*Part of the query*], [*Full disclosure* \ `credentialGraphs`],
    [*Selective disclosure* \ `positiveDisclosed`]),
  [Query form], [ASK or SELECT of variables or `*`, with or without `DISTINCT` on SELECT], [ASK],
  [Triple patterns], table.cell(colspan: 2)[IRIs, literals, blank nodes and variables],
  [Graph patterns],
    [Basic graph patterns (BGPs), groups, `UNION`, `MINUS`, `GRAPH` with an IRI or variable,
     `FILTER` and subqueries of this column's SELECT form],
    [BGPs, groups, `UNION`, `GRAPH` with an IRI or variable and `FILTER` over certainly bound variables],
  [Filter expressions],
    [Variables, IRIs, literals, `=`, `!=`, `<`, `>`, `<=`, `>=`, `&&`, `||`, `!`,
     `EXISTS` and `NOT EXISTS` over this column's graph patterns],
    [Variables, IRIs, literals, `=`, `!=`, `<`, `>`, `<=`, `>=`, `&&`, `||` and `!`],
  [Solution modifiers], [Projection and `DISTINCT`], [None],
)
Table 3: supported queries after translation by #cite("SPARQL12-QUERY").

Both methods evaluate every admitted query under simple entailment (#mreq("VCQ-REQ-4"))
as in Definition 2 of #msec("sec-answers"). That definition adopts the operators of
SPARQL 1.2 with one extension, comparisons of `xsd:date` values. Triple patterns admit
literals of every datatype. The datatypes whose values the operators compare are open
(Issue 7). `GRAPH ?g` ranges over the credential
graphs and the issuer graph `vcq:verifiedIssuers` (#mreq("VCQ-DAT-1")).

The pattern of a selective disclosure query has the following grammar, where `t` is an
IRI or a variable and `e` is a filter expression from its column of Table 3.

```
P ::= BGP | Join(P1,P2) | Union(P1,P2) | Graph(t,P1) | Filter(e,P1)
```

For a pattern `P` of the normalized translation, compute its set of certainly bound
variables `cb(P)` by the following rules.

- `cb(BGP)` contains exactly the variables in the triple patterns.
- `cb(Join(P1,P2))` is the union of `cb(P1)` and `cb(P2)`.
- `cb(Union(P1,P2))` is the intersection of `cb(P1)` and `cb(P2)`.
- `cb(Graph(t,P1))` is `cb(P1)` with `t` added if `t` is a variable.
- `cb(Filter(e,P1))` is `cb(P1)`. A filter is admitted only if every variable of `e`
  belongs to `cb(P1)`.

Every solution of `P` binds every member of `cb(P)`. These patterns belong to the monotone
fragment of Definition 5 in #msec("sec-answers").

#issue(7)[
  Definition 2 of #msec("sec-answers") leaves open which datatypes an evaluator
  recognizes (Issue 7 of the main specification), so a prover and a verifier component
  that recognize different datatypes can disagree on the solutions of a `FILTER`, and two
  verifier components can accept one frame for different results. Statement binding
  (@sec-disc-sec-binding, B and Bq in Table 7) is thus limited as the main specification's
  Issue 7 states, and open for filters that compare literals of other datatypes (Issue 3).
  The declaration of datatypes and value spaces under #mreq("VCQ-MTH-5") is open for both
  methods. This issue closes with that issue of
  the main specification, when both methods adopt its set of recognized datatypes.
]

#rid("DISC-19") The prover and verifier component #strong[MUST] use the implicit timezone
`Z` in every comparison of date and time values.

#rid("DISC-4") For mode `disclosed` the prover and verifier component #strong[MUST] return
_exact answer_ from `ResultKind` for full disclosure and _contained result_ for selective
disclosure. For every other mode they #strong[MUST] signal failure.

#rid("DISC-5") For a full disclosure SELECT the prover and verifier component #strong[MUST]
order solutions by the canonical row order of #msec("sec-canonical-result"). For rows still
tied they #strong[MUST] compare cells in result variable order, comparing two blank nodes
by the Unicode code point sequences of their dataset labels (@sec-disc-names) and taking
the first difference. The result then has one canonical encoding per dataset.

The closed list under #mreq("VCQ-ANS-6") is empty for full disclosure. Selective disclosure
excludes exactly two witness cases.

- Two derived credentials count as views of one base proof under #rref("DISC-12").
- A derived proof for which the configuration requires a presentation header carries a
  header different from $h$.

If either condition holds for a witness, it holds for every evaluation over that witness.
Under the assignment of #mreq("VCQ-STM-2"), the first case
ends step 6 of Create Answer Presentation (#msec("sec-alg-create")), where
`Order` raises `CREDENTIAL_NOT_ADMITTED_ERROR`. Step 8 raises `RESULT_NOT_PROVABLE_ERROR`,
before the holder's consent, for the second case and for an answer other than `true`
(#mreq("VCQ-ANS-2")). On a direct call `Prove` raises it for both cases
(@sec-disc-prove).

== Compatibility, issuance link and credential checks <sec-disc-suites>

In Table 4 (#mreq("VCQ-MTH-8")) the columns "In sparq" and "Test vector" are
informative. "Entry point" names the entry point of Table 1, row 16, and "—" marks a
column that does not apply to an unsupported row. A spanning row names the profile of
the rows below it, and rows of one profile share cells of equal content.

#compact[#block(breakable: false)[#table(
  columns: (1.7fr, 0.95fr, 0.75fr, 0.8fr, 0.7fr, 0.95fr, 1.45fr, 0.45fr),
  table.header[Identifier and key][Method][Issuer policy][Signature mode][Entry
    point][In sparq][Test vector][Note],
  table.cell(colspan: 8)[Profile `vcq:DataIntegrityRdfc`],
  [`eddsa-rdfc-2022`, Ed25519], [Full disclosure], [Listed keys], [Disclosed], [`Verify`],
    [In RDF form (@sec-disc-status)], [None yet (Issue 4)], [],
  [`ecdsa-rdfc-2019`, P-256], [Full disclosure], [Listed keys], [Disclosed], [`Verify`],
    [In RDF form], [One published credential, in RDF form], [],
  [`ecdsa-rdfc-2019`, P-384], [None], [—], [—], [—], [No], [None], [(a)],
  table.cell(colspan: 8)[Profile `vcq:DataIntegrityJcs`],
  [`eddsa-jcs-2022`], [None], [—], [—], [—], [No], [None], [(b)],
  table.cell(colspan: 8)[Profile `vcq:DataIntegritySd`],
  [`ecdsa-sd-2023`, P-256], [Selective disclosure], [Listed keys], [Disclosed], [`Verify`],
    [In RDF form], [Two published derived proofs, profile step, in RDF form], [],
  [`bbs-2023`, baseline], [Selective disclosure], [Listed keys], [Disclosed], [`Verify`],
    [In RDF form], [Two published derived proofs, profile step, in RDF form], [],
  table.cell(colspan: 8)[Profile `vcq:JoseCose`],
  [`EdDSA`],
    table.cell(rowspan: 3)[None], table.cell(rowspan: 3)[—],
    table.cell(rowspan: 3)[—], table.cell(rowspan: 3)[—],
    table.cell(rowspan: 3)[No], table.cell(rowspan: 3)[None],
    table.cell(rowspan: 3)[(c)],
  [`ES256`],
  [`ES384`],
  table.cell(colspan: 8)[Profile `vcq:MerkleRoot` #cite("ZK-MERKLE-CRYPTOSUITE")],
  [`eddsa-sha256-merkle-2026`],
    table.cell(rowspan: 5)[None], table.cell(rowspan: 5)[—],
    table.cell(rowspan: 5)[—], table.cell(rowspan: 5)[—],
    table.cell(rowspan: 5)[No], table.cell(rowspan: 5)[None],
    table.cell(rowspan: 5)[(d)],
  [`eddsa-sha256-merkle-salted-2026`],
  [`schnorr-poseidon2-merkle-2026`],
  [`mldsa44-sha256-merkle-2026`],
  [`schnorr-poseidon2-merkle-pos-2026`],
)]]

Table 4: compatibility, one row per identifier. "In sparq" and "Test vector" describe
`proof-methods/answers` at commit `93c687c`.

Full disclosure takes coverage `whole` because an exact answer needs whole credential
graphs (#mreq("VCQ-DAT-4")), and selective disclosure coverage `view`
(#mreq("VCQ-ANS-3")).

/ (a): Two SHA-384 digests are signed, under a key of 49 bytes. Support is a suite row
  of full disclosure with those lengths.
/ (b): The two signed hashes are over forms in the JSON Canonicalization Scheme (JCS). Support is a suite row of full
  disclosure that specifies the signed JCS inputs, how they bind the converted credential
  graph, which hashes enter the order key and the commitment, and a tag of its own.
/ (c): The issuer record omits the signing input of the JOSE or COSE envelope. Support is
  a suite row of full disclosure whose commitment hashes it.
/ (d): The suite's salted message is signed. Support for full disclosure is a suite row
  whose commitment hashes it. Selective disclosure needs a derived view, which the
  registered profile, of coverage `whole`, does not define: a new issuance profile or
  coverage extension would have to define the view and its coverage rule. For
  `schnorr-poseidon2-merkle-pos-2026` such a view could open leaves by path openings
  (#mrk("MRK-54"), #mrk("MRK-56")); the other four members would
  need a further member with partial openings (#mrk("MRK-57")).

The issuance link of both methods (#mreq("VCQ-ISS-4")) is recomputation: `Verify` runs
Obtain Credential Graph (#msec("sec-issuance-model")) on every disclosed credential, with
keys from the authorization set, and builds the dataset from the graphs that it returns.

`Supports` fails for a request with a credential check. A status entry, a validity period
or a holder's identifier in a disclosed credential is signed data that a query can read.
The verifier separately checks whether the credential has been revoked, whether it is
valid at the relevant time and whether the presenter is its subject
(#msec("sec-profile-establishes")).

== Proof method entry <sec-disc-entry>

The entry of #msec("sec-entries") identifies the method by its IRI from Table 1.

#rid("DISC-8") The entry's `verificationKey` #strong[MUST] be the empty byte string,
encoded as `u`.

#rid("DISC-9") The entry's `parameters` #strong[MUST] be a JSON object containing the
five required members of Table 5 and, optionally, `inProofHash`, with exactly the values
allowed by the table and no additional members. The `suite` value #strong[MUST] name a
row of Table 2 for the entry's method. An explicit `inProofHash` #strong[MUST] be a
registered value of @sec-disc-hash.

#table(
  columns: (1.16fr, 1.46fr, 1.62fr, 2.03fr), inset: 3pt,
  table.header([*Member*], [*FD*], [*SD*], [*Meaning*]),
  [`disclosure`], [`"credentials"`], [`"matchingStatements"`],
    [Whole credentials or views showing mandatory and selected statements.],
  [`inProofHash`], table.cell(colspan: 2)[`"urn:sparq:vcq:hash:sha-256"` or
    `"urn:sparq:vcq:hash:poseidon2-bn254"`],
    [In-proof hash. The default is SHA-256.],
  [`mode`], [`"disclosed"`], [`"disclosed"`], [Signature mode.],
  [`parameters`], [`{}`], [`{}`], [The version fixes every request limit (Table 6).],
  [`profile`], [`"credentialGraphs"`], [`"positiveDisclosed"`], [Token under the heading of the method's column of Table 3.],
  [`suite`], [FD `suite` in Table 2], [SD `suite` in Table 2], [The string in the first cell of the selected row of Table 2.],
)
Table 5: members of `entry.parameters`.

#table(
  columns: (auto, 1fr, auto), inset: 3pt,
  table.header([*Row*], [*Quantity*], [*Limit*]),
  [1], [Disclosed credentials per method proof, at least one], [4],
  [2], [Key-table entries, at least one], [16],
  [3], [UTF-8 bytes of a key-table entry's issuer IRI and verification method IRI, each], [512],
  [4], [Bytes of one canonical document], [8,192],
  [5], [Bytes of one canonical proof configuration], [2,048],
  [6], [Bytes of all canonical documents and canonical proof configurations in a method proof], [32,768],
  [7], [N-Quads of one canonical document], [128],
  [8], [N-Quads of one canonical proof configuration], [8],
  [9], [N-Quads of all canonical documents in a method proof], [256],
  [10], [Invocations of Hash N-Degree Quads in one RDFC-1.0 run], [64],
  [11], [Permutations taken up at step 5.4 of Hash N-Degree Quads, summed over one run], [1,048,576],
)
Table 6: request limits, inclusive. Rows 2 and 3 apply to full disclosure alone.
All other rows apply to both methods. A run is one canonicalization of a credential
graph or of proof options within Obtain Credential Graph.

#rid("DISC-10") The prover #strong[MUST] refuse and the verifier component #strong[MUST]
reject an input outside an applicable limit of Table 6. If the next invocation or
permutation would exceed row 10 or 11, the executing component #strong[MUST] stop the
run and fail the step of Obtain Credential Graph that started it.

`Supports` tests rows 2 and 3. `Verify` step 4 tests row 1 before building the dataset.
In Build Input Dataset (#msec("sec-alg-dataset")), exceeding row 10 or 11 in step 1
raises `CREDENTIAL_NOT_ADMITTED_ERROR`. Step 3 tests rows 1 and 4 through 9 and raises
`BOUND_EXCEEDED_ERROR` on failure.

#issue(1)[
  #cite("RDF-CANON") leaves the order of permutations open. With a list of more than
  one element, different traversals can reach different counts in rows 10 and 11 and
  hence different admission decisions. Rows 4 through 9 bound canonical forms obtained
  after JSON-LD conversion and proof decoding. Each service sets its own limits on
  intermediate query results. Closing this issue requires a common traversal order and
  limits on bytes received and on evaluation.
]

== Proof representation <sec-disc-proof>

#rid("DISC-11") The method proof, before multibase encoding as `proofValue`,
#strong[MUST] be one UTF-8 JSON text #cite("RFC8259") whose value is a disclosure frame
with exactly the members `request_digest` and `dataset`.

- `request_digest` is an array of 32 numbers representing the bytes of $h$ in order.
  Each byte, from 0 through 255, is written in decimal digits alone.
- `dataset` is an object with exactly the members `credentials` and `salt`.
  - `credentials` is an array of one or more JSON objects. Each is a whole credential
    with a `proof` of the selected cryptosuite for full disclosure, or a derived
    credential of that cryptosuite for selective disclosure.
  - `salt` represents the 32 salt bytes in the same form as `request_digest`.

#block(breakable: false)[
Example 1: full disclosure frame. Each `…` stands for omitted members or bytes.

```json
{
  "request_digest": [94, 6, 211, …],
  "dataset": {
    "credentials": [{
      "@context": ["https://www.w3.org/ns/credentials/v2"],
      "type": ["VerifiableCredential"],
      "issuer": "https://licensing.example/",
      "credentialSubject": { "id": "https://example.org/people/1", … },
      "proof": { "type": "DataIntegrityProof",
                 "cryptosuite": "eddsa-rdfc-2022", … }
    }],
    "salt": [27, 243, 8, …]
  }
}
```
]

A statement can have several conforming method proofs. `Verify` accepts variations
in credential order, object member order and insignificant white space.

= Algorithms <sec-disc-algorithms>

The algorithms follow the conventions of the main specification
(#msec("sec-alg-conventions")) and define the operations (#msec("sec-operations")) that the
two methods have. The stored request is a byte string. `request` is the map that Compute
Request Digest (#msec("sec-alg-digest")) returns for it, and $h$ is the digest returned
with that map. Two requests are equal when their digests are (#msec("sec-statement")).
`entry` is an entry of `request`, and `cfg` is the configuration that
`entry.parameters.suite` and the effective in-proof hash of `entry` select.

`Supports`, `EstablishKey`, `ResultKind` and `Commit` return a value or fail, and the
algorithm of the main specification that runs them names the error. `Derive` and `Order` raise
`CREDENTIAL_NOT_ADMITTED_ERROR`. `Prove` raises `RESULT_NOT_PROVABLE_ERROR` in the cases of
#mreq("VCQ-ANS-6") and `PROOF_CREATION_ERROR` otherwise. On a failed `Verify` step, Verify
Answer Presentation raises `METHOD_PROOF_ERROR` and `Prove` raises `PROOF_CREATION_ERROR`.

== Supports <sec-disc-supports>

Inputs: `request`; `entry`. Output: ok, or a failure.

+ If `request` has `holderBinding`, `statusPolicy`, `validityTime` or `earliestCreated`, fail
  on a credential check.
+ If `entry.parameters.suite` names no row of the method in Table 2, fail.
+ Fail unless the implementation supports `cfg`, this exact pair of suite row and hash.
+ If the issuer policy has another form than listed keys, or `signatureMode` lacks
  `disclosed`, fail.
+ If no trust requirement names the profile of `cfg` and lists a key of its key type, or
  `cryptosuite` lacks the identifier of `cfg`, fail.
+ For full disclosure: if the key table exceeds row 2 or row 3 of Table 6, or one of its
  keys fails the key checks of the profile (#msec("sec-profile-rdfc")), fail.
+ If the query is outside the method's column of Table 3 (#rref("DISC-3")), or
  `maxPresentationBytes` is 0, or the query is ASK and `maxResultSize` is 0, fail.

+ For selective disclosure: if `request` has `inputCommitment`, fail (#mreq("VCQ-ANS-3")).
+ Return ok.

== ResultKind <sec-disc-resultkind>

`ResultKind(request, entry, mode)` determines the result kind for method selection and
result checking.

+ If `mode` is `disclosed`, return the kind for `entry.method` in #rref("DISC-4").
+ Fail.

== EstablishKey <sec-disc-establish>

`EstablishKey(request, entry)` checks the entry against the method version at admission
and verification.

+ If `entry.verificationKey` contains any bytes, fail.
+ If `entry.parameters` fails #rref("DISC-9"), fail.
+ Return `ok`.

== Derive <sec-disc-derive>

In Create step 6 (#msec("sec-alg-create")), selective disclosure runs
`Derive(request, entry, mode, policy, credential, plan)` for each chosen credential before
Build Input Dataset, with `policy` the authorization set of Create step 5. `credential` is
a held credential with its base proof or a held secured view, with the profile and issuer
key that `held` gives for it. Both selective disclosure suite rows admit a held view,
which the holder service selects as a whole. A `plan`, where the holder service made one
in Create step 4, gives a list of JSON pointers for each chosen credential with a base
proof. It is a completed selection, made without a search, so Create step 6 raises no
`RESULT_NOT_PROVABLE_ERROR` for it: `Derive` validates it, `Order` tests distinctness
(#rref("DISC-12")) and Create step 8 tests the presentation header and the answer.

+ Require `mode` to be `disclosed` and `credential` to carry exactly one proof, either
  a base proof or a derived proof of the cryptosuite of `cfg`. Under `bbs-2023`, require
  that the proof value header identifies the feature option `baseline` #cite("VC-DI-BBS").
+ If the input carries a base proof, take its list of JSON pointers from `plan`, or let
  the holder service choose one where there is no plan. Run Add
  Derived Proof of the selected cryptosuite (#cite("VC-DI-ECDSA") or #cite("VC-DI-BBS"))
  with the document obtained by removing `proof` from `credential`, the base proof as the
  proof, the list as the selective pointers and the context loader
  (#msec("sec-issuance-model")) as the document loader. Its conversion to RDF follows
  step 3 of #msec("sec-profile-rdfc"): JCS lexical forms for `@json` values, lower-case
  language tags.
  Under `bbs-2023`, also supply `featureOption` with the value `"baseline"`.
  If the request binding of `cfg` is _presentation header_, supply $h$ as that header.
  Require success and replace `credential` with the returned derived credential.
+ Run Obtain Credential Graph with the profile of `cfg` (#msec("sec-profile-sd")),
  `credential` as a JSON text and `keyFor` mapping each verification method IRI to
  its key in `policy`. Require success.
+ Return `credential`.

#issue(6)[
  The imported algorithms leave choices that can make verifiers disagree about the
  same proof. #cite("VC-DI-ECDSA") parses a 36-byte proof-scoped public key where its
  examples carry 35 bytes, and permits two readings of the input to the signature check.
  #cite("VC-DI-BBS") cites a superseded draft of #cite("CFRG-BBS") and leaves open how
  to compress the blank node label map and pass the presentation header. For full
  disclosure, #cite("RFC8032") permits two Ed25519 verification equations.
  Profiles that fix the bytes, algorithms and equation, together with the vectors of
  Issue 4, would resolve these differences.
]

== Order <sec-disc-order>

`Order` admits each credential to the configuration and fixes the sequence $C$
(#msec("sec-alg-dataset"), step 2). Inputs: `request`; `entry`; `mode`; `credentials` (the
admitted credentials, each with its credential graph, its issuer record and, for selective
disclosure, its derived proof). Output: $C$. Error:
`CREDENTIAL_NOT_ADMITTED_ERROR`.

#rid("DISC-17")
A prover #strong[MUST] refuse, and a verifier component #strong[MUST] reject, a credential
whose issuer record has another profile or identifier than `cfg`, or a key of another type.
Under `bbs-2023` they #strong[MUST] also refuse or reject a derived proof whose proof value
header identifies a feature option other than `baseline` #cite("VC-DI-BBS"). For full
disclosure they #strong[MUST] also refuse or reject a credential whose issuer record's
`signedMessage` differs from its proof-configuration hash followed by its document hash.

#rid("DISC-12")
For selective disclosure, a prover #strong[MUST] refuse, and a verifier component
#strong[MUST] reject, two derived credentials that can be views of one base proof. Under
`ecdsa-sd-2023` these are two credentials whose derived proofs have equal base-proof
identities (Table 2). Under `bbs-2023` they are two credentials whose issuer records have
equal `issuer` values. A new `bbs-2023` derivation randomizes `bbsProof`, and no value of
the derived proof identifies its base proof uniquely.

For selective disclosure, Build step 2 uses #rref("DISC-12") to establish
#mreq("VCQ-DAT-5"). Under `bbs-2023` views from different issuers come from different
credentials. Under `ecdsa-sd-2023` views with different base-proof identities come from
different credentials on the premise that each issuer creates one base proof per credential
graph (Issue 2). This is the issuer premise of #mreq("VCQ-DAT-5"), on which credential
authenticity (S1 in @sec-disc-sec-soundness) depends.

+ If `mode` is other than `disclosed`, raise the error.
+ If a credential fails #rref("DISC-17"), raise the error.
+ For selective disclosure, if two credentials fail #rref("DISC-12"), raise the error.
+ For full disclosure, let the `orderKey` of a credential be its document hash. For selective
  disclosure, let it be the view hash followed by the base-proof identity, which Table 2
  locates in the derived proof, or the view hash alone under `bbs-2023`.
+ Return the credentials in ascending order of `orderKey`.

== GraphName and blank node labels <sec-disc-names>

`GraphName(request, entry, i)` supplies the name of the credential graph at zero-based
index $i$ in $C$ to Build Input Dataset. Indices use decimal digits with the shortest
spelling.

+ Return the blank node with label `g` followed by the decimal representation of $i$.


#rid("DISC-13") In Build step 3 the prover and verifier component #strong[MUST] replace
each canonical blank node label $ell$ in credential graph $G_i$ by `c` followed by the
decimal representation of $i$, `_` and $ell$, in that order. For example, `c14n0` in
$G_0$ becomes `c0_c14n0`.

== Commit <sec-disc-commit>

`Commit(request, entry, policy, mode, C, salt)` returns the dataset commitment $k$ for
Create step 9 and `Verify` step 7, or fails. `policy` is the authorization set determined
by the listed keys of `request` (#msec("sec-alg-policy"), step 3), $C$ is the ordered
sequence with issuer records, and the admissible salts are the 32-byte strings with at
least one nonzero byte. `Commit` fails if `mode` is other than `disclosed` or `salt` is
not admissible.

#rid("DISC-15") For an agreed commitment the prover #strong[MUST] use the agreed salt.
Otherwise the prover #strong[MUST] draw 32 bytes uniformly at random from a source
suitable for key generation, drawing again on an all-zero value.

In each construction below, hash the indicated bytes with the entry's effective
in-proof hash. A repetition contributes the concatenation of its items in the specified
order. Let $n$ be the length of $C$.

*Full disclosure*

+ Let `policyDigest` be the digest of the following bytes. For each entry of the key
  table use the UTF-8 bytes of its two IRIs and the key bytes specified by `cfg`.

  #text(size: 9pt)[
    ```
    "sparq:proved-evaluator:authenticated-rdf:policy:v5" ‖ 0x00
    ‖ lp(tag of cfg)
    ‖ lp("hashed-canonical-default-graph-union:per-credential-blank-scope")
    ‖ u64le(4) ‖ u64le(16) ‖ u64le(512) ‖ u64le(8192) ‖ u64le(2048) ‖ u64le(32768)
    ‖ u64le(128) ‖ u64le(8) ‖ u64le(256) ‖ u64le(128) ‖ u64le(16384) ‖ u64le(20480)
    ‖ u64le(64) ‖ u64le(1048576)
    ‖ lp(EVALUATION)
    ‖ u32le(number of entries of the key table)
    ‖ for each entry of the key table: lp(issuer) ‖ lp(verificationMethod) ‖ keyBytes
    ```
  ]

+ Return $k$, the digest of the following bytes. Every full disclosure configuration
  uses the first string exactly as written, including when `suite` is `ecdsa-rdfc-2019`.

  #text(size: 9pt)[
    ```
    "sparq:proved-evaluator:authenticated-rdf:eddsa-rdfc-2022:scoped-union:v5" ‖ 0x00
    ‖ policyDigest ‖ salt ‖ u32le(n)
    ‖ for each credential of C: documentHash ‖ proofConfigurationHash
    ```
  ]

`EVALUATION` is the following ASCII string on one line. Concatenate the displayed
lines directly, preserving every character between the outer braces and including
both braces.

```
{"dataset":{"max_dataset_bytes":65536,"max_triples":256,
"max_rows":4096,"max_named_graphs":16},
"canonicalization":{"max_quads":32768,"max_input_bytes":1048576,
"max_output_bytes":1048576,"max_hndq_calls":64,
"max_permutation_steps":1048576},"describe":"OutgoingBlankNodeClosure"}
```

The fourteen integers in step 1 are the limits in rows 1 through 9 of Table 6, the
constants 128, 16384 and 20480, then the limits in rows 10 and 11. The three constants
and `EVALUATION` encode limits of the zkVM method. Here they serve solely as digest
inputs.

The committed data (#mreq("VCQ-STM-3")) of full disclosure are, for each credential of $C$
in order, its canonical document and canonical proof configuration. They omit the issuer
signature and the JSON spelling of each credential. The canonical documents determine the
ordered credential graphs up to blank-node renaming, and with them the issuer IRIs, as
#mreq("VCQ-REQ-20") requires of an agreed commitment. Two hashes digest them: SHA-256 gives
the document hash and the proof-configuration hash, and the effective in-proof hash gives
$k$. Barring a collision of either, $k$ fixes the committed data, the salt, and the issuer, verification
method and key bytes of each key-table entry. The sets of profiles accepted by trust
requirements lie outside it.

*Agreement with the zkVM method.* In #cite("ZKSPARQL-ZKVM") a program evaluates the
query on credentials kept by the holder, and the verifier checks evidence of that
execution. For inputs both methods admit, its `policyDigest` (ZKVM-15,
`sec-zkvm-guest-request`) and $k$ (ZKVM-22, `sec-zkvm-commit`) equal the full disclosure
values byte for byte under all six conditions below.

- Both entries have the same effective in-proof hash, SHA-256 for zkVM version 5
  (ZKVM-34, `sec-zkvm-hash`).
- The zkVM entry names the cryptosuite of `cfg`.
- The zkVM presentation uses hidden mode.
- The zkVM limits have the values of the fourteen integers and `EVALUATION` above.
- The two methods derive the same key table. In particular this holds when every trust
  requirement listing a key of the type of `cfg` names `vcq:DataIntegrityRdfc`.
- Both computations use the same salt and the same ordered canonical documents and
  canonical proof configurations.

An agreed commitment remains subject to #mreq("VCQ-REQ-20") for the signature mode of
its request.

*Selective disclosure*

+ Return $k$, the digest of the following bytes.

  ```
  "sparq:selective-disclosure:v1" ‖ 0x00 ‖ salt
  ‖ for each credential of C: viewHash
  ```

The committed data of selective disclosure are the canonical documents of the views in
the order of $C$. They omit the derived proofs, the base-proof identities, the JSON
spellings and the underlying credentials. The effective in-proof hash alone digests them,
in the view hashes and in $k$. Barring a collision of it, $k$ fixes the committed data and
the salt: views of two different credentials that show the
same graph give the same $k$ for the same salt.


== Prove <sec-disc-prove>

Create step 12 calls `Prove(request, entry, statement, witness)` to produce the method
proof bytes, and takes no release approval (#msec("sec-operations")). The witness consists
of the disclosed credentials in $C$ and the salt.
For selective disclosure the credentials are the outputs of `Derive`.

+ For selective disclosure, if the witness is in either case of the closed list in
  @sec-disc-queries, raise `RESULT_NOT_PROVABLE_ERROR`.

+ Form a disclosure frame as in #rref("DISC-11") with $h$, the disclosed credentials
  in any order and the salt.
+ Serialize the frame as a UTF-8 JSON text. Let `proofBytes` be the resulting bytes.
+ Run `Verify(request, entry, statement, proofBytes)`. On failure raise
  `PROOF_CREATION_ERROR`.
+ Return `proofBytes`.

== Verify <sec-disc-verify>

`Verify(request, entry, statement, proofBytes)` checks a method proof against the
statement in Verify Answer Presentation step 13 and in `Prove` step 4. It reads neither
the time nor local trust material, so it takes no verifier environment
(#msec("sec-operations")). Its keys come from the stored request.

#rid("DISC-18") When the request binding of `cfg` is _presentation header_, the prover
#strong[MUST] use the 32 bytes of $h$ as the presentation header of every derived proof
and the verifier component #strong[MUST] reject any derived proof whose presentation
header differs from $h$.

+ Run `Supports(request, entry)` and `EstablishKey(request, entry)`, in order.
  Require `ok` from both.
+ Run `Parse(proofBytes)` to obtain `frameDigest`, `credentials` and `salt`.
+ Let `policy` be the authorization set computed from the stored request's listed keys
  by step 3 of Resolve Issuer Policy (#msec("sec-alg-policy")). Require all of the
  following.
  - `statement.request` equals `request`.
  - `statement.entry` has the same `method`, `verificationKey` and `parameters` as
    `entry`. For this comparison an absent `inProofHash` equals explicit SHA-256
    (#mreq("VCQ-HASH-2")). The request digest covers the entry as received.
  - `frameDigest` equals $h$.
  - `statement.policy` and `policy` have the same entries.
  - `statement.signatureMode` is `disclosed`.
  - `statement.revealedRecords` is the empty sequence.
  - `statement.resultKind` equals `ResultKind(request, entry, disclosed)`.
+ Require the credential count to be at most the limit in row 1 of Table 6 and `salt`
  to contain at least one nonzero byte.
+ Run Build Input Dataset with `request`, `entry`, `policy`, mode `disclosed` and each
  member of `credentials` as a JSON text with the profile of `cfg`. Let $C$, $D$ and
  the ordered issuer records be the returned sequence, input dataset and records.
+ If `cfg` requires a presentation header, check #rref("DISC-18") for every derived
  proof.
+ Require that `Commit(request, entry, policy, disclosed, C, salt)` succeeds and equals
  `statement.inputCommitment` byte for byte.
+ Evaluate `request.query` over $D$ as in @sec-disc-queries. Apply the following case
  and require `statement.result` to equal the resulting `CanonicalResult` bytes.
  - For full disclosure ASK, use the canonical result of the returned boolean.
  - For full disclosure SELECT, order the solutions by #rref("DISC-5") and use the
    canonical result of that sequence, assigning result blank node labels by first
    occurrence.
  - For selective disclosure, require the boolean `true` and use the canonical result
    of `true`.
+ Return `ok`.

== Parse <sec-disc-parsing>

`Parse(proofBytes)` decodes the frame for `Verify`. Failure of any test fails `Verify`.

+ Parse the entire byte sequence as one UTF-8 JSON text meeting #mreq("VCQ-DOC-1"),
  including inside each credential.
+ Require a top-level object and a `dataset` object with exactly their respective
  member sets from #rref("DISC-11").
+ Require `request_digest` and `dataset.salt` each to be an array of exactly 32 numbers
  whose original tokens have the form and range of #rref("DISC-11"). Decode the arrays in order to
  byte strings `frameDigest` and `salt`, respectively.
+ Let `credentials` be `dataset.credentials`. Require an array of one or more objects.
+ Return `frameDigest`, `credentials` and `salt`.

= Security Considerations <sec-disc-security>

This section is non-normative.

== What the verifier has to trust <sec-disc-sec-trust>

The verifier chooses which keys to list for each issuer. The inference from a successful
check to a statement signed by that issuer rests on four conditions.

- The signature scheme is unforgeable for the keys used. The schemes are Ed25519
  #cite("RFC8032"), ECDSA on P-256 #cite("FIPS186-5") and BBS over BLS12-381
  #cite("CFRG-BBS"). For `ecdsa-sd-2023` this condition covers each proof-scoped key
  pair as well as the issuer key. The issuer destroys the proof-scoped private key after
  signing. Anyone retaining it could add signed N-Quads to a view.
// privacy-claims-allow: BBS proof soundness is a trust assumption qualified by Bb and Issue 3.
- The verifier assumes #dfn[BBS proof soundness]: a BBS proof verifies only if its
  producer knew a valid signature and the message scalars of the signed messages. Whether
  the producer knew the withheld messages themselves stays open.
- SHA-256 and the effective in-proof hash provide #dfn[collision resistance]. Finding two
  distinct inputs with the same digest is computationally infeasible.
- The verifier's software correctly processes JSON-LD with its fixed context copies,
  canonicalizes RDF with RDFC-1.0, verifies the selected cryptosuite and evaluates SPARQL.

A verifier that lists an `ecdsa-sd-2023` key also relies on its issuer to create one base
proof per credential graph, the premise of credential authenticity for views under that
suite (@sec-disc-order).

== Soundness and completeness <sec-disc-sec-soundness>

*Soundness.* An accepted frame supplies a witness directly. Let $C$ be the sequence
recovered in `Verify` step 5 and $s$ the salt read in step 2. Subject to the premises
below, the probability of acceptance in the absence of a witness $(C, s)$ for the
relation of #mreq("VCQ-STM-1") is zero. The checks establish
the four conditions of Definition 6 (#msec("sec-statement")).

- *S1, authentic.* In step 5, Build Input Dataset ran Obtain Credential Graph with
  authorization-set keys for each credential, including any that contributed no match.
  It checked #mreq("VCQ-AUT-1") and #rref("DISC-17"), and #mreq("VCQ-DAT-5") for whole
  credentials. For views, #rref("DISC-12") establishes #mreq("VCQ-DAT-5") as
  @sec-disc-order states (Issue 2).
- *S2, committed.* Step 7 computed $k$ from $C$ and $s$. Its binding covers the values
  that @sec-disc-commit lists, subject to collision resistance of the effective in-proof
  hash and, for full disclosure, SHA-256.
- *S3, answered.* Step 8 compared the presented bytes with the one canonical result
  over the whole graphs for full disclosure. For selective disclosure it found a
  solution on the dataset $V$ of views. The query belongs to the monotone fragment,
  so under the monotonicity lemma `true` is a contained result meeting
  #mreq("VCQ-ANS-2").
- *S4, within bounds and checked.* Steps 1, 4 and 5 enforced the request limits.
  Verify Answer Presentation checked `maxResultSize` before calling `Verify`.
  Step 1 admits only requests free of credential checks.

Concluding that the issuer signed the data also rests on the conditions of
@sec-disc-sec-trust. S3 is independent of the base-proof premise of S1, since the result
is evaluated over the disclosed graphs.

*From views to whole credentials.* For a selective disclosure result, consider the
following four premises.

+ Each view embeds in the graph secured by its base proof by an injective renaming of
  blank nodes, a map that keeps distinct blank nodes distinct.
+ Different views in $C$ come from different base proofs.
+ Each issuer makes one base proof per credential, with identity as in
  #mreq("VCQ-DAT-5").
+ Each whole credential graph passes #msec("sec-conversion") with the issuer of its view.

Build the whole dataset in the order of the views. The separate blank node scopes let
the individual maps combine into one injective map. It preserves each graph name.
Because the issuers agree, it also preserves the triples of `vcq:verifiedIssuers`.
Thus the whole dataset contains $V$, and the lemma carries the ASK solution to it.

#issue(2)[
  The first premise needs an analysis of how the cryptosuites' label maps preserve
  the embedding. The second relies on the proof-scoped public key for `ecdsa-sd-2023`
  and on one credential per issuer for `bbs-2023`. Relaxing the latter rule requires an
  identity that survives derivation. The last two premises depend on issuer conduct.
  Two base proofs of one graph could count twice, and a second credential root in a
  whole graph could prevent construction of the dataset; the first would also void S1
  under `ecdsa-sd-2023`. For `FILTER`, Issue 1 of
  #msec("sec-lemma-proof") also leaves open whether every comparison in Table 3 preserves
  its value or error under injective blank node renaming. Closing this issue requires
  the label and filter analyses and an identity the verifier can compare, such as a
  required IRI for the credential root.
]

*Assurance.* The monotonicity lemma is _proved_ for patterns without `FILTER` in
#msec("sec-lemma-proof"). Verification of derived proofs is _tested_ for conformance
against two published examples per cryptosuite, using the published presentation
headers for BBS. Verification of `ecdsa-rdfc-2019` is _tested_ against one published
credential. These tests use the implementation's RDF form (Table 8). The remaining
steps, including the verifier's recomputation, are _assumed_.

#issue(3)[
  The argument assumes correct conversion from JSON-LD to the credential graph,
  `eddsa-rdfc-2022` verification, dataset construction, commitments, agreement of query
  evaluation with Definition 2, and comparison of canonical results. It also depends
  on the claims marked _assumed_ in Table 7, among them the ECDSA signing assumptions
  (code Ec), on the agreement of evaluators on datatypes (Issue 7), and on the premise
  that every value that `Verify` reads from `request` is determined by the canonical
  N-Quads of the stored request. The evidence needed comprises the vectors of Issue 4, differential tests
  against a second SPARQL 1.2 implementation and an analysis of each cryptosuite as a
  whole under the assumptions of Table 7.
]

*Completeness.* Take the premises of #mreq("VCQ-STM-2") and a witness of the entry's
configuration (#rref("DISC-17")) outside the two selective disclosure exceptions of
@sec-disc-queries. Both services also count rows 10 and 11 of Table 6 alike (Issue 1) and
interpret the cryptosuite algorithms alike (Issue 6).

For an already derived credential `Derive` checks and returns the same credential.
A holder with the base proof can instead derive a fresh proof for $h$ to satisfy the
header condition. Given the request and entry, $C$ and $s$ determine the dataset,
commitment and result by Build, `Commit`, #rref("DISC-5") and #rref("DISC-19").
Consequently `Prove` can serialize the witness and pass its own `Verify` check, and
the verifier service obtains the same result. This argument is _assumed_ (Issue 3).

== Binding and possession <sec-disc-sec-binding>

*Binding* (#mreq("VCQ-STM-4")). The methods bind each field directly
(#mreq("VCQ-STM-6")): `Verify` recomputes it from the request and the frame (@sec-disc-verify). For
one request and entry, a frame determines the commitment and the canonical result, the
policy follows from the request, and the other three fields are constants. A request has
one entry per method (#mreq("VCQ-REQ-14")), and the two methods accept different issuer
proofs, so verifier components with the same datatype recognition and comparison rules
accept a frame for one statement of a request (Issue 7). Two stored requests count
as one request when their canonical N-Quads are equal, since $h$ is the SHA-256 digest of
those bytes. Acceptance for two requests with different canonical N-Quads needs a
SHA-256 collision. Assurance: _assumed_, on the determinism of the algorithms and on
`Verify` reading from `request` only values that the canonical N-Quads determine
(Issue 3).

*Possession.* Under full disclosure and `ecdsa-sd-2023`, no value of a method proof depends
on both the request and a secret of its producer: whoever has the disclosed credentials, a
verifier that received them included, can form a method proof for another request that they
satisfy. Under `bbs-2023` a derived proof verifies for one presentation header. Assuming
BBS proof soundness, a derived proof for $h$ was generated by a party that knew a valid
BBS signature and its message scalars, after the request was created if its challenge was
unpredictable until then. Whether that party knew the withheld messages or held the
serialized base proof stays unknown, and so does who assembled the frame. A recipient of the derived proof can still
assemble a frame of its own, for that request alone.


== Security by configuration, classical and quantum <sec-disc-sec-table>

Table 7 uses the adversaries of #msec("sec-adversaries"). The left column of each pair
is classical (Cl.) and the right quantum (Qu.). A quantum adversary can also keep
today's presentations for later analysis. Panel (a) gives the four configurations whose
in-proof hash is SHA-256 and panel (b) the four whose in-proof hash is Poseidon2-BN254.
The panels differ in the two commitment rows alone. Commitment binding covers the values
that @sec-disc-commit lists. Codes joined by a comma require both conditions. Ed, Ec, Sd and Bb each also
require H.

(a) In-proof hash `urn:sparq:vcq:hash:sha-256`

#compact[
  #table(
    columns: (3.8fr,) + (1fr,) * 8, inset: 2.7pt,
    table.header(
      table.cell(rowspan: 2)[*Property*],
      table.cell(colspan: 2)[*`eddsa-rdfc-2022`*],
      table.cell(colspan: 2)[*`ecdsa-rdfc-2019`*],
      table.cell(colspan: 2)[*`ecdsa-sd-2023`*],
      table.cell(colspan: 2)[*`bbs-2023`*],
      [*Cl.*], [*Qu.*], [*Cl.*], [*Qu.*], [*Cl.*], [*Qu.*], [*Cl.*], [*Qu.*],
    ),
    [Issuer authenticity], [Ed], [Q], [Ec], [Q], [Sd], [Q], [Bb], [Q],
    [Result is an answer over the disclosed dataset], [R], [R], [R], [R], [R], [R], [R], [R],
    [`true` extends to whole credentials], [n/a], [n/a], [n/a], [n/a], [Sd, I], [Q], [Bb, I], [Q],
    [Statement binding], [B], [Bq], [B], [Bq], [B], [Bq], [B], [Bq],
    [Commitment binding], [H], [Hq], [H], [Hq], [H], [Hq], [H], [Hq],
    [Commitment hiding from a party without the method proof], [C], [Cq], [C], [Cq], [C], [Cq], [C], [Cq],
    [Hiding of withheld N-Quad content], [n/a], [n/a], [n/a], [n/a], [W], [Wq], [Z, W], [Z, Wq],
    [Unlinkable presentations], [L], [L], [L], [L], [L], [L], [L], [L],
    [Evidence of possession after request creation], [N], [N], [N], [N], [N], [N], [G], [Q],
    [Acceptance at most once per challenge], [M], [M], [M], [M], [M], [M], [M], [M],
  )
]

(b) In-proof hash `urn:sparq:vcq:hash:poseidon2-bn254`

#compact[
  #table(
    columns: (3.8fr,) + (1fr,) * 8, inset: 2.7pt,
    table.header(
      table.cell(rowspan: 2)[*Property*],
      table.cell(colspan: 2)[*`eddsa-rdfc-2022`*],
      table.cell(colspan: 2)[*`ecdsa-rdfc-2019`*],
      table.cell(colspan: 2)[*`ecdsa-sd-2023`*],
      table.cell(colspan: 2)[*`bbs-2023`*],
      [*Cl.*], [*Qu.*], [*Cl.*], [*Qu.*], [*Cl.*], [*Qu.*], [*Cl.*], [*Qu.*],
    ),
    [Issuer authenticity], [Ed], [Q], [Ec], [Q], [Sd], [Q], [Bb], [Q],
    [Result is an answer over the disclosed dataset], [R], [R], [R], [R], [R], [R], [R], [R],
    [`true` extends to whole credentials], [n/a], [n/a], [n/a], [n/a], [Sd, I], [Q], [Bb, I], [Q],
    [Statement binding], [B], [Bq], [B], [Bq], [B], [Bq], [B], [Bq],
    [Commitment binding], [P, H], [Pq, Hq], [P, H], [Pq, Hq], [P], [Pq], [P], [Pq],
    [Commitment hiding from a party without the method proof], [Cp], [Cpq], [Cp], [Cpq], [Cp], [Cpq], [Cp], [Cpq],
    [Hiding of withheld N-Quad content], [n/a], [n/a], [n/a], [n/a], [W], [Wq], [Z, W], [Z, Wq],
    [Unlinkable presentations], [L], [L], [L], [L], [L], [L], [L], [L],
    [Evidence of possession after request creation], [N], [N], [N], [N], [N], [N], [G], [Q],
    [Acceptance at most once per challenge], [M], [M], [M], [M], [M], [M], [M], [M],
  )
]
Table 7: security properties by configuration and adversary. “n/a” marks properties
that apply only to views, since full disclosure shows whole credentials.

The following assessments give the reason and assurance for each code. The search
estimates describe the best known generic attacks (#msec("sec-sec-agility")). A query in such
an estimate is one call to the idealized function used in the analysis.

- *R.* _Assumed_ on the software of Issue 3. Step 8 of `Verify` evaluates the query
  directly, so agreement with the result over the disclosed dataset is independent
  of cryptographic hardness.
- *Ed.* Ed25519 unforgeability is _proved_ in #cite("BCJZ-2021") under the
  #dfn[discrete logarithm assumption], which says that recovering the secret scalar
  from the public point is infeasible. The proof models the hash as a #dfn[random
  oracle], a public random function that answers consistently on repeated inputs.
  Application to the verification equation depends on Issue 6.
- *Ec.* ECDSA unforgeability is _proved_ in the #dfn[generic group model]
  #cite("BROWN-2005"), in which a party works with group elements through group
  operations and equality tests. The theorem requires a hash that is collision resistant
  and uniform, conditions on the function converting a curve point to a signature
  integer, and ephemeral private keys from a pseudorandom generator. That the issuer's
  P-256 signing procedure meets these hypotheses, including where it derives the
  ephemeral key deterministically, is _assumed_ (Issue 3).
- *Sd.* As Ec, with the same qualification, for the issuer's key and each proof-scoped
  key pair (@sec-disc-sec-trust). _Assumed_: the editors know of no analysis of
  `ecdsa-sd-2023` as a whole.
- *Bb.* BBS signature unforgeability is _proved_ in #cite("TESSARO-ZHU-2023") under the
  $q$-strong Diffie–Hellman assumption, with $q$ the maximum number of signing queries,
  for a fixed message count, sampled generators and a random signature exponent. For the
  #dfn[interactive protocol] of that paper, in
  which the verifier supplies a challenge during the exchange, special soundness is
  _proved_ in Appendix B of the full version on a different assumption: that finding a
  nontrivial relation among the generators is infeasible. Fix the parameters,
  verification key, disclosed positions and values. From two accepting exchanges
  with the same first message and different challenges, an extractor recovers a valid
  signature and message scalars consistent with the disclosed messages. In
  #cite("CFRG-BBS"), a hash supplies the challenge, and CoreSign (Section 3.6.1) derives
  the signature exponent from a hash. Unforgeability with that exponent is _assumed_
  (Issue 3), and so is soundness of these #dfn[non-interactive proofs] and their use in
  `bbs-2023`.
- *I.* The inference to whole credentials is _assumed_ on the four premises and the
  monotonicity argument of @sec-disc-sec-soundness (Issue 2).
- *Q.* The property fails. A quantum computer can recover the signing key from its
  public key by solving the discrete logarithm problem, _proved_ in #cite("SHOR-1997").
- *H, Hq.* SHA-256 collision resistance is _assumed_. Generic collision search takes
  about $2^128$ classical evaluations (H) or $2^85$ quantum queries (Hq) by the
  Brassard–Høyer–Tapp algorithm #cite("BHT-1997").
- *P, Pq.* Collision resistance of Poseidon2-BN254 is _assumed_. The output is one
  field element of about 254 bits. The corresponding estimates are $2^127$ classical
  evaluations (P) and $2^84$ quantum queries (Pq) #cite("BHT-1997"). Algebraic
  cryptanalysis of #cite("POSEIDON2") has a shorter history than that of SHA-256.
  The quantum assessment covers generic attacks only. The full disclosure cells of
  panel (b) add H or Hq for the document and proof-configuration hashes inside $k$.
- *B, Bq.* Direct statement binding is _assumed_ on H or Hq for $h$ and determinism
  of the checks in @sec-disc-sec-binding. Across implementations it also assumes the same
  datatype recognition and comparison rules, and is open for filters over other datatypes
  (Issue 7).
- *C, Cq.* Computational hiding is _assumed_ with SHA-256 modeled as a random function.
  It requires a secret, independently drawn salt with high entropy, as supplied by
  the random draw in #rref("DISC-15"). An agreement needs to provide the same
  randomness and secrecy. A repeated commitment still links presentations (L).
  For a uniform 256-bit salt whose guesses the adversary can test independently,
  quantum search takes about $2^128$ queries #cite("GROVER-1996"), including for
  a commitment recorded earlier.
- *Cp, Cpq.* Computational hiding is _assumed_ on the salt conditions of C and Cq,
  modeling Poseidon2-BN254 as a random function. Analysis of the concrete construction
  remains open (Issue 3).
- *W, Wq.* The claim concerns an observer that has the presentation and public data but
  neither the base proof nor the label key. The holder and the operator of the holder
  service are outside it. When deriving from a base proof, the holder receives the label
  key in it and the operator sees the whole credential. Hiding of withheld content from such an observer is _assumed_ if
  HMAC-SHA-256 under the label key acts as a #dfn[pseudorandom function], one whose
  outputs are computationally indistinguishable from those of a random function, and
  subject to the leakage listed in @sec-disc-priv-learns: labels, positions, for
  `bbs-2023` the signed N-Quad count, and information about the number of blank nodes
  that shuffled labels can convey #cite("VC-DI-BBS"). A pseudorandom label function alone
  does not exclude inference from labels, disclosed statements and positions. Wq takes
  account of quantum search for the 256-bit key #cite("GROVER-1996"). The editors know of
  no analysis of either cryptosuite.
// privacy-claims-allow: The interactive theorem and the assumption for a derived proof have separate assurance levels.
- *Z.* Hiding the undisclosed messages even from an unbounded verifier is _proved_
  for the interactive protocol of #cite("TESSARO-ZHU-2023") (Definition 3, Section 5.2
  and Appendix B of the full version) as #dfn[perfect honest-verifier zero knowledge]
  with an auxiliary input. A simulator that receives the public information and also a
  random point $U$ of G1 with its multiple $x U$, for the issuer's secret
  scalar $x$, reproduces with the same distribution the observations of a verifier that
  follows the protocol. The public key, an element of G2, does not supply
  that pair. A signature $(A, e)$ with its signed message scalars and BBS header does: with the
  public key they give the point $B$, and $x A = B - e A$ (#cite("CFRG-BBS"), Section 3.6.1). For a fresh
  uniform nonzero scalar $r$, the pair is $(U, x U) = (r A, r(B - e A))$.
  Simulation from the public information alone, and the property for the
  non-interactive BBS proof, are _assumed_ (Issue 3).
- *L.* Recurring values allow correlation (@sec-disc-priv-link), so the methods give
  no guarantee of unlinkability. _Assumed_ (Issue 3).
- *N.* No value depends on both the request and a secret (@sec-disc-sec-binding), so the
  methods give no guarantee of possession. _Assumed_ (Issue 3).
- *G.* _Assumed_ on Bb, the binding of the presentation header and an unpredictable
  challenge. For each derived proof, a party that knew a valid BBS signature and its
  message scalars generated it for $h$ (#rref("DISC-18")). Whether that party knew the
  withheld messages or held the serialized base proof stays open, and the frame can have
  another assembler.

- *M.* Holds through the challenge store of the main specification
  (#msec("sec-alg-accept"), #mreq("VCQ-ALG-13")), against both adversaries. A method proof
  can be sent again unchanged, so the methods add nothing. _Assumed_, on the store.

== Resource exhaustion <sec-disc-sec-resources>

The main specification applies `maxPresentationBytes` before a method proof is parsed,
which bounds the frame, its nesting depth and every proof value. `Verify` tests the number
of credentials before it runs an issuance profile. Rows 4 to 9 of Table 6 bound the dataset
to 256 triples in the default graph, and rows 10 and 11 the work of RDFC-1.0 on a credential
graph whose blank nodes are hard to tell apart #cite("RDF-CANON"). Each service bounds the
query at validation (#msec("sec-alg-validate")) and the evaluation by limits of its own
(Issue 1).

On the holder's side, `Derive`, the checks of Create and the `Verify` inside `Prove` run on
the holder's own credentials before Create tests `maxPresentationBytes`, under limits of the
holder service.

== Cryptographic agility and lifetime <sec-disc-sec-agility>

A verifier withdraws a suite row, and so both of its configurations, by omitting its
`suite` from future requests. To withdraw an in-proof hash, it selects a different
effective value in every entry. To withdraw one configuration alone, it names the other
in-proof hash in every entry with that `suite`.

Every registered configuration loses issuer authenticity against the quantum adversary
(Q in Table 7). A post-quantum suite such as `mldsa44-sha256-merkle-2026` needs its own
suite row and analysis (Table 4, note d). Recovery of a signing key can occur at any
time after publication of the public key. A record of earlier acceptance documents
the decision at that time. Later verification of a stored presentation under a
recoverable key gives no assurance of its origin.

= Privacy Considerations <sec-disc-privacy>

This section is non-normative.

== What the verifier learns <sec-disc-priv-learns>

Both methods show the verifier the number of credentials and the salt.

Full disclosure shows every triple of every credential used and each issuer proof,
including its verification method, signature and `created` value when present.

Selective disclosure shows each view and its derived proof with the proof options.
The view contains the mandatory N-Quads and everything the selective pointers bring
into the selection. This can include statements beyond those that match the query.
The derived proof values reveal further information.

- For `ecdsa-sd-2023` the verifier receives the base signature, the proof-scoped
  public key, a signature for each shown non-mandatory N-Quad, labels for the shown
  blank nodes and the positions of mandatory N-Quads.
- For `bbs-2023` the verifier receives the randomized BBS proof, blank node labels,
  positions of shown N-Quads and the presentation header. The proof length together
  with the disclosures reveals the number of signed N-Quads, and the shuffled labels can
  convey information about the number of blank nodes #cite("VC-DI-BBS").

== Linkability <sec-disc-priv-link>

*Credentials.* A verifier comparing presentations can recognize repeated values.

- Under both full disclosure suites the credential content and issuer
  signature can recur.
- Under `ecdsa-sd-2023` the base signature and proof-scoped public key recur across
  derivations. Shown N-Quads can recur with the same labels and signatures.
- Under `bbs-2023` a new derivation randomizes `bbsProof`. `Derive` returns a held
  derived credential unchanged, so its proof can recur. Shown N-Quads, proof options
  including the verification method, blank node labels and positions can still recur.

A match can suggest a common base proof. An issuer can also sign the same data again,
and several credentials can share mandatory N-Quads. Issue 2 of
#msec("sec-priv-correlation") discusses the consequence for
the VC Data Model's correlation requirement.

*Holders and subjects.* A recurring credential links the presentations that carry it.
A claim may identify its subject, who can be someone other than the holder.

*Commitments.* Repeating the commitment inputs and salt repeats $k$, as happens with an
agreed commitment. A fresh salt for each presentation (#mreq("VCQ-ALG-9")) breaks this
link.

== The holder's choices <sec-disc-priv-choices>

The holder service chooses the credentials, unless a dataset commitment was agreed. With
selective disclosure it chooses the pointers when it derives from a base proof, and
selects a held view as a whole when it reuses one.
Under `bbs-2023` a held view passes only if its presentation header is $h$
(#rref("DISC-18")). In deciding what to show, the service can compare the actual views and proof values of eligible choices as described
in #msec("sec-method-selection").

Consent under #mreq("VCQ-ALG-8") covers the whole credentials or the views with their
derived proof values, and the salt. After consent, `Prove` chooses a credential order
and a JSON spelling. The verifier sees both. A fixed rule based on the disclosed values
keeps these choices from conveying additional information.

== Third parties <sec-disc-priv-third>

`Verify` takes keys from the stored request and contexts from fixed copies, so it makes
no network request observable by the issuer.
An operator running the holder service sees the credentials and proofs it processes,
including whole credentials used for derivation. Both methods disclose to the verifier
any claims about third parties present in the supplied credentials or views.

#set heading(numbering: (n) => context if target() != "html" { h(-0.25em) }, supplement: [Appendix A])

= Appendix A: Test vectors <sec-disc-vectors>

This section is non-normative.

#issue(4)[
  Vectors in the form of this specification are still to be published, so
  #mreq("VCQ-MTH-7") is open for both methods, as is the declaration of context copies
  beyond those of #mreq("VCQ-DOC-3"), with their digests (#mreq("VCQ-MTH-5")). The planned set has, for each configuration: a query
  request and credentials as JSON-LD\; one accepted exchange with every intermediate value,
  from the document hashes or view hashes to the method proof\; one rejection for each
  failing step of each algorithm of @sec-disc-algorithms and each binding row of Table 6\;
  and, for `bbs-2023`, a derived proof whose presentation header is a request digest.
  It also includes the queries `ASK {}` and `ASK { ?s ?p ?o }` and a correlated
  `FILTER EXISTS` for #rref("DISC-3"), two holders that hold only a secured view, one
  under each selective disclosure suite and the `bbs-2023` view with the header $h$, an
  agreed commitment with an all-zero salt next to a random draw that needs a second draw,
  two `bbs-2023` credentials of one issuer with and without a plan, with the first error
  of Create, a held `bbs-2023` view whose presentation header is the digest of an earlier
  request, refused with `RESULT_NOT_PROVABLE_ERROR` at Create step 8 and by a direct
  `Prove`, and, once Issue 7 closes, one frame submitted with both booleans for a
  `FILTER` over literals of an unrecognized datatype, of which only the specified result
  is accepted. For codes L and N of Table 7 it includes paired presentations of each
  configuration showing which values recur, and a test that reuses a full credential or
  an `ecdsa-sd-2023` view under a second compatible request. For both full disclosure
  suites it includes a credential whose JSON carries the language tag `en-US`, signed over
  `@en-US` and refused at step 3 of #msec("sec-profile-rdfc"), and a control with the same
  JSON signed over `@en-us` and accepted. #rref("DISC-17") is tested by passing `Order`
  that control with one byte of its issuer record's `signedMessage` changed. `Parse`
  refuses `1e0`, `1.0` and `-0` in either byte array, with `1` and `0` as controls.
]

All tests read credentials as N-Quads, and those of `answers.rs` use the implementation's
local request and presentation.

#table(
  columns: (1.5fr, 3.2fr),
  table.header[Test file and subject][What it asserts],
  [`vectors.rs`, derived proofs], [For two published examples of each of
    #cite("VC-DI-ECDSA") and #cite("VC-DI-BBS"): the published derived proof verifies, under
    `bbs-2023` with its published presentation header, and a change to each of its
    components is rejected.],
  [`vectors.rs`, signing input], [For both full disclosure suites, the signature
    verifies over the two hashes, the second taken over canonical N-Quads with the escapes
    of #cite("RDF-CANON").],
  [`answers.rs`, exchange], [The four SHA-256 configurations are accepted for a supported
    query. A
    changed literal, proof value, commitment or result, and a request with other keys, are
    rejected. Under `bbs-2023`, a derived proof made for one request is
    rejected for a request with another challenge.],
  [`answers.rs`, absence], [Under `ecdsa-sd-2023`, queries with `NOT EXISTS`, `MINUS`,
    `OPTIONAL` and aggregates, and a query that is false over the views, are refused.],
  [`answers.rs`, P-256 credential], [A published `ecdsa-rdfc-2019` credential, as N-Quads, is
    accepted by full disclosure, and its commitment equals the one that the zkVM method's
    relation computes outside its proof system.],
)

Table 8: the tests in `proof-methods/answers/tests` at commit `93c687c`.

#set heading(supplement: [Appendix B])

= Appendix B: Implementation status <sec-disc-status>

This section is non-normative. It describes `proof-methods/answers` at commit `93c687c` on
13 December 2026. The work on Compute Request Digest that the sparq implementations share
is noted in #msec("sec-method-specs").

#table(
  columns: (1.4fr, 3.2fr),
  table.header[Part of this specification][In the implementation],
  [Request, presentation and entry], [A local typed request and presentation. A request can
    offer one method once per cryptosuite, the presentation names the cryptosuite, and a
    repeated verification method IRI is refused. The five required members of `parameters`
    are as specified.],
  [Disclosed credentials (@sec-disc-proof)], [For every configuration a record of three
    members: the N-Quads of the credential or view, the N-Quads of the proof configuration,
    and the bytes of the signature or of the derived proof value. The JSON-LD form and its
    conversion are pending.],
  [Disclosure frame (@sec-disc-proof)], [The two outer objects and the two byte arrays, as
    specified.],
  [Configurations (Table 2)], [The four SHA-256 configurations. An `ecdsa-rdfc-2019` key
    is a P-256 key.],

  [In-proof hash (@sec-disc-hash)], [The code implements only the SHA-256 value of the
    in-proof hash.],
  [Graph names and labels (@sec-disc-names)], [Other labels than specified: a graph name
    derived from a hash of the request digest and the index, and blank node labels that
    count credentials from 1.],
  [Result comparison], [Typed values, with the rows of a SELECT result sorted by the text
    form of their terms. The canonical result of the main specification is pending.],
)

Table 9: the implementation and this specification.

The code does not yet meet every requirement of this draft. The sparq project records each
place where the code differs from this draft as an implementation task, named by the
requirement identifiers of this document.

#set heading(supplement: [Appendix C])

= Appendix C: Requirement index <sec-disc-req-index>

The class letters are those of @sec-disc-conformance. DISC-6, DISC-7 and DISC-14 are
retired. The rule formerly identified by DISC-16 is in #msec("sec-profile-sd").
These identifiers remain reserved.

#table(
  columns: (auto, 1fr, auto, auto), inset: 4pt,
  table.header([*Identifier*], [*Subject*], [*Binds*], [*Section*]),
  [#rref("DISC-1")], [Permitted outputs and failures of each operation], [P], [@sec-disc-conformance],
  [#rref("DISC-2")], [Agreement with `Verify`], [V], [@sec-disc-conformance],
  [#rref("DISC-3")], [Query admission by algebra translation], [P, V], [@sec-disc-queries],
  [#rref("DISC-4")], [Result kind for the method and mode], [P, V], [@sec-disc-queries],
  [#rref("DISC-5")], [Full disclosure SELECT order and tie breaking], [P, V], [@sec-disc-queries],
  [#rref("DISC-8")], [Empty verification key], [E], [@sec-disc-entry],
  [#rref("DISC-9")], [Table 5 members, registered `suite` and in-proof hash], [E], [@sec-disc-entry],
  [#rref("DISC-10")], [Request limits and stopping a canonicalization run], [P, V], [@sec-disc-entry],
  [#rref("DISC-11")], [Disclosure frame and byte representation], [MP], [@sec-disc-proof],
  [#rref("DISC-12")], [Two views that can come from one base proof], [P, V], [@sec-disc-order],
  [#rref("DISC-13")], [Blank node labels per credential graph], [P, V], [@sec-disc-names],
  [#rref("DISC-15")], [Agreed or randomly drawn nonzero salt], [P], [@sec-disc-commit],
  [#rref("DISC-17")], [Profile, identifier, key type, BBS feature option and full disclosure signed message], [P, V], [@sec-disc-order],
  [#rref("DISC-18")], [Request digest as presentation header], [P, V], [@sec-disc-verify],
  [#rref("DISC-19")], [Implicit timezone for comparisons], [P, V], [@sec-disc-queries],
  [#rref("DISC-20")], [Digest functions for the selected entry], [P, V], [@sec-disc-hash],
)
Table 10: requirements by identifier and class of product.

#set heading(supplement: [Appendix D])

= Appendix D: Revision history <sec-disc-revisions>

This section is non-normative.

*14 December 2026.* First version as a proof method specification of
#cite("ZKSPARQL-ANSWERS"). The two methods previously appeared as rows in an
informative implementation companion.


#set heading(numbering: none, supplement: auto)

= References <sec-disc-refs>

== Normative references <sec-disc-refs-normative>

#references((
  ("CFRG-BBS", [
    T. Looker, V. Kalos, A. Whitehead, M. Lodder and G. M. Bernstein.
    #link("https://datatracker.ietf.org/doc/draft-irtf-cfrg-bbs-signatures/")[_The BBS Signature Scheme_].
    IRTF Crypto Forum Research Group, Internet-Draft `draft-irtf-cfrg-bbs-signatures`.
    Work in progress.
  ]),
  ("FIPS180-4", [
    National Institute of Standards and Technology.
    #link("https://doi.org/10.6028/NIST.FIPS.180-4")[_Secure Hash Standard (SHS)_].
    Federal Information Processing Standards Publication 180-4, August 2015.
  ]),
  ("FIPS186-5", [
    National Institute of Standards and Technology.
    #link("https://doi.org/10.6028/NIST.FIPS.186-5")[_Digital Signature Standard (DSS)_].
    Federal Information Processing Standards Publication 186-5, February 2023.
  ]),
  ("RDF-CANON", [
    World Wide Web Consortium.
    #link("https://www.w3.org/TR/2024/REC-rdf-canon-20240521/")[_RDF Dataset Canonicalization_].
    W3C Recommendation, 21 May 2024.
  ]),
  ("RFC2119", [
    S. Bradner. #link("https://www.rfc-editor.org/rfc/rfc2119")[_Key words for use in RFCs to Indicate Requirement Levels_].
    IETF, BCP 14, RFC 2119, March 1997.
  ]),
  ("RFC6901", [
    P. Bryan, K. Zyp and M. Nottingham.
    #link("https://www.rfc-editor.org/rfc/rfc6901")[_JavaScript Object Notation (JSON) Pointer_].
    IETF, RFC 6901, April 2013.
  ]),
  ("RFC8032", [
    S. Josefsson and I. Liusvaara.
    #link("https://www.rfc-editor.org/rfc/rfc8032")[_Edwards-Curve Digital Signature Algorithm (EdDSA)_].
    IRTF, RFC 8032, January 2017.
  ]),
  ("RFC8174", [
    B. Leiba. #link("https://www.rfc-editor.org/rfc/rfc8174")[_Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words_].
    IETF, BCP 14, RFC 8174, May 2017.
  ]),
  ("RFC8259", [
    T. Bray, editor.
    #link("https://www.rfc-editor.org/rfc/rfc8259")[_The JavaScript Object Notation (JSON) Data Interchange Format_].
    IETF, STD 90, RFC 8259, December 2017.
  ]),
  ("SPARQL12-QUERY", [
    World Wide Web Consortium.
    #link("https://www.w3.org/TR/2026/WD-sparql12-query-20261008/")[_SPARQL 1.2 Query Language_].
    W3C Working Draft, 8 October 2026.
  ]),
  ("VC-DI-BBS", [
    World Wide Web Consortium.
    #link("https://www.w3.org/TR/2026/CRD-vc-di-bbs-20260910/")[_Data Integrity BBS Cryptosuites v1.0_].
    W3C Candidate Recommendation Draft, 10 September 2026.
  ]),
  ("VC-DI-ECDSA", [
    World Wide Web Consortium.
    #link("https://www.w3.org/TR/2025/REC-vc-di-ecdsa-20250515/")[_Data Integrity ECDSA Cryptosuites v1.0_].
    W3C Recommendation, 15 May 2025.
  ]),
  ("VC-DI-EDDSA", [
    World Wide Web Consortium.
    #link("https://www.w3.org/TR/2025/REC-vc-di-eddsa-20250515/")[_Data Integrity EdDSA Cryptosuites v1.0_].
    W3C Recommendation, 15 May 2025.
  ]),
  ("ZKSPARQL-ANSWERS", [
    sparq project. _SPARQL Query Answers over Verifiable Credentials_.
    Unofficial Proposal Draft, 14 December 2026. Published on this site as `zksparql-answers`.
  ]),
))

== Informative references <sec-disc-refs-informative>

#references((
  ("BCJZ-2021", [Brendel, J.; Cremers, C.; Jackson, D.; Zhao, M. #emph[The Provable Security
    of Ed25519: Theory and Practice]. IEEE Symposium on Security and Privacy, 2021.
    https://doi.org/10.1109/SP40001.2021.00042.]),
  ("BHT-1997", [Brassard, G.; Høyer, P.; Tapp, A. #emph[Quantum Cryptanalysis of Hash and
    Claw-Free Functions]. ACM SIGACT News 28(2), 1997.
    https://doi.org/10.1145/261342.261346.]),
  ("BROWN-2005", [Brown, D. R. L. #emph[Generic Groups, Collision Resistance, and ECDSA].
    Designs, Codes and Cryptography 35, 2005. https://doi.org/10.1007/s10623-003-6154-z.]),
  ("GROVER-1996", [Grover, L. K. #emph[A Fast Quantum Mechanical Algorithm for Database
    Search]. ACM Symposium on Theory of Computing, 1996.
    https://doi.org/10.1145/237814.237866.]),
  ("POSEIDON2", [Grassi, L.; Khovratovich, D.; Schofnegger, M. #emph[Poseidon2: A Faster
    Version of the Poseidon Hash Function]. AFRICACRYPT 2023.
    https://eprint.iacr.org/2023/323.]),
  ("SHOR-1997", [Shor, P. W. #emph[Polynomial-Time Algorithms for Prime Factorization and
    Discrete Logarithms on a Quantum Computer]. SIAM Journal on Computing 26(5), 1997.
    https://doi.org/10.1137/S0097539795293172.]),
  ("TESSARO-ZHU-2023", [Tessaro, S.; Zhu, C. #emph[Revisiting BBS Signatures].
    EUROCRYPT 2023. https://doi.org/10.1007/978-3-031-30589-4_24. Full version:
    Cryptology ePrint Archive, Paper 2023/275. https://eprint.iacr.org/2023/275.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 2026. Published on this site as
    `zk-merkle-cryptosuite`.]),
  ("ZKSPARQL-ZKVM", [The sparq project. #emph[zkVM Proof Method for SPARQL Query Answers].
    Published on this site as `zksparql-zkvm-method`.]),

))
