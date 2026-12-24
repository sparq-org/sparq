// zkRDF proof method for SPARQL query answers: the proof method
// urn:sparq:vcq:method:zkrdf:v2 and the issuance profile through which its credentials are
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

#let rid(id) = context {
  let label-text = "[" + id + "]"
  if target() == "html" {
    html.elem("span", attrs: (class: "req-id", id: "req-" + lower(id)))[#label-text]
  } else {
    text(size: 8pt, weight: "bold", fill: rgb("#555"))[#label-text]
  }
}

#let rref(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "req-ref", href: "#req-" + lower(id)))[#id]
  } else { text(id) }
}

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

#let enc(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-term-encodings/#req-" + lower(id)))[#id]
  } else { text(id) }
}

#let mprem(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-answers/#prem-" + lower(id)))[#id]
  } else [#id (#cite("ZKSPARQL-ANSWERS") #raw("<sec-premises>"))]
}

#let decl(n) = context {
  if target() == "html" {
    html.elem("span", attrs: (id: "decl-" + n))[#n]
  } else { text(n) }
}

#let sadef(id) = context {
  if target() == "html" {
    html.elem("span", attrs: (id: lower(id)))[#id]
  } else { text(id) }
}
#let sa(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "req-ref", href: "#" + lower(id)))[#id]
  } else { text(id) }
}

// Keep identifiers contiguous in HTML.
#let dbr = context { if target() == "html" { [] } else { linebreak() } }

#let compact(body, size: 8.5pt) = context {
  if target() == "html" { body } else { text(size: size, body) }
}

#spec-head()

#intro-section("abstract", "Abstract")[
  The zkRDF method `urn:sparq:vcq:method:zkrdf:v2` for #cite("ZKSPARQL-ANSWERS")
  and its issuance profile use one BBS signature per graph with separate messages
  for each line, subject, predicate and object. The verifier evaluates ASK on
  selected rows where blank nodes hide terms. Under @sec-zkrdf-assumptions and
  @sec-zkrdf-soundness, acceptance establishes agreement with signed data, equality
  across credentials for matching labels, filter bounds on hidden integers or dates
  and ASK truth over the views.
]

#sotd()

