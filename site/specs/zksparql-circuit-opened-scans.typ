#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "Opened Scans: an Extension of the Circuit Proof Method for Indexed Merkle-Root Credentials")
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

#let local-ids = ("CIRC-38", "CIRC-39", "CIRC-40", "CIRC-41")

#let requirement(prefix,id) = context {
  let anchor = "#req-" + lower(id)
  if target() != "html" { text(id) }
  else if id in local-ids {
    html.elem("a",attrs:(class:"req-ref",href:anchor))[#id]
  } else {
    html.elem("a",attrs:(class:"main-ref",href:prefix+anchor))[#id]
  }
}

#let rref = requirement.with("../zksparql-circuit-method/")
#let mreq = requirement.with("../zksparql-answers/")
#let mrk = requirement.with("../zk-merkle-cryptosuite/")
#let enc = requirement.with("../zk-term-encodings/")

#let section-link(prefix, key, name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: prefix + name))[#raw(name)]
  } else [#cite(key) #raw("<" + name + ">")]
}

#let csec = section-link.with("../zksparql-circuit-method/#", "ZKSPARQL-CIRCUIT")
#let msec = section-link.with("../zksparql-answers/#", "ZKSPARQL-ANSWERS")

#let iri(s) = context {
  if target() == "html" { raw(s) } else { s.split(":").map(raw).join([#raw(":")#sym.zws]) }
}

#spec-head()

#intro-section("abstract", "Abstract")[
  This #cite("ZKSPARQL-CIRCUIT") extension builds SPARQL triple-pattern
  tables from authenticated portions of indexed Merkle-root credentials (@sec-os-opened).
]

#sotd()

This research prototype lacks an external security audit and depends on the drafts
#cite("ZKSPARQL-CIRCUIT"), #cite("ZK-MERKLE-CRYPTOSUITE"), #cite("ZK-TERM-ENCODINGS")
and #cite("ZKSPARQL-ANSWERS"). A revision registering an indexed configuration
under #rref("CIRC-36") with the vectors in @sec-os-vectors fixes the method IRI.

= Introduction <sec-os-intro>

This section is non-normative.
The base circuit holds every quad of every credential. An opened scan
(@sec-os-opened) authenticates a range and its neighbours or, for ASK,
quads the holder selects.

== Conformance <sec-os-conformance>

This subsection and every section not marked non-normative are normative.
The abstract, the status section, examples and notes are non-normative.
Only uppercase MUST and MUST NOT carry BCP 14 meanings
(#cite("RFC2119"), #cite("RFC8174")).

Under its method IRI (@sec-os-opened), this extension applies
#cite("ZKSPARQL-CIRCUIT") with @sec-os-opened and @sec-os-changes.
The extended circuit method retains requirements #rref("CIRC-38")–#rref("CIRC-41")
under those identifiers. Other CIRC identifiers, unqualified table numbers, C1–C11, A1–A11,
circuit operations and steps, `P`, $R$ and $x$ refer to the base method.
MRK, ENC and VCQ identifiers refer to
#cite("ZK-MERKLE-CRYPTOSUITE"), #cite("ZK-TERM-ENCODINGS") and
#cite("ZKSPARQL-ANSWERS") respectively.

Product classes and requirements follow #csec("sec-circ-conformance")
with these additions.

#table(columns:2,
  table.header([Product],[Additional requirements]),
  [Indexed entry],[#rref("CIRC-38")],
  [Generator release opening scans],[#rref("CIRC-38")–#rref("CIRC-41")],
  [Prover opening scans],[#rref("CIRC-39")–#rref("CIRC-41")],
)

= Opened scans <sec-os-opened>

The #dfn[indexed member] is the cryptosuite `schnorr-poseidon2-merkle-pos-2026`
of #cite("ZK-MERKLE-CRYPTOSUITE") (#mrk("MRK-53")). The issuer signs one
message covering a primary tree and an index tree over the same quads.
The index tree orders quads by the #dfn[index key], which consists, in order,
of the predicate identity, object comparison key and object, subject and
graph identities.

#rref("CIRC-34") currently admits only Table 3 configurations and thus refuses
the indexed member. It applies to indexed configurations that revisions
of this extension register.

The changed suite interface and circuit relation require a distinct method IRI
(#rref("CIRC-29")). Profiles `indexed` (including whole openings) and
`indexed-presence` use the provisional IRI #iri("urn:sparq:vcq:method:noir-query-pos:v1").
Other profiles retain #iri("urn:sparq:vcq:method:noir-query:v1") (Table 1).

An #dfn[opened scan] builds its table from quads returned by index-tree
openings. An #dfn[opened plan] is one for which Compile Plan chooses
range or path openings (#rref("CIRC-38")).

#table(columns:2,
  table.header([Scan],[Opening]),
  [#dfn[range-opened scan]],[One index-tree range opening per credential (#mrk("MRK-55"))],
  [#dfn[path-opened scan]],[Index-tree paths for holder-selected quads (#mrk("MRK-54"))],
)

A #dfn[selector] tests the index key to determine the range to open.
Each range opening returns the #dfn[run] of all consecutive quads the
selector admits in that credential's index order.

The #dfn[run capacity] `bounds.openedRun` limits the number of quads in a
run or selection per scan per credential. Outside this limit, #mrk("MRK-55")
allows up to two quad-and-path slots per range for neighbours.
#rref("CIRC-41") C3 governs padding.

== Profiles and Compile Plan

Compile Plan classifies nodes after reducing the query to the operations
covered by the plan hash. An #dfn[ordinary node] is a unit (one empty
solution), scan, values, join, filter, projection, distinct or slice.
Arithmetic, `EXISTS`, aggregates and paths remaining after reduction to
scans and joins are nonordinary.

Ordinary filters use one row and only variables, constants and
`= != < <= > >= && || ! IN`. Joins qualify unless explicit `tableRowBounds`
exceeds four on either input or the output.
An #dfn[openable plan] has only ordinary nodes and `envelopeFeatures=0`
(no credential checks).

#rid("CIRC-38") An entry MUST set `openingProfile` to `indexed` or
`indexed-presence` exactly when `inputSuite` names the indexed member.
Indexed entries MUST specify an integer `bounds.openedRun` in `1…64`.
`Supports` MUST refuse other values. Compile Plan MUST decide which scans
to open from the plan alone. Canonical plan bytes MUST cover this decision,
each range-opened scan's selector form and the capacity even for whole openings.

Compile Plan applies one rule to the entire plan. If the plan is openable,
contains a scan and meets the profile conditions, apply Success to every
default-graph and credential-graph scan. In all other cases apply Otherwise.

#table(columns:(auto,1fr,auto,1fr),
  table.header([Profile],[Conditions],[Success],[Otherwise]),
  [`indexed`],[Each scan pattern has three constants or a constant predicate and a variable subject.],[Use range openings.],[Open every credential whole.],
  [`indexed-presence`],[The plan is for ASK and contains no slice. No scan pattern combines a constant subject with a variable predicate or object.],[Use path openings.],[Compile Plan refuses.],
)

Whole openings retain base C5, allowing credentials from one issuer with
different `S.Content` values.

== Range selection and graph evaluation

#rid("CIRC-39") For a range-opened scan the selector MUST fix the predicate,
any constant object and, for three-constant patterns, the subject.
It includes an interval exactly when all conditions hold.

#table(columns:(auto,1fr),
  table.header([Item],[Required form]),
  [Object],[A variable],
  [Scan table's sole reader],[One filter],
  [Entire filter],[A lower bound, an upper bound or their conjunction],
  [Each bound],[The variable (left) compared with a literal constant (right) using `> >= < <=`],
  [Bound constants],[One common #enc("ENC-3") key class (`0x01` or `0x08`)],
)

+ Each fixed identity and key (predicate, fixed object or subject) and
  each bound constant's key MUST be derived by #mrk("MRK-55") from
  the term parameter at the corresponding pattern or filter position.
+ Each value MUST equal the corresponding words of that parameter's
  cell (#rref("CIRC-30")).
+ The circuit MUST then compute the interval endpoints from the bound
  keys using the strict adjustments and defaults in #mrk("MRK-55").

For pattern solutions (Definition 1, #msec("sec-input")), each occupied
slot supplies its run (range) or selected quads (path).

#table(columns:(auto,1fr),
  table.header([Scan],[Source]),
  [Default],[The RDF merge of all slot sources],
  [Credential graph],[That credential's source alone],
  [Issuer graph (`vcq:verifiedIssuers`)],[Only C9 triples from occupied slots' authenticated issuer digests (#mrk("MRK-56"))],
  [`GRAPH ?g`],[Each credential graph separately under its #rref("CIRC-22") name, plus the issuer graph],
)

The filter is evaluated on the resulting rows even when it supplied the interval.
`Prove` MUST refuse as _not provable_ when a run exceeds the run capacity
(#dfn[run overflow]).

== Path selection

#rid("CIRC-40") For path-opened plans the circuit MUST require the ASK row
word to be 1 and take solutions over the opened quads according to the
graph table in #rref("CIRC-39").

+ For each scan and credential, `Prove` MUST select all matching quads,
  applying the bounds when the scan's sole reader is a filter meeting
  the interval conditions of #rref("CIRC-39").
+ With one scan, no values node and no other filter, retain only the
  first such quad per credential in primary-tree order, if any.
+ Refuse as _not provable_ if the answer is `false` or the remaining
  selection exceeds the run capacity (#dfn[selection overflow]).

== Relation and private inputs

#rid("CIRC-41") For opened plans the generator and prover MUST apply
#rref("CIRC-26") with only these replacements. In the private inputs and
`Prove` step 5, replace each occupied slot's full set of quads with the
#mrk("MRK-53") message inputs, the openings and the neighbours that C3 reads.

*Replace C2, sentence 2.* For occupied slot $i$, C4 authenticates a
quad count in `1…credentialQuadBounds[i]`. Runs and selections may be empty.

#table(columns:(2fr,3fr),
  table.header([Scope],[C3 replacement ($n$ counts occupied slots)]),
  [Strings read (including creation time, verification method and neighbours)],[Require each length to fit its Table 7 capacity and all bytes beyond it to be zero.],
  [Slot $i >= n$],[Require the quad count, run lengths and range starts to be zero. Ignore other values in checks and tables.],
  [Occupied slot],[Check quads and paths wherever #mrk("MRK-55") reads, including available neighbours even for empty runs.],
  [Remaining range positions],[Exclude this padding from checks and tables.],
  [Quads from openings],[Admit only quads in the run or selection to the tables.],
  [Siblings above the slot's tree depth],[Require zero for each sibling.],
)

*C4.* Each occupied slot requires `S.KeyValid` and the #mrk("MRK-53") message
signed over the tree salt, quad count, primary and index roots, issuer
and configuration digests, creation time and verification method.
Paths and ranges open the index tree with that salt and count.
Combine the slot's openings under #mrk("MRK-56") using their common
index root. If the occupied slot has no openings, use a private index root.

*C5.* Occupied slots have distinct issuer digests. The #dfn[issuer digest]
`iota` is the signed byte hash of the encoded `cred:issuer` IRI (#mrk("MRK-53")).

*C9.* In verified-issuer triples the issuer IRI has term identity `P(1, iota)`.
C6 and C7 use its term hash `P(1, iota, 0)`. Fill opened scan tables with
the solutions from #rref("CIRC-39") or #rref("CIRC-40").
An #dfn[opened evaluation] runs the plan with these tables.

*Replace C10, sentence 1.* Require an opened evaluation over the C9 tables
that avoids all #rref("CIRC-6") evaluation cases. For ranges it yields $R$
within limits using #rref("CIRC-5") choices. For paths it yields `true`,
and $R$ is `true`. Keep $R$ bound to the row and count words.

== Refusals and Prove step 3 for opened plans

Under the #dfn[query-constant exception] of #rref("CIRC-41"), the circuit
reads a literal through a query constant exactly when both denote the same
RDF term (#enc("ENC-8")). It compares the cell words `enc` and `kind`.

A literal is #dfn[supported] for private value reads and #dfn[checkable]
for #mrk("MRK-55") selector key checks exactly when its #enc("ENC-3") class
is `0x01` or `0x08` and its lexical form and datatype IRI fit Table 7.

For opened plans, `Prove` MUST refuse each case below as _not provable_.

#table(columns:(2fr,3fr),
  table.header([Scope],[Refusal condition]),
  [Occupied slots],[Two issuer digests match.],
  [Ordinary filter],[A private value read uses an unsupported literal.],
  [Failed selector key check],[The selector fixes the object or uses an interval, and the run or either neighbour contains an uncheckable literal.],
)

The #rref("CIRC-23") capacity case covers only Table 7 strings the circuit
reads. The other cases apply to each whole credential held by `Prove`.

`Prove` step 3 applies #rref("CIRC-6") evaluation cases, including table
limits, only to opened evaluations over the actual C9 tables.
Each #rref("CIRC-5") stop counts as a case.

#table(columns:(auto,1fr),
  table.header([Condition],[Meaning]),
  [_W_],[Some evaluation of the input dataset of whole credentials uses #rref("CIRC-5") choices and gives an answer whose canonical result equals the result of $x$.],
  [_A_],[Every opened evaluation meets a case.],
  [_G_],[Some opened evaluation yields the result of $x$.],
  [_E_],[Some opened evaluation yields the result of $x$ and meets no case.],
)

#table(columns:2,
  table.header([First matching condition],[`Prove` step 3 outcome]),
  [_W_ is false],[Refuse as _not provable_ if _A_ holds. Otherwise, refuse as _other_.],
  [_E_],[Continue.],
  [_G_ or _A_],[Refuse as _not provable_.],
  [Otherwise],[Refuse as _other_.],
)

= Changes to the circuit method <sec-os-changes>

Whole openings retain all base rules unchanged by this section.

== Suite and declaration

#table(columns:(auto,1fr),
  table.header([Table 2],[Indexed specializations of Schnorr-Merkle]),
  [`S.identifier`],[Use the indexed member. Derive the #mrk("MRK-22") `suite` from it for `S.KeyLeaf` and the signed message.],
  [`S.Signed`],[It is the signed message of #mrk("MRK-53").],
  [`S.Message`],[It returns the 32 bytes of `S.Signed` as one word.],
  [`S.Open`],[It holds exactly when that word equals the #mrk("MRK-53") message recomputed from the proof configuration and the fields in #rref("CIRC-41") C4.],
  [Whole],[Compute the primary root over all quads per Schnorr-Merkle. Supply the index root and issuer digest privately.],
  [Opened],[Combine #mrk("MRK-54") or #mrk("MRK-55") openings under #mrk("MRK-56") per C4.],
  [Unchanged],[`S.SigVerify`, `S.KeyValid`, `S.KeyBytes`, `S.KeyWord`, `S.Holder`, `S.Content`],
  [`S.Content`],[It reads every quad hash. C5 uses it only for whole openings.],
  [Cells],[Comparison keys follow the extended key profile.],
  [Timezones],[Apply #cite("XMLSCHEMA11-2") and #enc("ENC-4") throughout, including leaves.],
)

Declare opened scans as features (#rref("CIRC-3")). In Table 1 row 7,
declare that an accepted range or path proof establishes distinct issuer
digests (#rref("CIRC-41") C5) and thus at most one credential per issuer,
even in hidden mode. The holder service displays this disclosure for consent
(#mreq("VCQ-MTH-5"), #mreq("VCQ-ALG-8")).

Whole openings preserve Table 1 row 14 and the issuance link. Otherwise
the circuit recomputes each signed message from openings. C4 authenticates
the issuer digest and returned quads (#mrk("MRK-54")–#mrk("MRK-56")).
C9 builds the opened scan tables from those quads.

== Cases, parameters and capacities

#table(columns:(auto,1fr),
  table.header([#rref("CIRC-6") closed list],[Additions for opened plans]),
  [Admission],[Run or selection overflow, a failed selector key check or equal issuer digests (#rref("CIRC-41"))],
  [Evaluation],[A `false` path answer, an unsupported private value read by an ordinary filter (#rref("CIRC-41")) or an expression comparing a literal and a query constant with identical `enc` and `kind` words but different RDF terms],
)

Evaluation cases remain #mreq("VCQ-ANS-6") query cases. `Prove` step 3
checks them as @sec-os-opened specifies.

The query-constant exception also applies to the #rref("CIRC-6") value-read
rules for bindings taken from several inputs by join, `DISTINCT` or
grouping, for bindings of rows retained by slice and for literals selected
by `MIN`, `MAX` or `SAMPLE`.

In Table 6 (#rref("CIRC-9")), `parameters.bounds` includes `openedRun` exactly
when `inputSuite` names the indexed member. #rref("CIRC-38") specifies
`openingProfile` and the capacity.

#table(columns:(1fr,auto),
  table.header([Table 7, both profiles],[Bytes]),
  [Subject or predicate],[64],
  [Object (including a literal's lexical form)],[65],
  [Literal value read from an opened quad],[65 instead of the general 32],
  [Verification method IRI and creation time],[32],
  [Datatype IRI],[41],
  [Language tag],[1],
  [Other fields],[Defaults],
)

`Supports` refuses holder binding under both profiles (#rref("CIRC-18"))
because the Multikey encoding of the `S.Holder` key exceeds object capacity.

== Order

For opened scans, direct value reads substitute run or selected quads for
pattern-matching quads, retaining sole-reader and scope conditions.

`Order` processes admitted credentials in holder order.

#table(columns:(auto,1fr),
  table.header([Step],[Action]),
  [1],[Return an error on any #rref("CIRC-23") case.],
  [2 (new)],[For the indexed member with an opened plan, return an error if any single credential causes run or selection overflow, fails the #rref("CIRC-41") selector key check or requires an unsupported direct private value read.],
  [3 (formerly 2)],[Return the input unchanged.],
)

#rref("CIRC-21") and `Prove` step 2 treat `Order` step 2 like step 1.
On either error, `Prove` refuses as _not provable_.
`Prove` step 2 also checks multi-credential admission, including C5.

= Security Considerations <sec-os-security>

This section is non-normative. #cite("ZKSPARQL-SECURITY") extends
#csec("sec-circ-trust") and #csec("sec-circ-soundness").

== Soundness and completeness <sec-os-soundness>

A6 assumes that the issuer supplies a complete, sorted index and meets
#mrk("MRK-58"). A8 assumes the revised C2–C5, C9 and C10.

Openings then bind the C7 issuer to the quads and satisfy #mrk("MRK-32")
Convert Payload steps 4–6 and #mrk("MRK-35").

Range openings prove exact SELECT and ASK answers over all quads, including
a false ASK. A true ASK proved by paths holds over the full dataset.

In opened evaluations outside #rref("CIRC-6") cases, the query-constant
test agrees with RDF term equality.

== Resource exhaustion <sec-os-limits>

Within #csec("sec-circ-limits") and the bounds of #rref("CIRC-38"),
measurements on expected credentials guide the choice of opening
(#cite("ZKSPARQL-SECURITY")).

= Privacy Considerations <sec-os-privacy>

This section is non-normative. Once an indexed configuration is registered
under #rref("CIRC-36"), #csec("sec-circ-link") supplies the K1 presentation
inventory and #mreq("VCQ-MTH-11") classes by issuer policy and signature
mode, including recurring revealed records, agreed commitments and conditions
for hidden-mode unlinkability.
#csec("sec-circ-privacy") otherwise applies.

The verifier fixes the opening strategy through the plan hash. The profile,
capacity and decision reveal no credential information (#cite("ZKSPARQL-SECURITY")).

For accepted proofs of opened plans, the request determines the C5
disclosure, which adds no recurring value in hidden mode (#cite("ZKSPARQL-SECURITY")).

Under #msec("sec-priv-errors") and #mreq("VCQ-ALG-14"), the holder service
reports only error types and may substitute `CONSENT_REFUSED_ERROR` for
Create Answer Presentation errors at steps 4–14. Other information can help
infer the cause from the type (#cite("ZKSPARQL-SECURITY")).

= Appendix A. Test vectors <sec-os-vectors>

This section is non-normative. #cite("ZKSPARQL-IMPL") reports code tests
and the status of these planned vectors (#mreq("VCQ-MTH-7")).

#note[Currently `Supports` step 2 refuses every indexed entry (_other_).
With only indexed entries, Create Answer Presentation step 3 raises
`NO_ACCEPTABLE_PROOF_METHOD_ERROR`.]

A #dfn[relation case] checks an assignment against #rref("CIRC-41") or calls
Compile Plan, `Order` or `Prove` directly. A #dfn[service case] gives the
outcome of Create Answer Presentation and Verify Answer Presentation for an
entry the request otherwise admits after #rref("CIRC-36") registration.
If `Order` refuses, Build Input Dataset raises `CREDENTIAL_NOT_ADMITTED_ERROR`
(admission error). _Not provable_ denotes `Prove` refusal.
Numbers identify steps. A dash means no service expectation.

#show table: set text(size:9pt)
#table(columns:(6fr,3fr,4fr),
  table.header([Input],[Relation],[Service]),
  [Empty run with both neighbours],[The assignment satisfies #rref("CIRC-41") with an empty scan table.],[`Verify` and Verify Answer Presentation accept.],
  [`indexed`, two validly signed credentials with one issuer, different contents, fitting runs and the correct result for `SELECT ?s WHERE { ?s <urn:p> ?v }`],[_Not provable_ (2)],[Decline (11) `CONSENT_REFUSED_ERROR` #linebreak() Approve (12) `RESULT_NOT_PROVABLE_ERROR`],
  [Replace `SELECT ?s` with `SELECT (COUNT(*) AS ?c)`.],[Whole openings prove the aggregate.],[—],
  [Default SELECT over two credentials sharing a ground triple],[One solution is proved.],[—],
  [`indexed-presence`, one credential from `<urn:I>` with positive signed count, `ASK { GRAPH ?g { ?s <https://w3id.org/sparq/vcq#verifiedIssuer> <urn:I> } }`],[Zero selected quads prove `true`.],[—],
  [`GRAPH ?g` matches no credential quad.],[Only issuer graph solutions are proved.],[—],
  [`ASK { <urn:s> <urn:p> ?o }`, one matching credential],[`indexed` proves ASK whole. Compile Plan refuses `indexed-presence` (#rref("CIRC-38")).],[For `indexed-presence`, `Supports` refuses (8, _other_).],
  [`openedRun=1`, one credential, two triples in the selector's run, constant predicate, variable subject and object],[`Order` refuses.],[Admission error],
)

The fixture uses `openedRun=1` and one `cred:VerifiableCredential`,
`<urn:vc:1>`, from `<urn:I>`. Its credential subject `<urn:s>` has
`<urn:p>` values 17 and 30 (`xsd:integer`). The index orders `rdf:type`,
`<urn:p>` twice, `cred:issuer`, then `cred:credentialSubject`.

In the next table, rows beginning with SELECT use `indexed`, one credential
and `SELECT ?s WHERE { ?s <urn:p> ?x . FILTER(?x >= 18) }` with the stated variation.

#table(columns:(3fr,2fr),
  table.header([Input],[Relation]),
  [Fixture with `<urn:p>` and `>= 18`, then `<urn:absent>` and `<urn:q>`],[All proofs succeed with (start, run, positions read) `(2,[30],3)`, `(3,[],2)`, `(5,[],1)` respectively.],
  [SELECT with `> 18` and the fixture values replaced by 18 and 19],[The bound key `key(18)` gives the lower endpoint `key(18)+1`. The run `[19]` at position 2 with lower neighbour 18 proves one solution.],
  [#cite("ZK-TERM-ENCODINGS") Table 5 `xsd:int` and `"1970-01-01"^^xsd:date`, each as data, private neighbour and selector constant],[All proofs succeed.],
  [SELECT with `<urn:p>` object `xsd:integer` spelled with 31 zeros before `18`],[The 33-byte direct read fits 65 but exceeds 32. One solution is proved.],
  [Interval with private neighbour `"254"^^xsd:unsignedByte`],[The 45-byte datatype IRI exceeds 41. `Order` refuses. #linebreak() _Not provable_],
  [SELECT with upper run neighbour `"true"^^xsd:boolean` (`0x05`) under the next predicate],[`Order` refuses the uncheckable key. #linebreak() _Not provable_ (2)],
  [`indexed`, `ASK { ?s <urn:p> ?x . FILTER(?x >= 18) }` without credential checks. Add `-6000000000000000` to the fixture as a third `xsd:integer` value of `<urn:p>`, beyond the #rref("CIRC-6") numeric bound and outside the run and neighbours.],[Direct `Prove` accepts `true` and refuses `false` (3, _other_).],
)

The next table uses `indexed` and one credential. Prepend
`PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>` except in the BIND query.
For temporal tests the credential's `<urn:p>` object is
`"2026-12-01T00:00:00"^^xsd:dateTime` (`0x04`).
Here `Order` refusals indicate unsupported direct private reads.

#table(columns:(6fr,2fr,2.5fr,4fr),
  table.header([Input],[`Order`],[`Prove`],[Service]),
  [`ASK { ?s <urn:b> ?x . FILTER(?x = true) }`. The object `"1"^^xsd:boolean` (`0x05`) is a different term.],[Refuses],[_Not provable_ (2)],[—],
  [Reuse the data within limits. Only `Extend` reads the scan. `SELECT ?flag WHERE { ?s <urn:b> ?x . BIND(?x = true AS ?flag) }`],[Admits],[A whole opening proves `?flag=true`.],[—],
  [`SELECT ?s WHERE { ?s <urn:p> ?v . FILTER(?v < "2026-12-02T00:00:00"^^xsd:dateTime) }`],[Refuses],[_Not provable_],[Admission error before consent],
  [Insert `?s <urn:q> ?w .` before FILTER. The same subject has `<urn:q>`. The filter reads the join output.],[Admits],[_Not provable_ (3)],[`RESULT_NOT_PROVABLE_ERROR` after consent (12)],
  [`ASK { ?s <urn:p> ?x . FILTER(?x <= "2026-12-01T00:00:00.000"^^xsd:dateTime) }`. Different terms denote one instant.],[Refuses],[_Not provable_ (2)],[—],
  [Use the exact `<urn:p>` object as the bound.],table.cell(colspan:2)[The proof succeeds through the query-constant exception.],[—],
)

= Appendix B. Requirement index <sec-os-req-index>

This section is non-normative. The first four requirements are local.
The last four amend #cite("ZKSPARQL-CIRCUIT") requirements. All remain active.

#table(columns:(auto,auto,1fr),
  table.header([Identifier],[Section],[Subject]),
  [#rref("CIRC-38")],[@sec-os-opened],[Indexed profiles and opening choice],
  [#rref("CIRC-39")],[@sec-os-opened],[Range selectors and run limit],
  [#rref("CIRC-40")],[@sec-os-opened],[Path-opened ASK],
  [#rref("CIRC-41")],[@sec-os-opened],[Relation for opened scans],
  [#rref("CIRC-3")],[@sec-os-changes],[Declared features: opened scans],
  [#rref("CIRC-6")],[@sec-os-changes],[Further admission and evaluation cases],
  [#rref("CIRC-9")],[@sec-os-changes],[Members of `parameters` for the indexed member],
  [#rref("CIRC-18")],[@sec-os-changes],[Holder binding under the indexed profiles],
)

= Appendix C. Revision history <sec-os-revisions>

This section is non-normative.

#table(columns:(auto,1fr),
  table.header([December 2026],[Decision subject]),
  [14],[Addition of opened scans (#rref("CIRC-38")–#rref("CIRC-41")) and the provisional IRI to #cite("ZKSPARQL-CIRCUIT")],
  table.cell(rowspan:9)[16],[Separate extension retaining the identifiers and test vectors (@sec-os-vectors) and incorporating @sec-os-changes and @sec-os-soundness],
  [Implementation reporting in #cite("ZKSPARQL-IMPL")],
  [Checks and nonordinary nodes (#rref("CIRC-38"))],
  [Partly variable patterns with constant subjects (#rref("CIRC-38"))],
  [Literal eligibility and `Order` (#rref("CIRC-41"))],
  [Revised assurance (@sec-os-soundness)],
  [Suite, declaration, issuance, direct reads and capacities (@sec-os-changes)],
  [Separate relation and service expectations (@sec-os-vectors)],
  [Query cases and observable values (#rref("CIRC-6"), @sec-os-privacy)],
)

= References <sec-os-refs>

== Normative references <sec-os-refs-normative>

#references((
  ("RFC2119", [S. Bradner. #link("https://www.rfc-editor.org/rfc/rfc2119")[Key words for use in RFCs to Indicate Requirement Levels]. IETF, BCP 14, RFC 2119, March 1997.]),
  ("RFC8174", [B. Leiba. #link("https://www.rfc-editor.org/rfc/rfc8174")[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words]. IETF, BCP 14, RFC 8174, May 2017.]),
  ("XMLSCHEMA11-2", [World Wide Web Consortium. #link("https://www.w3.org/TR/2012/REC-xmlschema11-2-20120405/")[W3C XML Schema Definition Language (XSD) 1.1 Part 2: Datatypes]. W3C Recommendation, 5 April 2012.]),
  ("ZK-MERKLE-CRYPTOSUITE", [sparq project. #link("../zk-merkle-cryptosuite/")[Merkle-Root Cryptosuites for RDF Verifiable Credentials]. Unofficial Proposal Draft, 14 December 2026, revision of 16 December 2026.]),
  ("ZK-TERM-ENCODINGS", [sparq project. #link("../zk-term-encodings/")[RDF Term Encodings and Primitive Profiles for Zero-Knowledge Proofs]. Unofficial Proposal Draft, 16 December 2026.]),
  ("ZKSPARQL-ANSWERS", [sparq project. #link("../zksparql-answers/")[SPARQL Query Answers over Verifiable Credentials]. Unofficial Proposal Draft, 14 December 2026, revision of 16 December 2026.]),
  ("ZKSPARQL-CIRCUIT", [sparq project. #link("../zksparql-circuit-method/")[Circuit Proof Method for SPARQL Query Answers]. Unofficial Proposal Draft, 14 December 2026, revision of 16 December 2026.]),
))

== Informative references <sec-os-refs-informative>

This section is non-normative.

#references((
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL Specifications]. Informative. `zksparql-security`.]),
  ("ZKSPARQL-IMPL", [sparq project. #link("../zksparql-implementation-report/")[Implementation Report for SPARQL Query Answers over Verifiable Credentials]. Non-normative report, 16 December 2026.]),
))
