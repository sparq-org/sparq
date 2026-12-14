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
  `urn:sparq:vcq:method:selective-disclosure:v1` carries credentials that the holder derived
  under `ecdsa-sd-2023` or `bbs-2023`. Each shows the statements that the issuer made
  mandatory and those that the holder selects, and the method establishes that an ASK query
  over positive patterns is true. Both methods answer requests that list the issuers' keys,
  in the disclosed signature mode. Each method is specified over a registry of
  configurations, and a table states which security properties hold for each configuration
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

*Full disclosure*, short for `urn:sparq:vcq:method:full-disclosure:v1`, carries each
credential whole, so its result is an exact answer, also about the absence of data.

*Selective disclosure*, short for `urn:sparq:vcq:method:selective-disclosure:v1`, carries
views. Under `ecdsa-sd-2023` #cite("VC-DI-ECDSA") and `bbs-2023` #cite("VC-DI-BBS") an
issuer signs the N-Quads of a credential so that a holder can show some of them: those that
the issuer requires in every presentation and those that the holder selects. For the
queries of its column of Table 3, `true` over the views is `true` over every dataset that
contains them (#msec("sec-answers")), which @sec-disc-sec-soundness relates to the whole
credentials.

== Terminology <sec-disc-terminology>

This specification uses the terms of the main specification as defined there
(#msec("sec-terminology"), #msec("sec-conversion"), #msec("sec-canonical-result")), with
$h$ for the request digest and $k$ for the dataset commitment. It uses _JSON pointer_ as #cite("RFC6901")
defines it.

/ #dfn[configuration]: One combination of a method, an issuance profile, an identifier of
  that profile and a type of issuer key, registered in Table 2.
/ #dfn[disclosed credential]: A secured credential or secured view that a method proof
  carries.
/ #dfn[canonical document]: The canonical N-Quads of a credential graph under RDFC-1.0
  #cite("RDF-CANON"), encoded as UTF-8. The blank node labels in it are the graph's
  #dfn[canonical labels].
/ #dfn[canonical proof configuration]: The canonical N-Quads of a proof's options, as the
  cryptosuite's proof configuration algorithm produces them.
/ #dfn[document hash], #dfn[proof-configuration hash]: The SHA-256 digests
  #cite("FIPS180-4") of a canonical document and of a canonical proof configuration. For the
  configurations of full disclosure they are the last and the first 32 bytes of the issuer
  record's signed message.
/ #dfn[in-proof hash]: The hash function, named in the entry, with which a method computes
  the digests that are its own construction (@sec-disc-hash).
/ #dfn[view hash]: The digest of the canonical document of a view under the in-proof hash.
/ #dfn[base proof]: The issuer proof that an issuer creates under `ecdsa-sd-2023` or
  `bbs-2023` and gives to the holder.
/ #dfn[mandatory N-Quads]: The N-Quads of a credential that the JSON pointers in its base
  proof, the mandatory pointers, select.
/ #dfn[derived credential], #dfn[derived proof]: The document that the Add Derived Proof
  algorithm of the cryptosuite outputs for a credential, its base proof and a list of JSON
  pointers, and the proof in that document. A derived credential is a secured view that
  shows the mandatory N-Quads and the N-Quads that the pointers select.
/ #dfn[proof-scoped key pair]: The P-256 key pair that an issuer of `ecdsa-sd-2023` creates
  for one base proof. Its public key is the #dfn[proof-scoped public key], which the base
  proof and every derived proof made from it carry.
/ #dfn[BBS header], #dfn[presentation header]: Under `bbs-2023`, the hash of the canonical
  proof configuration followed by the hash of the mandatory N-Quads, which the issuer signs
  together with the other N-Quads (`bbsHeader`), and the byte string that a holder binds into
  one derived proof (`presentationHeader`).
/ #dfn[base-proof identity]: For a configuration that has one, a byte string that is equal
  for all derived proofs of one base proof (Table 2).
/ #dfn[key table]: For a request and a configuration of full disclosure, one entry, of an
  issuer, a verification method and a key, for each verification method IRI that a trust
  requirement naming the configuration's profile lists with a key of the configuration's
  key type. The entries are in ascending order of the UTF-8 bytes of those IRIs, each of
  which has one issuer and one key (#mreq("VCQ-AUT-6")).
/ #dfn[disclosure frame]: The JSON object that a method proof encodes (@sec-disc-proof).

Byte layouts use this notation: `a ‖ b` is `a` followed by `b`; `u32le(n)` and `u64le(n)`
are the integer $n$ in 4 and in 8 bytes, least significant byte first; `lp(b)` is
`u64le` of the length of `b`, followed by `b`; a text in quotation marks stands for its ASCII
bytes; `0x00` is one zero byte. Byte strings are ordered byte by byte, as unsigned values,
and a proper prefix precedes its extensions.

== Conformance <sec-disc-conformance>

The Abstract, the Status of This Document, the sections marked as non-normative, and all
examples, notes and issues in this specification are non-normative. Everything else is
normative.

The key word #strong[MUST] in this document is to be interpreted as described in BCP 14
#cite("RFC2119") #cite("RFC8174") when, and only when, it appears in all capitals, as shown
here.

Each requirement is a passage with BCP 14 key words that begins with its identifier, of the
form `DISC-<n>`, in brackets. @sec-disc-req-index assigns each identifier to the classes of
products that it binds. A product conforms relative to one method IRI, one configuration
and one in-proof hash when it meets every requirement assigned to its class
(#mreq("VCQ-MTH-9")).

/ Conforming entry (E): A proof method entry of a query request that meets #rref("DISC-8")
  and #rref("DISC-9").
/ Conforming method proof (MP): A byte sequence that meets #rref("DISC-11") and for which
  `Verify` (@sec-disc-verify) returns ok, relative to a request, an entry and a statement.
/ Conforming prover (P): The component of a holder service that implements the operations
  of @sec-disc-algorithms.
/ Conforming verifier component (V): The component of a verifier service that implements
  `Verify` and the operations that it runs.

#rid("DISC-1")
For every input of each of its operations, a prover #strong[MUST] return an output that the
algorithm of @sec-disc-algorithms permits for that input, or raise the error that the
algorithm raises.

#rid("DISC-2")
For every input that the verification algorithm of the main specification
(#msec("sec-alg-verify"), step 13) can pass to it, a verifier component #strong[MUST] return
ok exactly when the algorithm of @sec-disc-verify returns ok, and a failure otherwise.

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
    conversion uses the context copies of the service that runs it. Their digests are part
    of Issue 4.],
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
    `parameters` of Table 5, which name the configuration and the in-proof hash.
    `EstablishKey` compares both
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
    open, except that under `bbs-2023` each derived proof was generated for $h$ from its
    base proof (@sec-disc-sec-binding).],
  [#decl("16")], [Entry points], table.cell(colspan: 2)[One: `Verify` with the stored
    request. @sec-disc-status describes the implementation.],
  [#decl("17")], [Soundness and completeness], table.cell(colspan: 2)[@sec-disc-sec-soundness],
  [#decl("18")], [Limits before expensive work], table.cell(colspan: 2)[Table 6 and
    @sec-disc-sec-resources],
  [], [Test vectors], table.cell(colspan: 2)[@sec-disc-vectors],
)

Table 1: the declaration of the two methods.

== Configurations <sec-disc-configurations>

Table 2 registers the configurations. An entry names one in the member `suite` of its
`parameters` (#rref("DISC-9")).

#table(
  columns: (1fr, 0.8fr, 1.5fr, 1.1fr, 2.4fr),
  table.header[`suite`][Method][Profile and identifier][Issuer key, as a Multikey][What the
    configuration supplies],
  [`eddsa-rdfc-2022`], [Full disclosure], [`vcq:DataIntegrityRdfc`, `eddsa-rdfc-2022`
    #cite("VC-DI-EDDSA")],
    [Ed25519, `z6Mk…`], [Tag
    `eddsa-rdfc-2022:rdfc-1.0:sha-256:ed25519-strict:assertionMethod`. Key bytes: the public
    key of 32 bytes.],
  [`ecdsa-rdfc-2019`], [Full disclosure], [`vcq:DataIntegrityRdfc`, `ecdsa-rdfc-2019`],
    [P-256, `zDna…`], [Tag `ecdsa-rdfc-2019:rdfc-1.0:sha-256:p256:assertionMethod`. Key
    bytes: the compressed point of 33 bytes.],
  [`ecdsa-sd-2023`], [Selective disclosure], [`vcq:DataIntegritySd`, `ecdsa-sd-2023`],
    [P-256, `zDna…`], [Base-proof identity: the proof-scoped public key, as the 35 bytes
    that the derived proof value carries: the Multikey header `0x8024` and the compressed
    point. Request binding: none.],
  [`bbs-2023`], [Selective disclosure], [`vcq:DataIntegritySd`, `bbs-2023` with the feature
    option baseline and the ciphersuite BLS12-381-SHA-256 of #cite("CFRG-BBS")],
    [BLS12-381 G2, Multikey header `0xeb01`], [Base-proof identity: none\; at most one
    credential per issuer (#rref("DISC-12")). Request binding: presentation header, which is
    $h$ (#rref("DISC-18")).],
)

Table 2: the registered configurations.

The algorithms of @sec-disc-algorithms read a configuration, written `cfg`, through the
columns of Table 2. A configuration of full disclosure supplies an issuance profile with the
coverage `whole` whose signed message is the proof-configuration hash followed by the
document hash, a tag of its own and a key encoding of fixed length. One of selective
disclosure supplies an issuance profile with the coverage `view`, a base-proof identity or the rule of one credential per issuer, and
a request binding, _none_ or _presentation header_. The entry names the in-proof hash
(@sec-disc-hash). The hash functions of the document hash, of the proof-configuration hash
and of the cryptosuites, and everything else, are constants of the method version, and
`Verify` establishes the statement by recomputation.

A later version of this specification registers a further configuration by a new row with a
new `suite` value, once the following is shown for it, each point with an assurance of
#mreq("VCQ-MTH-6"):

- its signature scheme is unforgeable under chosen-message attack;
- a proof of the configuration verifies under no other registered configuration;
- for selective disclosure, a derived proof verifies only for N-Quads that one base proof
  authenticates, and either all derived proofs of one base proof have one base-proof
  identity or the configuration admits one credential per issuer;
- its columns of Table 7 are stated for both adversaries.

The properties of Table 7 are claimed for the registered configurations alone.

== In-proof hash <sec-disc-hash>

An entry names its in-proof hash in the member `inProofHash` of its `parameters` (Table 5),
by an identifier of the registry of the main specification (#msec("sec-in-proof-hash")). Two
values are registered, each with an output of 32 bytes:

/ `urn:sparq:vcq:hash:sha-256`: SHA-256 #cite("FIPS180-4"). An entry without the member
  `inProofHash` names this value.
/ `urn:sparq:vcq:hash:poseidon2-bn254`: The Poseidon2 hash over the scalar field of BN254
  #cite("POSEIDON2") that the main specification defines for a byte string.

The in-proof hash computes these digests, each from the input bytes that this specification
gives for it, with their tags, salt and lengths, so the two values differ in the function
alone:

- full disclosure: `policyDigest` and the dataset commitment $k$ (@sec-disc-commit)\;
- selective disclosure: the view hash, which also begins the order key of `Order`
  (@sec-disc-order), and the dataset commitment $k$ (@sec-disc-commit).

Every other hash is fixed. The document hash and the proof-configuration hash are SHA-256,
because they are the two halves of the signed message of `eddsa-rdfc-2022` and
`ecdsa-rdfc-2019`\; under full disclosure the order key and the input of $k$ carry them
unchanged. `ecdsa-sd-2023`, `bbs-2023` and every other issuer cryptosuite fix the hashes
inside them. The request digest $h$ and the other digests of the main specification are
SHA-256 (#mreq("VCQ-DOC-9")).

#rid("DISC-20")
A prover and a verifier component #strong[MUST] compute every digest of the list above with
the in-proof hash of the entry, and every other digest with the function that this
specification, the main specification or the cryptosuite fixes for it.

These methods prove nothing in zero knowledge, so binding the choice of in-proof hash means
that the verifier recomputes every digest of that list with the value that the entry names:
`Verify` requires that the entry of the statement has the `parameters` of the entry, and
recomputes the view hashes and $k$ with that value (@sec-disc-verify, steps 3, 5 and 7).
`Supports` and `EstablishKey` fail for an entry that names an unregistered value
(#rref("DISC-9"), #mreq("VCQ-HASH-3")). The digests of full disclosure equal those of the
zkVM method only between entries that name the same in-proof hash (@sec-disc-commit).

Both methods compute these digests natively, outside any proof system, so the choice of
value adds little to the work of the prover or of the verifier.

== Supported queries and results <sec-disc-queries>

#rid("DISC-3")
`Supports` (@sec-disc-supports) #strong[MUST] fail for a query unless the algebra expression
that the translation of #cite("SPARQL12-QUERY") gives for it has only the forms of its
method's column of Table 3. The table names each form by the syntax that produces it, so a
property path that translates to triple patterns is admitted.

#table(
  columns: (1fr, 2.3fr, 2.1fr),
  table.header[Part of the query][Full disclosure][Selective disclosure],
  [Query form], [ASK; SELECT of variables or `*`, with or without `DISTINCT`], [ASK],
  [Triple patterns], table.cell(colspan: 2)[Built from IRIs, literals, blank nodes and
    variables],
  [Graph patterns], [Basic graph patterns; groups; `UNION`; `MINUS`; `GRAPH` with an IRI or a
    variable; `FILTER`; subqueries of the SELECT form of this column], [Basic graph patterns;
    groups; `UNION`; `GRAPH` with an IRI or a variable; `FILTER` over certainly bound
    variables],
  [Filter expressions], [Variables, IRIs and literals; `=`, `!=`, `<`, `>`, `<=`, `>=`;
    `&&`, `||`, `!`; `EXISTS` and `NOT EXISTS` over the graph patterns of this column],
    [Variables, IRIs and literals; the same comparison and logical operators],
  [Solution modifiers], [Projection, `DISTINCT`], [None],
)

Table 3: the supported queries.

Both methods evaluate a query as Definition 2 of the main specification defines an answer
(#msec("sec-answers")): by SPARQL 1.2 #cite("SPARQL12-QUERY") under simple entailment
(#mreq("VCQ-REQ-4")), with the one extension of that definition. `GRAPH` with a variable
ranges over the credential graphs and the issuer graph (#mreq("VCQ-DAT-1")). Literals have
any datatype, and operators the value spaces of that definition.

Each method evaluates every query that `Supports` admits. The closed list of
#mreq("VCQ-ANS-6") is empty for full disclosure and has two cases of the witness for
selective disclosure: two derived credentials that #rref("DISC-12") treats as views of one
base proof, and a derived proof whose required presentation header differs from $h$
(#rref("DISC-18")).

#rid("DISC-19")
A prover and a verifier component #strong[MUST] evaluate every comparison of date and time
values with the implicit timezone `Z`.

For selective disclosure, the translation of the query's graph pattern to the SPARQL algebra
is a pattern $P$ of the following grammar, in which $t$ is an IRI or a variable. The set
$"cb"(P)$ holds the variables that are certainly bound.

$ P ::= "BGP" | "Join"(P_1, P_2) | "Union"(P_1, P_2) | "Graph"(t, P_1) | "Filter"(e, P_1) $

- $"cb"("BGP")$ is the set of the variables of its triple patterns.
- $"cb"("Join"(P_1, P_2))$ is the union, and $"cb"("Union"(P_1, P_2))$ the intersection, of
  $"cb"(P_1)$ and $"cb"(P_2)$.
- $"cb"("Graph"(t, P_1))$ is $"cb"(P_1)$, together with $t$ when $t$ is a variable.
- $"cb"("Filter"(e, P_1))$ is $"cb"(P_1)$, and every variable of $e$ is in $"cb"(P_1)$.

Every solution of $P$ binds every variable of $"cb"(P)$, so such a query is in the monotone
fragment (#msec("sec-answers"), Definition 5).

#rid("DISC-4")
For the disclosed mode, `ResultKind` #strong[MUST] return _exact answer_ for full disclosure
and _contained result_ for selective disclosure. For every other mode it #strong[MUST] return
an error.

#rid("DISC-5")
With full disclosure, the solutions of a SELECT result #strong[MUST] be in the canonical row
order (#msec("sec-canonical-result")) in which solutions that stay tied are ordered as
follows. Their cells are compared column by column in the order of the result's variables,
and two blank nodes compare as the sequences of Unicode code points of their labels in the
dataset (@sec-disc-names). A dataset then has one canonical result for a query.

== Compatibility, issuance link and credential checks <sec-disc-suites>

Table 4 is the compatibility table (#mreq("VCQ-MTH-8")). Its columns "In sparq" and "Test
vector" are informative and describe `proof-methods/answers` at commit `93c687c`. Every
supported row has the one entry point of Table 1, row 16.

#compact[#table(
  columns: (1.25fr, 1.35fr, 0.95fr, 0.8fr, 0.85fr, 1.05fr, 1.5fr, 0.5fr),
  table.header[Profile][Identifier and key][Method][Issuer policy][Signature mode][In
    sparq][Test vector][Note],
  [`vcq:DataIntegrityRdfc`], [`eddsa-rdfc-2022`, Ed25519], [Full disclosure], [Listed keys],
    [Disclosed], [In RDF form (@sec-disc-status)], [None yet (Issue 4)], [],
  [`vcq:DataIntegrityRdfc`], [`ecdsa-rdfc-2019`, P-256], [Full disclosure], [Listed keys],
    [Disclosed], [In RDF form], [One published credential, in RDF form], [],
  [`vcq:DataIntegrityRdfc`], [`ecdsa-rdfc-2019`, P-384], [None], [], [], [No], [None], [(a)],
  [`vcq:DataIntegrityJcs`], [`eddsa-jcs-2022`], [None], [], [], [No], [None], [(b)],
  [`vcq:DataIntegritySd`], [`ecdsa-sd-2023`, P-256], [Selective disclosure], [Listed keys],
    [Disclosed], [In RDF form], [Two published derived proofs, profile step, in RDF form],
    [],
  [`vcq:DataIntegritySd`], [`bbs-2023`, baseline], [Selective disclosure], [Listed keys],
    [Disclosed], [In RDF form], [Two published derived proofs, profile step, in RDF form],
    [],
  [`vcq:JoseCose`], [Each of `EdDSA`, `ES256`, `ES384`], [None], [], [], [No], [None],
    [(c)],
  [`vcq:MerkleRoot`], [Each identifier of #cite("ZK-MERKLE-CRYPTOSUITE")], [None], [], [],
    [No], [None], [(d)],
)]

Table 4: compatibility with the issuance profiles.

Full disclosure takes profiles with the coverage `whole`, because an exact answer needs
whole credential graphs (#mreq("VCQ-DAT-4")), and selective disclosure the profile with the
coverage `view` (#mreq("VCQ-ANS-3")).

/ (a): Two SHA-384 digests are signed, under a key of 49 bytes. Support is a configuration
  of full disclosure with those lengths.
/ (b): The two signed hashes are over JCS forms. Support is a configuration of full
  disclosure with a tag of its own.
/ (c): The signing input of a JOSE or a COSE envelope is signed, which the issuer record
  omits. Support is a configuration of full disclosure whose commitment hashes it.
/ (d): The suite's salted message is signed. Support is a configuration of full disclosure
  whose commitment hashes it and, for selective disclosure, a derived proof that opens
  leaves of the signed trees.

The issuance link of both methods (#mreq("VCQ-ISS-4")) is recomputation: `Verify` runs
Obtain Credential Graph (#msec("sec-issuance-model")) on every disclosed credential, with
keys from the authorization set, and builds the dataset from the graphs that it returns.

`Supports` fails for a request with a credential check. A status entry, a validity period
or a holder's identifier in a disclosed credential is signed data that a query can read\;
whether the credential is unrevoked, valid at some instant or presented by its subject
stays for the verifier to establish (#msec("sec-profile-establishes")).

== Proof method entry <sec-disc-entry>

#rid("DISC-8")
The `verificationKey` of an entry of either method #strong[MUST] be the empty byte string,
whose encoding is `u`. #rid("DISC-9")
The `parameters` of an entry #strong[MUST] be a JSON object with the five required members
of Table 5 and no member outside it. Its `suite` #strong[MUST] be the `suite` value of a
configuration of the entry's method in Table 2, its `inProofHash`, when present,
#strong[MUST] be a registered in-proof hash (@sec-disc-hash), and the other four members
#strong[MUST] have the values that Table 5 gives for the method (Issue 5).

#table(
  columns: (1fr, 1.4fr, 1.4fr, 2.2fr),
  table.header[Member][Full disclosure][Selective disclosure][Meaning],
  [`disclosure`], [`"credentials"`], [`"matchingStatements"`], [What the method proof
    carries: whole credentials, or views of the holder's selection],
  [`inProofHash`], table.cell(colspan: 2)[Optional. `"urn:sparq:vcq:hash:sha-256"` or
    `"urn:sparq:vcq:hash:poseidon2-bn254"`], [The in-proof hash (@sec-disc-hash). Absent:
    SHA-256],
  [`mode`], [`"disclosed"`], [`"disclosed"`], [The signature mode],
  [`parameters`], [`{}`], [`{}`], [The request limits that the method version leaves open
    (#msec("sec-entries")): none],
  [`profile`], [`"credentialGraphs"`], [`"positiveDisclosed"`], [A label of the method's
    column of Table 3],
  [`suite`], [A `suite` value of full disclosure], [A `suite` value of selective
    disclosure], [The configuration (Table 2)],
)

Table 5: the members of `parameters`. Every member other than `inProofHash` is required.

Table 6 lists the request limits, all of which the method version fixes. A
_run_ of RDFC-1.0 is one canonicalization, of a credential graph or of a proof's options,
that Obtain Credential Graph performs.

#table(
  columns: (0.4fr, 3.4fr, 0.9fr),
  table.header[\#][Quantity][Limit],
  [1], [Disclosed credentials in a method proof, at least one], [4],
  [2], [Entries of the key table, at least one], [16],
  [3], [Bytes of the issuer's IRI of such an entry, and bytes of its verification method's
    IRI, each as UTF-8], [512],
  [4], [Bytes of one canonical document], [8,192],
  [5], [Bytes of one canonical proof configuration], [2,048],
  [6], [Bytes of all canonical documents and canonical proof configurations of a method
    proof], [32,768],
  [7], [N-Quads of one canonical document], [128],
  [8], [N-Quads of one canonical proof configuration], [8],
  [9], [N-Quads of all canonical documents of a method proof], [256],
  [10], [Invocations of the Hash N-Degree Quads algorithm in one run of RDFC-1.0
    #cite("RDF-CANON")], [64],
  [11], [Permutations that step 5.4 of Hash N-Degree Quads takes up, summed over one run],
    [1,048,576],
)

Table 6: the request limits. Rows 2 and 3 bind full disclosure, and the other rows bind both
methods.

#rid("DISC-10")
A prover #strong[MUST] refuse, and a verifier component #strong[MUST] reject, an input that
exceeds a limit of Table 6 that binds its method. A run of RDFC-1.0 whose count would exceed
row 10 or row 11 #strong[MUST] end, and the step of Obtain Credential Graph that started it
fails.

`Supports` tests rows 2 and 3. `Verify` tests row 1 in its step 4. Build Input Dataset
(#msec("sec-alg-dataset")) tests rows 1 and 4 to 9 in its step 3, with
`BOUND_EXCEEDED_ERROR`, and meets rows 10 and 11 in its step 1, with
`CREDENTIAL_NOT_ADMITTED_ERROR`.

#issue(1)[
  Two work bounds are open. #cite("RDF-CANON") leaves open the order in which an
  implementation takes up permutations, so the counts of rows 10 and 11 can differ between
  two conforming implementations, except when every list that step 5.4 permutes has one
  element. Table 6 bounds canonical forms, which exist only after JSON-LD conversion and
  proof decoding, and the intermediate results of the evaluation have each service's limits
  alone. A fixed traversal order, and limits on the received bytes and on the evaluation,
  would close this issue.
]

== Proof representation <sec-disc-proof>

#rid("DISC-11")
The method proof of both methods #strong[MUST] be the UTF-8 encoding of a JSON text
#cite("RFC8259") whose value is a disclosure frame: an object with exactly the members
`request_digest` and `dataset`, where `dataset` is an object with exactly the members
`credentials` and `salt`.

/ `request_digest`: The request digest $h$, as an array of 32 numbers, one per byte in
  order. Each number is written with one to three decimal digits and has a value from 0 to
  255.
/ `dataset.credentials`: An array of one or more disclosed credentials, each a JSON object.
  For full disclosure each is a credential with its `proof` of the cryptosuite of `cfg`. For
  selective disclosure each is a derived credential of that cryptosuite.
/ `dataset.salt`: The salt $s$, as an array of 32 numbers in the same form.

Example 1: a disclosure frame of full disclosure. An ellipsis stands for omitted values.

```json
{"request_digest": [182, 47, …, 9],
 "dataset": {
   "credentials": [{"@context": ["https://www.w3.org/ns/credentials/v2", …],
                    "type": ["VerifiableCredential"], …,
                    "proof": {"type": "DataIntegrityProof",
                              "cryptosuite": "eddsa-rdfc-2022", …}}],
   "salt": [91, 3, …, 240]}}
```

The order of the credentials, the order of the members and the white space carry no
meaning, so one statement has many conforming method proofs.

= Algorithms <sec-disc-algorithms>

The algorithms follow the conventions of the main specification
(#msec("sec-alg-conventions")) and define the operations (#msec("sec-operations")) that the
two methods have. `request` is the stored request as Compute Request Digest (#msec("sec-alg-digest")) returned it, the map
with its request digest $h$, and two requests are equal when their digests are. `entry` is
an entry of `request`, and `cfg` is the configuration that `entry.parameters.suite` names.

`Supports`, `EstablishKey` and `ResultKind` return a value or fail, and the algorithm of the
main specification that runs them names the error. `Derive` and `Order` raise
`CREDENTIAL_NOT_ADMITTED_ERROR`. `Prove` raises `RESULT_NOT_PROVABLE_ERROR` in the cases of
#mreq("VCQ-ANS-6") and `PROOF_CREATION_ERROR` otherwise. Every failure inside `Verify` ends
it with a failure, which the main specification reports as `METHOD_PROOF_ERROR`.

#issue(5)[
  Two interfaces with the main specification are open. It gives a method version that fixes
  every request limit an empty `parameters` object (#msec("sec-entries")), where
  #rref("DISC-9") has five or six members. Step 6 of Create (#msec("sec-alg-create")) runs
  Obtain Credential Graph before step 7 runs `Derive`, and `vcq:DataIntegritySd` admits derived
  proofs alone, so a holder service with base proofs has no profile for step 6. Admitting
  members other than limits, and running `Derive` first, would close this issue.
]

== Supports <sec-disc-supports>

Inputs: `request`; `entry`. Output: ok, or a failure.

+ If `request` has `holderBinding`, `statusPolicy`, `validityTime` or `earliestCreated`, fail
  on a credential check.
+ If `entry.parameters.suite` names no configuration of the method in Table 2, or
  `entry.parameters.inProofHash` is present and names no registered in-proof hash
  (@sec-disc-hash), fail.
+ If the issuer policy has another form than listed keys, or `signatureMode` lacks
  `disclosed`, fail.
+ If no trust requirement names the profile of `cfg` and lists a key of its key type, or
  `cryptosuite` lacks the identifier of `cfg`, fail.
+ For full disclosure: if the key table exceeds row 2 or row 3 of Table 6, or one of its
  keys fails the key checks of the profile (#msec("sec-profile-rdfc")), fail.
+ If the query is outside the method's column of Table 3 (#rref("DISC-3")), fail.
+ For selective disclosure: if `request` has `inputCommitment`, fail (#mreq("VCQ-ANS-3")).
+ Return ok.

== ResultKind <sec-disc-resultkind>

Inputs: `request`\; `entry`\; `mode`. Output: a result kind, or a failure.

+ If `mode` is `disclosed`, return the kind that #rref("DISC-4") gives for the method.
+ Fail.

== EstablishKey <sec-disc-establish>

Inputs: `request`; `entry`. Output: ok, or a failure.

+ If `entry.verificationKey` is another value than the empty byte string, fail.
+ If `entry.parameters` fails #rref("DISC-9"), fail.
+ Return ok.

== Derive <sec-disc-derive>

`Derive` supplies the derived credential that selective disclosure uses in the place of a
credential (#msec("sec-alg-create"), step 7\; Issue 5). Inputs: `request`\; `entry`\; `mode`\;
`credential` (a credential with a base proof of the cryptosuite of `cfg`, or a derived
credential of it). Output: a derived credential. Error: `CREDENTIAL_NOT_ADMITTED_ERROR`.

+ If `mode` is another mode than `disclosed`, or `credential.proof` is neither one base proof
  nor one derived proof of the cryptosuite of `cfg`, raise the error.
+ If `credential` has a base proof, let `pointers` be JSON pointers of the holder service's
  choice. Run the Add Derived Proof algorithm of the cryptosuite (#cite("VC-DI-ECDSA"),
  #cite("VC-DI-BBS")) with `credential` without its `proof` as the document, the base proof
  as the proof, `pointers` as the selective pointers and the service's fixed context copies.
  Where the request binding of `cfg` is the presentation header, pass $h$ as that header
  (#rref("DISC-18")). If the algorithm fails, raise the error. Let `credential` be its
  output.
+ Run Obtain Credential Graph (#msec("sec-issuance-model")) with the profile of `cfg`,
  `credential` as a JSON text, and the keys of the authorization set of `request` as
  `keyFor`. If it fails, raise the error.
+ Return `credential`.

#issue(6)[
  The cryptosuite algorithms that Obtain Credential Graph imports (#msec("sec-profile-sd"))
  leave choices open, so two conforming verifier components can differ on one proof.
  #cite("VC-DI-ECDSA") parses a proof-scoped public key of 36 bytes where its examples have
  the 35 of Table 2, and admits two readings of the signed input. #cite("VC-DI-BBS") cites
  a superseded draft of #cite("CFRG-BBS") and leaves the compression of label maps and the
  passing of the presentation header open. #cite("RFC8032") permits two verification
  equations. A profile text that fixes these contracts, with the vectors of Issue 4, would
  close this issue.
]

== Order <sec-disc-order>

`Order` admits each credential to the configuration and fixes the sequence $C$
(#msec("sec-alg-dataset"), step 2). Inputs: `request`; `entry`; `credentials` (the admitted
credentials, each with its credential graph, its issuer record and, for selective
disclosure, its derived proof). Output: $C$. Error:
`CREDENTIAL_NOT_ADMITTED_ERROR`.

#rid("DISC-17")
A prover #strong[MUST] refuse, and a verifier component #strong[MUST] reject, a credential
whose issuer record has another profile or identifier than `cfg`, or a key of another type.

#rid("DISC-12")
For selective disclosure, a prover #strong[MUST] refuse, and a verifier component
#strong[MUST] reject, two derived credentials that can be views of one base proof. Under
`ecdsa-sd-2023` these are two credentials whose derived proofs have equal base-proof
identities (Table 2). Under `bbs-2023` they are two credentials whose issuer records have
equal `issuer` values. A `bbs-2023` derived proof is unlinkable to its base proof by design,
so it carries no value that is equal for every derived proof of one base proof and
different across base proofs, and the issuer is the finest identity that the verifier can
check. A presentation under `bbs-2023` therefore holds at most one credential per issuer.

+ If the issuer record of a credential fails #rref("DISC-17"), raise the error.
+ For selective disclosure, if two credentials fail #rref("DISC-12"), raise the error.
+ For full disclosure, let the `orderKey` of a credential be its document hash. For selective
  disclosure, let it be the view hash followed by the base-proof identity, which Table 2
  locates in the derived proof, or the view hash alone under `bbs-2023`.
+ Return the credentials in ascending order of `orderKey`.

== GraphName and blank node labels <sec-disc-names>

Inputs: `request`\; `entry`\; $i$ (an index of $C$, from 0). Output: a blank node.

+ Return the blank node whose label is `g` followed by the decimal form of $i$: `g0` for the
  first credential of $C$.

#rid("DISC-13")
The renaming of blank nodes in #msec("sec-alg-dataset"), step 3, #strong[MUST] give the
blank node with the canonical label $ell$ in the credential graph $G_i$ the label `c`, the
decimal form of $i$, `_` and $ell$: for example `c0_c14n0`.

== Commit <sec-disc-commit>

Inputs: `request`; `entry`; `mode` (`disclosed`); $C$ (the output of `Order`, with the issuer
records); `salt` (32 bytes, of which at least one is other than zero). Output: $k$
(32 bytes).

#rid("DISC-15")
A prover #strong[MUST] use the salt of an agreed dataset commitment or a salt of 32 bytes
that it drew uniformly at random from a source fit for generating keys. It #strong[MUST]
draw again when all 32 bytes are zero.

*Full disclosure.*

+ Let `policyDigest` be the digest under the in-proof hash of the following bytes. An entry
  of the key table contributes its two IRIs as UTF-8 and the key bytes of `cfg`.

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

2. Return the digest under the in-proof hash of the following bytes, where $n$ is the length
  of $C$. Every configuration of full disclosure uses the first string unchanged.

```
"sparq:proved-evaluator:authenticated-rdf:eddsa-rdfc-2022:scoped-union:v5" ‖ 0x00
‖ policyDigest ‖ salt ‖ u32le(n)
‖ for each credential of C: documentHash ‖ proofConfigurationHash
```

`EVALUATION` is the following ASCII string, on one line and without spaces.

```
{"dataset":{"max_dataset_bytes":65536,"max_triples":256,"max_rows":4096,
"max_named_graphs":16},"canonicalization":{"max_quads":32768,
"max_input_bytes":1048576,"max_output_bytes":1048576,"max_hndq_calls":64,
"max_permutation_steps":1048576},"describe":"OutgoingBlankNodeClosure"}
```

The fourteen integers are rows 1 to 9 of Table 6, three constants, and rows 10 and 11. The
constants and `EVALUATION` are limits of the zkVM method #cite("ZKSPARQL-ZKVM"), used here
as inputs of the digest alone. Short of a collision of the in-proof hash or of SHA-256, the
commitment fixes the issuer, the verification method and the key bytes of every entry of the
key table, the salt and each credential's canonical document and canonical proof
configuration. The issuer signatures,
the JSON form of the credentials and the profiles that a trust requirement accepts are
outside it.

The zkVM method computes a policy digest and a commitment of this layout over credentials
that stay with the holder. The policy digests are equal byte for byte, and so are the
commitments, for inputs that both methods admit, on six conditions: both entries name the
same in-proof hash\; the zkVM entry names the cryptosuite of `cfg`\; its presentation is in
hidden mode\; its limits are the fourteen integers and `EVALUATION`\; both derive the same
key table, as they do when every trust requirement that lists a key of the key type of `cfg`
names `vcq:DataIntegrityRdfc`\; and both take the same salt, canonical documents and
canonical proof configurations. An agreed commitment still serves the one signature mode of
its request (#mreq("VCQ-REQ-20")).

*Selective disclosure.*

+ Return the digest under the in-proof hash of the following bytes.

```
"sparq:selective-disclosure:v1" ‖ 0x00 ‖ salt ‖ for each credential of C: viewHash
```

This commitment fixes the salt and the view graphs. The derived proofs and the base-proof
identities are outside it.

== Prove <sec-disc-prove>

Inputs: `request`\; `entry`\; `statement`\; `witness` (the disclosed credentials of $C$, which
for selective disclosure are outputs of `Derive`, and the salt). Output: `methodProof`.
Errors: `RESULT_NOT_PROVABLE_ERROR`\; `PROOF_CREATION_ERROR`.

+ For selective disclosure, if `witness` is in a case of #mreq("VCQ-ANS-6")
  (@sec-disc-queries), raise `RESULT_NOT_PROVABLE_ERROR`.
+ Let `frame` be the disclosure frame with $h$, the credentials of `witness` in any order,
  and the salt (#rref("DISC-11")).
+ Let `methodProof` be the UTF-8 encoding of a JSON text for `frame`.
+ Run `Verify(request, entry, statement, methodProof)`. If it fails, raise
  `PROOF_CREATION_ERROR`.
+ Return `methodProof`.

== Verify <sec-disc-verify>

Inputs: `request`; `entry`; `statement` (as step 13 of #msec("sec-alg-verify") builds it);
`methodProof`. Output: ok, or a failure.

#rid("DISC-18")
Under a configuration whose request binding is the presentation header, a prover
#strong[MUST] make every derived proof with the 32 bytes of $h$ as its presentation header,
and a verifier component #strong[MUST] reject a derived proof with another presentation
header.

+ Run `Supports(request, entry)` and `EstablishKey(request, entry)`.
+ Run Parse (@sec-disc-parsing) on `methodProof`. Let `frameDigest`, `credentials` and
  `salt` be its output.
+ Let `policy` be the authorization set of the listed keys of `request`
  (#msec("sec-alg-policy"), step 3). Require that `statement.request` equals `request`, that
  `statement.entry` has the `method`, the `verificationKey` and the `parameters` of `entry`,
  that `frameDigest` is $h$, that `statement.policy` has the entries of `policy`, that
  `statement.signatureMode` is `disclosed`, that `statement.revealedRecords` is empty, and
  that `statement.resultKind` is `ResultKind(request, entry, disclosed)`.
+ Require that `credentials` has at most the number of elements of row 1 of Table 6, and
  that `salt` differs from 32 zero bytes.
+ Run Build Input Dataset (#msec("sec-alg-dataset")) with `request`, `entry`, `policy`, the
  mode `disclosed` and `credentials`, each as a JSON text with the profile of `cfg`. Let $C$,
  the dataset and the issuer records be its output.
+ Where the request binding of `cfg` is the presentation header, require #rref("DISC-18") of
  every derived proof.
+ Require that `Commit(request, entry, disclosed, C, salt)` equals
  `statement.inputCommitment`.
+ Evaluate the query of `request` over the dataset (@sec-disc-queries). For full disclosure
  and an ASK query, require that `statement.result` is the canonical result of the boolean.
  For full disclosure and a SELECT query, require that `statement.result` is the canonical
  result of the solutions in the order of #rref("DISC-5"). For selective disclosure, require
  that the boolean is `true` and that `statement.result` is the canonical result of `true`.
+ Return ok.

== Parse <sec-disc-parsing>

Input: `methodProof` (a byte sequence). Output: `frameDigest` (32 bytes), `credentials` (a
list of maps) and `salt` (32 bytes), or a failure.

+ Require that `methodProof` as a whole is one JSON text that meets #mreq("VCQ-DOC-1"). The
  rule on member names applies at every depth, also inside each credential.
+ Require that the value is an object with exactly the members `request_digest` and
  `dataset`, and that `dataset` is an object with exactly the members `credentials` and
  `salt`.
+ Require that `request_digest` and `salt` are each an array of exactly 32 numbers in the
  form of #rref("DISC-11"). Let `frameDigest` and `salt` be the byte strings that they
  spell.
+ Require that `credentials` is an array of one or more objects.
+ Return `frameDigest`, `credentials` and `salt`.

= Security Considerations <sec-disc-security>

This section is non-normative.

== What the verifier has to trust <sec-disc-sec-trust>

An accepted method proof means that an issuer with a listed key signed the content of each
disclosed credential, on four conditions. The signature scheme is unforgeable: without the
issuer's private key, producing a signature that verifies on a message that the issuer left
unsigned is infeasible. The schemes are Ed25519 #cite("RFC8032"), ECDSA over P-256
#cite("FIPS186-5") and BBS over BLS12-381 #cite("CFRG-BBS"). A BBS proof is sound: it  // privacy-claims-allow: one of the four stated assumptions, not a claim about the implementation
verifies only for messages under a signature that its producer knew. Finding two inputs
with one SHA-256 digest, or with one digest under the entry's in-proof hash, is
infeasible. The verifier's software for JSON-LD conversion with its fixed context copies,
for RDFC-1.0, for the cryptosuite and for SPARQL evaluation computes what the
specifications define.

Under `ecdsa-sd-2023` the first condition also covers each proof-scoped key pair, whose
private key the issuer destroys after signing: a party with that key could add N-Quads to a
view.

== Soundness and completeness <sec-disc-sec-soundness>

*What acceptance establishes.* Let the verification algorithm of the main specification
accept a presentation whose statement is $x$, under an entry of one of the methods. `Verify`
has then computed the following for the disclosed credentials $C$ and the salt $s$ of the
method proof, so $(C, s)$ is a witness for $x$ and the error probability of
#mreq("VCQ-STM-1") is zero for the relation. That each issuer signed what S1 verified
holds up to the probabilities of a forgery, of a false BBS proof and of a collision of
SHA-256 or of the in-proof hash (Table 7).

/ S1: Step 5 ran Obtain Credential Graph on every disclosed credential with keys from the
  authorization set and tested #mreq("VCQ-AUT-1"), #mreq("VCQ-DAT-5"), #rref("DISC-17") and
  #rref("DISC-12"). For selective disclosure, the views are pairwise different credentials
  on the premise of Issue 2 that an issuer makes one base proof per credential graph.
/ S2: Step 7 computed $k$ from $C$ and $s$. Short of a collision of SHA-256 or of the
  in-proof hash, $k$ fixes what @sec-disc-commit lists for its method.
/ S3: For full disclosure, step 5 built the dataset from whole credential graphs, and step 8
  compared the result with the one canonical result of the query over it. For selective
  disclosure, step 8 found a solution of the graph pattern over the view dataset $V$, and
  `Supports` placed the query in the monotone fragment, so `true` is a contained result
  that meets #mreq("VCQ-ANS-2").
/ S4: Step 5 applied the request limits, the main specification checked `maxResultSize`
  before it called `Verify`, and step 1 established that the request has no credential check.

*From views to whole credentials.* For selective disclosure the relation speaks about the
view dataset $V$. By the monotonicity lemma (#msec("sec-answers")), `true` holds over every
dataset that contains $V$. The dataset of the holder's whole credentials contains $V$ on
four premises: each view is a subgraph, under an injective map of blank nodes, of the
credential graph that its base proof authenticates\; different views come from different
base proofs\; each credential has one base proof\; and each whole graph is admitted with the
issuer of its view (#msec("sec-conversion")).

#issue(2)[
  The four premises are assumed. The first rests on the label maps of the two cryptosuites,
  of which the editors know no published analysis. The second rests on #rref("DISC-12"):
  on the proof-scoped key under `ecdsa-sd-2023`, and under `bbs-2023` on the rule of one
  credential per issuer, which a later version can relax only with an identity that
  survives derivation. The last two are the issuer's conduct: two
  base proofs over one graph give two views that count as two credentials, and a whole graph
  with a second credential root has no input dataset. The lemma is open for `FILTER`
  (Issue 1 of the main specification) until the comparisons of Table 3 are shown invariant
  under an injective renaming of blank nodes. Those analyses, and an identifier that
  `Verify` can compare, such as a required IRI of the credential root, would close this
  issue. Until then the extension of `true` to the whole credentials is conditional.
]

*Assurance* (#mreq("VCQ-MTH-6")). The lemma is _proved_ in the main specification for
patterns without `FILTER` (#msec("sec-lemma-proof")). The verification of a derived proof is
_tested_ by conformance with two published derived proofs of each cryptosuite, which carry
presentation headers of their own, and that of an `ecdsa-rdfc-2019` proof with one published
credential, each in the implementation's RDF form (@sec-disc-vectors). Every other step,
the recomputation in `Verify` included, is _assumed_, and soundness is conditional on these
steps.

#issue(3)[
  The assumed steps are: the path from a JSON-LD credential to its credential graph, the
  verification of an `eddsa-rdfc-2022` proof, the construction of the dataset, the
  commitments, the equality of the evaluation with Definition 2 of the main specification,
  the comparison of canonical results, and each claim of Table 7 marked assumed. The vectors
  of Issue 4, a differential test against a second implementation of SPARQL 1.2, and an
  analysis of each cryptosuite as a whole would close this issue.
]

*Completeness* (#mreq("VCQ-STM-2")). Let $(C, s)$ be a witness for a statement of a request
whose entry the method admits, with credentials of the entry's configuration
(#rref("DISC-17")) and outside the two cases of #mreq("VCQ-ANS-6"). Build Input Dataset,
`Commit` and the evaluation are functions of the request, $C$ and $s$, with the result fixed
by #rref("DISC-5") and #rref("DISC-19"), so `Verify` repeats the holder's computation on the
frame and returns ok. A holder with the base proofs leaves the second case by deriving anew
for $h$. The premises are those of #mreq("VCQ-STM-2") and four more: both services hold the
same fixed context copies, count the work of rows 10 and 11 of Table 6 alike (Issue 1) and
read the cryptosuites alike (Issue 6), and Create reaches `Derive` (Issue 5). Assurance: _assumed_ (Issue 3).

== Binding and possession <sec-disc-sec-binding>

*Binding* (#mreq("VCQ-STM-4")). The methods bind each field directly
(#mreq("VCQ-STM-6")): `Verify` recomputes it from the request and the frame (@sec-disc-verify). For
one request and entry, a frame determines the commitment and the canonical result, the
policy follows from the request, and the other three fields are constants. A request has
one entry per method (#mreq("VCQ-REQ-14")), and the two methods accept different issuer
proofs, so a frame is accepted for one statement of a request. Acceptance for two requests
needs two requests with one digest, a collision of SHA-256. Assurance: _assumed_, on the
determinism of the algorithms (Issue 3).

*Possession.* Under full disclosure and `ecdsa-sd-2023`, no value of a method proof depends
on both the request and a secret of its producer: whoever has the disclosed credentials, a
verifier that received them included, can form a method proof for another request that they
satisfy. Under `bbs-2023` a derived proof verifies for one presentation header, and making
it takes the BBS signature of the base proof. A derived proof for $h$ was therefore
generated by a party with the base proof, after the request was created if its challenge was
unpredictable until then. A recipient of it can still assemble a frame of its own, for that
request alone.

== Security by configuration, classical and quantum <sec-disc-sec-table>

Table 7 states, for each registered configuration, whether each property holds against the
classical and the quantum adversary of the main specification (#msec("sec-adversaries")).
The codes below it give the reason, a reference and the assurance. Attack costs are those
of the best generic attack known. Ed, Ec, Sd and Bb also need H. The two commitment
properties depend on the in-proof hash and have one row for each registered value
(@sec-disc-hash)\; every other row holds for both values.

#compact[#table(
  columns: (2.6fr, 0.7fr, 0.6fr, 0.7fr, 0.6fr, 0.8fr, 0.6fr, 0.8fr, 0.6fr),
  table.header(
    [Property], table.cell(colspan: 2)[Full disclosure, `eddsa-rdfc-2022`],
    table.cell(colspan: 2)[Full disclosure, `ecdsa-rdfc-2019`],
    table.cell(colspan: 2)[Selective disclosure, `ecdsa-sd-2023`],
    table.cell(colspan: 2)[Selective disclosure, `bbs-2023`],
    [], [Classical], [Quantum], [Classical], [Quantum], [Classical], [Quantum], [Classical],
    [Quantum],
  ),
  [Issuer authenticity], [Ed], [Q], [Ec], [Q], [Sd], [Q], [Bb], [Q],
  [The result is an answer over the disclosed dataset], [R], [R], [R], [R], [R], [R], [R],
    [R],
  [`true` extends to the whole credentials], [n/a], [n/a], [n/a], [n/a], [Sd, I], [Q],
    [Bb, I], [Q],
  [Statement binding], [B], [Bq], [B], [Bq], [B], [Bq], [B], [Bq],
  [Commitment binding, in-proof hash SHA-256], [H], [Hq], [H], [Hq], [H], [Hq], [H], [Hq],
  [Commitment binding, in-proof hash Poseidon2-BN254], [P], [Pq], [P], [Pq], [P], [Pq], [P],
    [Pq],
  [Commitment hiding from a party without the method proof, in-proof hash SHA-256], [C],
    [Cq], [C], [Cq], [C], [Cq], [C], [Cq],
  [Commitment hiding from a party without the method proof, in-proof hash Poseidon2-BN254],
    [Cp], [Cpq], [Cp], [Cpq], [Cp], [Cpq], [Cp], [Cpq],
  [Hiding of the content of the withheld N-Quads], [n/a], [n/a], [n/a], [n/a], [W], [Wq],
    [Z, W], [Z, Wq],
  [Unlinkable presentations], [L], [L], [L], [L], [L], [L], [L], [L],
  [Evidence of possession after the request was created], [N], [N], [N], [N], [N], [N],
    [G], [Q],
  [Acceptance at most once per challenge], [M], [M], [M], [M], [M], [M], [M], [M],
)]

Table 7: security properties by configuration and adversary. "n/a": full disclosure shows
whole credentials.

/ R: Holds without a cryptographic assumption: `Verify` recomputes the result. _Assumed_
  (Issue 3).
/ Ed: Holds if Ed25519 is unforgeable, which is _proved_ in the random-oracle model under
  the discrete-logarithm assumption #cite("BCJZ-2021").
/ Ec: Holds if ECDSA over P-256 is unforgeable, which is _proved_ in the generic group model
  on conditions on the hash and the conversion function #cite("BROWN-2005").
/ Sd: As Ec, for the issuer's key and each proof-scoped key pair (@sec-disc-sec-trust). _Assumed_: the editors know of no analysis of `ecdsa-sd-2023` as a
  whole.
/ Bb: Holds if BBS signatures are unforgeable and BBS proofs sound, which is _proved_ for
  the interactive protocol under the $q$-strong Diffie-Hellman assumption
  #cite("TESSARO-ZHU-2023"). _Assumed_ for the
  non-interactive proofs of #cite("CFRG-BBS") and for `bbs-2023` as a whole.
/ I: On the premises of Issue 2. _Assumed_.
/ Q: Fails: Shor's algorithm #cite("SHOR-1997") gives a signing key from the issuer's public
  key. _Proved_.
/ H, Hq: Holds if SHA-256 is collision resistant, for Hq also against quantum search. A
  generic search takes about $2^128$ evaluations, and that of #cite("BHT-1997") about
  $2^85$. _Assumed_.
/ P, Pq: Holds if Poseidon2-BN254 (@sec-disc-hash), whose output is one field element of
  about 254 bits, is collision resistant, and under full disclosure also SHA-256 for the
  document and proof-configuration hashes. A generic search takes about $2^127$ evaluations,
  and that of #cite("BHT-1997") about $2^84$\; the algebraic cryptanalysis of
  #cite("POSEIDON2") is younger than that of SHA-256, and the editors know of no quantum
  analysis beyond the generic search. _Assumed_.
/ B, Bq: As H and Hq, with the determinism of the recomputation. _Assumed_.
/ C, Cq: Holds computationally for a salt drawn under #rref("DISC-15") that the party has
  not learned, if SHA-256 behaves as a random function. For Cq, Grover's search
  #cite("GROVER-1996") over the salts takes about $2^128$ evaluations, also for a stored
  commitment. An agreed salt is as secret as the agreement keeps it. _Assumed_.
/ Cp, Cpq: As C and Cq, if Poseidon2-BN254 behaves as a random function. _Assumed_.
/ W, Wq: Holds for the content of the withheld N-Quads, against parties other than the
  issuer, if HMAC-SHA-256 is pseudorandom under the label key that the issuer generates, for
  Wq with the margin that Grover's search leaves for a key of 256 bits. The derived proof
  shows labels and positions (@sec-disc-priv-learns) and, under `bbs-2023`, how many N-Quads
  the issuer signed #cite("VC-DI-BBS"). _Assumed_: the editors know of no analysis of either
  cryptosuite.
/ Z: The BBS proof value hides the undisclosed messages from a computationally unbounded
  party: the interactive protocol is _proved_ perfectly zero-knowledge for an honest
  verifier #cite("TESSARO-ZHU-2023"). _Assumed_ for the non-interactive proof.
/ L: No guarantee: values recur across presentations (@sec-disc-priv-link).
/ N: No guarantee: no value depends on both the request and a secret
  (@sec-disc-sec-binding).
/ G: On the conditions of Bb and an unpredictable challenge, each derived proof was
  generated for $h$ from its base proof\; the assembler of the frame stays open
  (@sec-disc-sec-binding). _Assumed_.
/ M: Holds through the challenge store of the main specification (#msec("sec-alg-accept"),
  #mreq("VCQ-ALG-13")), against both adversaries. A method proof can be sent again
  unchanged, so the methods add nothing. _Assumed_, on the store.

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

A verifier withdraws a configuration by leaving its `suite` out of its requests
(#msec("sec-sec-agility")), and an in-proof hash by naming it in none of its entries. No
registered configuration keeps issuer authenticity against a quantum adversary (Table 7)\;
one over a signature scheme designed for that adversary, such as
`mldsa44-sha256-merkle-2026` #cite("ZK-MERKLE-CRYPTOSUITE") (Table 4, note d), needs
registration with an analysis of its own. An issuer's key can be recovered at any time
after its publication: an acceptance recorded before such a computer existed stands as a
record, and a stored presentation verified afresh afterwards establishes no issuer
authenticity.

= Privacy Considerations <sec-disc-privacy>

This section is non-normative.

== What the verifier learns <sec-disc-priv-learns>

With full disclosure the verifier receives every credential that the holder used, whole: all
triples, including those that the query leaves untouched, each issuer proof with its
verification method, its signature and its `created` value when present, the number of
credentials, and the salt.

With selective disclosure the verifier receives, for every credential used, the view, the
derived proof with its options, and the salt. The view holds the mandatory N-Quads and every
N-Quad that the selected pointers bring, which can exceed what the query matches. The
derived proof value holds, under `ecdsa-sd-2023`, the base signature, the proof-scoped
public key, one signature per shown non-mandatory N-Quad, the labels of the shown blank
nodes and the positions of the mandatory N-Quads. Under `bbs-2023` it
holds the BBS proof, whose length shows how many N-Quads the issuer signed, the labels, the
positions of the shown N-Quads, and the presentation header.

== Linkability <sec-disc-priv-link>

_Credential linkage._ Values that recur across presentations let verifiers link the
presentations in which a base proof was used: with full disclosure the whole content and the
issuer signature\; under `ecdsa-sd-2023` the base signature, the proof-scoped public key and
the shown N-Quads with their labels and signatures\; under `bbs-2023`, where the BBS proof is
new each time, the shown N-Quads, the proof options, the labels and the positions. Equal
values suggest one base proof without proving it: an issuer can sign a credential again, and
two `bbs-2023` credentials can share mandatory N-Quads and options. No configuration offers
unlinkable presentations, which bears on Issue 2 of the main specification
(#msec("sec-priv-correlation")).

_Holder linkage._ A recurring credential links the presentations in which it is used, and the
shown claims can identify its subject, who can differ from the holder.

_Commitment._ A commitment recurs when its inputs and the salt recur, as under an agreed
dataset commitment\; a new salt for each presentation makes it differ (#mreq("VCQ-ALG-9")).

== The holder's choices <sec-disc-priv-choices>

The holder service chooses the credentials, unless a dataset commitment was agreed, and,
with selective disclosure, the pointers. The consent step (#mreq("VCQ-ALG-8")) shows the
holder what they release: the credentials or the views, the derived proof values and the
salt. `Prove` then chooses the order of the credentials and the spelling of the JSON text,
which the verifier sees and which a fixed rule keeps free of information.

== Third parties <sec-disc-priv-third>

`Verify` takes the issuers' keys from the request and the contexts from fixed copies, so it
sends no network request that an issuer could observe. A party that operates the holder
service sees every credential and proof that the holder gives it. A credential can state claims about people other than the holder, and both
methods show such triples to the verifier when the credential or the view holds them.

= Appendix A: Test vectors <sec-disc-vectors>

This section is non-normative.

#issue(4)[
  Vectors in the form of this specification are still to be published, so
  #mreq("VCQ-MTH-7") is open for both methods, as is the declaration of the digests of the
  context copies (#mreq("VCQ-MTH-5")). The planned set has, for each configuration: a query
  request and credentials as JSON-LD\; one accepted exchange with every intermediate value,
  from the document hashes or view hashes to the method proof\; one rejection for each
  failing step of each algorithm of @sec-disc-algorithms and each binding row of Table 6\;
  and, for `bbs-2023`, a derived proof whose presentation header is a request digest.
]

Table 8 lists the tests in `proof-methods/answers/tests` at commit `93c687c`. All read
credentials as N-Quads, and those of `answers.rs` use the implementation's local request and
presentation.

#table(
  columns: (1.5fr, 3.2fr),
  table.header[Test file and subject][What it asserts],
  [`vectors.rs`, derived proofs], [For two published examples of each of
    #cite("VC-DI-ECDSA") and #cite("VC-DI-BBS"): the published derived proof verifies, under
    `bbs-2023` with its published presentation header, and a change to each of its
    components is rejected.],
  [`vectors.rs`, signing input], [For both configurations of full disclosure, the signature
    verifies over the two hashes, the second taken over canonical N-Quads with the escapes
    of #cite("RDF-CANON").],
  [`answers.rs`, exchange], [The four configurations are accepted for a supported query. A
    changed literal, proof value, commitment or result, and a request with other keys, are
    rejected. Under `bbs-2023`, a derived proof made for one request is
    rejected for a request with another challenge.],
  [`answers.rs`, absence], [Under `ecdsa-sd-2023`, queries with `NOT EXISTS`, `MINUS`,
    `OPTIONAL` and aggregates, and a query that is false over the views, are refused.],
  [`answers.rs`, P-256 credential], [A published `ecdsa-rdfc-2019` credential, as N-Quads, is
    accepted by full disclosure, and its commitment equals the one that the zkVM method's
    relation computes outside its proof system.],
)

Table 8: the tests of the implementation.

= Appendix B: Implementation status <sec-disc-status>

This section is non-normative. It describes `proof-methods/answers` at commit `93c687c` on
13 December 2026, together with the two differences that are common to the sparq
implementations (#msec("sec-method-specs")).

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
  [Configurations (Table 2)], [The four of Table 2. An `ecdsa-rdfc-2019` key is a P-256
    key.],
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

= Appendix C: Requirement index <sec-disc-req-index>

The classes are those of @sec-disc-conformance. DISC-6, DISC-7 and DISC-14 are retired.
DISC-16 moved to the main specification (#msec("sec-profile-sd")).

#table(
  columns: (0.8fr, 3.4fr, 0.7fr, 1.2fr),
  table.header[Identifier][Subject][Binds][Section],
  [DISC-1], [A prover follows the algorithms of @sec-disc-algorithms], [P],
    [@sec-disc-conformance],
  [DISC-2], [A verifier component accepts exactly what `Verify` accepts], [V],
    [@sec-disc-conformance],
  [DISC-3], [Queries outside Table 3 fail in `Supports`], [P, V], [@sec-disc-queries],
  [DISC-4], [Result kind per method], [P, V], [@sec-disc-queries],
  [DISC-5], [Order of the solutions of a SELECT result], [P, V], [@sec-disc-queries],
  [DISC-8], [`verificationKey` is empty], [E], [@sec-disc-entry],
  [DISC-9], [`parameters` has the members of Table 5, a registered `suite` and a registered
    in-proof hash], [E], [@sec-disc-entry],
  [DISC-10], [Request limits], [P, V], [@sec-disc-entry],
  [DISC-11], [The method proof is a disclosure frame], [MP], [@sec-disc-proof],
  [DISC-12], [Two derived credentials that can be views of one base proof], [P, V],
    [@sec-disc-order],
  [DISC-13], [Labels of blank nodes in the dataset], [P, V], [@sec-disc-names],
  [DISC-15], [The salt], [P], [@sec-disc-commit],
  [DISC-17], [Profile, identifier and key type of each credential], [P, V],
    [@sec-disc-order],
  [DISC-18], [Presentation header under `bbs-2023`], [P, V], [@sec-disc-verify],
  [DISC-19], [Implicit timezone], [P, V], [@sec-disc-queries],
  [DISC-20], [Digests computed with the in-proof hash of the entry], [P, V],
    [@sec-disc-hash],
)

Table 10: the requirements of this specification.

= Appendix D: Revision history <sec-disc-revisions>

This section is non-normative.

- 14 December 2026: first version, written as a proof method specification of
  #cite("ZKSPARQL-ANSWERS"). The two disclosure methods were rows of an informative
  implementation companion before.

= References <sec-disc-refs>

== Normative references <sec-disc-refs-normative>

#references((
  ("CFRG-BBS", [Looker, T.; Kalos, V.; Whitehead, A.; Lodder, M. #emph[The BBS Signature
    Scheme]. IRTF CFRG Internet-Draft, work in progress.
    https://datatracker.ietf.org/doc/draft-irtf-cfrg-bbs-signatures/.]),
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
  ("FIPS186-5", [NIST. #emph[Digital Signature Standard (DSS)]. FIPS PUB 186-5, February
    2023.]),
  ("RDF-CANON", [Longley, D.; Kellogg, G.; Yamamoto, D. (eds). #emph[RDF Dataset
    Canonicalization]. W3C Recommendation, 21 May 2024.
    https://www.w3.org/TR/2024/REC-rdf-canon-20240521/.]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997. https://www.rfc-editor.org/rfc/rfc2119.]),
  ("RFC6901", [Bryan, P. (ed); Zyp, K.; Nottingham, M. (ed). #emph[JavaScript Object Notation
    (JSON) Pointer]. RFC 6901, IETF, April 2013. https://www.rfc-editor.org/rfc/rfc6901.]),
  ("RFC8032", [Josefsson, S.; Liusvaara, I. #emph[Edwards-Curve Digital Signature Algorithm
    (EdDSA)]. RFC 8032, IETF, January 2017. https://www.rfc-editor.org/rfc/rfc8032.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174.]),
  ("RFC8259", [Bray, T. (ed). #emph[The JavaScript Object Notation (JSON) Data Interchange
    Format]. RFC 8259, IETF, December 2017. https://www.rfc-editor.org/rfc/rfc8259.]),
  ("SPARQL12-QUERY", [Hartig, O.; Seaborne, A.; Taelman, R.; Williams, G.; Pellissier Tanon, T.
    (eds). #emph[SPARQL 1.2 Query Language]. W3C Working Draft, 8 October 2026.
    https://www.w3.org/TR/2026/WD-sparql12-query-20261008/.]),
  ("VC-DI-BBS", [Bernstein, G.; Sporny, M. (eds). #emph[Data Integrity BBS Cryptosuites
    v1.0]. W3C Candidate Recommendation Draft, 10 September 2026.
    https://www.w3.org/TR/2026/CRD-vc-di-bbs-20260910/.]),
  ("VC-DI-ECDSA", [Sporny, M.; Longley, D.; Bernstein, G. (eds). #emph[Data Integrity ECDSA
    Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-ecdsa-20250515/.]),
  ("VC-DI-EDDSA", [Sporny, M.; Bernstein, G.; Thibodeau Jr, T. (eds). #emph[Data Integrity
    EdDSA Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-eddsa-20250515/.]),
  ("ZKSPARQL-ANSWERS", [The sparq project. #emph[SPARQL Query Answers over Verifiable
    Credentials]. Unofficial Proposal Draft, 2026. Published on this site as
    `zksparql-answers`.]),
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
  ("TESSARO-ZHU-2023", [Tessaro, S.; Zhu, C. #emph[Revisiting BBS Signatures]. EUROCRYPT
    2023. https://doi.org/10.1007/978-3-031-30589-4_24.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 2026. Published on this site as
    `zk-merkle-cryptosuite`.]),
  ("ZKSPARQL-ZKVM", [The sparq project. Proof method specification of this set for the zkVM
    proof method. Published on this site as `zksparql-zkvm-method`.]),
))