This research prototype lacks an external security audit and a published composition proof.
The earlier sparq prototype (Table 14, #cite("ZKSPARQL-IMPL")) uses out-of-scope
identifiers `urn:sparq:vcq:method:zkrdf:v1` and `urn:sparq:vcq:zkrdf:ground-statements:v1`.
BBS follows Internet-Draft revision 15 #cite("BBS-SIGNATURES").
Requests name the profile in `securingMechanism` (#msec("sec-vocab-defs")).

= Introduction <sec-zkrdf-intro>

== Overview <sec-zkrdf-overview>

This section is non-normative.

Following #cite("ZKRDF"), which builds on #cite("ZKRDF-SEM"), the method signs terms
separately, substitutes blank nodes for hidden terms and proves interval membership
(@sec-zkrdf-terms).

*Example 1. Licence and employment*

```sparql
PREFIX ex: <https://vocab.example/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ASK { ?p ex:born ?d ; ex:employer <https://acme.example/> .
      FILTER (?d < "2008-12-13"^^xsd:date) }
```

The licence supplies the first three filled rows.

```
_:a rdf:type cred:VerifiableCredential .
_:a cred:issuer <https://dmv.example/> .
_:b ex:born _:c .
_:e rdf:type cred:VerifiableCredential .
_:e cred:issuer <https://acme.example/> .
_:b ex:employer <https://acme.example/> .
```

`_:b` joins the credentials. The range proof for range key `(c,?d)` places the
hidden birth date before 2008-12-13. The listing abbreviates labels and omits key
positions and withheld rows, including `cred:credentialSubject`.

*Table 1. Proofs of an exchange*

#table(columns: (1.6fr,1.2fr,1fr),
  table.header([Proof],[Producer and input],[Verifier]),
  [BBS signature],[Issuer from graph],[Holder service via profile],
  [Method proof (ordered masked views, one signature proof each, range proofs)],[Holder from signatures and messages],[`Verify`],
  [Presentation proof],[Holder service around method proof],[Verifier service (#msec("sec-alg-verify"))],
)

== Terminology <sec-zkrdf-terms>

The main specification #cite("ZKSPARQL-ANSWERS") defines `cred:`, `vcq:`, `rdf:`,
`xsd:`, credential graph, issuer record, authorization set, view, input dataset,
contained result, request digest, configuration, dataset commitment, committed data,
statement and witness (#msec("sec-terminology"), #msec("sec-answers")).
See #msec("sec-entries") for proof method entry (entry), #msec("sec-in-proof-hash")
for in-proof hash, #msec("sec-conversion") for credential root and
#msec("sec-operations") for plan and verifier environment.
Step numbers and the short names Create and Build follow #msec("sec-terminology"),
#msec("sec-alg-create") and #msec("sec-alg-dataset").

A #dfn[ground term] is an IRI or a literal without base direction #cite("RDF12-CONCEPTS").
A #dfn[ground triple] has an IRI subject, an IRI predicate and a ground term as its object.
A #dfn[ground graph] is a set of ground triples. Its #dfn[signed list] orders them
by ascending #dfn[line], the output of Line (@sec-zkrdf-messages) including the
final line feed (LF). A triple's #dfn[index] j is its zero-based position in this list.
A BBS signature covers an ordered list of messages. Each #dfn[message] is a scalar (@sec-zkrdf-config).
Positions `4j…4j+3` hold the #dfn[line message] followed by the #dfn[term messages]
for the subject, predicate and object in order.

A #dfn[placeholder] is a blank node for one hidden term. Its label is local to one method proof.
A #dfn[masked triple] replaces a ground triple's subject, object or both with placeholders.
A #dfn[key record] holds an issuer IRI, verification method IRI and BBS public key.
The #dfn[key table] orders the records admitted for a request and entry (#rref("ZKRDF-8")).
A #dfn[masked view] pairs the #dfn[key position] (zero-based table index of the
issuer's key) with one #dfn[row] per signed triple. A #dfn[filled] row holds the original
triple (#dfn[shown]) or its masked version (#dfn[masked]). A #dfn[withheld] row
is empty. The #dfn[masked graph] combines all filled rows across views.
@sec-zkrdf-profile defines the holder's base and view forms.

A #dfn[compared variable] occurs in a filter. Its #dfn[interval] `(kind,lo,hi)`
has a Table 5 kind and inclusive integer bounds.
A #dfn[range key] pairs a placeholder label with a compared variable.
A #dfn[range proof] establishes that the hidden term is a comparable literal
of the required kind within bounds (@sec-zkrdf-numeric).
To obtain the #dfn[range keys of $C$], concatenate the view forms' lists in
sequence C and keep each key's first occurrence.

A random scalar #dfn[mask] t hides scalar m. The #dfn[proof challenge] c hashes
initial proof values and public inputs to a scalar (@sec-zkrdf-challenge).
A #dfn[response] is `t+m*c` or a specified linear variant.
For one masked view, a #dfn[signature proof] discloses selected messages at their
signed positions under a rerandomized signature and proves knowledge of the others.
It contains three points, one response per hidden message and three further
responses (Table 9).
A #dfn[challenge transcript] comprises the bytes one signature or range proof
supplies to Compute Challenge. This use of “transcript” differs from the
interactive transcript in #mreq("VCQ-MTH-4").
The #dfn[binding digest] is the in-proof hash of the request digest and method
inputs (@sec-zkrdf-statement).

== Conformance <sec-zkrdf-conformance>

All provisions are normative except the abstract, status, examples, notes and
sections opening with “This section is non-normative.” BCP 14 applies only to
uppercase MUST, SHOULD and MAY (#cite("RFC2119"), #cite("RFC8174")).
A bracketed `ZKRDF-<n>` starts a requirement anchored at `req-zkrdf-<n>`.
Conformance per method IRI and configuration requires all applicable Table 15
requirements (#mreq("VCQ-MTH-9")).

E denotes an entry with `method` from Table 2 row 1. MP denotes bytes `Verify`
accepts for a request, entry and statement. Prover P implements the profile steps,
`Derive`, `Order`, `GraphName`, `Commit` and `Prove`. Verifier component V implements
`Supports`, `EstablishKey`, `ResultKind`, `DecodeTrustList`, `EncodeResult` and `Verify`.
In the main specification V denotes the verifier service that uses this component.
The holder service uses P together with `Supports`, `EstablishKey` and `ResultKind`.
Issuer component I implements Issue Credential. The issuer controls the signing
key (#rref("ZKRDF-29"), #rref("ZKRDF-37")).

#rid("ZKRDF-1") For every input to its operations, P MUST return an output
allowed by the profile steps or algorithm under some permitted draws and choices,
or fail as specified. Each returned proof MUST conform for the given request,
entry and statement.

#rid("ZKRDF-2") For each input to a verifier operation, V MUST return the specified
output and MUST fail exactly when and how the algorithm fails.

#rid("ZKRDF-3") On every input, I MUST return the base form that Issue Credential
returns and MUST fail exactly when Issue Credential fails.

= Data model <sec-zkrdf-data>

== Declaration <sec-zkrdf-declaration>

*Table 2. Method declaration under #mreq("VCQ-MTH-5")*

Row anchors use `decl-<n>`.

#compact[
#table(columns: (auto,0.65fr,1.15fr,3.8fr,1.1fr), inset: 3pt,
  table.header([Row],[MTH-5 item],[Subject],[Value],[Section]),
  [#decl("1")],[1],[IRI],[`urn:sparq:vcq:method:zkrdf:v2`],[Here],
  [#decl("2")],[1],[Proof],[Each credential contributes a masked view and a signature proof. Range proofs cover hidden integers and dates. `Verify` evaluates ASK on the masked graph.],[@sec-zkrdf-prove, @sec-zkrdf-verify],
  [#decl("3")],[2],[Verification],[Anyone with the stored request, statement and proof can verify. The holder proves alone.],[@sec-zkrdf-verify],
  [#decl("4")],[3],[Queries],[SPARQL 1.2 ASK, one basic graph pattern, integer/date comparisons, refusals R1/R2],[@sec-zkrdf-queries],
  [#decl("5")],[4],[Result],[Contained, hidden, `true`],[@sec-zkrdf-queries],
  [#decl("6")],[5],[Trust],[Issuer and verifier conditions in Table 13],[@sec-zkrdf-trust],
  [#decl("7")],[6],[Disclosures],[Ordered `view` with labels, range keys in `ranges` order and one pair `(a,b)` per signature proof, where `b=a*SK` for issuer secret key SK],[@sec-zkrdf-learns, @sec-zkrdf-correlation],
  [#decl("8a")],[7],[Compatibility],[Table 6 lists compatible profiles. Both forms supply quads without context URLs or digests.],[@sec-zkrdf-suites],
  [#decl("8b")],[8],[Dataset],[Views have graph names `g0`, `g1`, … in holder order. ASK reads the default graph. #rref("ZKRDF-32") binds P and V.],[@sec-zkrdf-dataset],
  [#decl("8c")],[9],[Policy and mode],[Listed keys, hidden. `DecodeTrustList` always fails.],[@sec-zkrdf-suites, @sec-zkrdf-supports],
  [#decl("8d")],[9],[Checks],[`Supports` rejects credential checks. There is no snapshot digest.],[@sec-zkrdf-supports],
  [#decl("8e")],[10],[Limits],[Version constants in Table 8],[@sec-zkrdf-entry],
  [#decl("9")],[10],[Entry],[Empty `verificationKey`, Table 7 `parameters`, `EstablishKey`],[@sec-zkrdf-entry],
  [#decl("10")],[11],[Choices],[Only row 5 is provable.],[@sec-zkrdf-queries],
  [#decl("11")],[12],[Binding],[The challenge binds the transcripts, binding digest, dataset commitment, result constant and range keys in order (Table 12).],[@sec-zkrdf-statement],
  [#decl("12")],[13],[Commitment],[Unsalted in-proof hash of serialized masked views per #rref("ZKRDF-23")],[@sec-zkrdf-commit],
  [#decl("13")],[14],[`proofValue`],[Table 9 JSON with a single limit of `maxPresentationBytes` bytes],[@sec-zkrdf-proof],
  [#decl("14")],[7],[Issuance link],[Signature proof per view at filled positions],[@sec-zkrdf-link],
  [#decl("15")],[15],[Possession],[Under #sa("SA1"), the producer knew a valid signature and its messages for each view. Under Table 13 code P and an unpredictable request challenge, that knowledge existed during proof creation after the request. The proof does not identify the holder of the base forms.],[@sec-zkrdf-binding],
  [#decl("16")],[—],[Entry points],[Only `Verify` with the stored request (prototype in Table 14)],[@sec-zkrdf-verify, #link(<sec-zkrdf-status>)[Appendix B]],
  [#decl("17")],[16],[Assurance],[Written arguments for soundness, completeness and binding, every step assumed],[@sec-zkrdf-assumptions, @sec-zkrdf-soundness, @sec-zkrdf-binding],
  [#decl("18")],[17],[Resource bounds],[Table 8 limits and test sites before expensive operations],[@sec-zkrdf-limits],
  [],[—],[Vectors],[Planned per configuration (report and vector index)],[#link(<sec-zkrdf-vectors>)[Appendix A]],
)
]

== Configurations <sec-zkrdf-config>

For proving and verification, a configuration pairs `parameters.suite` (Table 3)
with the entry's effective in-proof hash `iph` (#mreq("VCQ-HASH-2")).
#msec("sec-in-proof-hash") defines both 32-byte hashes,
`urn:sparq:vcq:hash:sha-256` (the default) and `urn:sparq:vcq:hash:poseidon2-bn254`
(#cite("ZK-TERM-ENCODINGS"), #enc("ENC-9")).
One suite covers all credentials. Issuance uses only the suite, which the holder
service selects by profile IRI when reading a credential.

*Table 3. Suite registry*

#compact[
#table(columns: (1fr,3fr),
  table.header([Field],[Registered value]),
  [`suite`],[`zkrdf-bbs-sha256-v1`],
  [Curve],[BLS12-381 with the groups, pairing and encodings of BLS12-381-SHA-256],
  [Hash],[SHA-256 with `expand_message_xmd`],
  [Interface identifier `API`],[`BBS_BLS12381G1_XMD:SHA-256_SSWU_RO_ZKRDF_V1_`],
  [Profile and `HEADER`],[`urn:sparq:vcq:zkrdf:ground-statements:v2`],
  [Multikey],[G2 under `0xeb 0x01`],
)
]

Each suite supplies additive groups G1 and G2 of prime order r, each with an
#dfn[identity]. The multiples of their #dfn[generators] BP1 and BP2 exhaust
their respective groups. The #dfn[pairing] `pair` maps G1 × G2 into a third group.
A #dfn[point] belongs to G1 and a public key to G2. The suite specifies P1 as
a constant point of G1. A #dfn[scalar] is an integer from 0 to r−1 with arithmetic modulo r.
Suites provide unique fixed-length encodings `ser` for points, public keys and
scalars, a Multikey header, Table 3 identifiers, `hash_to_scalar` with its
expansion length, `hash_to_curve_g1`, `create_generators` and a #dfn[domain
separation tag] (bytes identifying a hash use) for the second commitment
generator H (@sec-zkrdf-notation).

#rid("ZKRDF-33") P and V MUST use `iph` for exactly two digests, the dataset commitment
(#rref("ZKRDF-23")) and binding digest (#rref("ZKRDF-24")). Both hashes take
identical input bytes for each digest (#mreq("VCQ-HASH-1")). The method fixes
SHA-256 for the `public` prehash (@sec-zkrdf-challenge) and #mreq("VCQ-DOC-9")
fixes it for the request digest h. The suite fixes the hashes for Messages,
the generators in #rref("ZKRDF-16"), H and conversion of transcripts and prehash
to a scalar.

Compute Request Digest (#msec("sec-alg-digest")) covers the received entry,
including `inProofHash` presence. A #dfn[cross-hash match] is a pair of byte
strings x and y satisfying `SHA-256(x)=Poseidon2-BN254(y)`.

New suites require fresh identifiers. Table 3 preserves existing rows and checks
(#mreq("VCQ-MTH-1")). Admission requires evidence with #mreq("VCQ-MTH-6")
assurance for each item.

+ Justify BBS unforgeability under chosen-message attack (#mprem("EUF-CMA"))
  for Issue Credential.
+ Justify knowledge of signatures and messages in the combined proof, hiding
  beyond @sec-zkrdf-learns and binding under @sec-zkrdf-security.
+ Assess the difficulty of finding a #dfn[discrete logarithm], the multiplier
  between two G1 points. Check that BP1, P1, H and the generators are non-identity
  suite or hash outputs with no known discrete-logarithm relation.
+ Show by calculation that `2^66/r<2^−128`.
+ Supply both adversary columns of Table 13 per configuration.

For Table 3, `r>2^254` and `2^66/r<2^−188`, with remaining evidence conditional
on @sec-zkrdf-trust and Table 13 #cite("ZKSPARQL-SECURITY").

#rid("ZKRDF-30") `Supports` MUST reject unregistered suites.
@sec-zkrdf-security covers only Table 3 suites.

== Supported queries and results <sec-zkrdf-queries>

#rid("ZKRDF-4") `Supports` MUST return ok only for queries using exclusively
Table 4 constructs and passing Compute Intervals (@sec-zkrdf-intervals).
`Supports` rejects every `GRAPH` pattern, including one that names
`vcq:verifiedIssuers`. Read triple patterns in text order after expanding
predicate and object lists. Match by RDF term equality.

*Table 4. Supported SPARQL 1.2 constructs #cite("SPARQL12-QUERY")*

#table(columns: (1fr,4fr),
  table.header([Construct],[Permitted form]),
  [Query],[ASK with optional preceding `BASE` and `PREFIX` declarations and a final graph pattern],
  [`WHERE`],[One default-graph group with one or more triple patterns and any number of filters],
  [Triple pattern],[IRIs, literals without base direction and variables where grammatical. Resolve prefixed names, relative IRIs under `BASE` and `a` to IRIs.],
  [`FILTER`],[Comparison or `&&` conjunction with optional parentheses. Compare a triple-pattern variable and a constant in either order using `<`, `<=`, `=`, `>=` or `>`.],
  [Filter constant],[Table 5 literal in short integer or typed literal syntax],
  [Entailment],[Simple (#mreq("VCQ-REQ-4"))],
)

=== Comparable literals <sec-zkrdf-numeric>

*Table 5. Comparable literals*

A #dfn[comparable literal] satisfies one entire row, which gives its #dfn[kind]
and integer #dfn[value].

#table(columns: (auto,3fr,1.5fr),
  table.header([Kind],[Datatype and lexical form],[Integer value]),
  [Integer],[Canonical `xsd:integer` #cite("XMLSCHEMA11-2"). Use `0` for zero. Otherwise use digits starting nonzero with an optional leading `-`.],[Integer in `[−2^63,2^63−1]`],
  [Date],[`xsd:date`, exactly ten characters `YYYY-MM-DD`, valid proleptic Gregorian date in years 0001–9999 without time zone],[Signed days from 1970-01-01 (zero)],
)

Compare integers numerically under SPARQL 1.2 and dates by day count under
Definition 2 of #msec("sec-answers").

=== Intervals <sec-zkrdf-intervals>

`Supports`, `Order`, `Prove` and `Verify` call *Compute Intervals* on the parsed
query. It uses unbounded integer arithmetic. Let `min64=−2^63` and `max64=2^63−1`.

+ Start with an empty map.
+ Take the next comparison or go to step 6 if none remains. Require a comparable
  constant and let x be its value. If the variable v is on the right, swap
  operands and reverse `<` and `>`, `<=` and `>=`. Preserve `=`.
+ For a new variable v, store `(constant kind,min64,max64)`.
  Otherwise require the constant's kind to match v's stored kind.
+ Fail for `>` at `x=max64` and for `<` at `x=min64`. Then apply the update
  for the operator.
  - For `>` or `>=`, set `lo=max(lo,x+1)` or `lo=max(lo,x)` respectively.
  - For `<` or `<=`, set `hi=min(hi,x−1)` or `hi=min(hi,x)` respectively.
  - For `=`, apply both inclusive updates.
+ Fail if `lo>hi`. Resume at step 2.
+ Return the order-independent map from variables to intervals.

A #dfn[provable solution] matches the triple patterns and binds each compared variable
to a comparable literal of its kind within bounds.

#rid("ZKRDF-5") `ResultKind(hidden)` MUST return the contained result kind.

#rid("ZKRDF-6") `Verify` MUST preserve placeholder labels during evaluation.
It MUST count a triple-pattern match on the masked graph exactly when each
compared variable satisfies either condition.

- It binds to a comparable literal of the required kind within its interval.
- It binds to a placeholder whose label pairs with that variable in a supplied range key.

Such a match is a #dfn[counted solution]. When ASK is true over witness C's views,
only two query exclusions apply per solution (#mreq("VCQ-ANS-6")).

- *R1.* A compared binding fails the kind or interval test. For example,
  `"4.2"^^xsd:decimal` satisfies `?v > 3` yet fails Table 5.
- *R2.* The solution is provable, but no counted solution for C's range keys
  yields it after replacing each placeholder by its term. A hidden constant,
  lost join or missing range key prevents the match.

#rid("ZKRDF-31") After `Prove` 1–3 succeed, `Prove` 4 MUST refuse with
`RESULT_NOT_PROVABLE_ERROR` exactly when C's range keys yield no counted
solution on the masked graph. Create 8 applies this test before `decide`
(#mreq("VCQ-STM-2")).

For an admitted witness C with a true ASK result, refusal occurs exactly when
every solution falls under R1 or R2 #cite("ZKSPARQL-SECURITY").

== Issuance profiles, issuer policy and signature modes <sec-zkrdf-suites>

*Table 6. Compatibility under #mreq("VCQ-MTH-8")* (#msec("sec-profile-registry")
and Table 11). “In sparq” and “Vector” refer to sparq commit `93c687c`
of 13 December 2026. Empty cells are inapplicable.

#compact(size: 7.5pt)[
#table(columns: (auto,auto,0.95fr,0.8fr,1fr,0.9fr,1.45fr,1fr,auto), inset: 2pt,
  table.header([Profile],[Identifier],[Specified],[Issuer policy],[Signature mode],[Entry point],[In sparq],[Vector],[Note]),
  [`urn:sparq:vcq:zkrdf:`#dbr`ground-statements:v2`],[`zkrdf-bbs-sha256-v1`],[Yes],[Listed keys],[Hidden],[`Verify` with the stored request],[Predecessor `urn:sparq:`#dbr`vcq:method:`#dbr`zkrdf:v1` (#link(<sec-zkrdf-status>)[Appendix B])],[None, planned (#link(<sec-zkrdf-vectors>)[Appendix A])],[],
  [`vcq:DataIntegrityRdfc`],[`eddsa-rdfc-2022`],[No],[],[],[],[No],[None],[a],
  [`vcq:DataIntegrityRdfc`],[`ecdsa-rdfc-2019`#dbr P-256 or P-384],[No],[],[],[],[No],[None],[a],
  [`vcq:DataIntegrityJcs`],[`eddsa-jcs-2022`],[No],[],[],[],[No],[None],[a],
  [`vcq:DataIntegritySd`],[`ecdsa-sd-2023`],[No],[],[],[],[No],[None],[b],
  [`vcq:DataIntegritySd`],[`bbs-2023`],[No],[],[],[],[No],[None],[c],
  [`vcq:JoseCose`],[`EdDSA`, either envelope],[No],[],[],[],[No],[None],[a],
  [`vcq:JoseCose`],[`ES256`, either envelope],[No],[],[],[],[No],[None],[a],
  [`vcq:JoseCose`],[`ES384`, either envelope],[No],[],[],[],[No],[None],[a],
  [`vcq:MerkleRoot`],[`eddsa-sha256-merkle-`#dbr`2026`],[No],[],[],[],[No],[None],[d],
  [`vcq:MerkleRoot`],[`eddsa-sha256-merkle-`#dbr`salted-2026`],[No],[],[],[],[No],[None],[d],
  [`vcq:MerkleRoot`],[`schnorr-poseidon2-`#dbr`merkle-2026`],[No],[],[],[],[No],[None],[d],
  [`vcq:MerkleRoot`],[`lms-poseidon2-`#dbr`merkle-2026`],[No],[],[],[],[No],[None],[d],
  [`vcq:MerkleRoot`],[`mldsa44-sha256-`#dbr`merkle-2026`],[No],[],[],[],[No],[None],[d],
  [`vcq:MerkleRoot`],[`schnorr-poseidon2-`#dbr`merkle-pos-2026`],[No],[],[],[],[No],[None],[d],
  [`vcq:Columns`],[`schnorr-poseidon2-`#dbr`columns-v2`],[No],[],[],[],[No],[None],[e],
)
]

#note[
  *a.* Signatures cover configuration and credential hashes or envelope input.
  A general proof could check hidden bytes against the signed hash, verify the
  signature and convert to shown triples.

  *b.* In #cite("VC-DI-ECDSA") the issuer signs
  `proofHash ‖ publicKey ‖ mandatoryHash` (configuration hash, proof-scoped key,
  mandatory statements hash). The corresponding private key signs further statements
  whole for statement disclosure. Term hiding could use (a).

  *c.* #cite("VC-DI-BBS") puts both hashes in the header and assigns one message
  per further statement, permitting whole rows without term hiding or intervals.

  *d.* The salted message commits to quad tree roots and count (#msec("sec-profile-merkle")).
  The indexed member includes both roots and issuer IRI
  (#cite("ZK-MERKLE-CRYPTOSUITE"), #link("../zk-merkle-cryptosuite/#sec-mrk-index")[indexed member]).
  A proof could open a leaf, its path and its quad's terms
  (#link("../zk-merkle-cryptosuite/#req-mrk-54")[MRK-54],
  #link("../zk-merkle-cryptosuite/#req-mrk-56")[MRK-56]).
  The five other members lack partial openings. They need full reconstruction
  (#link("../zk-merkle-cryptosuite/#req-mrk-50")[MRK-50]) or another member
  (#link("../zk-merkle-cryptosuite/#req-mrk-57")[MRK-57]).

  *e.* One message commits to column page roots (#cite("ZK-COLUMNAR-CREDENTIALS"),
  #link("../zk-columnar-credentials/#req-col-16")[COL-16],
  #link("../zk-columnar-credentials/#req-col-17")[COL-17]).
  A proof could link authenticated rows to shown terms via the opening and signature
  (#link("../zk-columnar-credentials/#req-col-25")[COL-25],
  #link("../zk-columnar-credentials/#req-col-26")[COL-26]).
]

A trust requirement's `securingMechanism` list can mix the absolute zkRDF profile
IRI (Table 11) with main Table 4 terms. The context expands terms to profile
IRIs. Validate Query Request 5 (#msec("sec-alg-validate")) checks spellings
(#mreq("VCQ-DOC-13"), #mreq("VCQ-REQ-11")).

The profile IRI selects BBS. The Table 3 suite string serves as `parameters.suite`,
the issuer record's `identifier` and the local Binding Digest declaration's
`cryptosuite` value (@sec-zkrdf-statement). It is not a cryptosuite name.
Requests omit it from `cryptosuite` (#mreq("VCQ-REQ-12")). The `cryptosuite`
condition of #mreq("VCQ-AUT-1") does not apply to zkRDF issuer records.

The #dfn[expanded form] of a trust requirement's `issuer` or verification method
`id` is its IRI after RDF conversion under the main context. For example,
`sec:k` expands to `https://w3id.org/security#k`. Compute Request Digest 3 covers
only expansions. Resolve Issuer Policy and `keyFor` compare received strings
(#mreq("VCQ-DOC-11")).

#rid("ZKRDF-36") `Supports`, `Prove` and `Verify` MUST fail for any such string
differing from its expansion.

#rid("ZKRDF-7") A public key for `zkrdf-bbs-sha256-v1` MUST be a non-identity
BLS12-381 G2 element in the 96-byte compressed encoding of #cite("BBS-SIGNATURES").
Its Multikey encoding #cite("CID") is `z` followed by
`base58-btc(0xeb 0x01 ‖ key bytes)`.

#rid("ZKRDF-8") P and V MUST build the key table from the resolved policy
(#msec("sec-alg-policy"), one authorization entry per verification method IRI).
Keep one key record per authorization entry that lists the configuration's
profile and whose Multikey decodes to the suite's Multikey header followed by a
key of the suite's specified length. Discard all other entries. Sort by ascending
verification method IRI (#mreq("VCQ-DOC-11")).

#rid("ZKRDF-28") `Supports` MUST fail if the key table violates Table 8 row 3,
contains duplicate keys or retains a key that violates #rref("ZKRDF-7").

== Proof method entry <sec-zkrdf-entry>

#rid("ZKRDF-9") The entry's `verificationKey` MUST encode the empty byte string as
`u` (#mreq("VCQ-DOC-8")).

#rid("ZKRDF-10") The entry's `parameters` MUST be a JSON object with only the
members and values in Table 7. The first five members MUST occur.
The `inProofHash` member MAY occur.

*Table 7. Parameters*

#table(columns: (auto,auto,1fr),
  table.header([Member],[Value],[Meaning]),
  [`disclosure`],[`"maskedStatements"`],[Send masked views],
  [`mode`],[`"hidden"`],[Signature mode],
  [`parameters`],[`{}`],[Reserved],
  [`profile`],[`"positiveDisclosed"`],[Table 4 fragment],
  [`suite`],[Table 3 suite string],[All credentials],
  [`inProofHash`],[@sec-zkrdf-config identifier string],[Defaults to SHA-256],
)

*Table 8. Fixed request limits and test sites*

#table(columns: (auto,2fr,auto,1.4fr),
  table.header([Row],[Quantity],[Limit],[Test sites]),
  [1],[Triples per signed list and rows per masked view],[1–256],[Profile steps, Parse, `Prove` 3],
  [2],[Masked views per proof],[1–4],[Parse, Build after `Order` on C's view forms, `Prove` 3],
  [3],[Key records per table],[1–64],[`Supports`],
  [4],[#dfn[Prefix bound] on solutions per nonempty prefix `p1…pj` of the expanded triple patterns in query-text order, evaluated on the masked graph before filtering],[≤100,000],[`Verify` 8, Build after `Order` on C's masked graph, `Prove` 3],
)

#rid("ZKRDF-11") Each Table 8 operation MUST test its limits where indicated
and MUST fail on any violation.
`Order` and `Commit` fail only as their steps specify.

== Proof representation <sec-zkrdf-proof>

#dfn[`json(v)`] encodes one JSON text #cite("RFC8259") in UTF-8 with only specified
members in listed order (Tables 9–10, @sec-zkrdf-statement), no inter-token
whitespace, #cite("RFC8785") strings and unsigned decimal integers without leading
zeroes. Encode points and scalars as strings `hex(ser(x))` (@sec-zkrdf-notation).
#dfn[`hex`] writes two lowercase hexadecimal digits per byte, high digit first.

#rid("ZKRDF-12") MP MUST equal `json(v)` for exactly Table 9's seven members.
`Verify` MUST reject bytes that differ from their reserialization. Presentation
`proofValue` carries MP per #mreq("VCQ-DOC-8").

*Table 9. Proof members in serialization order*

#compact[
#table(columns: (auto,1fr),
  table.header([Member],[Value and nested members in order]),
  [`request_digest`],[Binding digest as an array of 32 integers in 0…255],
  [`input_commitment`],[Dataset commitment in the same representation],
  [`view`],[The array holds masked views in credential order. Each object contains `issuer` (unsigned key position) and `statements` (row array). Withheld rows are `null`. Filled rows are arrays of three Table 10 objects in subject, predicate, object order.],
  [`result`],[`{"Ask":true}`],
  [`signatures`],[The array contains one object per view in order, with points `a`, `b`, `d`, scalar responses `e`, `r1`, `r3` and the `hidden` array of scalar responses by ascending hidden position.],
  [`ranges`],[The array holds `[key,[lower,upper]]` pairs. Each key object contains `node` (an object whose sole member `value` holds the label string) and `variable` (the name string without its initial `?` or `$`). Each side object contains `bits` (a digit array by ascending position) and a scalar `response`. Each digit object contains the point `commitment`, the scalar `c0` and `z` (a two-scalar array in branch order 0, 1).],
  [`challenge`],[Proof challenge scalar],
)
]

BBS proofs of knowledge hide the issuer signatures (#msec("sec-modes")). The verifier receives masked views even when the holder selects every row.
The holder retains both credential forms. `Verify` 5–11 replace Obtain
Credential Graph and query evaluation (#mreq("VCQ-MOD-3")).

*Table 10. Exclusive term objects*

#compact[
#table(columns: (auto,1fr),
  table.header([Term],[String members in order]),
  [IRI],[`type="uri"`, `value` absolute IRI],
  [Placeholder],[`type="bnode"`, `value` label without `_:`],
  [Language-tagged literal],[`type="literal"`, `value` lexical form, `language` lowercase tag],
  [Other literal],[`type="literal"`, `value` lexical form, `datatype` IRI exactly when different from `xsd:string`],
)
]

#rid("ZKRDF-13") Each placeholder label MUST consist of 1–32 lowercase hexadecimal digits.
For every new selection (@sec-zkrdf-dataset, #rref("ZKRDF-20")), P MUST draw
128 uniform random bits per distinct hidden term, write all 32 hexadecimal
digits and redraw on clashes within the selection. `Prove` MUST retain the witness labels.

== Notation and primitives <sec-zkrdf-notation>

Section numbers here refer to #cite("BBS-SIGNATURES"). For `zkrdf-bbs-sha256-v1`,
§7.2.2 defines the groups, order, identities, BP1, BP2, P1, serialization
and hash operations. Use §1.2 for group addition, subtraction, scaling, pairing h
(`pair`) and `hash_to_curve_g1` via the designated #cite("RFC9380") suite.
Use the output of §4.2.2 step 2 for `hash_to_scalar`, including zero.
Reject zero only where the calling algorithm specifies.
Use `create_generators` (§4.1.1), `calculate_domain` (§4.2.3), `CoreSign` (§3.6.1)
and `CoreVerify` (§3.6.2). The profile's interface (§3.8) takes Messages scalars
(§6.9), ASCII `API` as `api_id` and the ASCII profile IRI as every signature's
`header` (`HEADER`).

The second G1 commitment generator is `H=hash_to_curve_g1("blinding",dst)`
with `dst="SPARQ_ZKRDF_V1_PEDERSEN_BLS12381G1_XMD:SHA-256_SSWU_RO_"`.
Quoted text in byte expressions denotes ASCII. `*` multiplies scalars or scales
a group element by a scalar.
`‖` concatenates bytes. `ser` (§4.2.5.1) uses 48, 96 and 32 bytes for G1,
G2 and scalars respectively. `I2OSP(n,8)` encodes unsigned n in eight big-endian
bytes. A #dfn[frame] is `frame(b)=I2OSP(length(b),8) ‖ b`, where `length`
counts bytes. The function `sha256` denotes SHA-256 #cite("FIPS180-4").

An #dfn[opening] of a #dfn[Pedersen commitment] K is a scalar pair (m,s) satisfying
`K=BP1*m+H*s`. The #dfn[statistical distance] between distributions is their
largest probability difference for any single event.
For non-identity H, binding assumes G1 #mprem("DL-BLS12") and distinct messages
give commitment distributions at distance `1/(r−1)` #cite("ZKSPARQL-SECURITY").

#rid("ZKRDF-14") For every scalar draw in every proof, P MUST sample uniformly
from 1…r−1 using fresh randomness suitable for key generation.
Later references to a named draw reuse its value.

== The zkRDF issuance profile <sec-zkrdf-profile>

A #dfn[zkRDF credential] consists of a ground graph from an issuer-chosen source
and its BBS signature (issuer proof). The base form serializes both.

*Table 11. Profile registry entry (#mreq("VCQ-ISS-2"))*

#compact[
#table(columns: (1fr,1.6fr,auto,1fr,1fr,auto),
  table.header([Profile],[Mechanism and identifier],[Signs],[Revealed-mode message],[Coverage],[Mode]),
  [Table 3 profile IRI],[One BBS signature on graph messages, Table 3 `suite`],[RDF],[Undefined],[`whole` for the base form, `view` for the view form],[Hidden],
)
]

#rid("ZKRDF-15") I MUST accept for signing only a graph of 1–256 ground triples
that passes Convert Payload 4–6 (#msec("sec-conversion")) with `whole` coverage,
contains exactly one triple with predicate `cred:issuer` and meets Table 5 for
every `xsd:integer` or `xsd:date` literal. Under `whole` coverage, Convert Payload 5 requires
the root to have a `cred:credentialSubject` triple.

#rid("ZKRDF-37") The issuer SHOULD use the same line count for all its profile
credentials with identical sets of root `rdf:type` objects. No algorithm tests
this recommendation.

#rid("ZKRDF-29") With a key it publishes for this profile, the issuer MUST sign
under `API` and `HEADER` only message lists computed by Issue Credential.

Both forms are JSON objects with exactly the members below.

- The issuer's #dfn[base form] contains three strings. `triples` concatenates
  the signed list's lines in order.
  `verificationMethod` is the issuer verification method's absolute IRI.
  `signature` encodes `ser(A) ‖ ser(e)` (point, scalar) in #mreq("VCQ-DOC-8") multibase.
- The #dfn[view form] is this profile's secured view (#msec("sec-terminology")).
  It contains `base` (the base form), `maskedView` (the Table 9 masked view) and
  `rangeKeys` (an array of Table 9 range keys for its labels).

The #dfn[root rows] give the credential root's `rdf:type cred:VerifiableCredential`
and `cred:issuer` triples. These two rows suffice for the root tests under
`view` coverage. A masked view is #dfn[well formed] for its base form exactly
when all these conditions hold.

- Rows correspond one-to-one to signed indices in order.
- Each filled row retains its predicate. Each subject and object is the original
  term or a placeholder for that term, with one term per label throughout the view.
- Both root rows are filled with visible objects. Both subjects are the root IRI
  or both are placeholders with the same label.
- Every filled `rdf:type` object is visible.

=== Lines and messages <sec-zkrdf-messages>

The #dfn[term form] follows canonical N-Triples #cite("RDF12-N-TRIPLES").
Enclose unescaped Unicode IRIs, including datatype IRIs, in `<` and `>`.
Quote literal lexical forms with canonical `STRING_LITERAL_QUOTE` escapes.
Append `@` and the lowercase language tag to language-tagged literals.
For other literals, append `^^` and the datatype IRI unless it is `xsd:string`.
*Line* concatenates the subject, predicate and object forms, each followed by U+0020,
then `.` and LF (U+000A). Compare lines by #mreq("VCQ-DOC-11").

For a signed 64-bit integer x, including an interval endpoint, define
`Encode(integer,x)=x+2^63+1` and `Encode(date,x)=x+2^63+1+2^64`.
These functions preserve order within the disjoint ranges
`1…2^64` and `2^64+1…2^65`.

*Term Message* takes a ground term. Let
`f(u)=hash_to_scalar(UTF8(u), API ‖ "MAP_MSG_TO_SCALAR_AS_HASH_")`.

+ For an `xsd:integer` or `xsd:date` literal require comparability and return
  `Encode(kind,value)`.
+ Otherwise return `f(term form)`.

*Messages* builds `msgs` in signed list order. At each index j, propagate
any failure.

+ Append `f(line)` at position `4j`, including LF in `line`.
+ Append Term Message outputs for the subject, predicate and object in order.

=== Signature parameters <sec-zkrdf-bbs>

#rid("ZKRDF-16") For a public key PK and L messages `msgs`, I, P and V MUST use
the following parameters and validity test.

- Set `generators=(Q_1,H_1,…,H_L)=create_generators(L+1,API)`.
  The message at zero-based position i uses `H_(i+1)`.
- Set `dom=calculate_domain(ser(PK),generators,HEADER,API)` independently of
  the request's `domain`.
- Use point B from `CoreSign` 3 for `msgs`, `dom` and `generators` as `B(msgs)`.
- A point A and scalar e form a #dfn[valid signature] on `msgs` under PK exactly when
  `CoreVerify(ser(PK),ser(A) ‖ ser(e),generators,HEADER,msgs,API)`
  returns `VALID` and `B(msgs)−A*e` is non-identity.

=== Steps of the profile <sec-zkrdf-profile-steps>

#rid("ZKRDF-17") P MUST apply these Obtain Credential Graph steps
(#msec("sec-issuance-model")). I MUST return only base forms that pass the
base steps and Convert Payload 4–6.

Obtain Credential Graph parses `securedCredential` per #mreq("VCQ-DOC-1").
Use the view steps for an object with a `maskedView` member.
Otherwise use the base steps.
Both take the parsed object and `keyFor`, which maps verification method IRIs
to keys. Failure raises `CREDENTIAL_NOT_ADMITTED_ERROR`. Obtain Credential Graph resumes at
Convert Payload 4 with the returned coverage and records the issuer and profile IRIs.

*Base steps*

+ Require exactly the base form's members and types. Select the Table 3 suite
  by profile IRI. Split `triples` at LF, retaining terminators. Require 1–256
  strictly ascending lines, each identical to the output of Line for its ground triple.
  Decode `signature` per #mreq("VCQ-DOC-8") into exactly one non-identity
  point A and one scalar e in 1…r−1.
+ Require that `publicKey=keyFor(verificationMethod)` exists and satisfies
  #rref("ZKRDF-7").
+ Compute Messages on the signed list. Require a valid signature under `publicKey`,
  a non-identity `B(msgs)` and exactly one triple with predicate `cred:issuer`.
+ Return all triples as default-graph quads, `verificationMethod`, `publicKey`,
  the profile IRI, `identifier` equal to the suite string and `coverage=whole`.

*View steps*

+ Require exactly the view form's members and types. Run the base steps on `base`
  with `keyFor`, then Convert Payload 4–6 on all returned quads with `whole` coverage.
+ Require the masked view to be well formed and each label in `rangeKeys` to
  occur in `maskedView`.
+ Return the *original* triples at filled indices as default-graph quads and
  the record items from the base steps with `coverage=view`.

#rid("ZKRDF-35") P MUST provide *Verify Credential* as the profile's verification
algorithm (#cite("VC-DATA-MODEL-2.0") §5.13) and MUST use it whenever it verifies
either form as a credential. V uses `Verify` for method proofs.

Verify Credential takes `inputMediaType`, the JSON bytes of the form
(`inputBytes`) and `keyFor`.

+ Unless `inputMediaType` is `application/json`, go to step 4.
+ Run Obtain Credential Graph (#mreq("VCQ-ISS-1")) with the profile IRI from
  Table 11, `inputBytes` as `securedCredential` and `keyFor`. On error go to step 4.
+ Return `verified=true`, the map `verifiedDocument` and `mediaType=application/json`.
  The map's only member is `triples`, which concatenates the
  lines of the returned graph in ascending order.
+ Return `verified=false`, `verifiedDocument={}`, `mediaType=application/json` and
  the error list `[CREDENTIAL_NOT_ADMITTED_ERROR]`.

`triples` also supplies default-graph N-Quads for `application/n-quads`.
The profile defines no media type.

= Algorithms <sec-zkrdf-algorithms>

Operations under #msec("sec-operations") also take `request` and `entry`.
They use the entry's configuration, the request digest h and `query=request.query`.
The calling step specifies the error for each failure. Every “require” fails
when its condition is false.

== Issue Credential <sec-zkrdf-issue>

Issue Credential takes a Table 3 suite, the issuer's secret key SK generated
in 1…r−1 per #cite("BBS-SIGNATURES"), the `verificationMethod` IRI where the
issuer publishes `PK=BP2*SK` and a set of triples `graph`. Use the input suite's primitives.

+ Fail if `graph` violates #rref("ZKRDF-15").
+ Run Messages on the signed list `triples` of `graph` to obtain L messages `msgs`.
+ Compute e by steps 1–2 of `CoreSign(SK,ser(PK),generators,HEADER,msgs,API)`
  per #rref("ZKRDF-16"). Fail if `e=0` or `SK+e=0`.
+ Compute A by steps 3–4 of that call. Fail if A is the identity.
+ Return the base form with signed lines, `verificationMethod` and encoded (A,e).

== Supports, EstablishKey, ResultKind, DecodeTrustList <sec-zkrdf-supports>

*`Supports`* (#msec("sec-alg-admit") step 2) stops at the first failure.

+ Apply #rref("ZKRDF-30").
+ Require the implementation to support the configuration named by `entry.parameters`.
+ Fail if `holderBinding`, `statusPolicy`, `validityTime` or `earliestCreated`
  occurs. This is the method's only failure “on a credential check”.
+ Require listed keys, `hidden` in `signatureMode` and nonzero `maxResultSize`
  (true has size one).
+ Reject `inputCommitment` (#mreq("VCQ-ANS-3")).
+ Apply #rref("ZKRDF-36").
+ Apply #rref("ZKRDF-8") to the listed-keys authorization set, then #rref("ZKRDF-28").
+ Apply #rref("ZKRDF-4").
+ Return ok.

Step 3 of #msec("sec-alg-admit") calls *`EstablishKey`*.

+ Fail if `entry.verificationKey` is nonempty.
+ Fail if the parameters violate #rref("ZKRDF-10").
+ Return ok.

Create and #msec("sec-alg-result") call `ResultKind(mode)`.

+ For `hidden`, return the result kind in #rref("ZKRDF-5"). Otherwise fail.

`DecodeTrustList(bytes)` (#msec("sec-alg-policy")) always fails.

== Selection, Derive, Order and GraphName <sec-zkrdf-dataset>

A #dfn[selection] is the holder service's plan for an (entry, `hidden`) pair
at Create 4. It lists credentials, their `filled` index sets and `rangeKeys`.
The plan includes one shared #dfn[injective] map `labels` that assigns different
labels to distinct hidden terms (#rref("ZKRDF-13")).

The holder service resolves policy at Create 5. At Create 6 it raises
`RESULT_NOT_PROVABLE_ERROR` exactly when its search (Choose Selection or another
search under #rref("ZKRDF-20")) finds no selection for the chosen pair.
Even with a plan, policy resolution, `Derive` and Build each run and can fail
(#mreq("VCQ-ALG-1")). Build takes the derived views and can raise
`BOUND_EXCEEDED_ERROR` (#rref("ZKRDF-11")). Create 8 applies #rref("ZKRDF-31").

*`Derive`* (Create 6) takes `mode`, `policy`, a base form `credential` and its
`plan`. Failure raises `CREDENTIAL_NOT_ADMITTED_ERROR`.

+ Require `mode` to be `hidden`.
+ Set `position` to the index of `credential.verificationMethod` in the policy's
  key table. Fail if the record is absent.
+ Withhold indices outside this credential's `filled` set. At each filled index,
  copy the triple, replacing each mapped subject or object t with the placeholder `labels[t]`.
+ Require the masked view (`position` and rows) to be well formed.
+ Return the view form with the plan's range keys restricted to labels in this view.

#rid("ZKRDF-21") P MUST return only proofs with each masked view well formed for
its signed list.

#rid("ZKRDF-20") P MAY use any selection that passes `Derive` and `Order`,
including one that fills extra rows or shows a term at every occurrence.

#rid("ZKRDF-22") P SHOULD use the selection returned by Choose Selection.

At Create 4, *Choose Selection* searches for a counted solution within the
prefix bound for a candidate (entry, `hidden`) pair. It takes the request,
the entry's `Supports` key table, the holder's profile base forms that pass
Obtain Credential Graph with `keyFor` from that table, and the resulting graphs.

+ Let `patterns` be the query's triple patterns. Find a provable solution μ
  over the union of the graphs. For each pattern choose one credential containing
  its triple under μ. Respect Table 8 row 2, #rref("ZKRDF-32") and the prefix
  bound on the masked graph from steps 2–5. Fail if no choice qualifies.
+ Use the chosen credentials. For each one, fill only the chosen triples and
  the root rows.
+ Set `visible` to the set of IRIs and literals in `patterns`, filled predicates,
  filled `rdf:type` objects and chosen credentials' issuer IRIs.
+ Assign a new label to each distinct filled subject or object outside `visible`.
+ Form `rangeKeys` from the pairs `(labels[t],v)` for compared variables v
  whose binding `μ(v)=t` has an assigned label.
+ Return the selection.

Choose Selection yields well-formed views with a counted solution #cite("ZKSPARQL-SECURITY").

*`Order`* (Build 2) takes `mode` and admitted view forms `credentials` with issuer
records. Failed tests raise `CREDENTIAL_NOT_ADMITTED_ERROR`.

+ Require `mode` to be `hidden`. Require each record to have the configuration's
  profile and `coverage=view`.
+ Require each key position to select the record for the verification method
  in the corresponding base form.
+ Apply the masking test of #rref("ZKRDF-34") across views.
+ Set `intervals` to the output of Compute Intervals. Require the variable in
  each range key to occur in `intervals`. Require the underlying term to be a
  comparable literal of the required kind within the variable's interval.
  Allow at most one distinct range key per variable.
+ Apply #rref("ZKRDF-32").
+ Return the view forms as sequence C in the supplied order.

This #dfn[ordering rule] (`Order` 6) indexes C by supplied position.
Definition 1 (#msec("sec-input")) and the relation (#msec("sec-statement"))
use it even if admission fails at steps 1–5.

#rid("ZKRDF-19") P MUST follow C's order for `view` and the signature proofs.

#rid("ZKRDF-32") `Order` MUST raise `CREDENTIAL_NOT_ADMITTED_ERROR` for equal
`issuer` values in two issuer records. `Verify` MUST reject repeated issuers in
selected key records even at different positions.

This enforces #mreq("VCQ-DAT-5") and excludes answers requiring two credentials
from one issuer #cite("ZKSPARQL-SECURITY").

#rid("ZKRDF-34") `Order` MUST raise `CREDENTIAL_NOT_ADMITTED_ERROR` and `Prove`
MUST fail at step 3 unless one injective map, as in `Derive`, produces every
masked view of C. It replaces every filled subject or object occurrence of
each hidden term with that term's placeholder. Choose Selection MUST return
only plans meeting the masked graph prefix bound at `Verify` 8.

`GraphName(i)` (Build 3) returns a blank node labelled `g` followed by decimal i,
disjoint from hexadecimal placeholder labels.

=== Issuance link <sec-zkrdf-link>

The issuance link (#mreq("VCQ-ISS-4")) is the signature proof for the key at
the view's position. Under #sa("SA1") it shows knowledge of a valid signature
covering every visible term message at its filled position and every shown
row's line message. Under @sec-zkrdf-soundness, restoring hidden terms yields
a credential view with the RDF conversion of @sec-zkrdf-profile-steps
(#mreq("VCQ-ISS-5"), #cite("ZKSPARQL-SECURITY")).

== Commit <sec-zkrdf-commit>

`Commit` takes resolved `policy`, `mode`, C and `salt`.
Create 9 omits `salt` because the method is unsalted.

+ Require `mode` to be `hidden` and `salt` to be absent.
+ Set `views` to C's ordered `view` array (Table 9).
+ Return `iph(json(views))` (32 bytes).

#rid("ZKRDF-23") P and V MUST use this output as the dataset commitment k.
Committed data (#mreq("VCQ-STM-3")) comprises ordered masked views including key
positions, implicit row indices and labels. It excludes base forms, withheld triples,
hidden terms, BBS signatures, verification method IRIs (resolved by position),
range keys (bound by the challenge) and view-form JSON spelling.
For a fixed hash, k is independent of mode and policy.

If the effective in-proof hash is collision resistant, k fixes only the ordered
masked views #cite("ZKSPARQL-SECURITY").

== Binding digest, EncodeResult and proof challenge <sec-zkrdf-statement>

*Binding Digest* takes `request`, `entry`, h and `keyTable`. Preserve member order.

+ Set `declaration` to this object with `suite=entry.parameters.suite`.
  The declaration claims only that a solution exists.
  ```
  {"method":"urn:sparq:vcq:method:zkrdf:v2","signature_mode":"hidden","cryptosuite":suite,"evidence":"selectively disclosed credentials","publicly_verifiable":true,"complete":false}
  ```
+ Set `keys` to the array of `hex(ser(PK))` strings in key table order and
  `digestBytes` to the array of h's 32 integers in byte order.
  Construct `binding` by substitution.
  ```
  {"query":request.query,"trusted_issuers":keys,"domain":request.domain,"challenge":digestBytes,"max_result_size":request.maxResultSize,"max_presentation_bytes":request.maxPresentationBytes}
  ```
+ Return `b=iph(json([declaration,binding]))` (32 bytes).

#rid("ZKRDF-24") For the binding digest, V MUST use the verifier service's stored
request and P MUST use the request it answers.

`EncodeResult` (#msec("sec-canonical-result")) maps UTF-8 `{"boolean":true,"head":{}}`
to the object `{"Ask":true}`. Every other input fails at `Prove` 1 or `Verify` 2
with that operation's error. Create 8 does not call `EncodeResult`.
Injectivity on accepted results is assumed under
#sa("SA3") (#mreq("VCQ-MTH-10"), #cite("ZKSPARQL-SECURITY")).

*Table 12. Statement binding paths (#msec("sec-binding"))*

#compact[
#table(columns: (auto,1fr),
  table.header([Field],[Bound through]),
  [`request`],[h, query, domain and both bounds in `binding`, then b in challenge],
  [`entry`],[h, `EstablishKey`, method and suite in `declaration`],
  [`policy`],[Ordered `trusted_issuers`, h with #rref("ZKRDF-36") for issuer and verification method IRIs, profiles and #rref("ZKRDF-8") omissions],
  [`inputCommitment`],[Recomputed k compared and challenged],
  [`result`],[`EncodeResult` constant in challenge],
  [`signatureMode`],[Required `hidden` in statement and `declaration`],
  [`revealedRecords`],[Required empty],
  [`resultKind`],[Required contained result],
)
]

=== Proof challenge <sec-zkrdf-challenge>

#rid("ZKRDF-25") Each method proof MUST have one proof challenge.
P and V MUST use *Compute Challenge* with b, k, `transcripts` (signature transcripts in
view order followed by range transcripts in `ranges` order) and `keys`
(Table 9 range key objects in `ranges` order).

+ Set `public=[b,k,{"Ask":true},keys]` with b and k as 32-integer arrays.
+ Concatenate `frame(t)` for each transcript t in order and append
  `sha256(json(public))` to form m.
+ Return `hash_to_scalar(m,"SPARQ_ZKRDF_COMPOSITE_V1_")`.

== Signature proof <sec-zkrdf-sigproof>

*Layout* takes n rows of one masked view.

+ Require `1≤n≤256` and at least one filled row.
+ Assign the four positions of @sec-zkrdf-terms at each index j.
  - For a withheld row, hide all four messages without labels.
  - For a shown row, require a ground triple and disclose all four messages.
  - For a masked row, require an IRI predicate. Require each subject and object
    to be a placeholder or a ground term valid in that position. Hide the line without
    a label and each placeholder message with its label. Disclose the other term messages.
+ Fail on message errors. Return positions `0…4n−1`, each a disclosed scalar
  or hidden with at most one label.

To form the *signature transcript*, use the layout, `dom` and the points below.

+ Start with `I2OSP(R,8)`, where R counts disclosed positions.
+ Append `I2OSP(i,8) ‖ ser(msgs[i])` for each disclosed position i in ascending order.
+ Append `ser(Abar) ‖ ser(Bbar) ‖ ser(D) ‖ ser(T1) ‖ ser(T2) ‖ ser(dom)`.

*Init Signature Proof* takes PK, valid (A,e) on `msgs`, layout and shared
label-to-scalar map `masks`.

+ Compute `B=B(msgs)` and `dom` per #rref("ZKRDF-16"). Draw `r1,r2,eT,r1T,r3T`.
+ At each hidden i set `mT[i]=masks[label]` if labelled, otherwise draw `mT[i]`.
+ Compute the points.
  ```
  D=B*r2
  Abar=A*(r1*r2)
  Bbar=D*r1−Abar*e
  T1=Abar*eT+D*r1T
  T2=D*r3T+Σ_hidden H_(i+1)*mT[i]
  ```
+ Return the transcript. Retain `Abar,Bbar,D,e,r1,r3=1/r2,eT,r1T,r3T` and
  `(mT[i],msgs[i])` in ascending hidden order.

*Finish Signature Proof* takes retained state and c to produce a Table 9 object.

+ Set `a=Abar,b=Bbar,d=D`.
+ Write `eHat=eT+e*c`, `r1Hat=r1T−r1*c`, `r3Hat=r3T−r3*c` as `e,r1,r3` respectively.
+ Write `mT[i]+msgs[i]*c` for each retained pair in order as `hidden`.

*Verify Signature Proof* takes PK, the rows, the signature proof and c.
Read `e`, `r1` and `r3` as `eHat`, `r1Hat` and `r3Hat` respectively.

+ Compute Layout. Require `hidden` length equal to hidden count.
  Assign responses in order as `z[i]` at hidden i.
+ Compute generators and `dom` for PK and `L=4n`.
+ Require non-identity `a,b,d` and nonzero `c,eHat,r1Hat,r3Hat` and every `z[i]`.
+ Require `pair(a,PK)=pair(b,BP2)`.
+ Compute `T1=b*c+a*eHat+d*r1Hat`.
+ Compute `Bv=P1+Q_1*dom+Σ_disclosed H_(i+1)*msgs[i]` and
  `T2=Bv*c+d*r3Hat+Σ_hidden H_(i+1)*z[i]`.
+ Return the transcript substituting `a,b,d` for `Abar,Bbar,D` and
  `links` containing `(label,z[i])` for every labelled position.

Under #sa("SA3"), honest signatures pass the pairing test and verification
recovers both initial points #cite("ZKSPARQL-SECURITY").

== Range proof <sec-zkrdf-range>

For a comparable literal of value x and an interval `(kind,lo,hi)` of its kind,
the hidden message is `m=Encode(kind,x)`. The interval's #dfn[width] w is the
number of binary digits of `hi−lo`, counting zero as one digit. Pad each side
with zeroes to w digits (at most 64). The lower side represents `m−Encode(kind,lo)`
and the upper side `Encode(kind,hi)−m`.

*Init Range Proof* takes an interval, x and the placeholder's `mask`.

+ Require `lo≤x≤hi`.
+ Process the lower side with `delta=x−lo`, then the upper with `delta=hi−x`.
  Start each side with an empty byte string t.
  + For `i=0…w−1`, take bit v of `delta` at `2^i`.
    + Draw `s,q,cs,zs`. Compute `K=H*s+BP1*v`.
    + Set `Y_0=K`, `Y_1=K−BP1`, `t_v=H*q`, `u=1−v` and `t_u=H*zs−Y_u*cs`.
    + Append `ser(K) ‖ ser(t_0) ‖ ser(t_1)` to t.
  + Set `S=Σ s_i*2^i`. Draw N. Append `ser(BP1*mask+H*N)` to t.
+ Return the state and the transcript `t_lower ‖ t_upper`. The state contains
  each side's N and S and each digit's `K,v,s,q,cs,zs`.

*Finish Range Proof* takes state and c.

+ For each digit set `cr=c−cs`, `z_v=q+s*cr` and `z_u=zs` with `u=1−v`.
  Set `c0=cr` if `v=0`, otherwise `c0=cs`. Emit `commitment=K`, `c0`, `z=[z_0,z_1]`.
+ Return the lower side with `response=N+c*S`, then the upper side with
  `response=N−c*S`. Include each side's digits in order.

*Verify Range Proof* takes the interval, both sides, the linked placeholder response `resp` and c.

+ Require w digits on each side.
+ Process the lower side first. Start each side with an empty byte string t.
  + For each digit in order compute `t_0=H*z_0−K*c0`
    and `t_1=H*z_1−(K−BP1)*(c−c0)`. Append `ser(K) ‖ ser(t_0) ‖ ser(t_1)` to t.
  + Set `Sum=Σ K_i*2^i`. For the lower side set `V=BP1*Encode(kind,lo)+Sum`.
    For the upper side set `V=BP1*Encode(kind,hi)−Sum`.
  + Append `ser(BP1*resp+H*response−V*c)` to t.
+ Return `t_lower ‖ t_upper`.

The common challenge tests both sides with soundness conditional on #sa("SA1")
and G1 #mprem("DL-BLS12") #cite("ZKSPARQL-SECURITY").

== Prove <sec-zkrdf-prove>

Create 12 calls `Prove(request,entry,statement,witness)`. Witness C includes
base forms and range keys. The first failing step governs. Refusal raises
`RESULT_NOT_PROVABLE_ERROR` and other failures raise `PROOF_CREATION_ERROR`.

+ Apply the checks of `Verify` step 2, including `EncodeResult`, and #rref("ZKRDF-36").
+ Build the key table from `policy=statement.policy`. Compute b with Binding
  Digest on request, entry, h and that table. Compute ordered `views` and
  `k=Commit(policy,statement.signatureMode,C,absent)`. Require `k=statement.inputCommitment`.
+ Compute Intervals and C's range keys. For each view form run Obtain Credential
  Graph (#mreq("VCQ-ISS-1")) with the Table 11 profile and `keyFor` from `policy`.
  In Create, Build's result for identical inputs suffices. Require success and
  authorization of each completed issuer record under `policy` (#mreq("VCQ-AUT-1"),
  Build 1). Apply the `Order` tests to those records. Enforce Table 8 rows 1–2
  and, on the masked graph alone, row 4. Require ASK to be true over the views
  with their actual terms under Definition 2 of #msec("sec-answers") (#mreq("VCQ-ANS-6")).
+ Apply #rref("ZKRDF-31"). Only direct calls can fail at steps 3–4.
  In Create, `Supports` and Build have checked admission and limits, and
  Create 8 has found a counted solution.
+ Draw one mask per distinct placeholder label across `views` (#rref("ZKRDF-14")).
+ For each view form in order, run Init Signature Proof with the selected public
  key, the base signature and messages, Layout of the rows and the shared masks.
+ For each range key of C in order, run Init Range Proof with the variable's
  interval, the value behind the label and the label's mask.
+ Compute Challenge on b, k, transcripts and range keys to obtain c.
+ Run Finish Signature Proof and Finish Range Proof on their respective states
  with c. If c or any response tested by
  Verify Signature Proof 3 is zero, discard *all* proof states and restart at 5.
+ Return Table 9 `json` with b, k, views, encoded result, signatures, each key
  paired with its sides, and c.

== Verify <sec-zkrdf-verify>

#msec("sec-alg-verify") step 13 calls `Verify(request,entry,statement,methodProof)`.
That step builds `statement` from the stored request and presentation.
Verification uses no verifier environment, time or local trust. Failure raises `METHOD_PROOF_ERROR` in the caller.

+ Set `intervals` to the output of Compute Intervals.
  Set `v=Parse(methodProof,number of compared variables)`.
+ In `statement`, require `signatureMode=hidden`, empty `revealedRecords`
  and a contained `resultKind`. Require `policy` to be an authorization set
  and `EncodeResult(statement.result)` to succeed.
+ Apply #rref("ZKRDF-36"). Construct `keyTable` from `statement.policy` per #rref("ZKRDF-8").
  Compute b by Binding Digest with `request`, `entry`, h and `keyTable`. Require `v.request_digest=b`.
+ Set `k=iph(json(v.view))`. Require both `v.input_commitment` and
  `statement.inputCommitment` to equal k.
+ For each masked view in order require all four conditions.
  + A key record (`issuer`, `verificationMethod`, PK) exists at the position and
    Layout succeeds.
  + Exactly one filled row has predicate `rdf:type` and object `cred:VerifiableCredential`.
    Every filled `rdf:type` object is visible. Let `root` be the subject of the unique row.
  + Exactly one filled row has predicate `cred:issuer`. Its subject equals `root`
    (the same IRI or the same placeholder label). Its object equals the record's issuer IRI
    code point for code point.
  + No filled predicate is `vcq:verifiedIssuer`.
+ Apply #rref("ZKRDF-32").
+ Require pairwise distinct variables in `v.ranges`. Require each key to name
  a compared variable and a label present at a hidden layout position.
  Require each signature's `hidden` length equal to its
  layout's hidden count and each side's digit count equal to its interval width.
+ Build the masked graph. Require Table 8 row 4 and at least one solution counted
  per #rref("ZKRDF-6") for `v.ranges` keys.
+ Set `c=v.challenge`. Run Verify Signature Proof per view in order with the
  record's PK, rows, corresponding proof and c. Require each call to return a
  transcript and links. Require equal responses for all links sharing a label
  within and across views.
+ Run Verify Range Proof per range in order with the variable's interval, sides,
  linked response and c. Require each call to return a transcript.
+ Require Compute Challenge on b, k, transcripts and `v.ranges` keys to equal c.
+ Return ok.

`Verify` step 5 implements Convert Payload step 4 and the `view` root and issuer
tests of Convert Payload step 5. Key positions and `Verify` 9 serve #mreq("VCQ-AUT-1").
`Verify` 8 reads only the default graph (#mreq("VCQ-DAT-1")).
Build assembles the issuer graph (#mreq("VCQ-DAT-3")).

*Parse* takes bytes and `maxRanges`.

+ Require one UTF-8 JSON object v. Enforce Tables 9–10 and #rref("ZKRDF-13")
  recursively with exact members, types, constants, bounds and array forms.
  Require the limits in Table 8 rows 1–2, one signature proof per view, each `hidden`
  length at most four times the row count of its view, at most `maxRanges` ranges and at most
  64 digits per side.
+ Require scalars below r, points decoding into G1, JSON integers without
  fractions or exponents, absolute IRIs and RDF 1.2 literals without base
  direction and with lowercase tags if present.
+ Require #rref("ZKRDF-12") byte equality.
+ Return v. Together with `Verify` step 2, this ensures `v.result=EncodeResult(statement.result)`.

= Security considerations <sec-zkrdf-security>

This section is non-normative.

Each argument step has “assumed” assurance (#mreq("VCQ-MTH-6")).
#cite("ZKSPARQL-SECURITY"), section #link("../zksparql-security/#sec-sec-zkrdf")[`sec-sec-zkrdf`],
gives the arguments.

== What the verifier has to trust <sec-zkrdf-trust>

The verifier relies on listed issuers for claims, secret key protection and
#rref("ZKRDF-29"), and on V for every `Verify` check including SPARQL 1.2 matching.
Default-graph evaluation requires trusting each listed issuer for every pattern
#cite("ZKSPARQL-SECURITY").

=== Shared premises <sec-premises>

#msec("sec-premises") defines #mprem("KS"), #mprem("EUF-CMA"), #mprem("DL-BLS12")
(G1 and two-group q-SDH), #mprem("ZK"), #mprem("RF-SHA256") (SHA-256 in
`hash_to_scalar` and `hash_to_curve_g1`), #mprem("CR-SHA256"), #mprem("CR-P2")
(for Poseidon2-BN254) and #mprem("STORE"). The classical and quantum models
of #msec("sec-adversaries") include later quantum inspection for privacy.

== Stated assumptions <sec-zkrdf-assumptions>

Each Table 13 code names its assumptions. @sec-zkrdf-soundness states #sa("SA7").

- #sadef("SA1") assumes an extractor jointly recovers valid signatures, consistent
  messages, bit openings and linked openings of both sides with negligible error ε1.
- #sadef("SA2") assumes single-key EUF-CMA for Issue Credential under two-group
  q-strong Diffie–Hellman (DL-BLS12), with negligible forgery probability ε2.
- #sadef("SA3") assumes that the written arguments are correct for soundness
  steps 5–6, completeness, both binding bounds (including policy), result
  injectivity and the correlation classes.
- #sadef("SA4") assumes efficient adversaries cannot find a cross-hash match.
- #sadef("SA5") assumes statistical simulation given the statement and
  @sec-zkrdf-learns disclosures including each point pair, for classical, live
  quantum and later quantum inspection.
- #sadef("SA6") models `hash_to_scalar` as an independent uniform 48-byte integer
  reduced modulo r for each (bytes, tag) input. Counting bounds apply only to
  classical queries.

In the bounds of @sec-zkrdf-soundness and @sec-zkrdf-binding, qH counts
distinct `hash_to_scalar` inputs from the adversary. For soundness it also
counts issuer and extractor inputs.

== Soundness and completeness <sec-zkrdf-soundness>

Let n count key records and εDL denote the probability of finding H's logarithm
to base BP1. For a classical adversary that can obtain credentials for chosen
graphs but knows no issuer secret keys, #sadef("SA7") assumes that false
acceptance has probability at most `ε1+n·ε2+εDL+qH²/r+qH·2^66/r`. No quantum
#mreq("VCQ-STM-1") guarantee applies #cite("ZKSPARQL-SECURITY").

Except for this bounded error, acceptance under #sa("SA1")–#sa("SA3"),
#sa("SA6") and G1 #mprem("DL-BLS12") implies a witness C satisfying S1–S4
of Definition 6 (#msec("sec-statement")) with one view form per received
masked view #cite("ZKSPARQL-SECURITY").

Under #mreq("VCQ-STM-2"), the datatype rules of #mreq("VCQ-ANS-7") and #sa("SA3"),
every in-bounds C returned by `Order` with a solution outside R1 and R2 yields
an accepted proof, and Create yields an accepted presentation when the holder
service can and does make the required choices in steps 4–9 #cite("ZKSPARQL-SECURITY").

== Binding, freshness and possession <sec-zkrdf-binding>

For one proof accepted against different statements (#mreq("VCQ-STM-4")), let
εSHA and εIPH denote collision probabilities for SHA-256 and `iph`, εX the
match probability across different hashes. The assumed classical bound is
`εSHA+εIPH+qH²/r+εX` #cite("ZKSPARQL-SECURITY").
Under CR-SHA256 and #sa("SA3"), h binds the entire authorization set, including
records omitted from the key table #cite("ZKSPARQL-SECURITY").
The assumed quantum bound `εSHA+εIPH+εX` uses quantum event probabilities
and gives no issuer authenticity #cite("ZKSPARQL-SECURITY").

`Verify` is repeatable. Under #mprem("STORE"), the verifier service accepts
each request challenge at most once #cite("ZKSPARQL-SECURITY").
The producer's knowledge under Table 2 row 15 does not identify the
challenge recipient #cite("ZKSPARQL-SECURITY").

== Security by configuration, classical and quantum <sec-zkrdf-table>

*Table 13. `zkrdf-bbs-sha256-v1` by hash and adversary*

#compact[
#table(columns: (2.6fr,1fr,1fr,1fr,1fr),
  table.header([Property],[`sha-256` classical],[`sha-256` quantum],[`poseidon2-`#dbr`bn254` classical],[`poseidon2-`#dbr`bn254` quantum]),
  [Issuer authenticity of every filled row (S1)],[A1],[Q],[A1],[Q],
  [True over views, equal labels and intervals (S3)],[A2],[Q],[A2],[Q],
  [Statement binding],[B],[Bq],[B2],[B2q],
  [Commitment fixes masked views (S2)],[H],[Hq],[H2],[H2q],
  [Commitment fixes hidden terms or hides views],[N],[N],[N],[N],
  [Hiding withheld triples and hidden terms],[Z],[Zq],[Z],[Zq],
  [Unlinkable presentations],[L],[L],[L],[L],
  [Signature knowledge during proof tied to fresh request],[P],[Q],[P],[Q],
)
]

Soundness step numbers refer to #link("../zksparql-security/#sec-sec-zkrdf-soundness")[`sec-sec-zkrdf-soundness`]
of #cite("ZKSPARQL-SECURITY").

- *A1* assumes EUF-CMA, #rref("ZKRDF-29"), steps 1–3 and 6
  (#sa("SA1")–#sa("SA3"), #sa("SA6"), #sa("SA7") bound).
- *A2* adds steps 4–5, G1 DL-BLS12 and correct matching under the same bound.
- *P* assumes steps 1 and 3, the issuer and unforgeability premises of A1,
  B or B2 and an unpredictable challenge (#sa("SA1")–#sa("SA4"), #sa("SA6")).
- *Q* marks a proved failure. Shor proved that a quantum algorithm can compute
  discrete logarithms #cite("SHOR").
  Earlier recorded acceptance retains its meaning, but verification after a
  quantum break establishes no issuer authenticity even for stored proofs #cite("ZKSPARQL-SECURITY").

The suffix *q* selects quantum margins.

- *H/Hq* assume CR-SHA256 and *H2/H2q* assume CR-P2 for the byte hash.
- *B/Bq* assume H/Hq respectively plus #sa("SA3") and #sa("SA4").
  *B2/B2q* additionally require H2/H2q respectively. SHA-256 remains for h
  and the public prehash. Classical B and B2 also require #sa("SA6").
- *N* fails by construction (#rref("ZKRDF-23")). *Z/Zq* assume #sa("SA5")
  relative to @sec-zkrdf-learns. *L* fails on recurring values (@sec-zkrdf-correlation).

== Resource exhaustion <sec-zkrdf-limits>

Verifier bounds and structural checks precede pairings, and holder services
set their own search limits #cite("ZKSPARQL-SECURITY").

== Keys, parameters and agility <sec-zkrdf-keys>

Key positions select keys only from the policy of the stored request
(#mreq("VCQ-STM-5")). Withdraw a suite or configuration by omitting it from
requests (#msec("sec-sec-agility")). A new curve or ciphersuite hash needs
a new Table 3 row and new issuer signatures. Either in-proof hash accepts
the same credentials.

The v1 and v2 profile headers prevent signature interchange. Restoring properties
with code Q requires a quantum-resistant signature suite supporting these proofs
#cite("ZKSPARQL-SECURITY").

= Privacy considerations <sec-zkrdf-privacy>

This section is non-normative.

== What the verifier learns <sec-zkrdf-learns>

With listed keys and hidden mode, both configurations disclose Table 2 row 7
beyond the statement.

- The verifier sees shown triples, each masked row's predicate and visible terms,
  and each credential's type, issuer and root visibility.
- Row counts reveal signed lengths. Filled indices give line ranks and key
  positions identify issuers and verification methods.
- Matching labels reveal equality. Each range key reveals kind and interval,
  including exact values for equality or singleton intervals.
- Pairing tests the issuer-key relation on `(a,b)`. Honest a is freshly uniform
  among non-identity points.

Choose Selection exposes pattern constants, filled predicates and filled type
objects wherever they occur in filled rows. Filter-only terms can stay hidden.
Different labels imply different hidden terms only under a single injective map,
which acceptance alone cannot establish #cite("ZKSPARQL-SECURITY").

== What stays hidden <sec-zkrdf-hiding>

Hiding beyond @sec-zkrdf-learns depends on #sa("SA5"), and Layout hides each
masked triple's line message #cite("ZKSPARQL-SECURITY").

== Correlation <sec-zkrdf-correlation>

The observations are the properties of main Table 3 (#msec("sec-presentation"))
and the Table 9 members in `proof.proofValue`. #mreq("VCQ-MTH-11") defines
request-determined, fresh and recurring. Unlinkability requires every
observation except the result to be request-determined or fresh
(#msec("sec-priv-correlation")). Classification assumes #sa("SA3") and
fresh distributions assume #sa("SA5").

*Request-determined* values include the true result in the presentation,
statement and proof, the `type` values, `proof.proofPurpose`, `requestDigest`,
`proof.challenge`, `proof.domain`, `reuseMode` present exactly when requested,
`request_digest` from the request, entry and key table, and compared-variable
widths. The values of `proof.proofMethod` and `signatureMode` are
request-determined when fixed and recurring when alternatives exist.

*Fresh* values include the `signatures` points and responses, the `ranges`
commitments and scalars, and the `challenge` computed over them.
Each point pair remains tied to the selected key. Labels in `view` and
`ranges` are fresh per new selection (#rref("ZKRDF-13")) and recur on reuse.

*Recurring* observations can identify credentials or holders.

- The `view` key positions can recur. The resolved issuer, verification method
  and key can recur even after repositioning.
- Each `statements` length recurs, as do non-null indices for repeated rows.
- Visible terms can recur, including query-forced root IRIs identifying
  credentials and personal identifiers identifying holders.
- Repeating filled and masked positions preserves equality patterns across
  rows and views regardless of label strings.
- For the same hidden positions and compared variables, the `ranges` count,
  order, links between variables and positions, and digit counts can recur.

The recurring `inputCommitment` equals `input_commitment`. It changes with labels,
repeats for identical unlabelled views and identifies ordered masked views under
codes H/H2. Observable values determine unpadded method proof and `proof.proofValue`
lengths. Both configurations are linkable under #mreq("VCQ-MTH-11").
#rref("ZKRDF-37") removes only length differences within issuer and type
#cite("ZKSPARQL-SECURITY").

== The holder’s choices <sec-zkrdf-choices>

At Create 4 the holder chooses a solution and sources for shared triples.
Rows filled at Create 6 reveal those choices. Method choice affects disclosure
(#mreq("VCQ-ALG-15")). For approval at Create 11 (#mreq("VCQ-ALG-8")), the
holder service shows the holder the actual masked views and range keys with their
intervals. It announces one issuer-linked point pair per view, drawn afresh
at Create 12.

*Example 2.* A credential whose root differs from `ex:s` contains `ex:s ex:p 7`
and `ex:s ex:q 7`. ASK matches `ex:s ?p1 ?o1` through `ex:s ?p17 ?o17` with fresh
variables, then `?x ex:p 7` and `?y ex:q 7`. Hiding `ex:s` loses the first match.
Showing both rows gives `2^17` prefix solutions, which exceeds the prefix bound
(Table 8 row 4).
Choose Selection finds nothing, causing `RESULT_NOT_PROVABLE_ERROR` at Create 6.
Showing both under #rref("ZKRDF-20") passes `Derive` and `Order` but Build raises
`BOUND_EXCEEDED_ERROR`. Neither reaches `decide`.

== Third parties <sec-zkrdf-third>

Verification is local, while the holder-service operator sees base forms and
filled rows may reveal claims about others #cite("ZKSPARQL-SECURITY").

#set heading(numbering: none)

= Appendix A. Test vectors <sec-zkrdf-vectors>

This section is non-normative.

#cite("ZKSPARQL-IMPL") plans “Per configuration, every operation” by requirement
(#mreq("VCQ-MTH-7")). The vocabulary's
#link("https://w3id.org/sparq/vcq/vectors/index.json")[vector index] tracks status.

+ An accepted exchange with intermediates exercises the sole `EncodeResult` success.
+ Two witnesses differing in a hidden term with identical masked views and labels
  give equal k, recomputed solely from received views (code N).

No assurance rests on vectors.

= Appendix B. Implementation status <sec-zkrdf-status>

This section is non-normative.

Only the predecessor has a prototype. #cite("ZKSPARQL-IMPL") records status,
entry points and tests and tracks each difference from this specification as
a task under its requirement identifier.

*Table 14. Prototype entry points*

#compact[
#table(columns: (auto,1fr),
  table.header([Entry point],[Role]),
  [`crates/sparq-zkrdf`],[Issuer, prover and verifier operations with custom request format],
  [`proof-methods/answers`],[Adapter offering the crate as `urn:sparq:vcq:method:zkrdf:v1`],
)
]

= Appendix C. Requirement index <sec-zkrdf-req-index>

*Table 15. Normative product assignments* (@sec-zkrdf-conformance)

#compact[
#table(columns: (auto,1fr,auto,auto),
  table.header([Identifier],[Subject],[Binds],[Section]),
  [#rref("ZKRDF-1")],[Permitted prover outputs and failures],[P],[@sec-zkrdf-conformance],
  [#rref("ZKRDF-2")],[Verifier outputs and failures],[V],[@sec-zkrdf-conformance],
  [#rref("ZKRDF-3")],[Issuer component output and failure],[I],[@sec-zkrdf-conformance],
  [#rref("ZKRDF-4")],[Query fragment and interval computation],[V],[@sec-zkrdf-queries],
  [#rref("ZKRDF-5")],[Result kind for hidden mode],[V],[@sec-zkrdf-intervals],
  [#rref("ZKRDF-6")],[Counted solutions and label preservation],[V],[@sec-zkrdf-intervals],
  [#rref("ZKRDF-7")],[Issuer public key and Multikey encoding],[I, P, V],[@sec-zkrdf-suites],
  [#rref("ZKRDF-8")],[Key table selection and order],[P, V],[@sec-zkrdf-suites],
  [#rref("ZKRDF-9")],[Empty verification key],[E],[@sec-zkrdf-entry],
  [#rref("ZKRDF-10")],[Parameter object and hash default],[E],[@sec-zkrdf-entry],
  [#rref("ZKRDF-11")],[Request limits],[P, V],[@sec-zkrdf-entry],
  [#rref("ZKRDF-12")],[Canonical method proof bytes],[MP, V],[@sec-zkrdf-proof],
  [#rref("ZKRDF-13")],[Label syntax and random assignment],[MP, P],[@sec-zkrdf-proof],
  [#rref("ZKRDF-14")],[Random scalar draws],[P],[@sec-zkrdf-notation],
  [#rref("ZKRDF-15")],[Graph admitted for issuance],[I],[@sec-zkrdf-profile],
  [#rref("ZKRDF-16")],[BBS parameters and validity equation],[I, P, V],[@sec-zkrdf-bbs],
  [#rref("ZKRDF-17")],[Reading the base and view forms],[I, P],[@sec-zkrdf-profile-steps],
  [#rref("ZKRDF-19")],[Order of views and signature proofs],[P],[@sec-zkrdf-dataset],
  [#rref("ZKRDF-20")],[Permitted selections],[P],[@sec-zkrdf-dataset],
  [#rref("ZKRDF-21")],[Well-formedness of returned masked views],[P],[@sec-zkrdf-dataset],
  [#rref("ZKRDF-22")],[Recommended selection],[P],[@sec-zkrdf-dataset],
  [#rref("ZKRDF-23")],[Dataset commitment],[P, V],[@sec-zkrdf-commit],
  [#rref("ZKRDF-24")],[Source of binding digest inputs],[P, V],[@sec-zkrdf-statement],
  [#rref("ZKRDF-25")],[Common proof challenge],[MP, P, V],[@sec-zkrdf-challenge],
  [#rref("ZKRDF-28")],[Key table size, validity and distinctness],[V],[@sec-zkrdf-suites],
  [#rref("ZKRDF-29")],[Lists signed under the profile],[The issuer],[@sec-zkrdf-profile],
  [#rref("ZKRDF-30")],[Refusal of unregistered suites],[V],[@sec-zkrdf-config],
  [#rref("ZKRDF-31")],[Refusal without a counted solution],[P],[@sec-zkrdf-intervals],
  [#rref("ZKRDF-32")],[At most one view per issuer],[P, V],[@sec-zkrdf-dataset],
  [#rref("ZKRDF-33")],[Effective hash for the two digests],[P, V],[@sec-zkrdf-config],
  [#rref("ZKRDF-34")],[One map across views and prefix bound in Choose Selection],[P],[@sec-zkrdf-dataset],
  [#rref("ZKRDF-35")],[Providing and using Verify Credential],[P],[@sec-zkrdf-profile-steps],
  [#rref("ZKRDF-36")],[Expanded forms of issuer and verification method IRIs],[P, V],[@sec-zkrdf-suites],
  [#rref("ZKRDF-37")],[One length per credential type],[The issuer],[@sec-zkrdf-profile],
  [ZKRDF-18],[Retired. First-draft requirement absent from the current model.],[—],[—],
  [ZKRDF-26],[Retired. First-draft requirement absent from the current model.],[—],[—],
  [ZKRDF-27],[Retired. First-draft requirement absent from the current model.],[—],[—],
)
]

= Appendix D. Revision history <sec-zkrdf-revisions>

This section is non-normative.

*14 December 2026.* The informative companion entry became a standalone proof
method specification.

*16 December 2026.* Decisions covered #enc("ENC-9"), v2 identifiers,
#sa("SA1")–#sa("SA7") and bounds, #rref("ZKRDF-32"), #rref("ZKRDF-34") and
completeness, #rref("ZKRDF-36") and policy, point-pair disclosure, correlation
and #rref("ZKRDF-37"), #rref("ZKRDF-35") and planning errors, vectors and code N,
the indexed member, #mreq("VCQ-ANS-7"), R1/R2, #mprem("STORE"), ordering,
mixed profile spellings, quantum binding and simulation, normative
#cite("VC-DATA-MODEL-2.0"), Columns and presentation values.

#show heading: it => {
  if it.has("label") { it }
  else if it.body == [References] { [#it <sec-zkrdf-refs>] }
  else if it.body == [Normative references] { [#it <sec-zkrdf-refs-normative>] }
  else if it.body == [Informative references] { [#it <sec-zkrdf-refs-informative>] }
  else { it }
}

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
  ("VC-DATA-MODEL-2.0", [Sporny, M.; Thibodeau Jr, T.; Herman, I.; Cohen, G.; Jones, M. B.
    (eds). #emph[Verifiable Credentials Data Model v2.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-data-model-2.0-20250515/.]),
  ("XMLSCHEMA11-2", [Peterson, D.; Gao, S.; Malhotra, A.; Sperberg-McQueen, C. M.;
    Thompson, H. S. (eds). #emph[W3C XML Schema Definition Language (XSD) 1.1 Part 2:
    Datatypes]. W3C Recommendation, 5 April 2012.
    https://www.w3.org/TR/2012/REC-xmlschema11-2-20120405/.]),
  ("ZK-TERM-ENCODINGS", [The sparq project. #emph[RDF Term Encodings and Primitive Profiles
    for Zero-Knowledge Proofs]. Unofficial Proposal Draft, 16 December 2026. Published on
    this site as `zk-term-encodings`.]),
  ("ZKSPARQL-ANSWERS", [The sparq project. #emph[SPARQL Query Answers over Verifiable
    Credentials]. Unofficial Proposal Draft, 16 December 2026. Published on this site as
    `zksparql-answers`.]),
))

== Informative references <sec-zkrdf-refs-informative>

#references((
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL
    Specifications]. Informative. Published on this site as `zksparql-security`,
    #link("../zksparql-security/").]),
  ("SHOR", [Shor, P. W. #emph[Polynomial-Time Algorithms for Prime Factorization and
    Discrete Logarithms on a Quantum Computer]. SIAM Journal on Computing 26(5), 1997.
    https://doi.org/10.1137/S0097539795293172.]),
  ("VC-DI-BBS", [Bernstein, G.; Sporny, M. (eds). #emph[Data Integrity BBS Cryptosuites
    v1.0]. W3C Candidate Recommendation Draft, 10 September 2026.
    https://www.w3.org/TR/2026/CRD-vc-di-bbs-20260910/.]),
  ("VC-DI-ECDSA", [Sporny, M.; Longley, D.; Bernstein, G. (eds). #emph[Data Integrity ECDSA
    Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-ecdsa-20250515/.]),
  ("ZK-COLUMNAR-CREDENTIALS", [The sparq project. #link("../zk-columnar-credentials/")[#emph[Columnar
    Credentials for Zero-Knowledge Proofs over RDF]]. Unofficial Proposal Draft, 16 December 2026.
    Published on this site as `zk-columnar-credentials`.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 16 December 2026. Published on
    this site as `zk-merkle-cryptosuite`.]),
  ("ZKRDF", [Braun, C. H.-J.; Wright, J.; Käfer, T. #emph[Proving Soundness of SPARQL Query
    Results Using Selective Disclosure of RDF Datasets and Zero-Knowledge Proofs]. ESWC 2026,
    LNCS 16549, pp. 297–318, Springer, 2026. https://doi.org/10.1007/978-3-032-25156-5_16.]),
  ("ZKRDF-SEM", [Braun, C. H.-J.; Käfer, T. #emph[RDF-Based Semantics for Selective
    Disclosure and Zero-Knowledge Proofs on Verifiable Credentials]. ESWC 2025, LNCS 15718,
    Springer, 2025. https://doi.org/10.1007/978-3-031-94575-5_21.]),
  ("ZKSPARQL-IMPL", [The sparq project. #emph[Implementation Report for SPARQL Query Answers
    over Verifiable Credentials]. Non-normative report, 16 December 2026. Published on this site as
    `zksparql-implementation-report`.
    #link("../zksparql-implementation-report/")[../zksparql-implementation-report/]]),
))
